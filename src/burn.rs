//! AIP-8 (`docs/aips/aip-8.md`): retired bootstrap seats and voluntary native
//! burns.
//!
//! From the activation height *H8* (mainnet: block 66,000):
//!
//! - **R1.** The fee share a bootstrap seat earns in `miners` (AIP-3 §2.1) is
//!   credited to the chain's compiled payout wallet instead of the seat. The
//!   seats stay in `miners`, keep their sealed session counts and are still
//!   seeded; coins still vesting in a share keep their unlock times in the
//!   payout wallet (AIP-2).
//! - **R2.** The first block at or above *H8* starts with one `SeatRetired`
//!   record per seat, in seat order, that disposes of the seat's whole balance
//!   after the previous block, its coins still vesting included, as the
//!   compiled table says: burned when the seat's owner authorized it, else
//!   moved with its unlock dates to the owner's signing wallet. No other block
//!   retires a seat.
//! - **R3.** Any wallet may burn its own unlocked native ANET with a signed
//!   `native_burn` request that pays the network fee (`AnetBurned`).
//! - **Cap.** Cumulative issuance (outstanding plus everything ever burned)
//!   never exceeds 21,000,000 ANET: a burn never makes room for new issuance.
//!
//! Burned ANTS leave native supply and followers count them in `burned_ants`.
//! Nothing else changes: no issuance, no other balance, fee or height.

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    activation::{self, MAX_SUPPLY_ANTS},
    block::Block,
    events::ChainEvent,
    fee,
    ledger::{payload_str, payload_u64},
    state::AccountState,
    transaction::{
        canonical_json_string, is_valid_anet_wallet, verify_signed_action_authorization,
        SignedActionAuthorization,
    },
    validator_set, vesting,
};

/// The signed request that burns a wallet's unlocked ANET; it pays the
/// network fee.
pub const ROUTE: &str = "native_burn";
/// Sealed for each `native_burn` request (`address`, `amount_ants`, `auth`).
pub const BURN_EVENT: &str = "AnetBurned";
/// Sealed once per bootstrap seat in the block that retires the seats
/// (`address`, `disposition`, `to` for a move, `amount_ants`, `locked_ants`,
/// `installments`).
pub const SEAT_RETIRED_EVENT: &str = "SeatRetired";

struct Activation {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change.
/// Mainnet: 66,000, approved by the owner on 20 December 2026 (ANET Core
/// 0.11.0).
const ACTIVATIONS: &[Activation] = &[Activation {
    chain_id: activation::CHAIN_ID,
    height: 66_000,
}];

struct Payout {
    chain_id: &'static str,
    wallet: &'static str,
}

/// The wallet credited with the bootstrap seats' fee shares from *H8* (R1),
/// compiled for each published chain. Changing an entry needs a new AIP.
const PAYOUTS: &[Payout] = &[Payout {
    chain_id: activation::CHAIN_ID,
    // The owner's signing wallet, the account of info@a-network.net: the
    // owner's instruction that bootstrap seat fees go to that account.
    wallet: "ANET467DB4EEB1513402D5ACA10A3177FD669CAA",
}];

struct SeatPlan {
    seat: &'static str,
    /// `None`: burned. `Some(wallet)`: moved there.
    move_to: Option<&'static str>,
}

struct Retirement {
    chain_id: &'static str,
    seats: &'static [SeatPlan],
}

/// What the retirement block does with each bootstrap seat (R2), compiled
/// for each published chain; every seat must be listed. A seat is burned only
/// when the owner of its key authorized it; otherwise its balance is moved to
/// that owner's signing wallet. Changing an entry needs a new AIP.
const RETIREMENTS: &[Retirement] = &[Retirement {
    chain_id: activation::CHAIN_ID,
    seats: &[
        // The legacy address of user 28799's phrase (block 4,768 re-sweep
        // memo; the operator's derivation from the stored phrase). The owner
        // does not hold that key and has no authorization to burn it: moved
        // to that phrase's signing wallet, which signed at block 44,702.
        SeatPlan {
            seat: "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44",
            move_to: Some("ANET6944C13C29BAD50748B19D83E7B79CB06CC1"),
        },
        // The legacy address of the owner's own phrase, info@a-network.net
        // (block 4,770 re-sweep memo; the operator's derivation): burned, on
        // the owner's instruction.
        SeatPlan {
            seat: "ANETE53B24FD164529753D5B2CEA1251D616C923",
            move_to: None,
        },
    ],
}];

#[cfg(test)]
pub const TEST_CHAIN: &str = "anet-aip8-test";
/// After the network fee and AIP-2, both at height 10 on the test chain.
#[cfg(test)]
pub const TEST_HEIGHT: u64 = 20;
/// The payout wallet compiled for the test chain, whose seats are AIP-3's
/// test seats.
#[cfg(test)]
pub const TEST_PAYOUT: &str = "ANETFEE0000000000000000000000000000000AA";
/// Where the test chain moves its first seat; its second is burned.
#[cfg(test)]
pub const TEST_MOVE_TO: &str = "ANET0C0FFEE00000000000000000000000000C0F";

/// Mainnet and every chain with a published amendment, AIP-8 height, payout
/// wallet or retirement table: devnet settings never apply to them.
fn published(chain_id: &str) -> bool {
    chain_id == activation::CHAIN_ID
        || fee::is_published(chain_id)
        || ACTIVATIONS.iter().any(|entry| entry.chain_id == chain_id)
        || PAYOUTS.iter().any(|payout| payout.chain_id == chain_id)
        || RETIREMENTS.iter().any(|plan| plan.chain_id == chain_id)
}

fn devnet_setting(chain_id: &str, name: &str) -> Option<String> {
    if published(chain_id) {
        return None;
    }
    std::env::var(name).ok()
}

/// What the retirement block does with a bootstrap seat's balance (R2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disposition {
    /// Burned for good: the owner of the seat's key authorized it.
    Burn,
    /// Moved, with the unlock dates of its coins still vesting, to the
    /// signing wallet of the seat's owner.
    Move(String),
}

impl Disposition {
    fn name(&self) -> &'static str {
        match self {
            Self::Burn => "burn",
            Self::Move(_) => "move",
        }
    }
}

/// The disposition of every seat of `seats`, in their order: the compiled
/// table of a published chain, or on a devnet the moves in
/// `ANET_TEST_AIP8_MOVES` (`devnet_moves`). `None` if a seat has no valid
/// disposition: a destination must be a valid wallet that is not a seat.
fn dispositions(chain_id: &str, seats: &[String]) -> Option<Vec<(String, Disposition)>> {
    let moves = match RETIREMENTS.iter().find(|plan| plan.chain_id == chain_id) {
        Some(plan) => plan
            .seats
            .iter()
            .map(|entry| (entry.seat.to_owned(), entry.move_to.map(str::to_owned)))
            .collect(),
        None if published(chain_id) => return None,
        None => devnet_moves(
            seats,
            &devnet_setting(chain_id, "ANET_TEST_AIP8_MOVES").unwrap_or_default(),
        )?,
    };
    resolve_dispositions(seats, &moves)
}

/// A devnet's `ANET_TEST_AIP8_MOVES`: `SEAT=WALLET` pairs separated by commas
/// or spaces; the seats it does not list are burned. `None` if a pair is
/// malformed or names a wallet that is not a seat.
fn devnet_moves(seats: &[String], setting: &str) -> Option<HashMap<String, Option<String>>> {
    let mut moves: HashMap<String, Option<String>> =
        seats.iter().map(|seat| (seat.clone(), None)).collect();
    for pair in setting
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|pair| !pair.is_empty())
    {
        let (seat, to) = pair.split_once('=')?;
        let seat = seat.trim().to_uppercase();
        if !seats.contains(&seat) {
            return None;
        }
        moves.insert(seat, Some(to.trim().to_uppercase()));
    }
    Some(moves)
}

fn resolve_dispositions(
    seats: &[String],
    moves: &HashMap<String, Option<String>>,
) -> Option<Vec<(String, Disposition)>> {
    seats
        .iter()
        .map(|seat| {
            let disposition = match moves.get(seat)? {
                None => Disposition::Burn,
                Some(to) if is_valid_anet_wallet(to) && !seats.contains(to) => {
                    Disposition::Move(to.clone())
                }
                Some(_) => return None,
            };
            Some((seat.clone(), disposition))
        })
        .collect()
}

/// AIP-8 on one chain: its height, bootstrap seats, payout wallet and the
/// disposition of each seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    height: Option<u64>,
    seats: Vec<String>,
    payout: Option<String>,
    /// R2: each seat with its disposition, in seat order.
    retirements: Vec<(String, Disposition)>,
}

