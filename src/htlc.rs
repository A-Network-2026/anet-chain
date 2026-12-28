//! AIP-5 (`docs/aips/aip-5.md`): hash time-locked transfers for P2P atomic
//! swaps.
//!
//! From the activation height any wallet may lock native ANET to a recipient
//! under a SHA-256 hashlock until a block height
//! (`htlc_lock`, a signed request that pays the network fee). Before that
//! height anyone may claim the lock for its recipient with the 32-byte
//! preimage; from it anyone may refund it to its sender. The coins wait in one
//! escrow account that always holds exactly the open locks, and coins still
//! vesting keep their unlock times through it (AIP-2, `vesting`). Validity
//! depends only on the height of the block that seals an operation, never on
//! time, so an operation the producer accepts stays valid until it is sealed.
//! The producer and every follower run these rules on the same records.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{
    activation::{self, is_session_eligible, MIN_SESSIONS_FOR_ANET},
    block::Block,
    domain::Payment,
    events::ChainEvent,
    fee,
    ledger::{payload_str, payload_u64},
    state::AccountState,
    transaction::{
        canonical_json_string, is_valid_anet_wallet, verify_signed_action_authorization,
        SignedActionAuthorization,
    },
    vesting,
};

/// The signed request that opens a lock; it pays the network fee.
pub const ROUTE: &str = "htlc_lock";
pub const LOCK_EVENT: &str = "HtlcLocked";
pub const CLAIM_EVENT: &str = "HtlcClaimed";
pub const REFUND_EVENT: &str = "HtlcRefunded";
/// Keyless pseudo-account holding the coins of every open lock. It is not a
/// valid wallet address, so no transfer can reach it and nobody can sign for
/// it.
pub const ESCROW_ADDRESS: &str = "__htlc_escrow__";
/// A lock expires 12 to 2,016 blocks after the block that seals it.
pub const MIN_EXPIRY_BLOCKS: u64 = 12;
pub const MAX_EXPIRY_BLOCKS: u64 = 2_016;
/// Largest signed `counter` (canonical JSON).
pub const MAX_COUNTER_BYTES: usize = 512;
const OPEN: &str = "open";
const CLAIMED: &str = "claimed";
const REFUNDED: &str = "refunded";
const DEFAULT_PAGE_LIMIT: usize = 100;
const MAX_PAGE_LIMIT: usize = 500;

struct Activation {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change.
const ACTIVATIONS: &[Activation] = &[Activation {
    chain_id: activation::CHAIN_ID,
    height: 60_000,
}];

#[cfg(test)]
pub const TEST_HEIGHT: u64 = 10;

/// First block height governed by AIP-5. Chains without a published height
/// (devnets) may set `ANET_TEST_AIP5_HEIGHT`; mainnet and every chain with a
/// published amendment ignore it. Unit tests activate it on the fee and AIP-2
/// test chains.
pub fn activation_height(chain_id: &str) -> Option<u64> {
    #[cfg(test)]
    if chain_id == fee::TEST_CHAIN || chain_id == vesting::TEST_CHAIN {
        return Some(TEST_HEIGHT);
    }
    if let Some(entry) = ACTIVATIONS.iter().find(|entry| entry.chain_id == chain_id) {
        return Some(entry.height);
    }
    if chain_id == activation::CHAIN_ID || fee::is_published(chain_id) {
        return None;
    }
    std::env::var("ANET_TEST_AIP5_HEIGHT")
        .ok()
        .and_then(|value| value.trim().parse().ok())
}

pub fn is_active(chain_id: &str, height: u64) -> bool {
    activation_height(chain_id).is_some_and(|start| height >= start)
}

/// Producer policy (owner decision, 28 December 2026), not a consensus rule: while any lock is
/// open, the producer seals a block at least every `HEARTBEAT_SECONDS`, so expiry heights keep
/// pace with time when there is no other work. Followers accept these blocks like any other.
pub const HEARTBEAT_SECONDS: i64 = 300;

/// Whether the producer owes a heartbeat block now (see `HEARTBEAT_SECONDS`).
pub fn heartbeat_due(
    open_locks: bool,
    last_epoch_end: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    open_locks && last_epoch_end.is_some_and(|end| (now - end).num_seconds() >= HEARTBEAT_SECONDS)
}

/// What the routes answer for the block at `height` before the activation
/// height.
pub fn check_active(chain_id: &str, height: u64) -> Result<()> {
    match activation_height(chain_id) {
        Some(start) if height >= start => Ok(()),
        Some(start) => bail!(
            "AIP-5 (hash time-locked transfers) is not active yet: it activates at block {start}"
        ),
        None => bail!("AIP-5 (hash time-locked transfers) is not active on this chain"),
    }
}

/// Every node, on every block: no HTLC record below the activation height.
pub fn check_block(chain_id: &str, block: &Block) -> Result<()> {
    if !is_active(chain_id, block.block_height) && block.events.iter().any(is_record) {
        bail!(
            "block {} seals an HTLC record before AIP-5 activates",
            block.block_height
        );
    }
    Ok(())
}

pub fn is_record(event: &ChainEvent) -> bool {
    matches!(
        event.event_type.as_str(),
        LOCK_EVENT | CLAIM_EVENT | REFUND_EVENT
    )
}

/// A lock opened by a sealed (or, on the producer, accepted) `htlc_lock`
/// request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lock {
    /// The `action_hash` of the signed request.
    pub id: String,
    pub sender: String,
    pub recipient: String,
    pub amount_ants: u64,
    /// SHA-256 of the 32-byte secret, 64 lowercase hex characters.
    pub hashlock: String,
    /// The first block that can no longer claim the lock, and can refund it.
    pub expiry_height: u64,
    /// The producer accepts no claim after this time (RFC 3339, as signed).
    pub deadline: Option<String>,
    /// Signed metadata binding the lock to the other chain; not interpreted.
    pub counter: Option<Value>,
    /// `open`, `claimed` or `refunded`.
    pub status: &'static str,
    /// The block that seals the lock.
    pub locked_height: u64,
    /// The block that seals its claim or refund.
    pub settled_height: Option<u64>,
    /// The secret, once claimed (64 lowercase hex characters).
    pub preimage: Option<String>,
}

