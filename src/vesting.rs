//! AIP-2 (`docs/aips/aip-2.md`): vesting follows the coins; unlocked ANET
//! moves freely.
//!
//! From the activation height every account keeps its locked installments
//! (unlock time → ANTS). An activation credit adds installments on the
//! wallet's schedule. A transfer moves locked coins, with their unlock times,
//! only to a wallet with `MIN_SESSIONS_FOR_ANET` sessions; every other debit
//! may use only unlocked coins, except the network fee, whose locked coins
//! keep their unlock times in the hands of the block's fee recipients, and an
//! HTLC lock to such a wallet (AIP-5), whose locked coins keep them in escrow
//! and then in the wallet its claim or refund pays. From AIP-8's height a
//! bootstrap seat's fee share, locked coins included, goes to the chain's
//! payout wallet, and the block that retires the seats burns their
//! installments with their balances, or moves them with their unlock times.
//! Time is the sealing block's `epoch_end`, so the producer and every
//! follower derive the same installments from the sealed blocks alone.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Bound::{Excluded, Unbounded},
};

use anyhow::{anyhow, bail, Result};
use serde::Serialize;

use crate::{
    activation::{
        self, is_session_eligible, MIN_SESSIONS_FOR_ANET, VESTING_CLIFF_MS, VESTING_MONTH_MS,
        VESTING_TRANCHE_BPS, VESTING_TRANCHE_MS,
    },
    block::Block,
    burn,
    events::ChainEvent,
    fee, htlc,
    state::{AccountState, SYSTEM_FEE_RESERVE_ADDRESS},
    transaction::Transaction,
};

/// Locked ANTS by unlock time (milliseconds since the Unix epoch).
type Installments = BTreeMap<i64, u64>;

/// Sealed when a legacy wallet migrates to its secp wallet (`legacy`,
/// `secp`): its installments move with its balance.
pub const WALLET_MIGRATION_EVENT: &str = "WalletMigration";

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const TRANCHES: u64 = 10_000 / VESTING_TRANCHE_BPS;
/// How far ahead of a node's clock a block governed by AIP-2 may be dated
/// (Bitcoin's two hours): vesting time is the block's `epoch_end`.
const MAX_FUTURE_BLOCK_MS: i64 = 2 * 60 * 60 * 1000;

struct Activation {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change.
/// Mainnet: 48,000, published in release 0.7.1 with the owner's approval
/// (10 December 2026); see `docs/aips/aip-2-activation.md`.
const ACTIVATIONS: &[Activation] = &[Activation {
    chain_id: activation::CHAIN_ID,
    height: 48_000,
}];

#[cfg(test)]
pub const TEST_CHAIN: &str = "anet-aip2-test";
#[cfg(test)]
pub const TEST_HEIGHT: u64 = 10;

/// Mainnet and every chain with a published AIP-2 or amendment height:
/// devnet settings never apply to them.
fn published(chain_id: &str) -> bool {
    chain_id == activation::CHAIN_ID
        || fee::is_published(chain_id)
        || ACTIVATIONS.iter().any(|entry| entry.chain_id == chain_id)
}

fn devnet_setting<T: std::str::FromStr>(chain_id: &str, name: &str) -> Option<T> {
    if published(chain_id) {
        return None;
    }
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
}

/// First block height governed by AIP-2. Chains without a published entry
/// (devnets) may set `ANET_TEST_AIP2_HEIGHT`.
fn activation_height(chain_id: &str) -> Option<u64> {
    #[cfg(test)]
    if chain_id == TEST_CHAIN || chain_id == crate::burn::TEST_CHAIN {
        return Some(TEST_HEIGHT);
    }
    match ACTIVATIONS.iter().find(|entry| entry.chain_id == chain_id) {
        Some(entry) => Some(entry.height),
        None => devnet_setting(chain_id, "ANET_TEST_AIP2_HEIGHT"),
    }
}

/// When the installments of a credit unlock: the cliff, then one tranche
/// period apart, each rounded up to the next UTC day. Devnets may shorten the
/// month with `ANET_TEST_VESTING_MONTH_MS`; the day then shrinks with it (a
/// thirtieth of the month), so the rounding still applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Schedule {
    month_ms: i64,
    day_ms: i64,
}

impl Schedule {
    fn for_chain(chain_id: &str) -> Self {
        #[cfg(test)]
        if chain_id == TEST_CHAIN {
            return Self::scaled(VESTING_MONTH_MS);
        }
        Self::scaled(
            devnet_setting(chain_id, "ANET_TEST_VESTING_MONTH_MS")
                .filter(|month_ms: &i64| *month_ms > 0)
                .unwrap_or(VESTING_MONTH_MS),
        )
    }

    fn scaled(month_ms: i64) -> Self {
        Self {
            month_ms,
            day_ms: (month_ms / (VESTING_MONTH_MS / DAY_MS)).max(1),
        }
    }

    fn unlock_times(self, anchor_ms: i64) -> impl Iterator<Item = i64> {
        let cliff = self
            .month_ms
            .saturating_mul(VESTING_CLIFF_MS / VESTING_MONTH_MS);
        let tranche = self
            .month_ms
            .saturating_mul(VESTING_TRANCHE_MS / VESTING_MONTH_MS);
        (0..TRANCHES as i64).map(move |index| {
            let due = anchor_ms
                .saturating_add(cliff)
                .saturating_add(tranche.saturating_mul(index));
            match due.rem_euclid(self.day_ms) {
                0 => due,
                rest => due.saturating_add(self.day_ms - rest),
            }
        })
    }
}

/// Adds an activation credit as one installment per tranche: ⌊credit/4⌋
/// each, the last with the remainder.
fn add_credit(installments: &mut Installments, schedule: Schedule, anchor_ms: i64, credit: u64) {
    let part = credit / TRANCHES;
    let mut left = credit;
    for (index, unlock) in schedule.unlock_times(anchor_ms).enumerate() {
        let amount = if index as u64 + 1 == TRANCHES {
            left
        } else {
            part
        };
        left -= amount;
        if amount > 0 {
            let slot = installments.entry(unlock).or_insert(0);
            *slot = slot.saturating_add(amount);
        }
    }
}

/// ANTS still locked at `now_ms`: the installments that unlock later.
fn locked(installments: &Installments, now_ms: i64) -> u64 {
    installments
        .range((Excluded(now_ms), Unbounded))
        .fold(0, |sum, (_, amount)| sum.saturating_add(*amount))
}

/// Removes up to `amount` ANTS still locked at `now_ms`, earliest unlock
/// first (splitting the last installment), and returns them.
fn take(installments: &mut Installments, now_ms: i64, amount: u64) -> Installments {
    let mut taken = Installments::new();
    let mut left = amount;
    while left > 0 {
        let Some((&unlock, &held)) = installments.range((Excluded(now_ms), Unbounded)).next()
        else {
            break;
        };
        let part = held.min(left);
        if part == held {
            installments.remove(&unlock);
        } else {
            installments.insert(unlock, held - part);
        }
        taken.insert(unlock, part);
        left -= part;
    }
    taken
}

/// Adds `from` to `into`, keeping every unlock time.
fn merge(into: &mut Installments, from: Installments) {
    for (unlock, amount) in from {
        let slot = into.entry(unlock).or_insert(0);
        *slot = slot.saturating_add(amount);
    }
}

/// The wallet (upper case) and vesting anchor of a sealed `SessionActivation`
/// that credits ANTS: its `vesting_anchor_ms`, or the event time for older events.
fn credit_anchor(event: &ChainEvent) -> Option<(String, i64)> {
    if event.event_type != "SessionActivation" {
        return None;
    }
    let credited = event
        .attributes
        .get("credited_ants")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    if credited == 0 {
        return None;
    }
    let address = event.attributes.get("address")?.trim().to_uppercase();
    let anchor = event
        .attributes
        .get("vesting_anchor_ms")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or_else(|| event.timestamp.timestamp_millis());
    Some((address, anchor))
}

/// How long before its block a first credit may be anchored: the producer
/// anchors it when it reads the backend, then seals it in its next block.
const MAX_ANCHOR_LEAD_MS: i64 = 60 * 60 * 1000;

/// Records the anchor of a sealed `SessionActivation` credit: the wallet's
/// earliest `vesting_anchor_ms` (or event time, for older events). Returns
/// the wallet, its anchor and the credited ANTS.
pub fn record_anchor<'a>(
    anchors: &mut HashMap<String, i64>,
    event: &'a ChainEvent,
) -> Option<(&'a str, i64, u64)> {
    if event.event_type != "SessionActivation" {
        return None;
    }
    let credited = event
        .attributes
        .get("credited_ants")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    if credited == 0 {
        return None;
    }
    let address = event.attributes.get("address")?;
    let (key, anchor) = credit_anchor(event)?;
    let anchor = *anchors
        .entry(key)
        .and_modify(|existing| *existing = (*existing).min(anchor))
        .or_insert(anchor);
    Some((address, anchor, credited))
}

/// Why a payment other than a transfer or the network fee was refused.
pub fn only_unlocked(needed_ants: u64, unlocked_ants: u64) -> anyhow::Error {
    anyhow!(
        "only unlocked ANET can pay for this (AIP-2): it needs {needed_ants} ANTS and {unlocked_ants} ANTS are unlocked beyond your queued transfers; coins still vesting move only by transfer to a wallet with at least {MIN_SESSIONS_FOR_ANET} sessions"
    )
}