impl Rule {
    /// Chains without a published entry (devnets) may set
    /// `ANET_TEST_AIP8_HEIGHT`, `ANET_TEST_AIP8_PAYOUT` and
    /// `ANET_TEST_AIP8_MOVES`; the seats are AIP-3's
    /// (`ANET_BOOTSTRAP_VALIDATORS` on a devnet). Without a valid payout wallet
    /// that is not a seat, or a valid disposition for every seat, AIP-8 stays
    /// inactive.
    pub fn new(chain_id: &str) -> Self {
        #[cfg(test)]
        if chain_id == TEST_CHAIN {
            let seats = Vec::from(validator_set::TEST_SEATS.map(str::to_owned));
            return Self {
                height: Some(TEST_HEIGHT),
                retirements: vec![
                    (seats[0].clone(), Disposition::Move(TEST_MOVE_TO.to_owned())),
                    (seats[1].clone(), Disposition::Burn),
                ],
                seats,
                payout: Some(TEST_PAYOUT.to_owned()),
            };
        }
        let seats = validator_set::bootstrap_seats(chain_id);
        let payout = match PAYOUTS.iter().find(|payout| payout.chain_id == chain_id) {
            Some(payout) => Some(payout.wallet.to_owned()),
            None => devnet_setting(chain_id, "ANET_TEST_AIP8_PAYOUT")
                .map(|wallet| wallet.trim().to_uppercase()),
        }
        .filter(|wallet| is_valid_anet_wallet(wallet) && !seats.contains(wallet));
        let retirements = dispositions(chain_id, &seats);
        let height = match ACTIVATIONS.iter().find(|entry| entry.chain_id == chain_id) {
            Some(entry) => Some(entry.height),
            None => devnet_setting(chain_id, "ANET_TEST_AIP8_HEIGHT")
                .and_then(|value| value.trim().parse().ok()),
        };
        Self {
            height: height.filter(|_| payout.is_some() && retirements.is_some()),
            seats,
            payout,
            retirements: retirements.unwrap_or_default(),
        }
    }

    pub fn activation_height(&self) -> Option<u64> {
        self.height
    }

    pub fn is_active(&self, height: u64) -> bool {
        self.height.is_some_and(|start| height >= start)
    }

    /// R1: the wallet credited with the fee share of `miner` in the block at
    /// `height`.
    pub fn fee_recipient<'a>(&'a self, height: u64, miner: &'a str) -> &'a str {
        match &self.payout {
            Some(payout) if self.is_active(height) && self.seats.iter().any(|s| s == miner) => {
                payout
            }
            _ => miner,
        }
    }

    /// R1: the wallets credited with `block`'s fee shares, one per miner, in
    /// block order.
    pub fn fee_recipients<'a>(&'a self, block: &'a Block) -> impl Iterator<Item = &'a str> + 'a {
        block
            .miners
            .iter()
            .map(|miner| self.fee_recipient(block.block_height, miner))
    }

    /// Producer policy: from *H8* a retired seat takes no new activation
    /// credit. Its key cannot sign, so the coins would strand; the Web2 row
    /// stays pending instead.
    pub fn takes_activation_credit(&self, height: u64, address: &str) -> bool {
        !(self.is_active(height) && self.seats.iter().any(|seat| seat == address))
    }

    /// What the route answers for the block at `height` before *H8*.
    pub fn check_active(&self, height: u64) -> Result<()> {
        match self.height {
            Some(start) if height >= start => Ok(()),
            Some(start) => {
                bail!("AIP-8 (native burns) is not active yet: it activates at block {start}")
            }
            None => bail!("AIP-8 (native burns) is not active on this chain"),
        }
    }

    /// The cap from *H8*: the block at `height` may not raise cumulative
    /// issuance (activation and legacy-era issuance, which burns never lower)
    /// above 21,000,000 ANET. Below *H8* followers keep checking only the ANET
    /// outstanding, as before.
    pub fn check_issuance(&self, height: u64, issued_ants: u128) -> Result<()> {
        if self.is_active(height) && issued_ants > u128::from(MAX_SUPPLY_ANTS) {
            bail!(
                "block {height} raises cumulative issuance to {issued_ants} ANTS, above the 21,000,000 ANET cap: burned ANET never makes room for new issuance (AIP-8)"
            );
        }
        Ok(())
    }
}

/// Every node, on every block: no AIP-8 record and no network fee for
/// `native_burn` below *H8*.
pub fn check_block(chain_id: &str, block: &Block) -> Result<()> {
    let rule = Rule::new(chain_id);
    if rule.is_active(block.block_height) {
        return Ok(());
    }
    for event in &block.events {
        let what = match event.event_type.as_str() {
            BURN_EVENT => "a native burn",
            SEAT_RETIRED_EVENT => "a seat retirement",
            fee::EVENT_TYPE if event.attributes.get("route").map(String::as_str) == Some(ROUTE) => {
                "a network fee for a native burn"
            }
            _ => continue,
        };
        bail!(
            "block {} seals {what} before AIP-8 activates",
            block.block_height
        );
    }
    Ok(())
}

/// The ANTS that the signed `native_burn` request `auth` of `wallet` burns.
pub fn check_request(auth: &SignedActionAuthorization, wallet: &str) -> Result<u64> {
    let payload = &auth.payload;
    if payload_str(payload, "route") != Some(ROUTE)
        || payload_str(payload, "wallet") != Some(wallet)
    {
        bail!("the request must be signed for {ROUTE} by the wallet that burns");
    }
    payload_u64(payload, "amount_ants")
        .filter(|ants| *ants > 0)
        .ok_or_else(|| anyhow!("amount_ants must be greater than zero"))
}

/// The `AnetBurned` record the producer seals for a burn, with the signed
/// request `auth`.
pub fn burn_event(
    wallet: &str,
    amount_ants: u64,
    auth: &SignedActionAuthorization,
) -> Result<ChainEvent> {
    Ok(ChainEvent::new(BURN_EVENT)
        .attr("address", wallet)
        .attr("amount_ants", amount_ants)
        .attr("auth", canonical_json_string(&serde_json::to_value(auth)?)?))
}

/// Re-checks a sealed `AnetBurned` record of the block at `height`: a valid
/// `native_burn` signature for this chain by the record's wallet, for exactly
/// its amount, declaring the network fee while it applies. Returns the
/// signer and nonce, which must be above the last one sealed for the route.
/// That only unlocked coins are burned is AIP-2's rule (`vesting`).
pub fn check_burn(event: &ChainEvent, chain_id: &str, height: u64) -> Result<(String, u64)> {
    let auth: SignedActionAuthorization = event
        .attributes
        .get("auth")
        .ok_or_else(|| anyhow!("an {BURN_EVENT} record without the wallet's signed request"))
        .and_then(|auth| {
            serde_json::from_str(auth).map_err(|_| {
                anyhow!("the signed request of an {BURN_EVENT} record is not valid JSON")
            })
        })?;
    let signer = verify_signed_action_authorization(ROUTE, &auth, chain_id)?;
    let amount = check_request(&auth, &signer)?;
    fee::check_payload(ROUTE, &auth.payload, fee::is_active(chain_id, height))?;
    if burn_event(&signer, amount, &auth)?.attributes != event.attributes {
        bail!("the burn of {amount} ANTS does not match the record of the request {signer} signed");
    }
    Ok((signer, auth.nonce))
}