/// A lock as the RPC reports it.
#[derive(Debug, Clone, Serialize)]
pub struct LockView {
    #[serde(flatten)]
    pub lock: Lock,
    /// AIP-2, once active: the ANTS of the lock still vesting, earliest
    /// first. They keep these unlock times in the wallet the lock pays.
    pub unlocks: Option<Vec<vesting::Unlock>>,
    /// Producer only: an accepted operation on this lock awaits sealing.
    pub pending: bool,
}

impl LockView {
    /// Producer policy, not a consensus rule: while an operation on the lock
    /// awaits sealing, a claim's secret is not shown. A restart forgets an
    /// unsealed claim, and its deadline may pass before it can be sent again;
    /// a secret shown before the seal could then pay the other chain while
    /// this claim never seals. Once sealed it shows, as on every follower.
    pub fn new(lock: &Lock, unlocks: Option<Vec<vesting::Unlock>>, pending: bool) -> Self {
        let mut lock = lock.clone();
        if pending {
            lock.preimage = None;
        }
        Self {
            lock,
            unlocks,
            pending,
        }
    }
}

/// SHA-256 hex digests: hashlocks, preimages and lock ids, as sealed.
fn is_hex32(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A 32-byte value as a request may give it (64 hex characters of either
/// case, optionally after `0x`), as it is stored and sealed: 64 lowercase hex
/// characters. Any other length is refused: the BNB Chain contract takes the
/// preimage as a `bytes32`, so a secret of another length could claim on
/// Layer 1 but never on BNB Chain.
pub fn normalize_hex32(text: &str) -> Option<String> {
    let text = text.trim();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    (digits.len() == 64 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| digits.to_ascii_lowercase())
}

pub fn deadline_time(deadline: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(deadline)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// A signed field left out when it is null.
fn optional<'p>(payload: &'p Value, key: &str) -> Option<&'p Value> {
    payload.get(key).filter(|value| !value.is_null())
}

/// Producer policy, not a consensus rule (followers never read a clock): a
/// claim requested at or after the deadline the sender signed is refused, so
/// a Layer 1 that stalls cannot let a buyer claim once the payment on the
/// other chain may be refunded. Such a lock waits for its expiry height.
pub fn check_deadline(lock: &Lock, now: DateTime<Utc>) -> Result<()> {
    match lock.deadline.as_deref() {
        Some(deadline) if deadline_time(deadline).is_none_or(|deadline| now >= deadline) => {
            bail!(
                "the lock's deadline {deadline} has passed; it can only be refunded at its expiry height {}",
                lock.expiry_height
            )
        }
        _ => Ok(()),
    }
}

/// Producer policy from 0.12.3 (owner directive of 28 December 2026), not a consensus rule: a
/// producer that stopped sealing while staying up (a database outage, a paused host) keeps the
/// claims it accepted and would seal them on resuming, possibly after the BNB Chain timelock the
/// deadline protects. It never seals a claim this long after its lock's deadline: it exits instead,
/// and the restart drops every unsealed operation, so the lock refunds at its expiry height. Blocks
/// seal within seconds of a claim, so a claim accepted before its deadline is never this late
/// unless block production stopped.
pub const LATE_CLAIM_SECONDS: i64 = 300;

/// Whether a claim on `lock` still unsealed at `now` is too late to seal (`LATE_CLAIM_SECONDS`).
pub fn claim_too_late(lock: &Lock, now: DateTime<Utc>) -> bool {
    check_deadline(lock, now - chrono::Duration::seconds(LATE_CLAIM_SECONDS)).is_err()
}

/// Producer: whether the block can fund a lock of `amount` ANTS by a sender
/// with `free` ANTS beyond its `queued` transfers, `locked` of its ANTS still
/// vesting (AIP-2). Queued transfers spend unlocked coins first, and what
/// they leave may be locked for any wallet; coins still vesting only for an
/// `eligible` one (1,000 sessions), and only with no transfer queued: the
/// lock's block spends the unlocked coins on the lock first, and the
/// transfers were accepted on them.
pub fn check_funds(amount: u64, free: u64, queued: u64, locked: u64, eligible: bool) -> Result<()> {
    if free < amount {
        bail!(
            "insufficient ANET balance: this lock needs {amount} ANTS beyond your queued transfers"
        );
    }
    let unlocked = free.saturating_sub(locked);
    if amount > unlocked && !eligible {
        bail!(
            "this lock needs {amount} ANTS and {unlocked} ANTS are unlocked beyond your queued transfers; ANET still vesting can be locked only to a wallet with at least {MIN_SESSIONS_FOR_ANET} sessions (AIP-2)"
        );
    }
    if amount > unlocked && queued > 0 {
        bail!("this lock needs ANET still vesting, and your queued transfers were accepted on your unlocked ANET: lock it once they are sealed");
    }
    Ok(())
}

/// The lock that the signed `htlc_lock` request `auth` of `wallet` opens when
/// the block at `height` seals it.
pub fn check_request(auth: &SignedActionAuthorization, wallet: &str, height: u64) -> Result<Lock> {
    let payload = &auth.payload;
    if payload_str(payload, "route") != Some(ROUTE)
        || payload_str(payload, "wallet") != Some(wallet)
    {
        bail!("the request must be signed for {ROUTE} by the wallet that locks");
    }
    let recipient = payload_str(payload, "recipient").unwrap_or("");
    if !is_valid_anet_wallet(recipient) || recipient == wallet {
        bail!("recipient must be another valid ANET wallet");
    }
    let amount_ants = payload_u64(payload, "amount_ants")
        .filter(|ants| *ants > 0)
        .ok_or_else(|| anyhow!("amount_ants must be greater than zero"))?;
    let hashlock = payload_str(payload, "hashlock")
        .filter(|hashlock| is_hex32(hashlock) && hashlock.bytes().any(|byte| byte != b'0'))
        .ok_or_else(|| {
            anyhow!("hashlock must be the SHA-256 of the 32-byte secret: 64 lowercase hex characters, not all zero")
        })?;
    let expiry_height = payload
        .get("expiry_height")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("expiry_height must be a block height"))?;
    let (earliest, latest) = (
        height.saturating_add(MIN_EXPIRY_BLOCKS),
        height.saturating_add(MAX_EXPIRY_BLOCKS),
    );
    if !(earliest..=latest).contains(&expiry_height) {
        bail!("expiry_height must be between {earliest} and {latest}: {MIN_EXPIRY_BLOCKS} to {MAX_EXPIRY_BLOCKS} blocks after block {height}, which seals the lock");
    }
    let deadline = optional(payload, "deadline")
        .map(|deadline| {
            deadline
                .as_str()
                .filter(|deadline| deadline_time(deadline).is_some())
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("deadline must be an RFC 3339 time"))
        })
        .transpose()?;
    let counter = optional(payload, "counter").cloned();
    if let Some(counter) = &counter {
        if !counter.is_object() || canonical_json_string(counter)?.len() > MAX_COUNTER_BYTES {
            bail!("counter must be a JSON object of at most {MAX_COUNTER_BYTES} bytes");
        }
    }
    Ok(Lock {
        id: auth.action_hash.trim().to_ascii_lowercase(),
        sender: wallet.to_owned(),
        recipient: recipient.to_owned(),
        amount_ants,
        hashlock: hashlock.to_owned(),
        expiry_height,
        deadline,
        counter,
        status: OPEN,
        locked_height: height,
        settled_height: None,
        preimage: None,
    })
}

