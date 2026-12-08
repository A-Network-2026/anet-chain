//! AIP-2 (`docs/aips/aip-2.md`): vesting follows the coins; unlocked ANET
//! moves freely.
//!
//! From the activation height every account keeps its locked installments
//! (unlock time → ANTS). An activation credit adds installments on the
//! wallet's schedule. A transfer moves locked coins, with their unlock times,
//! only to a wallet with `MIN_SESSIONS_FOR_ANET` sessions; every other debit
//! may use only unlocked coins, except the network fee. Time is the sealing
//! block's `epoch_end`, so the producer and every follower derive the same
//! installments from the sealed blocks alone.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Bound::{Excluded, Unbounded},
};

use anyhow::{anyhow, bail, Result};

use crate::{
    activation::{
        self, is_session_eligible, MIN_SESSIONS_FOR_ANET, VESTING_CLIFF_MS, VESTING_MONTH_MS,
        VESTING_TRANCHE_BPS, VESTING_TRANCHE_MS,
    },
    block::Block,
    events::ChainEvent,
    fee,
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

/// Published activation heights. Changing an entry is a consensus change;
/// none is published while AIP-2 is a draft.
const ACTIVATIONS: &[Activation] = &[];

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
    if chain_id == TEST_CHAIN {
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
    let anchor = event
        .attributes
        .get("vesting_anchor_ms")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or_else(|| event.timestamp.timestamp_millis());
    let anchor = *anchors
        .entry(address.trim().to_uppercase())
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
    /// `epoch_end` of the last finished block.
    last_time: Option<i64>,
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
            last_time: None,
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
    /// Anchors are always recorded; credits, clawbacks and wallet migrations
    /// change installments once active.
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
            for key in ["address", "legacy", "secp"] {
                touched.extend(event.attributes.get(key).map(String::as_str));
            }
            self.apply_event(event, now);
        }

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
            for miner in &block.miners {
                add(miner, -i128::from(block.fee_per_miner));
            }
            add(SYSTEM_FEE_RESERVE_ADDRESS, paid - total);
        }

        // Every other debit may spend only unlocked coins; the network fee
        // may also spend locked ones, which then leave the installments.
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
        for (address, balance) in &balances {
            let over = i128::from(self.locked(address, now)) - balance;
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
                take(installments, now, over as u64);
            }
        }

        for transaction in &block.transactions {
            self.transfer(transaction, now, &mut balances)?;
        }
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
    /// may go only to an eligible wallet; a locked part of the fee unlocks.
    fn transfer(
        &mut self,
        transaction: &Transaction,
        now: i64,
        balances: &mut HashMap<String, i128>,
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
            take(source, now, fee_locked);
            let carried = take(source, now, moved);
            if !carried.is_empty() {
                merge(self.installments.entry(to.clone()).or_default(), carried);
            }
        }
        *balances.entry(from.clone()).or_default() -= i128::from(debit);
        *balances.entry(to.clone()).or_default() += i128::from(transaction.amount_ants);
        Ok(())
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
        let before = transactions.len();
        transactions.retain(|transaction| {
            for address in [&transaction.from, &transaction.to] {
                balances
                    .entry(address.clone())
                    .or_insert_with(|| i128::from(balance(address)));
            }
            let keep = !dropped.contains(&transaction.from)
                && ledger.transfer(transaction, now_ms, &mut balances).is_ok();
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
        ChainEvent::new("SessionActivation")
            .attr("address", address)
            .attr("sessions", 1_000)
            .attr("credited_ants", ants)
            .attr("vesting_anchor_ms", ANCHOR)
    }

    fn block(
        height: u64,
        at_ms: i64,
        transactions: Vec<Transaction>,
        events: Vec<ChainEvent>,
        changes: Vec<AccountState>,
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
            Vec::new(),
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
    /// `finish_block`.
    #[derive(Clone)]
    struct Chain {
        ledger: Ledger,
        accounts: HashMap<String, AccountState>,
        height: u64,
    }

    impl Chain {
        /// A is credited `MINED` at `ANCHOR`; E reaches 1,000 sessions.
        fn new() -> Self {
            let mut chain = Self {
                ledger: Ledger::new(TEST_CHAIN),
                accounts: HashMap::new(),
                height: 0,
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
            let block = block(self.height, at_ms, transactions, events, changes)?;
            self.height += 1;
            self.ledger.prepare(block.block_height, &self.accounts);
            state::replay_block_incremental(&mut self.accounts, &block)?;
            self.ledger.finish_block(&block, &self.accounts)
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
        // from locked coins and unlocked to the validators.
        assert_eq!(
            chain.ledger.installments[E],
            Installments::from([(UNLOCKS[0], 100_000)])
        );
        assert_eq!(chain.total_locked(before + 1), MINED - 1_000);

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
            let block = block(height, ANCHOR + ahead_ms, vec![], vec![], vec![]).unwrap();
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
        let far = block(TEST_HEIGHT, ANCHOR + 12 * MONTH, vec![], vec![], vec![]).unwrap();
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
}