/// An installment still locked, as the RPC reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Unlock {
    pub unlock_ms: i64,
    pub ants: u64,
}

/// ANTS that `unlocks` hold.
pub fn sum(unlocks: &[Unlock]) -> u64 {
    unlocks
        .iter()
        .fold(0, |total, unlock| total.saturating_add(unlock.ants))
}

/// Installments, anchors and session eligibility, derived from sealed blocks.
#[derive(Debug, Clone)]
pub struct Ledger {
    height: Option<u64>,
    schedule: Schedule,
    /// Set once the activation height is reached: installments are tracked.
    active: bool,
    /// First-activation anchors, the rule of `state::collect_activation_anchors`.
    anchors: HashMap<String, i64>,
    /// Wallets whose last sealed session count reaches `MIN_SESSIONS_FOR_ANET`.
    eligible: HashSet<String>,
    installments: HashMap<String, Installments>,
    /// AIP-5: the locked installments each open HTLC lock holds, by lock id.
    escrowed: HashMap<String, Installments>,
    /// `epoch_end` of the last finished block.
    last_time: Option<i64>,
    /// AIP-8: who receives each fee share (R1).
    fees: burn::Rule,
}

impl Ledger {
    pub fn new(chain_id: &str) -> Self {
        Self {
            height: activation_height(chain_id),
            schedule: Schedule::for_chain(chain_id),
            active: false,
            anchors: HashMap::new(),
            eligible: HashSet::new(),
            installments: HashMap::new(),
            escrowed: HashMap::new(),
            last_time: None,
            fees: burn::Rule::new(chain_id),
        }
    }

    pub fn activation_height(&self) -> Option<u64> {
        self.height
    }

    /// Whether the block being built or verified is governed by AIP-2.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether the wallet held `MIN_SESSIONS_FOR_ANET` sessions at the end of
    /// the last sealed block.
    pub fn is_eligible(&self, address: &str) -> bool {
        self.eligible.contains(address)
    }

    pub fn locked(&self, address: &str, now_ms: i64) -> u64 {
        self.installments
            .get(address)
            .map_or(0, |installments| locked(installments, now_ms))
    }

    /// Every ANTS still locked at the end of the last finished block, in
    /// wallets and in HTLC escrow.
    pub fn total_locked(&self) -> u64 {
        let now = self.last_time.unwrap_or(i64::MIN);
        self.installments
            .values()
            .chain(self.escrowed.values())
            .fold(0, |sum, installments| {
                sum.saturating_add(locked(installments, now))
            })
    }

    /// The installments of `address` still locked at `now_ms`, earliest
    /// first, holding at most `balance` ANTS: a network fee already debited
    /// from locked coins takes the earliest ones when its block is sealed.
    pub fn unlocks(&self, address: &str, now_ms: i64, balance: u64) -> Vec<Unlock> {
        let Some(installments) = self.installments.get(address) else {
            return Vec::new();
        };
        let mut left = installments.clone();
        take(
            &mut left,
            now_ms,
            locked(installments, now_ms).saturating_sub(balance),
        );
        left.range((Excluded(now_ms), Unbounded))
            .map(|(&unlock_ms, &ants)| Unlock { unlock_ms, ants })
            .collect()
    }

    /// AIP-5: the installments the HTLC lock `id` holds still locked at
    /// `now_ms`, earliest first.
    pub fn escrow_unlocks(&self, id: &str, now_ms: i64) -> Vec<Unlock> {
        self.escrowed.get(id).map_or_else(Vec::new, |installments| {
            installments
                .range((Excluded(now_ms), Unbounded))
                .map(|(&unlock_ms, &ants)| Unlock { unlock_ms, ants })
                .collect()
        })
    }

    /// Call before the block at `height` changes `accounts`. At the activation
    /// height every wallet's installments are built from its mined total and
    /// sealed anchor; coins already spent keep today's treatment, so the lock
    /// covers at most the balance (the latest installments are kept). Mined
    /// coins without a sealed anchor (a legacy wallet migrated before the
    /// activation height) vest from the last block before it, never earlier
    /// than from their real anchor.
    pub fn prepare(&mut self, height: u64, accounts: &HashMap<String, AccountState>) {
        if self.active || self.height.is_none_or(|start| height < start) {
            return;
        }
        self.active = true;
        for (address, account) in accounts {
            let Some(anchor) = self
                .anchors
                .get(&address.trim().to_uppercase())
                .copied()
                .or(self.last_time)
            else {
                continue;
            };
            let mut own = Installments::new();
            add_credit(
                &mut own,
                self.schedule,
                anchor,
                account.total_activated_ants,
            );
            let excess = locked(&own, i64::MIN).saturating_sub(account.ants_balance);
            take(&mut own, i64::MIN, excess);
            if !own.is_empty() {
                self.installments.insert(address.clone(), own);
            }
        }
    }

    /// Applies a sealed event, or on the producer a pending one, at `now_ms`.
    /// Anchors are always recorded; credits, clawbacks, wallet migrations and
    /// HTLC claims and refunds change installments once active.
    pub fn apply_event(&mut self, event: &ChainEvent, now_ms: i64) {
        if let Some((address, anchor, credited)) = record_anchor(&mut self.anchors, event) {
            if self.active {
                let installments = self.installments.entry(address.to_owned()).or_default();
                add_credit(installments, self.schedule, anchor, credited);
            }
            return;
        }
        if !self.active {
            return;
        }
        let attr = |key: &str| event.attributes.get(key).map(String::as_str).unwrap_or("");
        match event.event_type.as_str() {
            // The clawed-back ANTS leave the wallet's locked installments,
            // earliest unlock first; the rest stay locked. Every debit lowers
            // the activated balance a clawback removes, so a wallet that spent
            // received coins keeps mined coins, and they keep their lock.
            "SessionActivationClawback" => {
                let removed = attr("removed_ants").parse().unwrap_or(0);
                if let Some(installments) = self.installments.get_mut(attr("address")) {
                    take(installments, now_ms, removed);
                }
            }
            WALLET_MIGRATION_EVENT => {
                if let Some(moved) = self.installments.remove(attr("legacy")) {
                    merge(
                        self.installments
                            .entry(attr("secp").to_owned())
                            .or_default(),
                        moved,
                    );
                }
            }
            // AIP-8: a retired seat's installments leave with its balance:
            // burned with it, or moved with it keeping their unlock times.
            // A move carries what the record lists: the installments still
            // locked, at most the ANTS moved (`Ledger::unlocks`).
            burn::SEAT_RETIRED_EVENT => {
                let Some(mut held) = self.installments.remove(attr("address")) else {
                    return;
                };
                if attr("disposition") == "move" {
                    let moved = attr("amount_ants").parse().unwrap_or(0);
                    let over = locked(&held, now_ms).saturating_sub(moved);
                    take(&mut held, now_ms, over);
                    held.retain(|unlock, _| *unlock > now_ms);
                    if !held.is_empty() {
                        merge(
                            self.installments.entry(attr("to").to_owned()).or_default(),
                            held,
                        );
                    }
                }
            }
            // AIP-5: a settled lock's locked coins go to the wallet it pays,
            // with their unlock times.
            htlc::CLAIM_EVENT | htlc::REFUND_EVENT => {
                let to = match event.event_type.as_str() {
                    htlc::CLAIM_EVENT => attr("recipient"),
                    _ => attr("sender"),
                };
                if let Some(held) = self.escrowed.remove(attr("id")) {
                    merge(self.installments.entry(to.to_owned()).or_default(), held);
                }
            }
            _ => {}
        }
    }

    /// Checks and applies a sealed block once `prepare` has run for it;
    /// `accounts` hold the state after the block. Below the activation height
    /// only anchors and session counts are recorded.
    pub fn finish_block(
        &mut self,
        block: &Block,
        accounts: &HashMap<String, AccountState>,
    ) -> Result<()> {
        let now = block.epoch_end.timestamp_millis();
        if self.active {
            self.check_block(block, accounts)
                .map_err(|error| anyhow!("block {}: {error}", block.block_height))?;
        } else {
            for event in &block.events {
                self.apply_event(event, now);
            }
        }
        for (address, account) in &block.account_state_changes {
            if is_session_eligible(account.sessions) {
                self.eligible.insert(address.clone());
            } else {
                self.eligible.remove(address);
            }
        }
        self.last_time = Some(now);
        Ok(())
    }

    /// A node accepting a block from a peer, not re-verifying its own store:
    /// from the activation height a block may be dated at most two hours
    /// ahead of `clock_ms`, so a producer cannot unlock coins early by dating
    /// blocks in the future. The block is accepted once the clock catches up.
    pub fn check_block_time(&self, block: &Block, clock_ms: i64) -> Result<()> {
        if self.height.is_some_and(|start| block.block_height >= start)
            && block.epoch_end.timestamp_millis() > clock_ms.saturating_add(MAX_FUTURE_BLOCK_MS)
        {
            bail!(
                "block {} is dated {}, more than 2 hours ahead of this node's clock (AIP-2)",
                block.block_height,
                block.epoch_end.to_rfc3339()
            );
        }
        Ok(())
    }