/// The `HtlcLocked` record the producer seals for `lock`, with the signed
/// request `auth` that opened it.
pub fn lock_event(lock: &Lock, auth: &SignedActionAuthorization) -> Result<ChainEvent> {
    Ok(ChainEvent::new(LOCK_EVENT)
        .attr("id", &lock.id)
        .attr("sender", &lock.sender)
        .attr("recipient", &lock.recipient)
        .attr("amount_ants", lock.amount_ants)
        .attr("hashlock", &lock.hashlock)
        .attr("expiry_height", lock.expiry_height)
        .attr("auth", canonical_json_string(&serde_json::to_value(auth)?)?))
}

pub fn claim_event(lock: &Lock, preimage: &str) -> ChainEvent {
    ChainEvent::new(CLAIM_EVENT)
        .attr("id", &lock.id)
        .attr("preimage", preimage)
        .attr("recipient", &lock.recipient)
        .attr("amount_ants", lock.amount_ants)
}

pub fn refund_event(lock: &Lock) -> ChainEvent {
    ChainEvent::new(REFUND_EVENT)
        .attr("id", &lock.id)
        .attr("sender", &lock.sender)
        .attr("amount_ants", lock.amount_ants)
}

/// The ANET an HTLC record moves: a lock from its sender into the escrow, a
/// claim from the escrow to the recipient, a refund back to the sender.
pub fn sealed_payment(event: &ChainEvent) -> Result<Payment> {
    let attr = |key: &str| {
        event
            .attributes
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow!("{} record has no {key}", event.event_type))
    };
    let escrow = ESCROW_ADDRESS.to_owned();
    let (from, to) = match event.event_type.as_str() {
        LOCK_EVENT => (attr("sender")?, escrow),
        CLAIM_EVENT => (escrow, attr("recipient")?),
        REFUND_EVENT => (escrow, attr("sender")?),
        other => bail!("{other} is not an HTLC record"),
    };
    let amount_ants = attr("amount_ants")?
        .parse()
        .map_err(|_| anyhow!("{} record has no valid amount_ants", event.event_type))?;
    Ok(Payment {
        from,
        to,
        amount_ants,
    })
}

/// The locks, including (on the producer) operations accepted but not yet
/// sealed.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    locks: HashMap<String, Lock>,
}

impl Registry {
    pub fn get(&self, id: &str) -> Option<&Lock> {
        self.locks.get(id)
    }

    /// ANTS the open locks hold in escrow.
    pub fn escrow_total(&self) -> u128 {
        self.locks
            .values()
            .filter(|lock| lock.status == OPEN)
            .map(|lock| u128::from(lock.amount_ants))
            .sum()
    }

    /// Whether any lock is open.
    pub fn has_open(&self) -> bool {
        self.locks.values().any(|lock| lock.status == OPEN)
    }

    /// The locks `wallet` sends or receives, with `status`, newest first.
    pub fn list(&self, wallet: Option<&str>, status: Option<&str>) -> Vec<&Lock> {
        let mut locks: Vec<&Lock> = self
            .locks
            .values()
            .filter(|lock| wallet.is_none_or(|w| lock.sender == w || lock.recipient == w))
            .filter(|lock| status.is_none_or(|status| lock.status == status))
            .collect();
        locks.sort_by(|a, b| {
            b.locked_height
                .cmp(&a.locked_height)
                .then_with(|| a.id.cmp(&b.id))
        });
        locks
    }

