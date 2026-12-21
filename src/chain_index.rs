//! Read index for explorers and developers (ANET Core 0.11.1): transactions
//! and signed actions by hash (`GET /transactions/{hash}`), chain totals per
//! UTC day (`GET /stats/daily`) and the verified accounts by balance
//! (`GET /accounts/top`), the same JSON from the producer and from followers.
//!
//! A node builds the index from the blocks its follower ledger verified, at
//! startup and as each block is applied, and indexes a block only after the
//! ledger accepted it: the index reads blocks and never changes what a node
//! accepts.
//!
//! Memory: one hash table entry for each hash a block seals (a transaction's
//! id, an event's `tx_hash`, a signed action's `action_hash`), holding the
//! 32-byte hash and a chain position: about 50 to 100 bytes with the table's
//! spare capacity. Plus one small entry per UTC day. The records stay in the
//! node's store and are read from their block on lookup.

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, Result};
use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    block::Block,
    domain,
    events::ChainEvent,
    fee, htlc,
    ledger::LedgerVerifier,
    state::{AccountState, BRIDGE_TREASURY_ADDRESS, SYSTEM_FEE_RESERVE_ADDRESS},
    transaction::{is_valid_anet_wallet, Transaction},
    validator_set, vesting,
};

/// `GET /stats/daily`: days returned by default and at most.
const DEFAULT_DAYS: usize = 30;
const MAX_DAYS: usize = 90;
/// `GET /accounts/top`: accounts per page by default and at most.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;

#[derive(Default)]
pub struct ChainIndex {
    /// Every hash sealed so far, with the chain position of the first block
    /// that seals it.
    positions: HashMap<[u8; 32], u64>,
    /// Totals by UTC day of the blocks' `epoch_end`.
    days: BTreeMap<NaiveDate, DayTotals>,
    /// Blocks indexed: the chain position after the last one.
    blocks: u64,
    /// `epoch_end` of the last block indexed.
    tip_time: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for ChainIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChainIndex")
            .field("hashes", &self.positions.len())
            .field("days", &self.days.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Default, Serialize)]
struct DayTotals {
    blocks: u64,
    transactions: u64,
    events: u64,
    fees_ants: u64,
    new_accounts: u64,
}

/// `GET /stats/daily?days=`.
#[derive(Debug, Deserialize)]
pub struct DailyQuery {
    pub days: Option<String>,
}

impl ChainIndex {
    /// Verifies the block at chain `position` with `ledger`
    /// (`LedgerVerifier::apply`) and indexes it once the ledger accepted it.
    /// On error nothing is indexed and, as `LedgerVerifier::apply` requires,
    /// the caller discards the ledger, and this index with it.
    pub fn apply_verified(
        &mut self,
        ledger: &mut LedgerVerifier,
        position: u64,
        block: &Block,
    ) -> Result<()> {
        let accounts = ledger.accounts().len();
        ledger.apply(position, block)?;
        // The ledger never removes an account: the growth is what the block opened.
        let opened = ledger.accounts().len().saturating_sub(accounts);
        self.index(position, block, opened as u64);
        Ok(())
    }

    fn index(&mut self, position: u64, block: &Block, new_accounts: u64) {
        for hash in block_hashes(block).filter_map(|hash| decode(&hash)) {
            self.positions.entry(hash).or_insert(position);
        }
        let day = self.days.entry(block.epoch_end.date_naive()).or_default();
        day.blocks += 1;
        day.transactions += block.transactions.len() as u64;
        day.events += block.events.len() as u64;
        day.fees_ants = day.fees_ants.saturating_add(block.total_fees_ants);
        day.new_accounts += new_accounts;
        self.blocks = position + 1;
        self.tip_time = Some(block.epoch_end);
    }

    /// Chain position of the first block that seals `hash` (64 hex digits).
    pub fn position(&self, hash: &str) -> Option<u64> {
        self.positions.get(&decode(hash)?).copied()
    }

    /// Hashes indexed so far.
    pub fn hash_count(&self) -> usize {
        self.positions.len()
    }

    /// Blocks indexed so far.
    pub fn block_count(&self) -> u64 {
        self.blocks
    }