    /// Anchors each first credit in `events` that is more than an hour older
    /// than the block (`MAX_ANCHOR_LEAD_MS`) to the block's start instead. The
    /// producer anchors a first credit when it reads the backend; if no block
    /// could seal it within the hour, `check_anchor` would refuse every block
    /// until a restart. The anchor only moves later, so nothing unlocks
    /// earlier. Returns each wallet and its new anchor.
    pub fn reanchor_stale_first_credits(
        &self,
        events: &mut [ChainEvent],
        block_start_ms: i64,
    ) -> Vec<(String, i64)> {
        let earliest = block_start_ms.saturating_sub(MAX_ANCHOR_LEAD_MS);
        let mut moved = Vec::new();
        for event in events {
            let Some((address, anchor)) = credit_anchor(event) else {
                continue;
            };
            if anchor >= earliest || self.anchors.contains_key(&address) {
                continue;
            }
            event
                .attributes
                .insert("vesting_anchor_ms".to_owned(), block_start_ms.to_string());
            moved.push((address, block_start_ms));
        }
        moved
    }

    /// A credit's vesting anchor is the time of the wallet's first credit:
    /// sealed with that block, at most an hour before its window, and never
    /// moved later. Otherwise a producer could start the unlock clock in the
    /// past and unlock mined coins early.
    fn check_anchor(&self, event: &ChainEvent, block: &Block) -> Result<()> {
        let Some((address, anchor)) = credit_anchor(event) else {
            return Ok(());
        };
        match self.anchors.get(&address) {
            Some(&existing) if existing != anchor => {
                bail!("an activation of {address} moves its vesting anchor")
            }
            Some(_) => Ok(()),
            None => {
                let end = block.epoch_end.timestamp_millis();
                let earliest = block
                    .epoch_start
                    .timestamp_millis()
                    .saturating_sub(MAX_ANCHOR_LEAD_MS);
                if anchor > end || anchor < earliest {
                    bail!("the first activation of {address} is anchored outside its block's time");
                }
                Ok(())
            }
        }
    }

    fn check_block(
        &mut self,
        block: &Block,
        accounts: &HashMap<String, AccountState>,
    ) -> Result<()> {
        let now = block.epoch_end.timestamp_millis();
        let mut touched: HashSet<&str> = block
            .account_state_changes
            .keys()
            .map(String::as_str)
            .collect();
        for event in &block.events {
            let attr = |key: &str| event.attributes.get(key).map(String::as_str).unwrap_or("");
            if event.event_type == WALLET_MIGRATION_EVENT
                && self.locked(attr("legacy"), now) > 0
                && !accounts
                    .get(attr("secp"))
                    .is_some_and(|account| is_session_eligible(account.sessions))
            {
                bail!(
                    "a wallet migration moves locked ANTS to {}, which has fewer than {MIN_SESSIONS_FOR_ANET} sessions",
                    attr("secp")
                );
            }
            for key in ["address", "legacy", "secp", "sender", "recipient"] {
                touched.extend(event.attributes.get(key).map(String::as_str));
            }
            self.check_anchor(event, block)?;
            self.apply_event(event, now);
        }
        let locks: Vec<&ChainEvent> = block
            .events
            .iter()
            .filter(|event| event.event_type == htlc::LOCK_EVENT)
            .collect();

        // Balances before the transfers: the block's other operations come
        // first, and the transfers and fee shares are applied last.
        let mut balances = HashMap::new();
        let after = |address: &str| {
            accounts
                .get(address)
                .map_or(0, |account| i128::from(account.ants_balance))
        };
        let mut add = |address: &str, ants: i128| {
            *balances
                .entry(address.to_owned())
                .or_insert_with(|| after(address)) += ants;
        };
        for address in touched {
            add(address, 0);
        }
        for transaction in &block.transactions {
            add(&transaction.from, i128::from(transaction.total_debit()?));
            add(&transaction.to, -i128::from(transaction.amount_ants));
        }
        if block.total_fees_ants > 0 {
            let total = i128::from(block.total_fees_ants);
            let paid = i128::from(block.fee_per_miner) * block.miners.len() as i128;
            for recipient in self.fees.fee_recipients(block) {
                add(recipient, -i128::from(block.fee_per_miner));
            }
            add(SYSTEM_FEE_RESERVE_ADDRESS, paid - total);
        }

        // Every other debit may spend only unlocked coins; the network fee
        // may also spend locked ones, which keep their unlock times in the
        // block's fee recipients (`share_locked_fees`), and so may an HTLC
        // lock to a wallet with 1,000 sessions, after the unlocked ones: they
        // wait in escrow with their unlock times until it settles (AIP-5).
        let mut fees: HashMap<&str, i128> = HashMap::new();
        for event in block
            .events
            .iter()
            .filter(|event| event.event_type == fee::EVENT_TYPE)
        {
            let payer = event
                .attributes
                .get("payer")
                .map(String::as_str)
                .unwrap_or("");
            let ants = event
                .attributes
                .get("fee_ants")
                .and_then(|value| value.parse::<u64>().ok());
            *fees.entry(payer).or_default() += i128::from(ants.unwrap_or(0));
        }
        let mut locked_fees = Installments::new();
        for (address, balance) in &balances {
            let mut over = i128::from(self.locked(address, now)) - balance;
            for lock in &locks {
                let attr = |key: &str| lock.attributes.get(key).map_or("", String::as_str);
                if over <= 0 || attr("sender") != address || !self.is_eligible(attr("recipient")) {
                    continue;
                }
                let amount = attr("amount_ants").parse::<u64>().unwrap_or(0);
                let part = over.min(i128::from(amount)) as u64;
                if let Some(installments) = self.installments.get_mut(address) {
                    let held = take(installments, now, part);
                    self.escrowed.insert(attr("id").to_owned(), held);
                }
                over -= i128::from(part);
            }
            if over <= 0 {
                continue;
            }
            let fee = fees.get(address.as_str()).copied().unwrap_or(0);
            if over > fee {
                bail!(
                    "{address} spends {} locked ANTS outside a transfer; only unlocked ANET may pay for it",
                    over - fee
                );
            }
            if let Some(installments) = self.installments.get_mut(address) {
                merge(&mut locked_fees, take(installments, now, over as u64));
            }
        }

        for transaction in &block.transactions {
            self.transfer(transaction, now, &mut balances, &mut locked_fees)?;
        }
        self.share_locked_fees(block, now, locked_fees);
        for address in balances.keys() {
            if let Some(installments) = self.installments.get_mut(address) {
                installments.retain(|unlock, _| *unlock > now);
                if installments.is_empty() {
                    self.installments.remove(address);
                }
            }
        }
        Ok(())
    }

    /// One transfer at `now`: its fee, then its amount, come from unlocked
    /// coins first. The locked part of the amount keeps its unlock times and
    /// may go only to an eligible wallet; a locked part of the fee joins
    /// `locked_fees`, for the block's fee recipients.
    fn transfer(
        &mut self,
        transaction: &Transaction,
        now: i64,
        balances: &mut HashMap<String, i128>,
        locked_fees: &mut Installments,
    ) -> Result<()> {
        let debit = transaction.total_debit()?;
        let (from, to) = (&transaction.from, &transaction.to);
        let balance = balances.get(from).copied().unwrap_or(0);
        if balance < i128::from(debit) {
            bail!(
                "{from} cannot fund a transfer of {} ANTS",
                transaction.amount_ants
            );
        }
        let unlocked = u64::try_from(balance - i128::from(self.locked(from, now))).unwrap_or(0);
        let fee_locked = transaction.fee_ants.saturating_sub(unlocked);
        let moved = debit.saturating_sub(unlocked) - fee_locked;
        if moved > 0 && !self.is_eligible(to) {
            bail!(
                "a transfer from {from} moves {moved} locked ANTS to {to}, which has fewer than {MIN_SESSIONS_FOR_ANET} sessions"
            );
        }
        if let Some(source) = self.installments.get_mut(from) {
            merge(locked_fees, take(source, now, fee_locked));
            let carried = take(source, now, moved);
            if !carried.is_empty() {
                merge(self.installments.entry(to.clone()).or_default(), carried);
            }
        }
        *balances.entry(from.clone()).or_default() -= i128::from(debit);
        *balances.entry(to.clone()).or_default() += i128::from(transaction.amount_ants);
        Ok(())
    }

    /// The locked coins that paid the block's fees keep their unlock times.
    /// Every miner's fee share holds the same part of them as the block's
    /// fees (rounded down; the few ANTS of rounding go to the miners in block
    /// order, up to `fee_per_miner` each), and the fee reserve takes what the
    /// miners' shares cannot hold, at most its own share. So no recipient is
    /// credited more locked ANTS than ANTS, and none are unlocked early. From
    /// AIP-8's height a seat's share goes to the payout wallet (R1).
    fn share_locked_fees(&mut self, block: &Block, now: i64, mut locked_fees: Installments) {
        let total = locked(&locked_fees, now);
        if total == 0 {
            return;
        }
        let share = block.fee_per_miner;
        let even = u128::from(total) * u128::from(share) / u128::from(block.total_fees_ants.max(1));
        let even = u64::try_from(even).unwrap_or(share).min(share);
        let recipients: Vec<String> = self.fees.fee_recipients(block).map(str::to_owned).collect();
        for (recipient, ants) in recipients
            .iter()
            .map(|recipient| (recipient, even))
            .chain(recipients.iter().map(|recipient| (recipient, share - even)))
        {
            let part = take(&mut locked_fees, now, ants);
            if !part.is_empty() {
                merge(
                    self.installments.entry(recipient.clone()).or_default(),
                    part,
                );
            }
        }
        if !locked_fees.is_empty() {
            merge(
                self.installments
                    .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
                    .or_default(),
                locked_fees,
            );
        }
    }