    pub fn open(&mut self, lock: Lock) -> Result<()> {
        if self.locks.contains_key(&lock.id) {
            bail!("HTLC {} already exists", lock.id);
        }
        self.locks.insert(lock.id.clone(), lock);
        Ok(())
    }

    /// The open lock `id`, sealed before the block at `height`.
    fn open_lock(&self, id: &str, height: u64) -> Result<&Lock> {
        let lock = self
            .locks
            .get(id)
            .ok_or_else(|| anyhow!("HTLC {id} does not exist"))?;
        if lock.status != OPEN {
            bail!("HTLC {id} is already {}", lock.status);
        }
        if lock.locked_height >= height {
            bail!(
                "HTLC {id} is not sealed yet: it settles from block {}",
                lock.locked_height + 1
            );
        }
        Ok(lock)
    }

    /// The lock that `preimage` claims in the block at `height`. The preimage
    /// is exactly the 32-byte secret, as 64 lowercase hex characters
    /// (`normalize_hex32`), and its SHA-256 is the hashlock: the BNB Chain
    /// contract takes it as a `bytes32` and checks `sha256` of those 32 bytes.
    pub fn check_claim(&self, id: &str, preimage: &str, height: u64) -> Result<&Lock> {
        let lock = self.open_lock(id, height)?;
        if height >= lock.expiry_height {
            bail!(
                "HTLC {id} expired at block {}: it can only be refunded",
                lock.expiry_height
            );
        }
        let secret = Some(preimage)
            .filter(|preimage| is_hex32(preimage))
            .and_then(|preimage| hex::decode(preimage).ok())
            .ok_or_else(|| {
                anyhow!("preimage must be the 32-byte secret: exactly 64 hex characters")
            })?;
        if hex::encode(Sha256::digest(secret)) != lock.hashlock {
            bail!("the preimage does not match the hashlock of HTLC {id}");
        }
        Ok(lock)
    }

    /// The lock refunded in the block at `height`.
    pub fn check_refund(&self, id: &str, height: u64) -> Result<&Lock> {
        let lock = self.open_lock(id, height)?;
        if height < lock.expiry_height {
            bail!(
                "HTLC {id} can be refunded from block {}",
                lock.expiry_height
            );
        }
        Ok(lock)
    }

    /// Settles the lock `id` in the block at `height`: claimed with
    /// `preimage`, or refunded.
    pub fn settle(&mut self, id: &str, height: u64, preimage: Option<&str>) {
        if let Some(lock) = self.locks.get_mut(id) {
            lock.status = if preimage.is_some() {
                CLAIMED
            } else {
                REFUNDED
            };
            lock.settled_height = Some(height);
            lock.preimage = preimage.map(str::to_owned);
        }
    }