    /// `GET /stats/daily?days=`: the totals of the last `days` UTC days (30 by
    /// default, at most 90) up to the day of the last block, oldest first and
    /// from the first block's day on; days without a block are zeros. A day is
    /// `complete` once a block of a later day is indexed: blocks never go back
    /// in time, so its totals are final. Only the last day can be incomplete.
    pub fn daily_json(
        &self,
        chain_id: &str,
        height: Option<u64>,
        days: Option<&str>,
    ) -> Result<Value> {
        let days = whole_number("days", days)?
            .unwrap_or(DEFAULT_DAYS)
            .clamp(1, MAX_DAYS);
        let rows: Vec<Value> = match (self.days.keys().next(), self.tip_time) {
            (Some(&first), Some(tip)) => {
                let last = tip.date_naive();
                let start = last
                    .checked_sub_days(Days::new(days as u64 - 1))
                    .map_or(first, |start| start.max(first));
                start
                    .iter_days()
                    .take_while(|day| *day <= last)
                    .map(|day| {
                        let mut row = json!(self.days.get(&day).copied().unwrap_or_default());
                        row["date"] = json!(day);
                        row["complete"] = json!(day < last);
                        row
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        Ok(json!({
            "chain_id": chain_id,
            "height": height,
            "block_time": self.tip_time,
            "complete_days": rows.len().saturating_sub(1),
            "days": rows,
        }))
    }
}

/// `GET /transactions/{hash}` for `hash` (64 lowercase hex digits) sealed in
/// `block`, at chain `position` of a chain of `block_count` blocks: the
/// transaction with that id, else the signed action, with every event of the
/// block that carries the hash. `None` if the block holds neither.
pub fn sealed_json(hash: &str, block: &Block, position: u64, block_count: u64) -> Option<Value> {
    record_json(
        hash,
        &block.transactions,
        &block.events,
        Some((block, position, block_count)),
    )
}

/// `GET /transactions/{hash}` on the producer for a transfer or signed action
/// it accepted for its next block (`"status": "pending"`).
pub fn pending_json(
    hash: &str,
    transactions: &[Transaction],
    events: &[ChainEvent],
) -> Option<Value> {
    record_json(hash, transactions, events, None)
}

fn record_json(
    hash: &str,
    transactions: &[Transaction],
    events: &[ChainEvent],
    sealed: Option<(&Block, u64, u64)>,
) -> Option<Value> {
    let transaction = transactions
        .iter()
        .position(|transaction| transaction.id().is_ok_and(|id| id == hash));
    let events: Vec<(usize, &ChainEvent)> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| event_hashes(event).any(|carried| carried == hash))
        .collect();
    let index = transaction.or_else(|| events.first().map(|(index, _)| *index))?;
    // Positions in a block; a pending record has none yet.
    let in_block = |index: usize| sealed.map(|_| index);
    Some(json!({
        "hash": hash,
        "kind": if transaction.is_some() { "transaction" } else { "action" },
        "status": if sealed.is_some() { "confirmed" } else { "pending" },
        "block_height": sealed.map(|(block, ..)| block.block_height),
        "block_position": sealed.map(|(_, position, _)| position),
        "block_hash": sealed.map(|(block, ..)| &block.hash),
        "block_time": sealed.map(|(block, ..)| block.epoch_end),
        "index": in_block(index),
        "confirmations": sealed.map_or(0, |(_, position, count)| count.saturating_sub(position)),
        "transaction": transaction.map(|index| &transactions[index]),
        "events": events
            .into_iter()
            .map(|(index, event)| {
                let mut value = json!(event);
                value["index"] = json!(in_block(index));
                value
            })
            .collect::<Vec<_>>(),
    }))
}

/// The hashes `block` seals: each transaction's id and the hashes its events
/// carry.
fn block_hashes(block: &Block) -> impl Iterator<Item = String> + '_ {
    block
        .transactions
        .iter()
        .filter_map(|transaction| transaction.id().ok())
        .chain(block.events.iter().flat_map(event_hashes))
}

/// The hashes an event carries, in lowercase: its `tx_hash` (the transfer it
/// records), the `action_hash` of the signed request it seals (`auth`) and,
/// for a `NetworkFee` record, that of the action that paid it.
fn event_hashes(event: &ChainEvent) -> impl Iterator<Item = String> {
    #[derive(Deserialize)]
    struct Sealed {
        action_hash: String,
    }
    let auth = event
        .attributes
        .get("auth")
        .and_then(|auth| serde_json::from_str::<Sealed>(auth).ok())
        .map(|auth| auth.action_hash);
    let paid = (event.event_type == fee::EVENT_TYPE)
        .then(|| event.attributes.get("action_hash").cloned())
        .flatten();
    event
        .tx_hash
        .clone()
        .into_iter()
        .chain(auth)
        .chain(paid)
        .map(|hash| hash.trim().to_ascii_lowercase())
}

fn decode(hash: &str) -> Option<[u8; 32]> {
    let mut bytes = [0_u8; 32];
    hex::decode_to_slice(hash, &mut bytes).ok()?;
    Some(bytes)
}

/// `GET /accounts/top?limit=&offset=`: every account the ledger verified,
/// system addresses included (each with its `kind`), by total balance, then
/// address; `limit` 50 by default and at most 100. `locked_ants` are the
/// coins still vesting at `now_ms` (AIP-2), `spendable_ants` the rest of the
/// balance, as `/supply` counts them; `validator` marks the fee recipients
/// (`miners`) of the last block, `tip`.
pub fn top_accounts_json(
    ledger: &LedgerVerifier,
    chain_id: &str,
    tip: Option<&Block>,
    now_ms: i64,
    limit: Option<&str>,
    offset: Option<&str>,
) -> Result<Value> {
    let limit = whole_number("limit", limit)?
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let offset = whole_number("offset", offset)?.unwrap_or(0);
    let mut accounts: Vec<&AccountState> = ledger.accounts().values().collect();
    accounts.sort_by(|a, b| {
        b.ants_balance
            .cmp(&a.ants_balance)
            .then_with(|| a.address.cmp(&b.address))
    });
    let seats = validator_set::bootstrap_seats(chain_id);
    let miners = tip.map_or(&[][..], |block| block.miners.as_slice());
    let page: Vec<Value> = accounts
        .iter()
        .enumerate()
        .skip(offset)
        .take(limit)
        .map(|(rank, account)| {
            let locked = ledger
                .unlocks(&account.address, now_ms, account.ants_balance)
                .map_or(0, |unlocks| vesting::sum(&unlocks));
            json!({
                "rank": rank + 1,
                "address": account.address,
                "kind": account_kind(&account.address, &seats),
                "ants_balance": account.ants_balance,
                "spendable_ants": account.ants_balance.saturating_sub(locked),
                "locked_ants": locked,
                "sessions": account.sessions,
                "validator": miners.contains(&account.address),
            })
        })
        .collect();
    Ok(json!({
        "chain_id": chain_id,
        "height": tip.map(|block| block.block_height),
        "total": accounts.len(),
        "offset": offset,
        "limit": limit,
        "accounts": page,
    }))
}

/// A key's `wallet`, a `bootstrap_seat`, or a system address that no key
/// controls.
fn account_kind(address: &str, seats: &[String]) -> &'static str {
    match address {
        SYSTEM_FEE_RESERVE_ADDRESS => "fee_reserve",
        BRIDGE_TREASURY_ADDRESS => "bridge_treasury",
        htlc::ESCROW_ADDRESS => "htlc_escrow",
        domain::ESCROW_ADDRESS => "ant_market_escrow",
        _ if seats.iter().any(|seat| seat == address) => "bootstrap_seat",
        _ if is_valid_anet_wallet(address) => "wallet",
        _ => "other",
    }
}

fn whole_number(key: &str, value: Option<&str>) -> Result<Option<usize>> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(value) => value
            .parse()
            .map(Some)
            .map_err(|_| anyhow!("{key} must be a whole number")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone};