    /// Producer: keeps the queued transfers (in block order) that the next
    /// block can seal at `now_ms`, where `accounts` hold the balances after
    /// every other pending operation. A sender's later transfers go with a
    /// dropped one, so its nonces stay contiguous. Returns how many it dropped.
    pub fn retain_transfers(
        &self,
        now_ms: i64,
        accounts: &HashMap<String, AccountState>,
        transactions: &mut Vec<Transaction>,
    ) -> usize {
        let balance = |address: &str| {
            accounts
                .get(address)
                .map_or(0, |account| account.ants_balance)
        };
        let mut ledger = self.clone();
        for (address, installments) in &mut ledger.installments {
            let over = locked(installments, now_ms).saturating_sub(balance(address));
            take(installments, now_ms, over);
        }
        let mut balances = HashMap::new();
        let mut dropped = HashSet::new();
        // Fee shares are paid after every transfer, so they decide nothing here.
        let mut locked_fees = Installments::new();
        let before = transactions.len();
        transactions.retain(|transaction| {
            for address in [&transaction.from, &transaction.to] {
                balances
                    .entry(address.clone())
                    .or_insert_with(|| i128::from(balance(address)));
            }
            let keep = !dropped.contains(&transaction.from)
                && ledger
                    .transfer(transaction, now_ms, &mut balances, &mut locked_fees)
                    .is_ok();
            if !keep {
                dropped.insert(transaction.from.clone());
            }
            keep
        });
        before - transactions.len()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone, Utc};

    use super::*;
    use crate::{activation::unvested_activated_ants, state, transaction::sign_transfer_for_test};

    const MONTH: i64 = VESTING_MONTH_MS;
    /// 2026-12-19T15:03:07.250Z: its tranches unlock at 00:00 UTC on
    /// 2027-06-18, 2027-09-16, 2027-12-15 and 2028-03-14.
    const ANCHOR: i64 = 1_797_692_587_250;
    const UNLOCKS: [i64; 4] = [
        1_813_276_800_000,
        1_821_052_800_000,
        1_828_828_800_000,
        1_836_604_800_000,
    ];
    const MINED: u64 = 1_000_003;
    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_F: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    /// Miner with 1,000 sessions whose coins are all mined.
    const A: &str = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";
    /// Eligible wallet (1,000 sessions) without coins of its own.
    const E: &str = "ANETE000E000E000E000E000E000E000E000E000";
    /// Fresh wallets: no sessions.
    const F: &str = "ANET55F4D76633104076B891E2DD56F391EC84BF";
    const G: &str = "ANETF00DF00DF00DF00DF00DF00DF00DF00DF00D";

    fn standard() -> Schedule {
        Schedule::scaled(MONTH)
    }

    #[test]
    fn unlocks_round_up_to_the_next_utc_day() {
        assert_eq!(standard().unlock_times(ANCHOR).collect::<Vec<_>>(), UNLOCKS);
        let midnight = ANCHOR - ANCHOR.rem_euclid(DAY_MS);
        let exact = [6, 9, 12, 15].map(|months| midnight + months * MONTH);
        assert_eq!(standard().unlock_times(midnight).collect::<Vec<_>>(), exact);
        // Devnet scale: a 30-second month has 1-second days.
        let devnet = Schedule::scaled(30_000);
        assert_eq!(
            devnet.unlock_times(1_500).collect::<Vec<_>>(),
            [182_000, 272_000, 362_000, 452_000]
        );
    }

    #[test]
    fn coins_that_never_move_unlock_in_quarters_never_before_todays_schedule() {
        let mut own = Installments::new();
        add_credit(&mut own, standard(), ANCHOR, MINED);
        assert_eq!(
            own.values().copied().collect::<Vec<_>>(),
            [250_000, 250_000, 250_000, 250_003]
        );
        let mut tiny = Installments::new();
        add_credit(&mut tiny, standard(), ANCHOR, 3);
        assert_eq!(tiny, Installments::from([(UNLOCKS[3], 3)]));

        // At most a day later, and at most 3 ANTS of rounding more locked.
        for now in (ANCHOR - DAY_MS..UNLOCKS[3] + DAY_MS).step_by(DAY_MS as usize / 4) {
            let held = locked(&own, now);
            assert!(
                held >= unvested_activated_ants(MINED, Some(ANCHOR), now),
                "unlocked early at {now}"
            );
            assert!(
                held <= unvested_activated_ants(MINED, Some(ANCHOR), now - DAY_MS) + 3,
                "late at {now}"
            );
        }
        assert_eq!(locked(&own, UNLOCKS[0] - 1), MINED);
        assert_eq!(locked(&own, UNLOCKS[0]), 750_003);
        assert_eq!(locked(&own, UNLOCKS[3]), 0);
    }

    #[test]
    fn locked_coins_move_earliest_first_and_keep_their_unlock_times() {
        let mut own = Installments::new();
        add_credit(&mut own, standard(), ANCHOR, 400);
        let moved = take(&mut own, UNLOCKS[0], 150);
        assert_eq!(
            moved,
            Installments::from([(UNLOCKS[1], 100), (UNLOCKS[2], 50)])
        );
        assert_eq!(locked(&own, UNLOCKS[0]), 150);
        let mut other = Installments::from([(UNLOCKS[2], 7)]);
        merge(&mut other, moved);
        assert_eq!(
            other,
            Installments::from([(UNLOCKS[1], 100), (UNLOCKS[2], 57)])
        );
    }

    fn account(address: &str, ants: u64, sessions: u64) -> AccountState {
        AccountState {
            address: address.to_owned(),
            ants_balance: ants,
            activated_ants: ants,
            total_activated_ants: if address == A { MINED } else { 0 },
            sessions,
            asset_balances: HashMap::new(),
        }
    }

    fn credit(address: &str, ants: u64) -> ChainEvent {
        credit_at(address, ants, ANCHOR)
    }

    fn credit_at(address: &str, ants: u64, anchor_ms: i64) -> ChainEvent {
        ChainEvent::new("SessionActivation")
            .attr("address", address)
            .attr("sessions", 1_000)
            .attr("credited_ants", ants)
            .attr("vesting_anchor_ms", anchor_ms)
    }