    /// Re-checks a sealed HTLC record of the block at `height` and applies
    /// it. A lock must carry its sender's valid signed request; any wallet
    /// may lock (White Paper v6.0), and the vesting ledger keeps coins still
    /// vesting for recipients with 1,000 sessions. Returns the signer and
    /// nonce, which must be above the last one sealed for the route.
    pub fn apply_sealed(
        &mut self,
        event: &ChainEvent,
        chain_id: &str,
        height: u64,
    ) -> Result<Option<(String, u64)>> {
        let attr = |key: &str| event.attributes.get(key).map_or("", String::as_str);
        match event.event_type.as_str() {
            LOCK_EVENT => {
                let auth: SignedActionAuthorization = serde_json::from_str(attr("auth"))
                    .context("the signed request of an HTLC lock is not valid JSON")?;
                let signer = verify_signed_action_authorization(ROUTE, &auth, chain_id)?;
                let lock = check_request(&auth, &signer, height)?;
                if lock_event(&lock, &auth)?.attributes != event.attributes {
                    bail!(
                        "the HTLC lock {} does not match the request {signer} signed",
                        lock.id
                    );
                }
                self.open(lock)?;
                Ok(Some((signer, auth.nonce)))
            }
            CLAIM_EVENT => {
                let (id, preimage) = (attr("id"), attr("preimage"));
                let lock = self.check_claim(id, preimage, height)?;
                if claim_event(lock, preimage).attributes != event.attributes {
                    bail!("the claim of HTLC {id} does not match the lock");
                }
                self.settle(id, height, Some(preimage));
                Ok(None)
            }
            REFUND_EVENT => {
                let id = attr("id");
                let lock = self.check_refund(id, height)?;
                if refund_event(lock).attributes != event.attributes {
                    bail!("the refund of HTLC {id} does not match the lock");
                }
                self.settle(id, height, None);
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}

/// The filters of `GET /htlc`: a valid wallet and a status, both optional.
pub fn list_filters(
    wallet: Option<&str>,
    status: Option<&str>,
) -> Result<(Option<String>, Option<&'static str>)> {
    let wallet = wallet
        .map(|wallet| wallet.trim().to_uppercase())
        .filter(|wallet| !wallet.is_empty());
    if wallet.as_deref().is_some_and(|w| !is_valid_anet_wallet(w)) {
        bail!("wallet must be a valid ANET wallet address");
    }
    let status = match status.map(str::trim).filter(|status| !status.is_empty()) {
        None => None,
        Some(status) => Some(
            [OPEN, CLAIMED, REFUNDED]
                .into_iter()
                .find(|known| *known == status)
                .ok_or_else(|| anyhow!("status must be open, claimed or refunded"))?,
        ),
    };
    Ok((wallet, status))
}

/// `GET /htlc`, on the producer and on followers.
pub fn list_json(wallet: Option<&str>, status: Option<&str>, locks: Vec<LockView>) -> Value {
    json!({ "wallet": wallet, "status": status, "locks": locks })
}

/// `GET /accounts/eligible`: the wallets with 1,000 sealed sessions (their
/// mining rewards activate), by sessions descending then address, each with its ANTS, its
/// unlocked ANTS (AIP-2, once active) and whether it is a bootstrap seat;
/// paged by `offset` and `limit` (100 by default, at most 500).
pub fn eligible_json(
    accounts: &HashMap<String, AccountState>,
    seats: &[String],
    unlocked: &dyn Fn(&AccountState) -> Option<u64>,
    offset: Option<&str>,
    limit: Option<&str>,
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
    let limit = number("limit", limit)?
        .unwrap_or(DEFAULT_PAGE_LIMIT)
        .clamp(1, MAX_PAGE_LIMIT);
    let mut eligible: Vec<&AccountState> = accounts
        .values()
        .filter(|account| {
            is_session_eligible(account.sessions) && is_valid_anet_wallet(&account.address)
        })
        .collect();
    eligible.sort_by(|a, b| {
        b.sessions
            .cmp(&a.sessions)
            .then_with(|| a.address.cmp(&b.address))
    });
    let page: Vec<Value> = eligible
        .iter()
        .skip(offset)
        .take(limit)
        .map(|account| {
            json!({
                "address": account.address,
                "sessions": account.sessions,
                "ants_balance": account.ants_balance,
                "unlocked_ants": unlocked(account),
                "is_bootstrap": seats.contains(&account.address),
            })
        })
        .collect();
    Ok(json!({
        "threshold_sessions": MIN_SESSIONS_FOR_ANET,
        "total": eligible.len(),
        "offset": offset,
        "limit": limit,
        "accounts": page,
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone, Utc};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::{
        fee::{self, FIXED_NETWORK_FEE_ANTS as FEE},
        ledger::LedgerVerifier,
        state,
        transaction::sign_action_for_test,
    };

    const CHAIN: &str = fee::TEST_CHAIN;
    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const KEY_C: &str = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2";
    const ANET: u64 = 100_000_000;
    const SECRET: [u8; 32] = [0x5a; 32];

    fn wallet(key: &str) -> String {
        sign_action_for_test(key, "probe", 1, Utc::now(), CHAIN, json!({})).wallet
    }

    fn hashlock(secret: &[u8]) -> String {
        hex::encode(Sha256::digest(secret))
    }

    /// The request a seller signs: `amount_ants` to `recipient`, expiring 12
    /// blocks after `height`.
    fn offer(recipient: &str, height: u64, amount_ants: u64) -> Value {
        json!({
            "recipient": recipient,
            "amount_ants": amount_ants.to_string(),
            "hashlock": hashlock(&SECRET),
            "expiry_height": height + MIN_EXPIRY_BLOCKS,
            "deadline": "2030-01-01T00:00:00Z",
            "counter": {"chain": "bsc", "contract": format!("0x{}", "ab".repeat(20)), "id": "7"},
        })
    }

    /// Seals blocks as `NodeState` does: an operation changes `accounts` and
    /// records its events; the block then splits its fees and lists every
    /// account that differs from the last block. It checks nothing, so tests
    /// can seal what an honest producer refuses.
    #[derive(Clone)]
    struct Producer {
        height: u64,
        accounts: HashMap<String, AccountState>,
        sealed: HashMap<String, AccountState>,
        events: Vec<ChainEvent>,
        nonces: HashMap<String, u64>,
    }

    impl Producer {
        fn new() -> Self {
            Self {
                height: 0,
                accounts: HashMap::new(),
                sealed: HashMap::new(),
                events: Vec::new(),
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

        /// `state::debit_anet` from `from` and `state::credit_anet` to `to`.
        fn pay(&mut self, from: &str, to: Option<&str>, ants: u64) {
            // Saturating: blocks that settle a lock twice are built only to be refused.
            let payer = self.account(from);
            payer.ants_balance = payer.ants_balance.saturating_sub(ants);
            payer.activated_ants = payer.activated_ants.saturating_sub(ants);
            if let Some(to) = to {
                self.account(to).ants_balance += ants;
            }
        }

        fn activate(&mut self, address: &str, ants: u64) {
            let account = self.account(address);
            account.sessions = 1_000;
            account.ants_balance += ants;
            account.activated_ants += ants;
            account.total_activated_ants += ants;
            self.events.push(
                ChainEvent::new("SessionActivation")
                    .attr("address", address)
                    .attr("sessions", 1_000)
                    .attr("credited_ants", ants)
                    .attr("total_activated_ants", ants),
            );
        }

        /// `NodeState::htlc_lock` inside `with_network_fee`, with the
        /// wallet's next nonce.
        fn lock(&mut self, key: &str, offer: Value) -> Lock {
            let wallet = wallet(key);
            let nonce = *self
                .nonces
                .entry(wallet)
                .and_modify(|nonce| *nonce += 1)
                .or_insert(1);
            self.lock_signed(key, nonce, offer)
        }

        fn lock_signed(&mut self, key: &str, nonce: u64, mut offer: Value) -> Lock {
            let wallet = wallet(key);
            offer["route"] = json!(ROUTE);
            offer["wallet"] = json!(wallet);
            offer[fee::PAYLOAD_KEY] = json!(FEE);
            let at = Utc.timestamp_millis_opt(1_800_000_000_000).unwrap();
            let auth = sign_action_for_test(key, ROUTE, nonce, at, CHAIN, offer);
            let lock = check_request(&auth, &wallet, self.height).unwrap();
            self.pay(&wallet, None, FEE);
            self.pay(&wallet, Some(ESCROW_ADDRESS), lock.amount_ants);
            self.events.push(lock_event(&lock, &auth).unwrap());
            self.events.push(fee::event(&wallet, ROUTE, &auth));
            lock
        }

        /// `NodeState::htlc_claim` with `preimage`, or `htlc_refund`.
        fn settle(&mut self, lock: &Lock, preimage: Option<&str>) {
            let (to, event) = match preimage {
                Some(preimage) => (&lock.recipient, claim_event(lock, preimage)),
                None => (&lock.sender, refund_event(lock)),
            };
            self.pay(ESCROW_ADDRESS, Some(to), lock.amount_ants);
            self.events.push(event);
        }

        fn seal(&mut self) -> Block {
            let activated = self
                .events
                .iter()
                .filter(|event| event.event_type == "SessionActivation")
                .map(|event| event.attributes["credited_ants"].parse::<u64>().unwrap())
                .sum();
            let start = Utc
                .timestamp_opt(1_700_000_000 + self.height as i64 * 10, 0)
                .unwrap();
            let mut block = Block::new(
                self.height,
                start,
                start + Duration::seconds(2),
                "linked-by-caller".to_owned(),
                Vec::new(),
                activated,
                Vec::new(),
                None,
                std::mem::take(&mut self.events),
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
            let fees = crate::burn::Rule::new(CHAIN);
            state::replay_block_incremental(&mut next, &block, &fees).unwrap();
            block.account_state_changes = state::post_states(&self.sealed, &next, &block, &fees);
            (self.accounts, self.sealed) = (next.clone(), next);
            self.height += 1;
            block
        }
    }

    fn rejected(ledger: &LedgerVerifier, position: u64, block: &Block) -> String {
        let error = ledger
            .clone_for_test()
            .apply(position, block)
            .expect_err("the block must be rejected");
        format!("{error:#}")
    }

    fn balance(ledger: &LedgerVerifier, address: &str) -> u64 {
        ledger
            .account(address)
            .map_or(0, |account| account.ants_balance)
    }

    fn lock_with(hashlock: String) -> Lock {
        Lock {
            id: "11".repeat(32),
            sender: wallet(KEY_A),
            recipient: wallet(KEY_B),
            amount_ants: ANET,
            hashlock,
            expiry_height: 100,
            deadline: None,
            counter: None,
            status: OPEN,
            locked_height: 0,
            settled_height: None,
            preimage: None,
        }
    }

    /// Producer policy: while a lock is open, a block is due once the latest one is
    /// `HEARTBEAT_SECONDS` old; with no open lock, never.
    #[test]
    fn a_heartbeat_block_is_due_only_while_a_lock_is_open() {
        let last = Utc.with_ymd_and_hms(2027, 1, 17, 12, 0, 0).unwrap();
        let at = |seconds| last + Duration::seconds(seconds);
        let mut locks = Registry::default();
        assert!(
            !heartbeat_due(locks.has_open(), Some(last), at(3_600)),
            "no open lock"
        );
        locks.open(lock_with(hashlock(&SECRET))).unwrap();
        assert!(locks.has_open());
        assert!(!heartbeat_due(true, Some(last), at(HEARTBEAT_SECONDS - 1)));
        assert!(heartbeat_due(true, Some(last), at(HEARTBEAT_SECONDS)));
        assert!(
            !heartbeat_due(true, None, at(HEARTBEAT_SECONDS)),
            "no block yet"
        );
        locks.settle(&"11".repeat(32), 5, None);
        assert!(!locks.has_open(), "a refunded lock needs no heartbeat");
    }

    /// The BNB Chain contract takes the preimage as a `bytes32` and checks
    /// `sha256` of exactly those 32 bytes; a lock that a secret of another
    /// length could claim on Layer 1 would let the buyer take the ANET and
    /// then refund the payment on BNB Chain.
    #[test]
    fn a_claim_reveals_exactly_the_32_byte_secret_the_bnb_chain_contract_takes() {
        let secret = hex::encode(SECRET);
        for given in [
            secret.clone(),
            secret.to_uppercase(),
            format!("0x{secret}"),
            format!(" 0X{} ", secret.to_uppercase()),
        ] {
            assert_eq!(normalize_hex32(&given).as_deref(), Some(secret.as_str()));
        }
        let id = "11".repeat(32);
        for bytes in [31, 33] {
            let other = vec![0x5a_u8; bytes];
            assert_eq!(normalize_hex32(&hex::encode(&other)), None, "{bytes} bytes");
            // Even a lock whose hashlock is the SHA-256 of that secret.
            let mut locks = Registry::default();
            locks.open(lock_with(hashlock(&other))).unwrap();
            let error = locks.check_claim(&id, &hex::encode(&other), 1).unwrap_err();
            assert!(
                error.to_string().contains("exactly 64 hex characters"),
                "{error}"
            );
        }
        let mut locks = Registry::default();
        locks.open(lock_with(hashlock(&SECRET))).unwrap();
        let wrong = hex::encode([0x5b_u8; 32]);
        let error = locks.check_claim(&id, &wrong, 1).unwrap_err();
        assert!(
            error.to_string().contains("does not match the hashlock"),
            "{error}"
        );
        assert_eq!(locks.check_claim(&id, &secret, 1).unwrap().id, id);

        // The hashlock is 64 lowercase hex characters and never zero, and the
        // expiry 12 to 2,016 blocks after the block that seals the lock.
        let b = wallet(KEY_B);
        let request = |change: &dyn Fn(&mut Value)| {
            let mut payload = offer(&b, 100, ANET);
            payload["route"] = json!(ROUTE);
            payload["wallet"] = json!(wallet(KEY_A));
            change(&mut payload);
            let auth = sign_action_for_test(KEY_A, ROUTE, 1, Utc::now(), CHAIN, payload);
            check_request(&auth, &wallet(KEY_A), 100).map_err(|error| error.to_string())
        };
        assert!(request(&|_| {}).is_ok());
        for (change, expected) in [
            (json!({"hashlock": "0".repeat(64)}), "not all zero"),
            (
                json!({"hashlock": hashlock(&SECRET).to_uppercase()}),
                "64 lowercase hex",
            ),
            (
                json!({"hashlock": hashlock(&SECRET)[..62]}),
                "64 lowercase hex",
            ),
            (json!({"expiry_height": 111}), "between 112 and 2116"),
            (json!({"expiry_height": 2_117}), "between 112 and 2116"),
            (json!({"amount_ants": 0}), "greater than zero"),
            (
                json!({"recipient": wallet(KEY_A)}),
                "another valid ANET wallet",
            ),
            (json!({"deadline": "next week"}), "RFC 3339"),
            (json!({"counter": "bsc"}), "at most 512 bytes"),
            (
                json!({"counter": {"memo": "x".repeat(MAX_COUNTER_BYTES)}}),
                "at most 512 bytes",
            ),
        ] {
            let error = request(&|payload| {
                for (key, value) in change.as_object().unwrap() {
                    payload[key] = value.clone();
                }
            })
            .unwrap_err();
            assert!(error.contains(expected), "{change}: {error}");
        }
        assert!(request(&|payload| payload["expiry_height"] = json!(2_116)).is_ok());
        assert_eq!(activation_height(activation::CHAIN_ID), Some(60_000));
        assert!(check_active(activation::CHAIN_ID, 59_999)
            .unwrap_err()
            .to_string()
            .contains("activates at block 60000"));
    }

    /// The producer refuses a claim requested at or after the signed deadline,
    /// so a stalled Layer 1 cannot let a buyer claim once the payment on BNB
    /// Chain may be refunded; it accepts one before it, and any claim of a
    /// lock without a deadline.
    #[test]
    fn a_claim_is_refused_from_the_signed_deadline() {
        let deadline = Utc.with_ymd_and_hms(2027, 1, 17, 12, 0, 0).unwrap();
        let mut lock = lock_with(hashlock(&SECRET));
        check_deadline(&lock, deadline + Duration::days(365)).unwrap();
        lock.deadline = Some("2027-01-17T12:00:00Z".to_owned());
        check_deadline(&lock, deadline - Duration::milliseconds(1)).unwrap();
        for at in [deadline, deadline + Duration::seconds(1)] {
            let error = check_deadline(&lock, at).unwrap_err().to_string();
            assert!(
                error.contains(
                    "deadline 2027-01-17T12:00:00Z has passed; it can only be refunded at its expiry height 100"
                ),
                "{error}"
            );
        }
    }

    /// A restart forgets an unsealed claim and its deadline may pass before
    /// it is sent again: a secret shown before the seal could pay the other
    /// chain while the buyer's claim never seals, so it shows once sealed.
    #[test]
    fn a_claim_shows_its_secret_only_once_sealed() {
        let mut lock = lock_with(hashlock(&SECRET));
        lock.status = CLAIMED;
        lock.settled_height = Some(7);
        lock.preimage = Some(hex::encode(SECRET));
        let pending = serde_json::to_value(LockView::new(&lock, None, true)).unwrap();
        assert_eq!(
            (
                pending["status"].as_str(),
                pending["pending"].as_bool(),
                pending["preimage"].is_null()
            ),
            (Some("claimed"), Some(true), true)
        );
        let sealed = serde_json::to_value(LockView::new(&lock, None, false)).unwrap();
        assert_eq!(
            sealed["preimage"].as_str(),
            Some(hex::encode(SECRET).as_str())
        );
        assert_eq!(
            LockView::new(&lock, None, true).lock.hashlock,
            lock.hashlock
        );
    }

    /// Producer policy (0.12.3): a claim still unsealed `LATE_CLAIM_SECONDS`
    /// after its lock's deadline is never sealed; without a deadline it is.
    #[test]
    fn a_claim_is_too_late_to_seal_well_after_its_deadline() {
        let deadline = Utc.with_ymd_and_hms(2027, 1, 17, 12, 0, 0).unwrap();
        let mut lock = lock_with(hashlock(&SECRET));
        let at = |seconds| deadline + Duration::seconds(seconds);
        assert!(!claim_too_late(&lock, at(86_400)), "no deadline");
        lock.deadline = Some("2027-01-17T12:00:00Z".to_owned());
        assert!(!claim_too_late(&lock, at(LATE_CLAIM_SECONDS - 1)));
        assert!(claim_too_late(&lock, at(LATE_CLAIM_SECONDS)));
    }

    /// Followers check every HTLC record: a lock is signed by its sender,
    /// whatever its sessions (White Paper v6.0), for exactly what it seals
    /// and pays the network fee; it
    /// settles once, in a later block, by its preimage below the expiry
    /// height or by a refund from it; a nonce is never used twice; no record
    /// is valid below the activation height. AIP-4 attributes every balance
    /// change.
    #[test]
    fn locks_settle_once_by_their_preimage_before_expiry_or_by_refund_from_it() {
        let (a, b, c) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
        let secret = hex::encode(SECRET);
        let mut producer = Producer::new();
        producer.activate(&a, 10 * ANET);
        // A legacy credit: its sealed count is below 1,000 sessions.
        producer.activate(&c, ANET);
        producer.account(&c).sessions = 999;
        let mut ledger = LedgerVerifier::new(CHAIN).with_aip4_height(Some(0));
        ledger.apply(0, &producer.seal()).unwrap();
        assert_eq!(ledger.report().aip5_height, Some(TEST_HEIGHT));

        let mut early = producer.clone();
        early.height = TEST_HEIGHT - 1;
        early.lock(KEY_A, offer(&b, TEST_HEIGHT - 1, ANET));
        // The network fee starts at the same height on this chain.
        early
            .events
            .retain(|event| event.event_type != fee::EVENT_TYPE);
        let error = rejected(&ledger, 1, &early.seal());
        assert!(error.contains("before AIP-5 activates"), "{error}");

        producer.height = TEST_HEIGHT;
        let before = producer.clone();
        let first = producer.lock(KEY_A, offer(&b, TEST_HEIGHT, 2 * ANET));
        let locked = producer.seal();
        let mut unpaid = locked.clone();
        unpaid
            .events
            .retain(|event| event.event_type != fee::EVENT_TYPE);
        let mut altered = locked.clone();
        altered.events[0]
            .attributes
            .insert("amount_ants".to_owned(), (2 * ANET + 1).to_string());
        let mut below = before.clone();
        below.lock(KEY_C, offer(&a, TEST_HEIGHT, ANET / 2));
        let mut at_once = before.clone();
        let quick = at_once.lock(KEY_A, offer(&b, TEST_HEIGHT, ANET));
        at_once.settle(&quick, Some(&secret));
        for (block, expected) in [
            (unpaid, "seals htlc_lock without its network fee"),
            (altered, "does not match the request"),
            (at_once.seal(), "is not sealed yet"),
        ] {
            let error = rejected(&ledger, 1, &block);
            assert!(error.contains(expected), "{expected}: {error}");
        }
        // A wallet below 1,000 sessions locks its ANET too.
        ledger.clone_for_test().apply(1, &below.seal()).unwrap();
        ledger.apply(1, &locked).unwrap();
        assert_eq!(balance(&ledger, ESCROW_ADDRESS), 2 * ANET);
        assert_eq!(ledger.htlcs().get(&first.id), Some(&first));

        // Below the expiry height only the secret claims it.
        let mut wrong = producer.clone();
        wrong.settle(&first, Some(&hex::encode([0x5b_u8; 32])));
        let mut refunded_early = producer.clone();
        refunded_early.settle(&first, None);
        for (mut tampered, expected) in [
            (wrong, "does not match the hashlock"),
            (refunded_early, "can be refunded from block 22"),
        ] {
            let error = rejected(&ledger, 2, &tampered.seal());
            assert!(error.contains(expected), "{expected}: {error}");
        }
        producer.settle(&first, Some(&secret));
        ledger.apply(2, &producer.seal()).unwrap();
        let claimed = ledger.htlcs().get(&first.id).unwrap();
        assert_eq!(
            (
                claimed.status,
                claimed.preimage.as_deref(),
                claimed.settled_height
            ),
            ("claimed", Some(secret.as_str()), Some(TEST_HEIGHT + 1))
        );
        assert_eq!(
            (balance(&ledger, ESCROW_ADDRESS), balance(&ledger, &b)),
            (0, 2 * ANET)
        );
        let mut twice = producer.clone();
        twice.settle(&first, Some(&secret));
        let error = rejected(&ledger, 3, &twice.seal());
        assert!(error.contains("is already claimed"), "{error}");

        // From its expiry height a lock can only be refunded.
        let second = producer.lock(KEY_A, offer(&b, producer.height, ANET));
        ledger.apply(3, &producer.seal()).unwrap();
        let mut replayed = producer.clone();
        let height = replayed.height;
        replayed.lock_signed(KEY_A, 2, offer(&b, height, ANET / 2));
        let error = rejected(&ledger, 4, &replayed.seal());
        assert!(
            error.contains("htlc_lock authorization nonce 2 was already used"),
            "{error}"
        );
        producer.height = second.expiry_height;
        let mut late = producer.clone();
        late.settle(&second, Some(&secret));
        let error = rejected(&ledger, 4, &late.seal());
        assert!(error.contains("expired at block 24"), "{error}");
        producer.settle(&second, None);
        ledger.apply(4, &producer.seal()).unwrap();
        assert_eq!(ledger.htlcs().get(&second.id).unwrap().status, "refunded");
        assert_eq!(balance(&ledger, &a), 8 * ANET - 2 * FEE);
        assert_eq!(balance(&ledger, ESCROW_ADDRESS), 0);
        assert_eq!(ledger.htlcs().list(Some(&a), None).len(), 2);
        assert!(ledger.htlcs().list(Some(&b), Some("open")).is_empty());
    }

    /// The escrow holds exactly the open locks. Without AIP-4, which catches
    /// it too, 1 ANTS moved from the escrow back to the sender conserves
    /// supply and only this rule rejects it.
    #[test]
    fn the_escrow_holds_exactly_the_open_locks() {
        let (a, b) = (wallet(KEY_A), wallet(KEY_B));
        let mut genesis = Producer::new();
        genesis.activate(&a, 10 * ANET);
        for (aip4, expected) in [
            (
                None,
                "the HTLC escrow holds 99999999 ANTS but open locks hold 100000000 ANTS",
            ),
            (Some(0), "breaks the AIP-4 attribution rule"),
        ] {
            let mut producer = genesis.clone();
            let mut ledger = LedgerVerifier::new(CHAIN).with_aip4_height(aip4);
            ledger.apply(0, &producer.seal()).unwrap();
            producer.height = TEST_HEIGHT;
            producer.lock(KEY_A, offer(&b, TEST_HEIGHT, ANET));
            let block = producer.seal();
            let mut shifted = block.clone();
            let changes = &mut shifted.account_state_changes;
            changes.get_mut(ESCROW_ADDRESS).unwrap().ants_balance -= 1;
            changes.get_mut(&a).unwrap().ants_balance += 1;
            let error = rejected(&ledger, 1, &shifted);
            assert!(error.contains(expected), "{error}");
            ledger.apply(1, &block).unwrap();
        }
    }
}