    use super::*;
    use crate::transaction::{sign_action_for_test, sign_transfer_for_test};

    const CHAIN: &str = "anet-index-test";
    const KEY: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const TO: &str = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA";

    fn block(at: DateTime<Utc>, transactions: Vec<Transaction>, events: Vec<ChainEvent>) -> Block {
        Block::new(
            7,
            at,
            at + Duration::seconds(2),
            "linked-by-caller".to_owned(),
            transactions,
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
    }

    fn day(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, hour, 0, 0).unwrap()
    }

    /// A signed transfer and the event that records it, a migration sweep
    /// (unsigned: its id is the hash of its JSON), a signed ANRC-20 operation
    /// and a DEX swap that only its `NetworkFee` record identifies (before
    /// AIP-4).
    #[test]
    fn every_hash_a_block_seals_finds_its_records() {
        let signed = sign_transfer_for_test(KEY, TO, 1_000, 25_000, 1, CHAIN);
        let mut sweep = signed.clone();
        (sweep.tx_type, sweep.memo) = ("migration_sweep".into(), format!("migration:resweep:{TO}"));
        (sweep.nonce, sweep.fee_ants) = (0, crate::transaction::MIN_FEE_ANTS);
        (sweep.tx_hash, sweep.signature) = (String::new(), String::new());
        let auth = sign_action_for_test(KEY, "anrc20_transfer", 7, day(1, 0), CHAIN, json!({}));
        let swap = "AB".repeat(32);
        let sealed = block(
            day(1, 0),
            vec![signed.clone(), sweep.clone()],
            vec![
                ChainEvent::new("TokenTransferred").with_tx_hash(&signed.tx_hash),
                ChainEvent::new("TokenTransferred")
                    .attr("op", "transfer")
                    .attr("auth", serde_json::to_string(&auth).unwrap()),
                ChainEvent::new("SwapExecuted"),
                ChainEvent::new(fee::EVENT_TYPE)
                    .attr("action_hash", &swap)
                    .attr("fee_ants", 25_000),
            ],
        );
        let mut index = ChainIndex::default();
        index.index(0, &block(day(1, 0) - Duration::hours(1), vec![], vec![]), 0);
        index.index(1, &sealed, 2);
        // A hash sealed again later keeps its first block.
        index.index(2, &sealed, 0);
        assert_eq!(index.hash_count(), 4);
        let find = |hash: &str| {
            let hash = hash.to_ascii_lowercase();
            sealed_json(&hash, &sealed, index.position(&hash)?, index.block_count())
        };

        let transfer = find(&signed.tx_hash).unwrap();
        assert_eq!(transfer["kind"], "transaction");
        assert_eq!(transfer["status"], "confirmed");
        assert_eq!(
            (&transfer["block_position"], &transfer["index"]),
            (&json!(1), &json!(0))
        );
        assert_eq!(transfer["confirmations"], 2);
        assert_eq!(transfer["block_time"], json!(sealed.epoch_end));
        assert_eq!(transfer["transaction"]["tx_hash"], json!(signed.tx_hash));
        assert_eq!(transfer["events"][0]["index"], 0);
        assert_eq!(transfer["events"].as_array().unwrap().len(), 1);

        let unsigned = find(&sweep.id().unwrap()).unwrap();
        assert_eq!(
            (&unsigned["kind"], &unsigned["index"]),
            (&json!("transaction"), &json!(1))
        );
        assert_eq!(unsigned["events"], json!([]));

        let action = find(&auth.action_hash).unwrap();
        assert_eq!(action["kind"], "action");
        assert_eq!(action["transaction"], Value::Null);
        assert_eq!(action["index"], 1);
        assert_eq!(action["events"][0]["attributes"]["op"], "transfer");

        let fee_only = find(&swap).unwrap();
        assert_eq!(
            (&fee_only["kind"], &fee_only["index"]),
            (&json!("action"), &json!(3))
        );
        assert_eq!(fee_only["events"][0]["event_type"], fee::EVENT_TYPE);

        assert_eq!(find(&"cd".repeat(32)), None);
    }