    fn block(
        height: u64,
        at_ms: i64,
        transactions: Vec<Transaction>,
        events: Vec<ChainEvent>,
        changes: Vec<AccountState>,
        miners: &[String],
    ) -> Result<Block> {
        let end = Utc.timestamp_millis_opt(at_ms).unwrap();
        let changes = changes
            .into_iter()
            .map(|a| (a.address.clone(), a))
            .collect();
        Block::new(
            height,
            end - Duration::seconds(1),
            end,
            "linked-by-caller".to_owned(),
            transactions,
            0,
            miners.to_vec(),
            None,
            events,
            changes,
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
    }

    /// Blocks replayed as a follower does: `prepare`, the ledger replay, then
    /// `finish_block`. Fees go to `miners` (none by default: to the reserve).
    #[derive(Clone)]
    struct Chain {
        ledger: Ledger,
        accounts: HashMap<String, AccountState>,
        height: u64,
        miners: Vec<String>,
        blocks: Vec<Block>,
    }

    impl Chain {
        /// A is credited `MINED` at `ANCHOR`; E reaches 1,000 sessions.
        fn new() -> Self {
            let mut chain = Self {
                ledger: Ledger::new(TEST_CHAIN),
                accounts: HashMap::new(),
                height: 0,
                miners: Vec::new(),
                blocks: Vec::new(),
            };
            let changes = vec![account(A, MINED, 1_000), account(E, 0, 1_000)];
            chain
                .seal(ANCHOR, vec![], vec![credit(A, MINED)], changes)
                .unwrap();
            chain
        }

        fn seal(
            &mut self,
            at_ms: i64,
            transactions: Vec<Transaction>,
            events: Vec<ChainEvent>,
            changes: Vec<AccountState>,
        ) -> Result<()> {
            let block = block(
                self.height,
                at_ms,
                transactions,
                events,
                changes,
                &self.miners,
            )?;
            self.height += 1;
            self.ledger.prepare(block.block_height, &self.accounts);
            state::replay_block_incremental(
                &mut self.accounts,
                &block,
                &burn::Rule::new(TEST_CHAIN),
            )?;
            self.ledger.finish_block(&block, &self.accounts)?;
            self.blocks.push(block);
            Ok(())
        }

        /// A new follower's ledger: every sealed block replayed from scratch.
        fn replayed(&self) -> Ledger {
            let mut ledger = Ledger::new(TEST_CHAIN);
            let mut accounts = HashMap::new();
            for block in &self.blocks {
                ledger.prepare(block.block_height, &accounts);
                state::replay_block_incremental(&mut accounts, block, &burn::Rule::new(TEST_CHAIN))
                    .unwrap();
                ledger.finish_block(block, &accounts).unwrap();
            }
            ledger
        }

        /// Seals `transactions` and network fees paid for signed actions
        /// (payer, ANTS), debited as the producer debits them.
        fn seal_paid(
            &mut self,
            at_ms: i64,
            transactions: Vec<Transaction>,
            fees: &[(&str, u64)],
        ) -> Result<()> {
            let events: Vec<ChainEvent> = fees
                .iter()
                .map(|(payer, ants)| network_fee(payer, *ants))
                .collect();
            let draft = block(
                self.height,
                at_ms,
                transactions.clone(),
                events.clone(),
                vec![],
                &self.miners,
            )?;
            let mut after = self.accounts.clone();
            state::replay_block_incremental(&mut after, &draft, &burn::Rule::new(TEST_CHAIN))?;
            let mut payers: Vec<&str> = fees.iter().map(|(payer, _)| *payer).collect();
            payers.dedup();
            let mut changes = Vec::new();
            for payer in payers {
                let paid: u64 = fees
                    .iter()
                    .filter(|(p, _)| *p == payer)
                    .map(|(_, ants)| ants)
                    .sum();
                let mut account = after[payer].clone();
                account.ants_balance = account
                    .ants_balance
                    .checked_sub(paid)
                    .ok_or_else(|| anyhow!("{payer} cannot pay {paid} ANTS of fees"))?;
                changes.push(account);
            }
            self.seal(at_ms, transactions, events, changes)
        }

        fn activate(&mut self, at_ms: i64) {
            self.height = TEST_HEIGHT;
            self.seal(at_ms, vec![], vec![], vec![]).unwrap();
            assert!(self.ledger.is_active());
        }

        fn total_locked(&self, now: i64) -> u64 {
            self.ledger
                .installments
                .values()
                .map(|i| locked(i, now))
                .sum()
        }

        /// Every account holds at least its locked ANTS.
        fn assert_covered(&self, now: i64) {
            for (address, installments) in &self.ledger.installments {
                let balance = self.accounts.get(address).map_or(0, |a| a.ants_balance);
                assert!(
                    locked(installments, now) <= balance,
                    "{address} holds {balance} ANTS but {} locked",
                    locked(installments, now)
                );
            }
        }
    }

    fn network_fee(payer: &str, ants: u64) -> ChainEvent {
        ChainEvent::new(fee::EVENT_TYPE)
            .attr("payer", payer)
            .attr("route", "anrc20_transfer")
            .attr("fee_ants", ants)
    }

    fn pay(key: &str, to: &str, ants: u64, nonce: u64) -> Transaction {
        sign_transfer_for_test(key, to, ants, 1_000, nonce, TEST_CHAIN)
    }

    #[test]
    fn locked_coins_move_only_to_eligible_wallets_and_unlocked_coins_go_anywhere() {
        let mut chain = Chain::new();
        let before = ANCHOR + MONTH;
        chain.activate(before);
        assert_eq!(chain.ledger.locked(A, before), MINED);

        let error = chain
            .clone()
            .seal(before + 1, vec![pay(KEY_A, F, 100_000, 1)], vec![], vec![])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("moves 100000 locked ANTS to {F}")),
            "{error}"
        );
        chain
            .seal(before + 1, vec![pay(KEY_A, E, 100_000, 1)], vec![], vec![])
            .unwrap();
        // E's coins keep A's earliest unlock time; the 1,000 ANTS fee came
        // from locked coins and keeps it in the fee reserve (no miners here).
        assert_eq!(
            chain.ledger.installments[E],
            Installments::from([(UNLOCKS[0], 100_000)])
        );
        assert_eq!(
            chain.ledger.installments[SYSTEM_FEE_RESERVE_ADDRESS],
            Installments::from([(UNLOCKS[0], 1_000)])
        );
        assert_eq!(chain.total_locked(before + 1), MINED);