/// The installments of a retirement record, earliest first, as canonical
/// JSON: `[{"ants":…,"unlock_ms":…}]`.
fn installments_json(unlocks: &[vesting::Unlock]) -> String {
    let items: Vec<String> = unlocks
        .iter()
        .map(|unlock| {
            format!(
                "{{\"ants\":{},\"unlock_ms\":{}}}",
                unlock.ants, unlock.unlock_ms
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// R2: the record that retires `seat`, which holds `amount_ants`, of which
/// `unlocks` are still vesting.
pub fn retirement_event(
    seat: &str,
    disposition: &Disposition,
    amount_ants: u64,
    unlocks: &[vesting::Unlock],
) -> ChainEvent {
    let mut event = ChainEvent::new(SEAT_RETIRED_EVENT)
        .attr("address", seat)
        .attr("disposition", disposition.name());
    if let Disposition::Move(to) = disposition {
        event = event.attr("to", to);
    }
    event
        .attr("amount_ants", amount_ants)
        .attr("locked_ants", vesting::sum(unlocks))
        .attr("installments", installments_json(unlocks))
}

/// Producer: applies the retirement `records` to `accounts`, the next block's
/// accounts, as `state::debit_anet` and `credit_anet` do (a debit takes
/// activated ANTS first; total activated ANTS stay, so the Web2 sync never
/// credits the burned coins again). Followers replay the records before the
/// block's other operations, so a seat spends only the activated ANTS it held
/// in `sealed`, the accounts after the previous block, never a credit pending
/// in this block.
pub fn apply_retirement(
    accounts: &mut HashMap<String, AccountState>,
    sealed: &HashMap<String, AccountState>,
    records: &[ChainEvent],
) -> Result<()> {
    for record in records {
        let attr = |key: &str| record.attributes.get(key).map_or("", String::as_str);
        let seat = attr("address");
        let amount: u64 = attr("amount_ants")
            .parse()
            .map_err(|_| anyhow!("{SEAT_RETIRED_EVENT} record has no valid amount_ants"))?;
        if amount == 0 {
            continue;
        }
        let account = accounts
            .get_mut(seat)
            .ok_or_else(|| anyhow!("the retired bootstrap seat {seat} has no account"))?;
        account.ants_balance = account.ants_balance.checked_sub(amount).ok_or_else(|| {
            anyhow!("the retired bootstrap seat {seat} cannot lose {amount} ANTS")
        })?;
        let activated = sealed.get(seat).map_or(0, |held| held.activated_ants);
        account.activated_ants = account.activated_ants.saturating_sub(activated.min(amount));
        if attr("disposition") == "move" {
            let to = attr("to");
            let account = accounts
                .entry(to.to_owned())
                .or_insert_with(|| AccountState {
                    address: to.to_owned(),
                    ants_balance: 0,
                    activated_ants: 0,
                    total_activated_ants: 0,
                    sessions: 0,
                    asset_balances: HashMap::new(),
                });
            account.ants_balance = account
                .ants_balance
                .checked_add(amount)
                .ok_or_else(|| anyhow!("the balance of {to} overflows"))?;
        }
    }
    Ok(())
}

/// AIP-8 and whether the seats are retired, derived from the blocks alone,
/// so the producer and every follower agree on the block that retires them.
#[derive(Debug, Clone)]
pub struct Ledger {
    rule: Rule,
    /// Set by the block that retires the seats (R2).
    retired: bool,
}

impl Ledger {
    pub fn new(chain_id: &str) -> Self {
        Self {
            rule: Rule::new(chain_id),
            retired: false,
        }
    }

    pub fn rule(&self) -> &Rule {
        &self.rule
    }

    /// Whether the block at `height`, sealed after the blocks applied so far,
    /// retires the seats: the first block at or above *H8*.
    pub fn retires_seats(&self, height: u64) -> bool {
        !self.retired && self.rule.is_active(height)
    }

    /// The records that retire the seats, in seat order: each disposes of
    /// what the seat holds in `accounts` (the state after the previous
    /// block); its installments are those still vesting at `now_ms`, the
    /// block's time, in `vesting` (prepared for the block).
    pub fn retirement_records(
        &self,
        accounts: &HashMap<String, AccountState>,
        vesting: &vesting::Ledger,
        now_ms: i64,
    ) -> Vec<ChainEvent> {
        self.rule
            .retirements
            .iter()
            .map(|(seat, disposition)| {
                let amount = accounts.get(seat).map_or(0, |account| account.ants_balance);
                let unlocks = vesting.unlocks(seat, now_ms, amount);
                retirement_event(seat, disposition, amount, &unlocks)
            })
            .collect()
    }

    /// R2 for `block`, from the accounts after the previous block and the
    /// vesting ledger prepared for it: the block that retires the seats
    /// starts with exactly their records, and no other block has one.
    pub fn check_retirement(
        &self,
        block: &Block,
        accounts: &HashMap<String, AccountState>,
        vesting: &vesting::Ledger,
    ) -> Result<()> {
        let height = block.block_height;
        let sealed = block
            .events
            .iter()
            .filter(|event| event.event_type == SEAT_RETIRED_EVENT)
            .count();
        if !self.retires_seats(height) {
            if sealed > 0 {
                bail!("block {height} retires a bootstrap seat, which only the first block at or above the AIP-8 height does, once");
            }
            return Ok(());
        }
        let expected =
            self.retirement_records(accounts, vesting, block.epoch_end.timestamp_millis());
        for (index, record) in expected.iter().enumerate() {
            let attr = |key: &str| record.attributes.get(key).map_or("", String::as_str);
            let matches = block.events.get(index).is_some_and(|event| {
                event.event_type == record.event_type
                    && event.attributes == record.attributes
                    && event.tx_hash.is_none()
            });
            if !matches {
                let target = match attr("disposition") {
                    "move" => format!("moving them to {}", attr("to")),
                    _ => "burning them".to_owned(),
                };
                bail!(
                    "block {height} retires the bootstrap seats: its record {} must retire {}, which holds {} ANTS ({} of them still vesting, {}), {target}",
                    index + 1,
                    attr("address"),
                    attr("amount_ants"),
                    attr("locked_ants"),
                    attr("installments")
                );
            }
        }
        if sealed != expected.len() {
            bail!(
                "block {height} retires {sealed} bootstrap seats, but the chain has {}",
                expected.len()
            );
        }
        Ok(())
    }

    /// Records that `block`, which passed `check_retirement`, is sealed.
    pub fn apply_block(&mut self, block: &Block) {
        if self.retires_seats(block.block_height) {
            self.retired = true;
        }
    }
}

/// Kinds of the records that take native ANET out of supply, and of the
/// seat moves listed with them.
pub const EXPORT_KIND: &str = "export";
pub const CLAWBACK_KIND: &str = "activation_clawback";
pub const NATIVE_BURN_KIND: &str = "native_burn";
pub const SEAT_BURN_KIND: &str = "seat_burn";
pub const SEAT_MOVE_KIND: &str = "seat_move";

/// A sealed record that destroys native ANET (`export`: `NativeBurned`;
/// `activation_clawback`: `SessionActivationClawback`; `native_burn`:
/// `AnetBurned`; `seat_burn`: a burned `SeatRetired`) or a seat move
/// (`seat_move`), which destroys nothing. `GET /burns` lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BurnRecord {
    pub height: u64,
    pub block_hash: String,
    pub kind: &'static str,
    pub wallet_or_seat: String,
    pub ants: u64,
    /// A seat move's destination.
    pub to: Option<String>,
    /// The `action_hash` of the signed request the record seals, if any.
    pub request_id: Option<String>,
    /// An export's bridge burn id, if any.
    pub bridge_burn_id: Option<String>,
    /// The `epoch_end` of the block that sealed it.
    pub sealed_at: String,
}

impl BurnRecord {
    /// Whether its ANTS left native supply: every kind but a seat move.
    pub fn burned(&self) -> bool {
        self.kind != SEAT_MOVE_KIND
    }
}

/// The burn and seat-retirement records of `block`, in block order. Their
/// burned ANTS are the block's recorded destruction (`ledger`), so the sum
/// of every listed burn is `burned_ants`.
pub fn records_of(block: &Block) -> Result<Vec<BurnRecord>> {
    let mut records = Vec::new();
    for event in &block.events {
        let attr = |key: &str| event.attributes.get(key).cloned();
        let ants = |key: &str| -> Result<u64> {
            event
                .attributes
                .get(key)
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| anyhow!("{} event has no valid {key}", event.event_type))
        };
        let request_id = || {
            attr("auth")
                .and_then(|auth| serde_json::from_str::<SignedActionAuthorization>(&auth).ok())
                .map(|auth| auth.action_hash.trim().to_ascii_lowercase())
        };
        let (kind, amount, to) = match event.event_type.as_str() {
            "NativeBurned" => (EXPORT_KIND, ants("amount_ants")?, None),
            "SessionActivationClawback" => (CLAWBACK_KIND, ants("removed_ants")?, None),
            BURN_EVENT => (NATIVE_BURN_KIND, ants("amount_ants")?, None),
            SEAT_RETIRED_EVENT => match event.attributes.get("disposition").map(String::as_str) {
                Some("burn") => (SEAT_BURN_KIND, ants("amount_ants")?, None),
                Some("move") => (SEAT_MOVE_KIND, ants("amount_ants")?, attr("to")),
                _ => bail!("{SEAT_RETIRED_EVENT} event has no valid disposition"),
            },
            _ => continue,
        };
        records.push(BurnRecord {
            height: block.block_height,
            block_hash: block.hash.clone(),
            kind,
            wallet_or_seat: attr("address").unwrap_or_default(),
            ants: amount,
            to,
            request_id: request_id(),
            bridge_burn_id: (kind == EXPORT_KIND).then(|| attr("burn_id")).flatten(),
            sealed_at: block.epoch_end.to_rfc3339(),
        });
    }
    Ok(records)
}

/// ANTS that the burn records among `events` destroy, for records not yet in
/// a block (the producer's pending operations).
pub fn destroyed_by(events: &[ChainEvent]) -> u64 {
    events
        .iter()
        .filter_map(|event| {
            let amount = |key: &str| event.attributes.get(key)?.parse::<u64>().ok();
            match event.event_type.as_str() {
                "NativeBurned" | BURN_EVENT => amount("amount_ants"),
                "SessionActivationClawback" => amount("removed_ants"),
                SEAT_RETIRED_EVENT
                    if event.attributes.get("disposition").map(String::as_str) == Some("burn") =>
                {
                    amount("amount_ants")
                }
                _ => None,
            }
        })
        .fold(0, u64::saturating_add)
}

/// Totals of the burn records, as `GET /supply` and `/node/status` report
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BurnTotals {
    /// Records listed by `GET /burns`, seat moves included.
    pub records: u64,
    /// ANTS the burn records destroyed: `burned_ants`.
    pub burned_ants: u64,
    /// ANTS the seat moves moved (not burned).
    pub moved_ants: u64,
    /// Burned ANTS by kind.
    pub by_kind: BTreeMap<&'static str, u64>,
}

/// Every burn and seat-retirement record sealed so far, oldest first.
#[derive(Debug, Clone, Default)]
pub struct BurnIndex {
    records: Vec<BurnRecord>,
    totals: BurnTotals,
}

impl BurnIndex {
    /// Adds the records of a sealed block.
    pub fn extend(&mut self, records: Vec<BurnRecord>) {
        for record in &records {
            self.totals.records += 1;
            if record.burned() {
                self.totals.burned_ants = self.totals.burned_ants.saturating_add(record.ants);
                let kind = self.totals.by_kind.entry(record.kind).or_insert(0);
                *kind = kind.saturating_add(record.ants);
            } else {
                self.totals.moved_ants = self.totals.moved_ants.saturating_add(record.ants);
            }
        }
        self.records.extend(records);
    }

    pub fn totals(&self) -> &BurnTotals {
        &self.totals
    }

    pub fn records(&self) -> &[BurnRecord] {
        &self.records
    }

    /// `GET /burns?limit=&offset=`: the records newest first, `limit` 50 by
    /// default and at most 500, with the totals of every record.
    pub fn json(
        &self,
        chain_id: &str,
        height: Option<u64>,
        limit: Option<&str>,
        offset: Option<&str>,
    ) -> Result<Value> {
        let number = |key: &str, value: Option<&str>| -> Result<Option<usize>> {
            match value.map(str::trim).filter(|value| !value.is_empty()) {
                None => Ok(None),
                Some(value) => value
                    .parse()
                    .map(Some)
                    .map_err(|_| anyhow!("{key} must be a whole number")),
            }
        };
        let offset = number("offset", offset)?.unwrap_or(0);
        let limit = number("limit", limit)?.unwrap_or(50).clamp(1, 500);
        let page: Vec<&BurnRecord> = self.records.iter().rev().skip(offset).take(limit).collect();
        Ok(json!({
            "chain_id": chain_id,
            "height": height,
            "count": self.totals.records,
            "burned_ants_total": self.totals.burned_ants,
            "moved_ants_total": self.totals.moved_ants,
            "burned_by_kind": self.totals.by_kind,
            "offset": offset,
            "limit": limit,
            "records": page,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use anyhow::Result;
    use chrono::{Duration, TimeZone, Utc};
    use serde_json::json;

    use super::*;
    use crate::{
        activation::{ANTS_PER_ANET as ANET, LAUNCH_REWARD_ANTS, VESTING_CLIFF_MS},
        fee::FIXED_NETWORK_FEE_ANTS as FEE,
        ledger::{self, LedgerVerifier},
        state,
        transaction::{sign_action_for_test, sign_transfer_for_test, Transaction},
    };

    const H8: u64 = TEST_HEIGHT;
    const KEY_M: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_D: &str = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2";
    const KEY_E: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    /// The rewards of 1,000 sessions at the launch reward.
    const CREDIT: u64 = 1_000 * LAUNCH_REWARD_ANTS;
    /// Past the six-month cliff; unlock times round up to 00:00 UTC.
    const CLIFF_SECONDS: i64 = VESTING_CLIFF_MS / 1_000 + 2 * 86_400;

    fn wallet(key: &str) -> String {
        sign_action_for_test(key, "probe", 1, Utc::now(), TEST_CHAIN, json!({})).wallet
    }

    fn seats() -> [String; 2] {
        validator_set::TEST_SEATS.map(str::to_owned)
    }

    /// The test chain's first seat: moved to `TEST_MOVE_TO`.
    fn moved() -> Disposition {
        Disposition::Move(TEST_MOVE_TO.to_owned())
    }

    /// What a record seals: its kind and attributes.
    fn fields(events: &[ChainEvent]) -> Vec<(&str, &BTreeMap<String, String>)> {
        events
            .iter()
            .map(|event| (event.event_type.as_str(), &event.attributes))
            .collect()
    }

    /// `NodeState::create_block` without the database, AIP-8 included, and a
    /// follower with AIP-2, AIP-4 and AIP-8 that verifies every block.
    struct Chain {
        aip8: Ledger,
        follower: LedgerVerifier,
        position: u64,
        height: u64,
        /// Start of the next block, in seconds since the Unix epoch.
        time: i64,
        /// The state after the last block (`persisted_accounts`).
        sealed: HashMap<String, AccountState>,
        /// With the operations of the next block (`accounts`).
        accounts: HashMap<String, AccountState>,
        vesting: vesting::Ledger,
        events: Vec<ChainEvent>,
        activated: u64,
        nonces: HashMap<String, u64>,
    }

    impl Chain {
        fn new(height: u64) -> Self {
            Self {
                aip8: Ledger::new(TEST_CHAIN),
                follower: LedgerVerifier::new(TEST_CHAIN).with_aip4_height(Some(0)),
                position: 0,
                height,
                time: 1_800_000_000,
                sealed: HashMap::new(),
                accounts: HashMap::new(),
                vesting: vesting::Ledger::new(TEST_CHAIN),
                events: Vec::new(),
                activated: 0,
                nonces: HashMap::new(),
            }
        }

        fn account(&mut self, address: &str) -> &mut AccountState {
            self.accounts
                .entry(address.to_owned())
                .or_insert_with(|| AccountState {
                    address: address.to_owned(),
                    ants_balance: 0,
                    activated_ants: 0,
                    total_activated_ants: 0,
                    sessions: 0,
                    asset_balances: HashMap::new(),
                })
        }

        fn balance(&self, address: &str) -> u64 {
            self.sealed
                .get(address)
                .map_or(0, |account| account.ants_balance)
        }

        /// ANTS of `address` still vesting, as followers report them.
        fn locked(&self, address: &str) -> u64 {
            self.follower
                .unlocks(address, self.time * 1_000, self.balance(address))
                .map_or(0, |unlocks| vesting::sum(&unlocks))
        }

        /// The installments of `address` still vesting when the next block
        /// ends, as followers report them.
        fn unlocks(&self, address: &str) -> Vec<vesting::Unlock> {
            self.follower
                .unlocks(address, self.end_ms(), self.balance(address))
                .unwrap_or_default()
        }

        fn end_ms(&self) -> i64 {
            (self.time + 2) * 1_000
        }

        /// A Web2 activation credit, anchored at the block's time, for the
        /// sessions that earn it (at least 1,000).
        fn activate(&mut self, address: &str, credited: u64) {
            let anchor_ms = self.time * 1_000;
            let sessions = credited.div_ceil(LAUNCH_REWARD_ANTS).max(1_000);
            let account = self.account(address);
            account.sessions = sessions;
            account.ants_balance += credited;
            account.activated_ants += credited;
            account.total_activated_ants += credited;
            let total = account.total_activated_ants;
            self.events.push(
                ChainEvent::new("SessionActivation")
                    .attr("address", address)
                    .attr("sessions", sessions)
                    .attr("credited_ants", credited)
                    .attr("total_activated_ants", total)
                    .attr("vesting_anchor_ms", anchor_ms),
            );
            self.activated += credited;
        }

        fn transfer(&mut self, key: &str, to: &str, amount: u64) -> Transaction {
            let nonce = self.nonces.entry(format!("transfer {key}")).or_insert(0);
            *nonce += 1;
            sign_transfer_for_test(key, to, amount, FEE, *nonce, TEST_CHAIN)
        }

        /// A wallet's signed `native_burn` request, with the network fee.
        fn burn_request(&mut self, key: &str, amount_ants: u64) -> SignedActionAuthorization {
            let nonce = self.nonces.entry(format!("burn {key}")).or_insert(0);
            *nonce += 1;
            let payload = json!({
                "route": ROUTE,
                "wallet": wallet(key),
                "amount_ants": amount_ants.to_string(),
                fee::PAYLOAD_KEY: FEE,
            });
            let at = Utc.timestamp_opt(self.time, 0).unwrap();
            sign_action_for_test(key, ROUTE, *nonce, at, TEST_CHAIN, payload)
        }

        /// What the producer does for a burn (`with_network_fee`, then
        /// `NodeState::native_burn`), without its checks.
        fn burn(&mut self, wallet: &str, amount_ants: u64, auth: &SignedActionAuthorization) {
            let account = self.account(wallet);
            for debit in [FEE, amount_ants] {
                account.ants_balance = account.ants_balance.saturating_sub(debit);
                account.activated_ants = account.activated_ants.saturating_sub(debit);
            }
            self.events
                .push(burn_event(wallet, amount_ants, auth).unwrap());
            self.events.push(fee::event(wallet, ROUTE, auth));
        }

        /// The seat retirement the producer seals in the next block.
        fn retirement(&self) -> Vec<ChainEvent> {
            let mut vesting = self.vesting.clone();
            vesting.prepare(self.height, &self.sealed);
            if !self.aip8.retires_seats(self.height) {
                return Vec::new();
            }
            self.aip8
                .retirement_records(&self.sealed, &vesting, self.end_ms())
        }

        /// The next block with `retirement` first, its fees split by `fees`,
        /// and the accounts after it.
        fn draft(
            &self,
            transactions: Vec<Transaction>,
            miners: &[String],
            fees: &Rule,
            retirement: Vec<ChainEvent>,
        ) -> (Block, HashMap<String, AccountState>) {
            let start = Utc.timestamp_opt(self.time, 0).unwrap();
            let mut events = retirement.clone();
            events.extend(self.events.iter().cloned());
            let mut block = Block::new(
                self.height,
                start,
                start + Duration::seconds(2),
                "linked-by-caller".to_owned(),
                transactions,
                self.activated,
                miners.to_vec(),
                None,
                events,
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
                String::new(),
                String::new(),
            )
            .unwrap();
            let mut next = self.accounts.clone();
            apply_retirement(&mut next, &self.sealed, &retirement).unwrap();
            state::replay_block_incremental(&mut next, &block, fees).unwrap();
            block.account_state_changes = state::post_states(&self.sealed, &next, &block, fees);
            (block, next)
        }

        /// What a follower says of the next block as `draft` builds it.
        fn verdict(
            &self,
            transactions: Vec<Transaction>,
            miners: &[String],
            fees: &Rule,
            retirement: Vec<ChainEvent>,
        ) -> Result<()> {
            let (block, _) = self.draft(transactions, miners, fees, retirement);
            self.follower.clone_for_test().apply(self.position, &block)
        }

        fn refused(&mut self, verdict: Result<()>, expected: &str) {
            let error = format!("{:#}", verdict.expect_err(expected));
            assert!(error.contains(expected), "{expected}: {error}");
            self.accounts = self.sealed.clone();
            self.events.clear();
            self.activated = 0;
        }

        /// Seals the next block as an honest producer does.
        fn seal(&mut self, transactions: Vec<Transaction>, miners: &[String]) -> Block {
            let fees = self.aip8.rule().clone();
            let (block, next) = self.draft(transactions, miners, &fees, self.retirement());
            self.follower
                .apply(self.position, &block)
                .unwrap_or_else(|error| panic!("a follower rejects the block: {error:#}"));
            let mut vesting = self.vesting.clone();
            vesting.prepare(self.height, &self.sealed);
            vesting.finish_block(&block, &next).unwrap();
            self.vesting = vesting;
            self.aip8.apply_block(&block);
            (self.sealed, self.accounts) = (next.clone(), next);
            self.events.clear();
            self.activated = 0;
            self.height += 1;
            self.position += 1;
            self.time += 10;
            block
        }

        /// `GET /burns` lists exactly the burns `GET /supply` counts, and
        /// the supply reconciles.
        fn check_burn_totals(&self) {
            let report = self.follower.report();
            let index = self.follower.burns();
            let listed = index
                .records()
                .iter()
                .filter(|record| record.burned())
                .fold(0, |total, record| total + record.ants);
            assert_eq!(listed, report.burned_ants);
            assert_eq!(index.totals(), &report.burns);
            let burns = index.json(TEST_CHAIN, None, None, None).unwrap();
            let supply = ledger::supply_json(TEST_CHAIN, None, &report);
            assert_eq!(burns["burned_ants_total"], supply["burned_ants"]);
            assert_eq!(burns["count"], supply["burn_records"]);
            assert_eq!(supply["reconciles"], json!(true), "{supply}");
        }
    }

    #[test]
    fn seat_fee_shares_go_to_the_payout_wallet_from_the_aip8_height() {
        let [s1, s2] = seats();
        let (m, d, e) = (wallet(KEY_M), wallet(KEY_D), wallet(KEY_E));
        let miners = [m.clone(), s1.clone(), s2.clone()];
        let share = FEE / 3;
        let mut chain = Chain::new(H8 - 5);
        chain.activate(&m, CREDIT);
        for seat in [&s1, &s2, &d] {
            chain.account(seat).sessions = 1_000;
        }
        chain.seal(vec![], &miners);
        // M's first quarter unlocks; E's coins all still vest.
        chain.time += CLIFF_SECONDS;
        chain.activate(&e, CREDIT);
        chain.seal(vec![], &miners);

        // Below H8 each seat earns its share, locked coins too (E pays its
        // fee with them).
        let pay = chain.transfer(KEY_M, &d, ANET);
        let block = chain.seal(vec![pay], &miners);
        assert_eq!(block.fee_per_miner, share);
        assert_eq!((chain.balance(&s1), chain.balance(&s2)), (share, share));
        let pay = chain.transfer(KEY_E, &d, ANET);
        chain.seal(vec![pay], &miners);
        assert!(chain.locked(&s1) > 0 && chain.locked(&s2) > 0);
        assert_eq!(chain.balance(TEST_PAYOUT), 0);

        // A block below H8 that pays the payout wallet is rejected.
        let early = Rule {
            height: Some(0),
            ..chain.aip8.rule().clone()
        };
        let pay = chain.transfer(KEY_M, &d, ANET);
        let verdict = chain.verdict(vec![pay.clone()], &miners, &early, Vec::new());
        chain.refused(verdict, "breaks the AIP-4 attribution rule");
        assert_eq!(chain.height, H8 - 1);
        chain.seal(vec![pay], &miners);

        // From H8 (whose block also retires the seats) the payout wallet
        // receives both seats' shares, coins still vesting with their
        // unlock times; M keeps its own share.
        let m_before = chain.balance(&m);
        let s1_before = chain.balance(&s1);
        let pay = chain.transfer(KEY_M, &d, ANET);
        let block = chain.seal(vec![pay], &miners);
        assert_eq!(block.block_height, H8);
        assert_eq!(block.miners, miners, "the seats stay in miners");
        assert_eq!((chain.balance(&s1), chain.balance(&s2)), (0, 0));
        assert_eq!(chain.balance(TEST_MOVE_TO), s1_before);
        assert_eq!(chain.balance(TEST_PAYOUT), 2 * share);
        assert_eq!(chain.balance(&m), m_before - ANET - FEE + share);
        assert_eq!(chain.sealed[&s1].sessions, 1_000, "seat counts stay sealed");
        let pay = chain.transfer(KEY_E, &d, ANET);
        chain.seal(vec![pay], &miners);
        assert_eq!(chain.balance(TEST_PAYOUT), 4 * share);
        assert!(chain.locked(TEST_PAYOUT) > 0);
        assert_eq!((chain.locked(&s1), chain.locked(&s2)), (0, 0));

        // A block that still pays the seats is rejected.
        let pay = chain.transfer(KEY_M, &d, ANET);
        let verdict = chain.verdict(vec![pay], &miners, &Rule::new("anet-aip8-off"), Vec::new());
        chain.refused(verdict, "breaks the AIP-4 attribution rule");
    }

    #[test]
    fn the_aip8_block_burns_or_moves_each_seat_once_as_its_table_says() {
        let [s1, s2] = seats();
        let (m, d) = (wallet(KEY_M), wallet(KEY_D));
        let miners = [m.clone(), s1.clone(), s2.clone()];
        let mut chain = Chain::new(H8 - 4);
        chain.activate(&m, CREDIT);
        // Like mainnet's second seat, this one also has mined coins that vest.
        chain.activate(&s2, 2_000);
        chain.account(&s1).sessions = 1_000;
        chain.account(&d).sessions = 1_000;
        chain.seal(vec![], &miners);
        // M pays its fee with coins still vesting: both seats' shares vest.
        let pay = chain.transfer(KEY_M, &d, ANET);
        chain.seal(vec![pay], &miners);

        // Not below H8.
        chain.seal(vec![], &miners);
        let records = vec![retirement_event(&s1, &moved(), chain.balance(&s1), &[])];
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), records);
        chain.refused(verdict, "seals a seat retirement before AIP-8 activates");
        chain.seal(vec![], &miners);
        assert_eq!(chain.height, H8);

        let (b1, b2) = (chain.balance(&s1), chain.balance(&s2));
        let (u1, u2) = (chain.unlocks(&s1), chain.unlocks(&s2));
        let (l1, l2) = (vesting::sum(&u1), vesting::sum(&u2));
        assert!(
            b1 > 0 && b2 > 2_000 && l1 > 0 && l2 > 2_000 && u2.len() > 1,
            "{b1} {b2} {u1:?} {u2:?}"
        );
        let before = chain.follower.report();
        let honest = chain.retirement();
        let records = [
            retirement_event(&s1, &moved(), b1, &u1),
            retirement_event(&s2, &Disposition::Burn, b2, &u2),
        ];
        assert_eq!(fields(&honest), fields(&records));
        assert_eq!(honest[0].attributes["disposition"], "move");
        assert_eq!(honest[0].attributes["to"], TEST_MOVE_TO);
        assert_eq!(honest[1].attributes["disposition"], "burn");
        assert_eq!(honest[1].attributes.get("to"), None);
        assert_eq!(honest[1].attributes["locked_ants"], l2.to_string());
        let installments: Value =
            serde_json::from_str(&honest[1].attributes["installments"]).unwrap();
        let expected: Vec<Value> = u2
            .iter()
            .map(|unlock| json!({ "ants": unlock.ants, "unlock_ms": unlock.unlock_ms }))
            .collect();
        assert_eq!(installments, json!(expected));

        // Block H8 must start with exactly these records.
        let fees = chain.aip8.rule().clone();
        let mut fewer = u2.clone();
        fewer[0].ants -= 1;
        fewer[1].ants += 1;
        let mut later = u1.clone();
        later[0].unlock_ms += 86_400_000;
        let tampered: Vec<(Vec<ChainEvent>, String)> = vec![
            (Vec::new(), "its record 1 must retire".to_owned()),
            (
                vec![retirement_event(&s1, &moved(), b1 - 1, &u1), honest[1].clone()],
                "its record 1 must retire".to_owned(),
            ),
            // Burned, which the owner of the seat's key did not authorize.
            (
                vec![
                    retirement_event(&s1, &Disposition::Burn, b1, &u1),
                    honest[1].clone(),
                ],
                format!("its record 1 must retire {s1}, which holds {b1} ANTS ({l1} of them still vesting, {}), moving them to {TEST_MOVE_TO}", installments_json(&u1)),
            ),
            // Moved elsewhere.
            (
                vec![
                    retirement_event(&s1, &Disposition::Move(d.clone()), b1, &u1),
                    honest[1].clone(),
                ],
                "its record 1 must retire".to_owned(),
            ),
            // With other unlock dates.
            (
                vec![retirement_event(&s1, &moved(), b1, &later), honest[1].clone()],
                "its record 1 must retire".to_owned(),
            ),
            // Moved instead of burned.
            (
                vec![
                    honest[0].clone(),
                    retirement_event(&s2, &Disposition::Move(d.clone()), b2, &u2),
                ],
                "its record 2 must retire".to_owned(),
            ),
            // Other installments.
            (
                vec![
                    honest[0].clone(),
                    retirement_event(&s2, &Disposition::Burn, b2, &fewer),
                ],
                format!("its record 2 must retire {s2}, which holds {b2} ANTS ({l2} of them still vesting"),
            ),
            (
                vec![honest[1].clone(), honest[0].clone()],
                "its record 1 must retire".to_owned(),
            ),
            (
                vec![
                    honest[0].clone(),
                    honest[1].clone(),
                    retirement_event(&s1, &moved(), 0, &[]),
                ],
                "retires 3 bootstrap seats, but the chain has 2".to_owned(),
            ),
        ];
        for (records, expected) in tampered {
            let verdict = chain.verdict(vec![], &miners, &fees, records);
            chain.refused(verdict, &expected);
        }
        // Not after another record.
        chain.activate(&d, CREDIT);
        let (mut block, _) = chain.draft(vec![], &miners, &fees, honest.clone());
        block.events.rotate_right(1);
        let error = chain
            .follower
            .clone_for_test()
            .apply(chain.position, &block);
        chain.refused(error, "its record 1 must retire");

        let block = chain.seal(vec![], &miners);
        assert_eq!(fields(&block.events[..2]), fields(&honest));
        assert_eq!((chain.balance(&s1), chain.balance(&s2)), (0, 0));
        assert_eq!((chain.locked(&s1), chain.locked(&s2)), (0, 0));
        // The moved coins keep their unlock dates.
        assert_eq!(chain.balance(TEST_MOVE_TO), b1);
        assert_eq!(chain.unlocks(TEST_MOVE_TO), u1);
        let (seat, after) = (&chain.sealed[&s2], chain.follower.report());
        assert_eq!((seat.sessions, seat.total_activated_ants), (1_000, 2_000));
        assert_eq!(
            after.burned_ants,
            before.burned_ants + b2,
            "a move burns nothing"
        );
        assert_eq!(after.native_supply_ants, before.native_supply_ants - b2);
        assert_eq!(after.locked_ants, before.locked_ants - l2);
        assert_eq!(
            after.activation_credited_ants, before.activation_credited_ants,
            "issuance stays"
        );
        assert_eq!((after.burns.records, after.burns.moved_ants), (2, b1));
        let listed: Vec<_> = chain
            .follower
            .burns()
            .records()
            .iter()
            .map(|record| {
                (
                    record.kind,
                    record.wallet_or_seat.as_str(),
                    record.ants,
                    record.to.as_deref(),
                    record.height,
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (SEAT_MOVE_KIND, s1.as_str(), b1, Some(TEST_MOVE_TO), H8),
                (SEAT_BURN_KIND, s2.as_str(), b2, None, H8)
            ]
        );
        chain.check_burn_totals();

        // Exactly once: no later block retires a seat.
        let verdict = chain.verdict(
            vec![],
            &miners,
            &fees,
            vec![retirement_event(&s1, &moved(), 0, &[])],
        );
        chain.refused(verdict, "only the first block at or above the AIP-8 height");
        chain.seal(vec![], &miners);
    }

    #[test]
    fn the_aip8_block_seals_with_a_web2_credit_pending_for_a_seat() {
        let [s1, s2] = seats();
        let (m, d) = (wallet(KEY_M), wallet(KEY_D));
        let miners = [m.clone(), s1.clone(), s2.clone()];
        let mut chain = Chain::new(H8 - 2);
        chain.activate(&m, CREDIT);
        chain.account(&s1).sessions = 1_000;
        chain.account(&s2).sessions = 1_000;
        chain.account(&d).sessions = 1_000;
        chain.seal(vec![], &miners);
        // Fee shares: the seats hold more ANTS than they activated.
        let pay = chain.transfer(KEY_M, &d, ANET);
        chain.seal(vec![pay], &miners);
        assert_eq!(chain.height, H8);
        let (b1, b2) = (chain.balance(&s1), chain.balance(&s2));
        assert!(b1 > 0 && b2 > 0, "{b1} {b2}");
        let burned = chain.follower.report().burned_ants;

        // Web2 credits for both seats are pending when the producer seals H8:
        // the records retire what the seats held after the previous block,
        // and the credits stay, as followers replay them after the records.
        chain.activate(&s1, 300);
        chain.activate(&s2, 500);
        chain.seal(vec![], &miners);
        for (seat, credit) in [(&s1, 300), (&s2, 500)] {
            let account = &chain.sealed[seat];
            assert_eq!(
                (account.ants_balance, account.activated_ants),
                (credit, credit)
            );
        }
        assert_eq!(chain.balance(TEST_MOVE_TO), b1);
        assert_eq!(chain.follower.report().burned_ants, burned + b2);
        chain.check_burn_totals();

        // From H8 the producer credits a retired seat nothing more.
        let rule = chain.aip8.rule();
        assert!(rule.takes_activation_credit(H8 - 1, &s2));
        assert!(!rule.takes_activation_credit(H8, &s1));
        assert!(!rule.takes_activation_credit(H8, &s2));
        assert!(rule.takes_activation_credit(H8, &m));
    }

    #[test]
    fn wallets_burn_only_their_unlocked_anet_once_per_signed_request() {
        let (m, e) = (wallet(KEY_M), wallet(KEY_E));
        let miners = [m.clone()];
        let mut chain = Chain::new(H8 - 2);
        chain.activate(&m, CREDIT);
        chain.seal(vec![], &miners);
        chain.time += CLIFF_SECONDS;
        let unlocked = chain.balance(&m) - chain.locked(&m);
        assert_eq!(unlocked, CREDIT / 4);

        // Not below H8.
        let auth = chain.burn_request(KEY_M, ANET);
        chain.burn(&m, ANET, &auth);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "seals a native burn before AIP-8 activates");
        chain.activate(&e, CREDIT);
        chain.seal(vec![], &miners);
        assert_eq!(chain.height, H8);

        // M burns 1 ANET of its unlocked coins.
        let before = chain.follower.report();
        let m_before = chain.balance(&m);
        let auth = chain.burn_request(KEY_M, ANET);
        chain.burn(&m, ANET, &auth);
        let block = chain.seal(vec![], &miners);
        assert_eq!(block.total_fees_ants, FEE);
        let after = chain.follower.report();
        assert_eq!(
            chain.balance(&m),
            m_before - ANET - FEE + FEE,
            "M is the only miner"
        );
        assert_eq!(after.burned_ants, before.burned_ants + ANET);
        assert_eq!(after.native_supply_ants, before.native_supply_ants - ANET);
        let record = chain.follower.burns().records().last().unwrap().clone();
        assert_eq!(
            (record.kind, record.wallet_or_seat.as_str(), record.ants),
            (NATIVE_BURN_KIND, m.as_str(), ANET)
        );
        assert_eq!(
            record.request_id,
            Some(auth.action_hash.to_ascii_lowercase())
        );
        chain.check_burn_totals();

        // The same signed request again.
        chain.burn(&m, ANET, &auth);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(
            verdict,
            "native_burn authorization nonce 2 was already used",
        );

        // Coins still vesting: E holds no unlocked ANET.
        let auth = chain.burn_request(KEY_E, ANET);
        chain.burn(&e, ANET, &auth);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "locked ANTS outside a transfer");

        // More than M holds.
        let all = chain.balance(&m);
        let auth = chain.burn_request(KEY_M, all);
        chain.burn(&m, all, &auth);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "cannot pay");

        // Without its network fee, for another amount, or for another wallet.
        let auth = chain.burn_request(KEY_M, ANET);
        chain.events.push(burn_event(&m, ANET, &auth).unwrap());
        chain.account(&m).ants_balance -= ANET;
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "seals native_burn without its network fee");
        let auth = chain.burn_request(KEY_M, ANET);
        chain.burn(&m, ANET + 1, &auth);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "does not match the record");
        let auth = chain.burn_request(KEY_E, ANET);
        chain.events.push(burn_event(&m, ANET, &auth).unwrap());
        chain.events.push(fee::event(&e, ROUTE, &auth));
        chain.account(&m).ants_balance -= ANET;
        chain.account(&e).ants_balance -= FEE;
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "invalid native burn");

        // A later request of M is accepted.
        let auth = chain.burn_request(KEY_M, ANET);
        chain.burn(&m, ANET, &auth);
        chain.seal(vec![], &miners);
        assert_eq!(
            chain.follower.report().burned_ants,
            before.burned_ants + 2 * ANET
        );
        chain.check_burn_totals();
    }

    #[test]
    fn burned_anet_never_makes_room_for_new_issuance() {
        let max = u128::from(MAX_SUPPLY_ANTS);
        let rule = Rule::new(TEST_CHAIN);
        // Below H8 followers check only the ANET outstanding, as before.
        assert!(rule.check_issuance(H8 - 1, max + 1).is_ok());
        assert!(rule.check_issuance(H8, max).is_ok());
        let error = rule.check_issuance(H8, max + 1).unwrap_err().to_string();
        assert!(
            error.contains("never makes room for new issuance"),
            "{error}"
        );

        let [s1, s2] = seats();
        let (m, d, e) = (wallet(KEY_M), wallet(KEY_D), wallet(KEY_E));
        let miners = [m.clone()];
        let mut chain = Chain::new(H8 - 1);
        // Close to the cap; the second seat holds 2 ANET, which H8 burns.
        chain.activate(&m, MAX_SUPPLY_ANTS - 10 * ANET);
        chain.activate(&s2, 2 * ANET);
        chain.seal(vec![], &miners);
        let block = chain.seal(vec![], &miners);
        assert_eq!(block.block_height, H8);
        let report = chain.follower.report();
        let issued = report.activation_credited_ants + report.legacy_issuance_ants;
        assert_eq!(issued, MAX_SUPPLY_ANTS - 8 * ANET);
        assert_eq!(report.burned_ants, 2 * ANET);
        assert_eq!(report.native_supply_ants, issued - 2 * ANET);

        // The producer's cap counts the same cumulative issuance, and a burn
        // moves ANTS from outstanding to destroyed: its room never grows.
        let outstanding = state::native_supply_of(&chain.sealed, &HashMap::new(), &HashMap::new());
        assert_eq!(outstanding, report.native_supply_ants);
        let room = |outstanding: u64, pending: &[ChainEvent]| {
            MAX_SUPPLY_ANTS - state::cumulative_issuance(outstanding, report.burned_ants, pending)
        };
        assert_eq!(room(outstanding, &[]), MAX_SUPPLY_ANTS - issued);
        let pending = [
            ChainEvent::new(BURN_EVENT)
                .attr("address", &m)
                .attr("amount_ants", ANET),
            retirement_event(&s2, &Disposition::Burn, ANET, &[]),
            ChainEvent::new("NativeBurned")
                .attr("address", &m)
                .attr("amount_ants", ANET),
        ];
        for (burned, events) in [(ANET, &pending[..1]), (3 * ANET, &pending[..])] {
            assert_eq!(room(outstanding - burned, events), MAX_SUPPLY_ANTS - issued);
        }
        // A seat move destroys nothing and leaves outstanding as it is.
        let seat_move = retirement_event(&s1, &moved(), ANET, &[]);
        assert_eq!(room(outstanding, &[seat_move]), MAX_SUPPLY_ANTS - issued);

        // Crediting the room the ANET outstanding leaves would issue more
        // than 21,000,000 ANET in all: followers refuse it from H8.
        chain.activate(&d, MAX_SUPPLY_ANTS - report.native_supply_ants);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "breaks the AIP-8 issuance cap");

        // Up to the cap, and not one ANT more.
        chain.activate(&d, MAX_SUPPLY_ANTS - issued);
        chain.seal(vec![], &miners);
        let report = chain.follower.report();
        let supply = ledger::supply_json(TEST_CHAIN, None, &report);
        assert_eq!(supply["issued_ants"], json!(MAX_SUPPLY_ANTS));
        assert_eq!(supply["remaining_ants"], json!(0));
        assert_eq!(
            supply["outstanding_ants"],
            json!(MAX_SUPPLY_ANTS - 2 * ANET)
        );
        assert_eq!(supply["reconciles"], json!(true), "{supply}");
        chain.activate(&e, 1);
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), Vec::new());
        chain.refused(verdict, "breaks the AIP-8 issuance cap");
        chain.seal(vec![], &miners);
        chain.check_burn_totals();
    }

    #[test]
    fn burns_lists_every_burn_record_newest_first_with_the_supply_totals() {
        let [s1, s2] = seats();
        let (m, e) = (wallet(KEY_M), wallet(KEY_E));
        let auth = sign_action_for_test(
            KEY_M,
            ROUTE,
            1,
            Utc::now(),
            TEST_CHAIN,
            json!({ "route": ROUTE, "wallet": m, "amount_ants": "300" }),
        );
        let start = Utc.timestamp_opt(1_800_000_000, 0).unwrap();
        let block = |height: u64, events: Vec<ChainEvent>| {
            Block::new(
                height,
                start,
                start + Duration::seconds(2),
                "linked-by-caller".to_owned(),
                Vec::new(),
                0,
                Vec::new(),
                None,
                events,
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                Vec::new(),
                Vec::new(),
                String::new(),
                String::new(),
            )
            .unwrap()
        };
        let unlock = vesting::Unlock {
            unlock_ms: 1_830_000_000_000,
            ants: 5,
        };
        let first = block(
            7,
            vec![
                ChainEvent::new("NativeBurned")
                    .attr("address", &e)
                    .attr("amount_ants", 100)
                    .attr("burn_id", "burn-1")
                    .attr("reason", "export"),
                ChainEvent::new("Transfer").attr("address", &e),
                ChainEvent::new("SessionActivationClawback")
                    .attr("address", &e)
                    .attr("removed_ants", 20),
            ],
        );
        let second = block(
            H8,
            vec![
                retirement_event(&s1, &moved(), 50, &[unlock]),
                retirement_event(&s2, &Disposition::Burn, 40, &[]),
                burn_event(&m, 300, &auth).unwrap(),
            ],
        );
        let mut index = BurnIndex::default();
        for block in [&first, &second] {
            index.extend(records_of(block).unwrap());
        }
        let totals = index.totals();
        assert_eq!(
            (totals.records, totals.burned_ants, totals.moved_ants),
            (5, 460, 50)
        );
        assert_eq!(
            totals.by_kind,
            BTreeMap::from([
                (CLAWBACK_KIND, 20),
                (EXPORT_KIND, 100),
                (NATIVE_BURN_KIND, 300),
                (SEAT_BURN_KIND, 40)
            ])
        );

        let page = index
            .json(TEST_CHAIN, Some(H8), Some("2"), Some("1"))
            .unwrap();
        assert_eq!(
            (
                &page["count"],
                &page["burned_ants_total"],
                &page["moved_ants_total"]
            ),
            (&json!(5), &json!(460), &json!(50))
        );
        assert_eq!((&page["limit"], &page["offset"]), (&json!(2), &json!(1)));
        assert_eq!(
            page["records"],
            json!([
                {
                    "height": H8,
                    "block_hash": second.hash,
                    "kind": "seat_burn",
                    "wallet_or_seat": s2,
                    "ants": 40,
                    "to": null,
                    "request_id": null,
                    "bridge_burn_id": null,
                    "sealed_at": second.epoch_end.to_rfc3339(),
                },
                {
                    "height": H8,
                    "block_hash": second.hash,
                    "kind": "seat_move",
                    "wallet_or_seat": s1,
                    "ants": 50,
                    "to": TEST_MOVE_TO,
                    "request_id": null,
                    "bridge_burn_id": null,
                    "sealed_at": second.epoch_end.to_rfc3339(),
                },
            ])
        );
        let all = index.json(TEST_CHAIN, Some(H8), None, None).unwrap();
        assert_eq!(all["limit"], json!(50));
        let kinds: Vec<_> = all["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| record["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "native_burn",
                "seat_burn",
                "seat_move",
                "activation_clawback",
                "export"
            ]
        );
        assert_eq!(
            all["records"][0]["request_id"],
            json!(auth.action_hash.to_ascii_lowercase())
        );
        assert_eq!(all["records"][4]["bridge_burn_id"], json!("burn-1"));
        let limit = |value: &str| index.json(TEST_CHAIN, None, Some(value), None);
        assert_eq!(limit("0").unwrap()["limit"], json!(1));
        assert_eq!(limit("9999").unwrap()["limit"], json!(500));
        assert!(limit("ten").is_err());
        let past = index.json(TEST_CHAIN, None, None, Some("9")).unwrap();
        assert_eq!(
            (past["records"].clone(), past["count"].clone()),
            (json!([]), json!(5))
        );

        // Followers reject a seat retirement without a valid disposition.
        let bad = block(
            H8,
            vec![ChainEvent::new(SEAT_RETIRED_EVENT)
                .attr("address", &s1)
                .attr("disposition", "gift")
                .attr("amount_ants", 1)],
        );
        assert!(records_of(&bad).is_err());
    }

    #[test]
    fn devnets_move_the_seats_they_name_and_burn_the_others() {
        let seats = seats().to_vec();
        let to = wallet(KEY_D);
        let resolve = |setting: &str| {
            devnet_moves(&seats, setting).and_then(|moves| resolve_dispositions(&seats, &moves))
        };
        assert_eq!(
            resolve(&format!(
                " {}={} ",
                seats[0].to_lowercase(),
                to.to_lowercase()
            )),
            Some(vec![
                (seats[0].clone(), Disposition::Move(to.clone())),
                (seats[1].clone(), Disposition::Burn)
            ])
        );
        assert_eq!(
            resolve(""),
            Some(vec![
                (seats[0].clone(), Disposition::Burn),
                (seats[1].clone(), Disposition::Burn)
            ])
        );
        for invalid in [
            to.clone(),
            format!("{to}={to}"),
            format!("{}={}", seats[0], seats[1]),
            format!("{}=ANET1234", seats[0]),
        ] {
            assert_eq!(resolve(&invalid), None, "{invalid}");
        }
    }

    #[test]
    fn mainnet_activates_aip8_at_66000_with_its_compiled_tables() {
        const SEAT_MOVED: &str = "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44";
        const SEAT_BURNED: &str = "ANETE53B24FD164529753D5B2CEA1251D616C923";
        const PAYOUT: &str = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA";
        const OWNER: &str = "ANET6944C13C29BAD50748B19D83E7B79CB06CC1";
        let rule = Rule::new(activation::CHAIN_ID);
        assert!(published(activation::CHAIN_ID));
        assert_eq!(rule.activation_height(), Some(66_000));
        assert_eq!(rule.payout.as_deref(), Some(PAYOUT));
        assert_eq!(rule.seats, [SEAT_MOVED, SEAT_BURNED]);
        assert_eq!(
            rule.retirements,
            [
                (SEAT_MOVED.to_owned(), Disposition::Move(OWNER.to_owned())),
                (SEAT_BURNED.to_owned(), Disposition::Burn)
            ]
        );
        for seat in [SEAT_MOVED, SEAT_BURNED] {
            assert_eq!(rule.fee_recipient(65_999, seat), seat);
            assert_eq!(rule.fee_recipient(66_000, seat), PAYOUT);
        }
        let error = rule.check_active(65_999).unwrap_err().to_string();
        assert!(error.contains("activates at block 66000"), "{error}");
        assert!(rule.check_active(66_000).is_ok());
        let ledger = Ledger::new(activation::CHAIN_ID);
        assert!(!ledger.retires_seats(65_999) && ledger.retires_seats(66_000));
        let over = u128::from(MAX_SUPPLY_ANTS) + 1;
        assert!(rule.check_issuance(65_999, over).is_ok());
        assert!(rule.check_issuance(66_000, over).is_err());
        let report = LedgerVerifier::new(activation::CHAIN_ID).report();
        assert_eq!(json!(report)["aip8_height"], json!(66_000));
        for wallet in [PAYOUT, OWNER, TEST_PAYOUT, TEST_MOVE_TO] {
            assert!(is_valid_anet_wallet(wallet), "{wallet}");
        }
    }

    /// The block that retires the seats as mainnet would seal it right after
    /// a downloaded history, verified as followers verify blocks (all but
    /// the producer's signature) (`docs/aips/aip-8.md` §6):
    /// `ANET_VERIFY_DIR=dir cargo test --release -- --ignored rehearse_aip8_on_downloaded_history --nocapture`
    #[test]
    #[ignore]
    fn rehearse_aip8_on_downloaded_history() {
        let dir = std::env::var("ANET_VERIFY_DIR").expect("set ANET_VERIFY_DIR");
        let (head, blocks) =
            crate::sync::read_history(std::path::Path::new(&dir)).expect("downloaded history");
        let mut follower = LedgerVerifier::new(&head.chain_id);
        for (position, block) in blocks.iter().enumerate() {
            follower
                .apply(position as u64, block)
                .unwrap_or_else(|error| panic!("position {position}: {error:#}"));
        }
        let tip = blocks.last().expect("blocks");
        let rule = Rule::new(&head.chain_id);
        let h8 = rule.activation_height().expect("an AIP-8 height");
        assert!(tip.block_height < h8);

        // What the producer seals at H8 (`NodeState::create_block`): the
        // retirement records first, miners from AIP-3, the pools and tokens
        // as they are.
        let accounts = follower.accounts().clone();
        let end = tip.epoch_end + Duration::seconds(10);
        let mut vesting = follower.vesting_for_test().clone();
        vesting.prepare(h8, &accounts);
        let records = Ledger::new(&head.chain_id).retirement_records(
            &accounts,
            &vesting,
            end.timestamp_millis(),
        );
        let validators = validator_set::Ledger::replay(&head.chain_id, &blocks)
            .expect("validator set")
            .validators();
        let mut block = Block::new(
            h8,
            tip.epoch_end,
            end,
            tip.hash.clone(),
            Vec::new(),
            0,
            validators,
            Some("AIP-8: Bootstrap Seats Retired".to_owned()),
            records.clone(),
            HashMap::new(),
            tip.dex_pools.clone(),
            tip.token_registry.clone(),
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
        .unwrap();
        let mut next = accounts.clone();
        apply_retirement(&mut next, &accounts, &records).unwrap();
        state::replay_block_incremental(&mut next, &block, &rule).unwrap();
        block.account_state_changes = state::post_states(&accounts, &next, &block, &rule);

        let before = follower.report();
        follower
            .apply_unsigned_for_test(blocks.len() as u64, &block)
            .unwrap_or_else(|error| panic!("followers reject the AIP-8 block: {error:#}"));
        let after = follower.report();
        let balance = |accounts: &HashMap<String, AccountState>, wallet: &str| {
            accounts
                .get(wallet)
                .map_or(0, |account| account.ants_balance)
        };
        let mut burned = 0;
        for (record, (seat, disposition)) in records.iter().zip(&rule.retirements) {
            let amount: u64 = record.attributes["amount_ants"].parse().unwrap();
            assert_eq!(record.attributes["address"], *seat);
            assert_eq!(amount, balance(&accounts, seat));
            assert_eq!(balance(follower.accounts(), seat), 0);
            match disposition {
                Disposition::Burn => burned += amount,
                Disposition::Move(to) => assert_eq!(
                    balance(follower.accounts(), to),
                    balance(&accounts, to) + amount
                ),
            }
            println!("{}: {:?}", record.event_type, record.attributes);
        }
        assert_eq!(after.burned_ants, before.burned_ants + burned);
        assert_eq!(after.native_supply_ants, before.native_supply_ants - burned);
        assert_eq!(
            after.activation_credited_ants + after.legacy_issuance_ants,
            before.activation_credited_ants + before.legacy_issuance_ants
        );
        let supply = ledger::supply_json(&head.chain_id, Some(h8), &after);
        assert_eq!(supply["reconciles"], json!(true), "{supply}");
        println!(
            "after block {} (tip): block {h8} burns {burned} ANTS; /supply burned_ants {} -> {}, outstanding {} -> {}, locked {} -> {}, issued {}, remaining {}",
            tip.block_height,
            before.burned_ants,
            after.burned_ants,
            before.native_supply_ants,
            after.native_supply_ants,
            before.locked_ants,
            after.locked_ants,
            supply["issued_ants"],
            supply["remaining_ants"]
        );
        println!(
            "/burns: {}",
            follower
                .burns()
                .json(&head.chain_id, Some(h8), None, None)
                .unwrap()
        );
    }
}