    /// The index over a downloaded history (`ANET_VERIFY_DIR`, as
    /// `sync::tests::verify_downloaded_history`): the ledger reports what a
    /// replay without the index reports, every hash of every block is found
    /// in the block that first seals it, and the days add up to the chain.
    /// `ANET_VERIFY_DIR=dir cargo test --release -- --ignored index_downloaded_history --nocapture`
    #[test]
    #[ignore]
    fn index_downloaded_history() {
        let dir = std::env::var("ANET_VERIFY_DIR").expect("set ANET_VERIFY_DIR");
        let (head, blocks) =
            crate::sync::read_history(std::path::Path::new(&dir)).expect("downloaded history");
        let started = std::time::Instant::now();
        let mut plain = LedgerVerifier::new(&head.chain_id);
        for (position, block) in blocks.iter().enumerate() {
            plain.apply(position as u64, block).unwrap();
        }
        let verified = started.elapsed();
        let started = std::time::Instant::now();
        let (mut ledger, mut index) = (LedgerVerifier::new(&head.chain_id), ChainIndex::default());
        for (position, block) in blocks.iter().enumerate() {
            index
                .apply_verified(&mut ledger, position as u64, block)
                .unwrap_or_else(|error| panic!("position {position}: {error:#}"));
        }
        let indexed = started.elapsed();
        let report = |ledger: &LedgerVerifier| serde_json::to_value(ledger.report()).unwrap();
        assert_eq!(report(&ledger), report(&plain));

        let count = blocks.len() as u64;
        assert_eq!(index.block_count(), count);
        for (position, block) in blocks.iter().enumerate() {
            for hash in block_hashes(block).filter(|hash| decode(hash).is_some()) {
                let first = index.position(&hash).expect("indexed");
                assert!(first <= position as u64);
                let found = sealed_json(&hash, &blocks[first as usize], first, count);
                assert_eq!(found.expect("in its block")["block_position"], first);
            }
        }
        let sum = |field: fn(&DayTotals) -> u64| index.days.values().map(field).sum::<u64>();
        let chain = |field: fn(&Block) -> u64| blocks.iter().map(field).sum::<u64>();
        assert_eq!(sum(|day| day.blocks), count);
        assert_eq!(
            sum(|day| day.transactions),
            chain(|block| block.transactions.len() as u64)
        );
        assert_eq!(
            sum(|day| day.events),
            chain(|block| block.events.len() as u64)
        );
        assert_eq!(
            sum(|day| day.fees_ants),
            chain(|block| block.total_fees_ants)
        );
        assert_eq!(sum(|day| day.new_accounts), ledger.accounts().len() as u64);
        println!(
            "{count} blocks: ledger alone {verified:?}, with the index {indexed:?}; {} hashes \
             (table capacity {}), {} days; last days {}",
            index.hash_count(),
            index.positions.capacity(),
            index.days.len(),
            index
                .daily_json(&head.chain_id, head.tip_height, Some("3"))
                .unwrap()["days"]
        );
    }