        // After the first tranche A holds 149,000 unlocked ANTS, which go to
        // a wallet without sessions, and on from there.
        let after = UNLOCKS[0];
        assert_eq!(chain.ledger.locked(A, after), 750_003);
        chain
            .seal(after, vec![pay(KEY_A, F, 100_000, 2)], vec![], vec![])
            .unwrap();
        chain
            .seal(after + 1, vec![pay(KEY_F, G, 50_000, 1)], vec![], vec![])
            .unwrap();
        assert_eq!(chain.accounts[G].ants_balance, 50_000);
        assert_eq!(
            chain.total_locked(after),
            750_003,
            "E's coins unlocked with A's first tranche"
        );
        let error = chain
            .clone()
            .seal(after + 2, vec![pay(KEY_A, F, 47_001, 3)], vec![], vec![])
            .unwrap_err();
        assert!(error.to_string().contains("moves 1 locked ANTS"), "{error}");
    }

    #[test]
    fn other_debits_spend_only_unlocked_coins_but_the_fee_may_spend_locked_ones() {
        let mut chain = Chain::new();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        // A wrap or burn of locked coins: A's balance drops without a transfer.
        let error = chain
            .clone()
            .seal(
                now + 1,
                vec![],
                vec![],
                vec![account(A, MINED - 100, 1_000)],
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("spends 100 locked ANTS outside a transfer"),
            "{error}"
        );

        let fee = ChainEvent::new(fee::EVENT_TYPE)
            .attr("payer", A)
            .attr("route", "anrc20_transfer")
            .attr("fee_ants", fee::FIXED_NETWORK_FEE_ANTS);
        let paid = MINED - fee::FIXED_NETWORK_FEE_ANTS;
        let error = chain
            .clone()
            .seal(
                now + 1,
                vec![],
                vec![fee.clone()],
                vec![account(A, paid - 1, 1_000)],
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("spends 1 locked ANTS"),
            "{error}"
        );
        chain
            .seal(now + 1, vec![], vec![fee], vec![account(A, paid, 1_000)])
            .unwrap();
        assert_eq!(chain.ledger.locked(A, now + 1), paid);
        assert_eq!(
            chain.ledger.installments[SYSTEM_FEE_RESERVE_ADDRESS],
            Installments::from([(UNLOCKS[0], fee::FIXED_NETWORK_FEE_ANTS)]),
            "the fee keeps A's unlock time"
        );
        assert_eq!(chain.total_locked(now + 1), MINED);
    }

    #[test]
    fn activation_builds_installments_from_the_mined_total_capped_at_the_balance() {
        let mut chain = Chain::new();
        // Before activation A spends 401,000 ANTS under the old rules.
        chain
            .seal(ANCHOR + 1, vec![pay(KEY_A, F, 400_000, 1)], vec![], vec![])
            .unwrap();
        chain.activate(ANCHOR + 2);
        // The lock keeps the latest installments, as today's lock is capped
        // at the balance.
        let expected = Installments::from([
            (UNLOCKS[1], 99_000),
            (UNLOCKS[2], 250_000),
            (UNLOCKS[3], 250_003),
        ]);
        assert_eq!(chain.ledger.installments[A], expected);
        assert!(!chain.ledger.installments.contains_key(F));

        // A later credit vests on A's schedule.
        let changes = vec![account(A, 599_003 + 4_000, 1_000)];
        chain
            .seal(UNLOCKS[0], vec![], vec![credit(A, 4_000)], changes)
            .unwrap();
        assert_eq!(chain.ledger.locked(A, UNLOCKS[0]), 599_003 + 3_000);

        // A clawback takes its ANTS from A's lock, earliest first; a smaller
        // one (A spent received coins first) leaves the rest locked.
        let clawback = |removed: u64| {
            ChainEvent::new("SessionActivationClawback")
                .attr("address", A)
                .attr("removed_ants", removed)
        };
        let mut partial = chain.clone();
        partial
            .seal(
                UNLOCKS[0] + 1,
                vec![],
                vec![clawback(2_000)],
                vec![account(A, 601_003, 999)],
            )
            .unwrap();
        assert_eq!(partial.ledger.locked(A, UNLOCKS[0] + 1), 600_003);
        chain
            .seal(
                UNLOCKS[0] + 1,
                vec![],
                vec![clawback(603_003)],
                vec![account(A, 0, 999)],
            )
            .unwrap();
        assert_eq!(chain.ledger.locked(A, UNLOCKS[0] + 1), 0);
    }

    #[test]
    fn mined_coins_without_a_sealed_anchor_vest_from_the_last_block_before_activation() {
        let mut chain = Chain::new();
        // F holds mined coins but no anchor, like the secp wallet of a legacy
        // wallet that migrated before the activation height.
        let mut migrated = account(F, 10_000, 1_000);
        migrated.total_activated_ants = 20_000;
        chain
            .seal(ANCHOR + 1, vec![], vec![], vec![migrated])
            .unwrap();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        assert_eq!(
            chain.ledger.installments[F],
            Installments::from([(UNLOCKS[2], 5_000), (UNLOCKS[3], 5_000)])
        );
        let error = chain
            .seal(now + 1, vec![pay(KEY_F, G, 100, 1)], vec![], vec![])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("moves 100 locked ANTS to {G}")),
            "{error}"
        );
    }

    #[test]
    fn blocks_from_the_aip2_height_may_be_dated_at_most_two_hours_ahead() {
        let ledger = Ledger::new(TEST_CHAIN);
        let dated = |height: u64, ahead_ms: i64| {
            let block = block(height, ANCHOR + ahead_ms, vec![], vec![], vec![], &[]).unwrap();
            ledger.check_block_time(&block, ANCHOR)
        };
        dated(TEST_HEIGHT, MAX_FUTURE_BLOCK_MS).unwrap();
        let error = dated(TEST_HEIGHT, MAX_FUTURE_BLOCK_MS + 1).unwrap_err();
        assert!(
            error.to_string().contains("more than 2 hours ahead"),
            "{error}"
        );
        dated(TEST_HEIGHT - 1, 12 * MONTH).unwrap();
        // No AIP-2 height on mainnet: the rule does not apply there.
        let far = block(
            TEST_HEIGHT,
            ANCHOR + 12 * MONTH,
            vec![],
            vec![],
            vec![],
            &[],
        )
        .unwrap();
        Ledger::new(activation::CHAIN_ID)
            .check_block_time(&far, ANCHOR)
            .unwrap();
    }

    #[test]
    fn a_legacy_wallet_migration_carries_its_installments_to_an_eligible_wallet() {
        let mut chain = Chain::new();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        let migration = ChainEvent::new(WALLET_MIGRATION_EVENT)
            .attr("legacy", A)
            .attr("secp", G);
        let to_fresh = vec![account(A, 0, 0), account(G, MINED, 0)];
        let error = chain
            .clone()
            .seal(now + 1, vec![], vec![migration.clone()], to_fresh)
            .unwrap_err();
        assert!(
            error.to_string().contains(&format!("locked ANTS to {G}")),
            "{error}"
        );
        chain
            .seal(
                now + 1,
                vec![],
                vec![migration],
                vec![account(A, 0, 0), account(G, MINED, 1_000)],
            )
            .unwrap();
        assert_eq!(
            (chain.ledger.locked(A, now), chain.ledger.locked(G, now)),
            (0, MINED)
        );
    }

    /// AIP-5: coins still vesting may be locked in an HTLC only for a wallet
    /// with 1,000 sessions, after the unlocked ones; they keep their unlock
    /// times in escrow and in the wallet its claim or refund pays.
    #[test]
    fn htlc_locks_keep_the_unlock_times_of_locked_coins_through_claim_and_refund() {
        let mut chain = Chain::new();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        let lock = |id: &str, to: &str, ants: u64| {
            ChainEvent::new(htlc::LOCK_EVENT)
                .attr("id", id)
                .attr("sender", A)
                .attr("recipient", to)
                .attr("amount_ants", ants)
        };
        let settle = |kind: &str, id: &str, to: &str, ants: u64| {
            let party = if kind == htlc::CLAIM_EVENT {
                "recipient"
            } else {
                "sender"
            };
            ChainEvent::new(kind)
                .attr("id", id)
                .attr(party, to)
                .attr("amount_ants", ants)
        };
        let escrow = |ants: u64| account(htlc::ESCROW_ADDRESS, ants, 0);
        let paid = |ants: u64| vec![account(A, MINED - ants, 1_000), escrow(100_000)];
        let error = chain
            .clone()
            .seal(now + 1, vec![], vec![lock("l1", F, 100_000)], paid(100_000))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("spends 100000 locked ANTS outside a transfer"),
            "{error}"
        );
        chain
            .seal(now + 1, vec![], vec![lock("l1", E, 100_000)], paid(100_000))
            .unwrap();
        let held = [Unlock {
            unlock_ms: UNLOCKS[0],
            ants: 100_000,
        }];
        assert_eq!(chain.ledger.escrow_unlocks("l1", now + 1), held);
        assert_eq!(chain.ledger.locked(A, now + 1), MINED - 100_000);
        chain
            .seal(
                now + 2,
                vec![],
                vec![settle(htlc::CLAIM_EVENT, "l1", E, 100_000)],
                vec![escrow(0), account(E, 100_000, 1_000)],
            )
            .unwrap();
        assert_eq!(chain.ledger.unlocks(E, now + 2, 100_000), held);
        assert!(chain.ledger.escrow_unlocks("l1", now + 2).is_empty());

        chain
            .seal(now + 3, vec![], vec![lock("l2", E, 100_000)], paid(200_000))
            .unwrap();
        chain
            .seal(
                now + 4,
                vec![],
                vec![settle(htlc::REFUND_EVENT, "l2", A, 100_000)],
                vec![escrow(0), account(A, MINED - 100_000, 1_000)],
            )
            .unwrap();
        assert_eq!(
            chain.ledger.unlocks(A, now + 4, MINED)[0],
            Unlock {
                unlock_ms: UNLOCKS[0],
                ants: 150_000
            },
            "the refund returns the earliest installment"
        );
        assert_eq!(chain.total_locked(now + 4), MINED);

        // After the first tranche a lock takes the unlocked coins first: A's
        // 150,000 unlocked ANTS, then 100,000 locked ones.
        let after = UNLOCKS[0];
        chain
            .seal(
                after,
                vec![],
                vec![lock("l3", E, 250_000)],
                vec![account(A, MINED - 350_000, 1_000), escrow(250_000)],
            )
            .unwrap();
        assert_eq!(
            chain.ledger.escrow_unlocks("l3", after),
            [Unlock {
                unlock_ms: UNLOCKS[1],
                ants: 100_000
            }]
        );
        assert_eq!(chain.ledger.locked(A, after), 650_003);
        assert_eq!(
            chain.replayed().escrow_unlocks("l3", after),
            chain.ledger.escrow_unlocks("l3", after),
            "a restart rebuilds the escrow from the sealed blocks"
        );
    }

    #[test]
    fn the_producer_drops_transfers_the_next_block_cannot_seal() {
        let mut chain = Chain::new();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        let mut queued = vec![
            pay(KEY_A, E, 1_000, 1),
            pay(KEY_A, F, 1_000, 2),
            pay(KEY_A, E, 1_000, 3),
        ];
        assert_eq!(
            chain
                .ledger
                .retain_transfers(now, &chain.accounts, &mut queued),
            2
        );
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].to, E);
    }

    /// A signing key for tests and its wallet.
    fn keyed(n: u64) -> (String, String) {
        let key = format!("{n:064x}");
        let wallet = keyed_wallet(&key);
        (key, wallet)
    }

    fn mined(address: &str, ants: u64) -> AccountState {
        AccountState {
            total_activated_ants: ants,
            ..account(address, ants, 1_000)
        }
    }

    #[test]
    fn a_first_credit_sealed_over_an_hour_late_is_anchored_to_its_block() {
        let mut chain = Chain::new();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        let at = now + DAY_MS;
        let start = at - 1_000;
        let late = vec![credit_at(G, 500_000, start - 2 * 60 * 60 * 1000)];
        let error = chain
            .clone()
            .seal(at, vec![], late.clone(), vec![mined(G, 500_000)])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("anchored outside its block's time"),
            "{error}"
        );

        // A keeps the anchor its first credit sealed.
        let mut events = [late, vec![credit(A, 7)]].concat();
        let moved = chain
            .ledger
            .reanchor_stale_first_credits(&mut events, start);
        assert_eq!(moved, vec![(G.to_owned(), start)]);
        assert_eq!(credit_anchor(&events[1]), Some((A.to_owned(), ANCHOR)));
        events.truncate(1);
        chain
            .seal(at, vec![], events, vec![mined(G, 500_000)])
            .unwrap();
        assert_eq!(chain.ledger.anchors[G], start);
    }

    #[test]
    fn locked_coins_that_pay_fees_keep_their_unlock_times_with_the_validators() {
        // As on mainnet in December 2026: two bootstrap validators take every fee.
        let (_, v1) = keyed(1);
        let (key_v2, v2) = keyed(2);
        let mut chain = Chain::new();
        let seats = vec![account(&v1, 0, 1_000), account(&v2, 0, 1_000)];
        chain.seal(ANCHOR, vec![], vec![], seats).unwrap();
        chain.miners = vec![v1.clone(), v2.clone()];
        let now = ANCHOR + MONTH;
        chain.activate(now);

        // A's coins are all locked, so both the transfer fee and an action fee
        // come from them.
        let fee = fee::FIXED_NETWORK_FEE_ANTS;
        let transfer = sign_transfer_for_test(KEY_A, E, 100_000, fee, 1, TEST_CHAIN);
        chain
            .seal_paid(now + 1, vec![transfer], &[(A, fee)])
            .unwrap();
        for validator in [&v1, &v2] {
            assert_eq!(chain.accounts[validator].ants_balance, fee);
            assert_eq!(
                chain.ledger.installments[validator],
                Installments::from([(UNLOCKS[0], fee)]),
                "the validator's fee share unlocks with A's first tranche, not before"
            );
        }
        assert_eq!(chain.total_locked(now + 1), MINED);
        chain.assert_covered(now + 1);

        // The validators cannot spend their shares early, by transfer or otherwise.
        let early = sign_transfer_for_test(&key_v2, F, 1_000, 1_000, 1, TEST_CHAIN);
        let error = chain
            .clone()
            .seal(now + 2, vec![early], vec![], vec![])
            .unwrap_err();
        assert!(
            error.to_string().contains(&format!("locked ANTS to {F}")),
            "{error}"
        );
        let spent = vec![account(&v1, fee - 1, 1_000)];
        let error = chain
            .clone()
            .seal(now + 2, vec![], vec![], spent)
            .unwrap_err();
        assert!(error.to_string().contains("outside a transfer"), "{error}");
        let on_time = sign_transfer_for_test(&key_v2, F, fee - 1_000, 1_000, 1, TEST_CHAIN);
        chain
            .seal(UNLOCKS[0], vec![on_time], vec![], vec![])
            .unwrap();
        assert_eq!(chain.accounts[F].ants_balance, fee - 1_000);
    }

    #[test]
    fn each_miner_share_holds_the_same_part_of_the_locked_fees_and_the_reserve_the_rest() {
        let miners: Vec<String> = (1..=3).map(|n| keyed(n).1).collect();
        let mut chain = Chain::new();
        let mut setup: Vec<AccountState> = miners.iter().map(|m| account(m, 0, 1_000)).collect();
        setup.push(account(F, 100_000, 0)); // F's coins carry no lock
        chain.seal(ANCHOR, vec![], vec![], setup).unwrap();
        chain.miners = miners.clone();
        let now = ANCHOR + MONTH;
        chain.activate(now);
        let locked_shares = |chain: &Chain| -> Vec<u64> {
            miners
                .iter()
                .map(|m| chain.ledger.locked(m, now + 1))
                .collect()
        };

        // 25,000 locked ANTS over three miners: 8,333 each and the reserve's 1.
        let mut all_locked = chain.clone();
        all_locked
            .seal_paid(now + 1, vec![], &[(A, 25_000)])
            .unwrap();
        assert_eq!(locked_shares(&all_locked), [8_333, 8_333, 8_333]);
        assert_eq!(
            all_locked
                .ledger
                .locked(SYSTEM_FEE_RESERVE_ADDRESS, now + 1),
            1
        );
        assert_eq!(all_locked.total_locked(now + 1), MINED);
        all_locked.assert_covered(now + 1);

        // Half the fees unlocked: every share is half locked; the ANTS of
        // rounding go to the first miner.
        chain
            .seal_paid(now + 1, vec![], &[(A, 25_000), (F, 25_000)])
            .unwrap();
        assert_eq!(locked_shares(&chain), [8_334, 8_333, 8_333]);
        assert_eq!(chain.ledger.locked(SYSTEM_FEE_RESERVE_ADDRESS, now + 1), 0);
        assert_eq!(chain.total_locked(now + 1), MINED);
        chain.assert_covered(now + 1);

        // A block without miners leaves every locked fee to the reserve.
        chain.miners.clear();
        chain.seal_paid(now + 2, vec![], &[(A, 25_000)]).unwrap();
        assert_eq!(
            chain.ledger.locked(SYSTEM_FEE_RESERVE_ADDRESS, now + 2),
            25_000
        );
        assert_eq!(chain.total_locked(now + 2), MINED);
    }

    #[test]
    fn repeated_self_and_circular_transfers_release_no_locked_coin() {
        // A also controls the eligible A2; B is a miner colluding with A and
        // the only validator, so every fee goes to B.
        let (key_a2, a2) = keyed(4);
        let (key_b, b) = keyed(5);
        let b_anchor = ANCHOR + 10 * DAY_MS;
        let mut chain = Chain::new();
        let setup = vec![account(&a2, 0, 1_000), mined(&b, 500_000)];
        chain
            .seal(
                b_anchor,
                vec![],
                vec![credit_at(&b, 500_000, b_anchor)],
                setup,
            )
            .unwrap();
        chain.miners = vec![b.clone()];
        let now = ANCHOR + MONTH;
        chain.activate(now);
        let total = chain.total_locked(now);
        assert_eq!(total, MINED + 500_000);

        let mut nonces: HashMap<String, u64> = HashMap::new();
        let mut pay_next = |key: &str, to: &str, ants: u64| {
            let from = keyed_wallet(key);
            let nonce = nonces.entry(from).or_insert(0);
            *nonce += 1;
            pay(key, to, ants, *nonce)
        };
        for round in 1..=10 {
            let at = now + round;
            // Round trips across blocks, back and forth within one block, and
            // a burst of tiny transfers that only pay fees.
            chain
                .seal(at, vec![pay_next(KEY_A, &a2, 50_000)], vec![], vec![])
                .unwrap();
            chain
                .seal(at, vec![pay_next(&key_a2, A, 40_000)], vec![], vec![])
                .unwrap();
            let both = vec![pay_next(KEY_A, &b, 30_000), pay_next(&key_b, A, 30_000)];
            chain.seal(at, both, vec![], vec![]).unwrap();
            let burst: Vec<Transaction> = (0..5).map(|_| pay_next(&key_a2, A, 1)).collect();
            chain.seal(at, burst, vec![], vec![]).unwrap();
            assert_eq!(chain.total_locked(at), total, "round {round}");
            chain.assert_covered(at);
            for wallet in [A, a2.as_str(), b.as_str()] {
                assert_eq!(
                    chain.ledger.locked(wallet, at),
                    chain.accounts[wallet].ants_balance,
                    "round {round}: {wallet} holds unlocked coins before any unlock"
                );
            }
        }
        // Exactly A's first tranche unlocks at its date, wherever it went.
        assert_eq!(
            chain.total_locked(UNLOCKS[0] - 1) - chain.total_locked(UNLOCKS[0]),
            250_000
        );
    }

    fn keyed_wallet(key: &str) -> String {
        sign_transfer_for_test(key, F, 1, 1_000, 1, TEST_CHAIN).from
    }

    #[test]
    fn coins_received_earlier_in_a_block_move_on_with_their_unlock_times() {
        let (key_e2, e2) = keyed(6);
        let mut chain = Chain::new();
        chain
            .seal(ANCHOR, vec![], vec![], vec![account(&e2, 0, 1_000)])
            .unwrap();
        let now = ANCHOR + MONTH;
        chain.activate(now);

        // A sends locked coins to E2, which sends most back in the same block.
        let there_and_back = vec![pay(KEY_A, &e2, 100_000, 1), pay(&key_e2, A, 90_000, 1)];
        chain.seal(now + 1, there_and_back, vec![], vec![]).unwrap();
        assert_eq!(
            chain.ledger.installments[&e2],
            Installments::from([(UNLOCKS[0], 9_000)])
        );
        assert_eq!(chain.ledger.locked(A, now + 1), MINED - 11_000);
        assert_eq!(chain.total_locked(now + 1), MINED);

        // Coins not yet received cannot be sent: in the other order followers
        // reject the block, and the producer drops the transfer instead.
        let back_first = vec![pay(&key_e2, A, 50_000, 2), pay(KEY_A, &e2, 100_000, 2)];
        let error = chain
            .clone()
            .seal(now + 2, back_first.clone(), vec![], vec![])
            .unwrap_err();
        assert!(
            error.to_string().contains("without sufficient balance"),
            "{error}"
        );
        let mut queued = back_first;
        assert_eq!(
            chain
                .ledger
                .retain_transfers(now + 2, &chain.accounts, &mut queued),
            1
        );
        chain.seal(now + 2, queued, vec![], vec![]).unwrap();
    }

    #[test]
    fn transfer_order_decides_which_transfer_spends_the_unlocked_coins() {
        let mut chain = Chain::new();
        chain.activate(ANCHOR + MONTH);
        // At A's first tranche 250,000 ANTS are unlocked and 750,003 locked.
        let now = UNLOCKS[0];
        assert_eq!(chain.ledger.locked(A, now), 750_003);
        let to_fresh = |nonce| pay(KEY_A, F, 200_000, nonce);
        let to_eligible = |nonce| pay(KEY_A, E, 100_000, nonce);

        let mut fresh_first = chain.clone();
        fresh_first
            .seal(now, vec![to_fresh(1), to_eligible(2)], vec![], vec![])
            .unwrap();
        assert_eq!(
            fresh_first.ledger.installments[E],
            Installments::from([(UNLOCKS[1], 52_000)])
        );

        // The other way round the eligible wallet takes unlocked coins first
        // and the fresh wallet would need 52,000 locked ones.
        let mut queued = vec![to_eligible(1), to_fresh(2)];
        let error = chain
            .clone()
            .seal(now, queued.clone(), vec![], vec![])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("moves 52000 locked ANTS to {F}")),
            "{error}"
        );
        assert_eq!(
            chain
                .ledger
                .retain_transfers(now, &chain.accounts, &mut queued),
            1
        );
        chain.seal(now, queued, vec![], vec![]).unwrap();
        assert!(
            !chain.ledger.installments.contains_key(E),
            "E received unlocked coins"
        );
    }

    #[test]
    fn a_clawback_or_migration_never_releases_locked_fee_shares() {
        let (_, v) = keyed(7);
        let (_, secp) = keyed(8);
        let v_anchor = ANCHOR + 20 * DAY_MS;
        let mut chain = Chain::new();
        chain
            .seal(
                v_anchor,
                vec![],
                vec![credit_at(&v, 200_000, v_anchor)],
                vec![mined(&v, 200_000)],
            )
            .unwrap();
        chain.miners = vec![v.clone()];
        let now = ANCHOR + MONTH;
        chain.activate(now);
        chain.seal_paid(now + 1, vec![], &[(A, 25_000)]).unwrap();
        assert_eq!(chain.ledger.locked(&v, now + 1), 225_000);
        let total = chain.total_locked(now + 1);

        // V's own WalletMigration carries its fee share with its mined coins.
        let mut migrated = chain.clone();
        let migration = ChainEvent::new(WALLET_MIGRATION_EVENT)
            .attr("legacy", &v)
            .attr("secp", &secp);
        let changes = vec![account(&v, 0, 0), account(&secp, 225_000, 1_000)];
        migrated
            .seal(now + 2, vec![], vec![migration], changes)
            .unwrap();
        assert_eq!(migrated.ledger.locked(&secp, now + 2), 225_000);
        assert_eq!(migrated.total_locked(now + 2), total);

        // V falls below 1,000 sessions: the clawback removes its 200,000
        // activated ANTS from its earliest installments (the fee share first);
        // what stays locked stays covered by its balance.
        let clawback = ChainEvent::new("SessionActivationClawback")
            .attr("address", &v)
            .attr("removed_ants", 200_000);
        chain
            .seal(
                now + 2,
                vec![],
                vec![clawback],
                vec![account(&v, 25_000, 999)],
            )
            .unwrap();
        assert_eq!(chain.ledger.locked(&v, now + 2), 25_000);
        assert_eq!(
            chain.total_locked(now + 2),
            total - 200_000,
            "only the clawback reduced it"
        );
        chain.assert_covered(now + 2);
    }

    #[test]
    fn hostile_amounts_saturate_instead_of_overflowing() {
        let mut ledger = Ledger::new(TEST_CHAIN);
        ledger.prepare(TEST_HEIGHT, &HashMap::new());
        ledger.apply_event(&credit(A, u64::MAX), ANCHOR);
        assert_eq!(sum(&ledger.unlocks(A, ANCHOR, u64::MAX)), u64::MAX);
        assert_eq!(
            sum(&ledger.unlocks(A, ANCHOR, 7)),
            7,
            "never more than the balance"
        );
        ledger.apply_event(&credit(A, u64::MAX), ANCHOR);
        assert_eq!(ledger.locked(A, ANCHOR), u64::MAX);

        // The largest fees a block can carry, all locked, split over miners.
        let miners: Vec<String> = (1..=3).map(|n| keyed(n).1).collect();
        let fees = block(
            TEST_HEIGHT,
            ANCHOR,
            vec![],
            vec![network_fee(A, u64::MAX)],
            vec![],
            &miners,
        )
        .unwrap();
        let pool = Installments::from([(UNLOCKS[0], u64::MAX - 1), (UNLOCKS[1], 1)]);
        let mut split = ledger.clone();
        split.share_locked_fees(&fees, ANCHOR, pool);
        let shares: Vec<u64> = miners.iter().map(|m| split.locked(m, ANCHOR)).collect();
        assert_eq!(shares, [fees.fee_per_miner; 3]);
        assert_eq!(
            split.locked(SYSTEM_FEE_RESERVE_ADDRESS, ANCHOR),
            u64::MAX % 3
        );
    }

    #[test]
    fn day_rounding_bounds_the_installments_of_one_account() {
        // Every day for two years a new miner is credited and passes all its
        // (locked) coins to E: E receives four new unlock days a day.
        let mut chain = Chain::new();
        let start = ANCHOR + MONTH;
        chain.activate(start);
        let mut most = 0;
        for day in 0..730 {
            let at = start + day * DAY_MS;
            let (key, wallet) = keyed(100 + day as u64);
            let credited = vec![credit_at(&wallet, 10_000, at)];
            chain
                .seal(at, vec![], credited, vec![mined(&wallet, 10_000)])
                .unwrap();
            chain
                .seal(at + 1, vec![pay(&key, E, 9_000, 1)], vec![], vec![])
                .unwrap();
            most = most.max(chain.ledger.installments[E].len());
        }
        // Unlock times are UTC midnights within 15 months and a day of now.
        let bound = ((5 * VESTING_TRANCHE_MS + DAY_MS) / DAY_MS) as usize;
        assert_eq!((most, bound), (451, 451), "the bound holds and is reached");
    }

    /// xorshift64*: a fixed pseudo-random stream for the property test.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n.max(1)
        }
    }

    #[test]
    fn transfers_and_fees_never_reduce_the_locked_total_and_replay_identically() {
        let (mut dropped, mut locked_fee_blocks) = (0, 0);
        for seed in 1..=12_u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut chain = Chain::new();
            // Two validators, a second miner B, A's second wallet A2 and two
            // fresh wallets; every one of them can sign.
            let (key_v1, v1) = keyed(11);
            let (key_v2, v2) = keyed(12);
            let (key_b, b) = keyed(13);
            let (key_a2, a2) = keyed(14);
            let (key_x, x) = keyed(15);
            let b_anchor = ANCHOR + 40 * DAY_MS;
            let setup = vec![
                account(&v1, 0, 1_000),
                account(&v2, 0, 1_000),
                account(&a2, 0, 1_000),
                mined(&b, 700_000),
            ];
            chain
                .seal(
                    b_anchor,
                    vec![],
                    vec![credit_at(&b, 700_000, b_anchor)],
                    setup,
                )
                .unwrap();
            chain.miners = match seed % 3 {
                0 => vec![v1.clone(), v2.clone()],
                1 => vec![v1.clone(), v2.clone(), b.clone()],
                _ => Vec::new(),
            };
            let mut now = ANCHOR + MONTH;
            chain.activate(now);
            let signers = [
                (KEY_A, A),
                (key_v1.as_str(), v1.as_str()),
                (key_v2.as_str(), v2.as_str()),
                (key_b.as_str(), b.as_str()),
                (key_a2.as_str(), a2.as_str()),
                (KEY_F, F),
                (key_x.as_str(), x.as_str()),
            ];
            let wallets = [
                A,
                E,
                F,
                G,
                v1.as_str(),
                v2.as_str(),
                b.as_str(),
                a2.as_str(),
                x.as_str(),
            ];
            let mut nonces: HashMap<&str, u64> = HashMap::new();
            let fee_holders = |chain: &Chain, now: i64| -> u64 {
                chain
                    .miners
                    .iter()
                    .map(String::as_str)
                    .chain([SYSTEM_FEE_RESERVE_ADDRESS])
                    .map(|holder| chain.ledger.locked(holder, now))
                    .sum()
            };

            for _ in 0..60 {
                now += 1 + rng.below(12 * DAY_MS as u64) as i64;
                let balance = |chain: &Chain, address: &str| {
                    chain.accounts.get(address).map_or(0, |a| a.ants_balance)
                };
                // Fees for signed actions are debited first, as the producer does.
                let mut fees = Vec::new();
                let mut pending = chain.accounts.clone();
                for _ in 0..rng.below(3) {
                    let (_, payer) = signers[rng.below(signers.len() as u64) as usize];
                    let ants = if rng.below(2) == 0 { 1_000 } else { 25_000 };
                    if let Some(account) = pending.get_mut(payer).filter(|a| a.ants_balance >= ants)
                    {
                        account.ants_balance -= ants;
                        fees.push((payer, ants));
                    }
                }
                let mut transactions = Vec::new();
                for _ in 0..1 + rng.below(6) {
                    let (key, from) = signers[rng.below(signers.len() as u64) as usize];
                    let to = wallets[rng.below(wallets.len() as u64) as usize];
                    let spendable = balance(&chain, from) / 3;
                    if to == from || spendable < 2 {
                        continue;
                    }
                    let nonce = nonces.entry(from).or_insert(0);
                    *nonce += 1;
                    let fee = if rng.below(2) == 0 { 1_000 } else { 25_000 };
                    transactions.push(sign_transfer_for_test(
                        key,
                        to,
                        1 + rng.below(spendable),
                        fee,
                        *nonce,
                        TEST_CHAIN,
                    ));
                }
                fees.sort();
                transactions.sort_by(|left, right| {
                    left.from
                        .cmp(&right.from)
                        .then(left.nonce.cmp(&right.nonce))
                });

                // The producer keeps what the next block can seal; followers
                // must accept that block.
                let mut ledger = chain.ledger.clone();
                ledger.prepare(chain.height, &chain.accounts);
                dropped += ledger.retain_transfers(now, &pending, &mut transactions);
                let before = chain.total_locked(now);
                let mut next = chain.clone();
                next.seal_paid(now, transactions, &fees)
                    .unwrap_or_else(|error| {
                        panic!(
                            "seed {seed}: the producer sealed a block followers reject: {error:#}"
                        )
                    });
                assert_eq!(
                    next.total_locked(now),
                    before,
                    "seed {seed}: locked ANTS changed without time or a clawback"
                );
                next.assert_covered(now);
                locked_fee_blocks += u64::from(fee_holders(&next, now) > fee_holders(&chain, now));
                chain = next;
            }
            // A new follower, with its own hash maps, derives the same state.
            for _ in 0..3 {
                let replayed = chain.replayed();
                assert_eq!(
                    replayed.installments, chain.ledger.installments,
                    "seed {seed}"
                );
                assert_eq!(replayed.eligible, chain.ledger.eligible, "seed {seed}");
            }
        }
        // The walk did try what matters: locked coins towards fresh wallets
        // (dropped by the producer) and fees paid from locked coins.
        assert!(
            dropped > 20 && locked_fee_blocks > 20,
            "{dropped} {locked_fee_blocks}"
        );
    }
}