    #[test]
    fn a_record_the_producer_queued_is_pending_without_a_block() {
        let signed = sign_transfer_for_test(KEY, TO, 1_000, 25_000, 1, CHAIN);
        let auth = sign_action_for_test(KEY, "nft_identity", 3, day(1, 0), CHAIN, json!({}));
        let claim =
            ChainEvent::new("NftIdentity").attr("auth", serde_json::to_string(&auth).unwrap());
        let queued = |hash: &str| pending_json(hash, &[signed.clone()], &[claim.clone()]);

        let transfer = queued(&signed.tx_hash).unwrap();
        assert_eq!(transfer["status"], "pending");
        assert_eq!(transfer["kind"], "transaction");
        assert_eq!(
            (
                &transfer["block_height"],
                &transfer["index"],
                &transfer["confirmations"]
            ),
            (&Value::Null, &Value::Null, &json!(0))
        );
        let action = queued(&auth.action_hash).unwrap();
        assert_eq!(
            (&action["kind"], &action["events"][0]["index"]),
            (&json!("action"), &Value::Null)
        );
        assert_eq!(queued(&"cd".repeat(32)), None);
    }

    #[test]
    fn a_day_is_complete_once_a_block_of_a_later_day_is_indexed() {
        let mut index = ChainIndex::default();
        let none = index.daily_json(CHAIN, None, None).unwrap();
        assert_eq!(
            (&none["days"], &none["complete_days"]),
            (&json!([]), &json!(0))
        );

        let transfer = sign_transfer_for_test(KEY, TO, 1_000, 25_000, 1, CHAIN);
        let paid = ChainEvent::new(fee::EVENT_TYPE).attr("fee_ants", 25_000);
        index.index(0, &block(day(18, 1), vec![], vec![]), 3);
        index.index(1, &block(day(18, 23), vec![transfer], vec![paid]), 1);
        index.index(2, &block(day(20, 5), vec![], vec![]), 0);

        let stats = index.daily_json(CHAIN, Some(2), None).unwrap();
        assert_eq!(
            stats["block_time"],
            json!(day(20, 5) + Duration::seconds(2))
        );
        assert_eq!(stats["complete_days"], 2);
        // From the first block's day on; the 19th had no block.
        assert_eq!(
            stats["days"],
            json!([
                {"date": "2026-12-18", "complete": true, "blocks": 2, "transactions": 1,
                 "events": 1, "fees_ants": 50_000, "new_accounts": 4},
                {"date": "2026-12-19", "complete": true, "blocks": 0, "transactions": 0,
                 "events": 0, "fees_ants": 0, "new_accounts": 0},
                {"date": "2026-12-20", "complete": false, "blocks": 1, "transactions": 0,
                 "events": 0, "fees_ants": 0, "new_accounts": 0},
            ])
        );
        let last = |days: &str| index.daily_json(CHAIN, Some(2), Some(days)).unwrap();
        assert_eq!(last("2")["days"][0]["date"], "2026-12-19");
        assert_eq!(
            (&last("0")["days"][0]["date"], &last("0")["complete_days"]),
            (&json!("2026-12-20"), &json!(0))
        );
        assert_eq!(last("1000")["days"].as_array().unwrap().len(), 3);
        assert!(index.daily_json(CHAIN, None, Some("week")).is_err());
    }
}
