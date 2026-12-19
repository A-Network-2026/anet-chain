//! AIP-8 (`docs/aips/aip-8.md`): retired bootstrap seats and voluntary native
//! burns.
//!
//! From the activation height *H8*:
//!
//! - **R1.** The fee share a bootstrap seat earns in `miners` (AIP-3 §2.1) is
//!   credited to the chain's compiled payout wallet instead of the seat. The
//!   seats stay in `miners`, keep their sealed session counts and are still
//!   seeded; coins still vesting in a share keep their unlock times in the
//!   payout wallet (AIP-2).
//! - **R2.** The first block at or above *H8* starts with one `SeatRetired`
//!   record per seat, in seat order, that burns the seat's whole balance after
//!   the previous block, its coins still vesting included. No other block
//!   retires a seat.
//! - **R3.** Any wallet may burn its own unlocked native ANET with a signed
//!   `native_burn` request that pays the network fee (`AnetBurned`).
//!
//! Burned ANTS leave native supply and followers count them in `burned_ants`.
//! Nothing else changes: no issuance, no other balance, fee or height.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};

use crate::{
    activation,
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
/// (`address`, `amount_ants`, `locked_ants`).
pub const SEAT_RETIRED_EVENT: &str = "SeatRetired";

struct Activation {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change;
/// none is published while AIP-8 awaits the owner's approval of a height.
const ACTIVATIONS: &[Activation] = &[];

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

#[cfg(test)]
pub const TEST_CHAIN: &str = "anet-aip8-test";
/// After the network fee and AIP-2, both at height 10 on the test chain.
#[cfg(test)]
pub const TEST_HEIGHT: u64 = 20;
/// The payout wallet compiled for the test chain, whose seats are AIP-3's
/// test seats.
#[cfg(test)]
pub const TEST_PAYOUT: &str = "ANETFEE0000000000000000000000000000000AA";

/// Mainnet and every chain with a published amendment, AIP-8 height or
/// payout wallet: devnet settings never apply to them.
fn published(chain_id: &str) -> bool {
    chain_id == activation::CHAIN_ID
        || fee::is_published(chain_id)
        || ACTIVATIONS.iter().any(|entry| entry.chain_id == chain_id)
        || PAYOUTS.iter().any(|payout| payout.chain_id == chain_id)
}

fn devnet_setting(chain_id: &str, name: &str) -> Option<String> {
    if published(chain_id) {
        return None;
    }
    std::env::var(name).ok()
}

/// AIP-8 on one chain: its height, bootstrap seats and payout wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    height: Option<u64>,
    seats: Vec<String>,
    payout: Option<String>,
}

impl Rule {
    /// Chains without a published entry (devnets) may set
    /// `ANET_TEST_AIP8_HEIGHT` and `ANET_TEST_AIP8_PAYOUT`; the seats are
    /// AIP-3's (`ANET_BOOTSTRAP_VALIDATORS` on a devnet). Without a valid
    /// payout wallet that is not a seat, AIP-8 stays inactive.
    pub fn new(chain_id: &str) -> Self {
        #[cfg(test)]
        if chain_id == TEST_CHAIN {
            return Self {
                height: Some(TEST_HEIGHT),
                seats: Vec::from(validator_set::TEST_SEATS.map(str::to_owned)),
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
        let height = match ACTIVATIONS.iter().find(|entry| entry.chain_id == chain_id) {
            Some(entry) => Some(entry.height),
            None => devnet_setting(chain_id, "ANET_TEST_AIP8_HEIGHT")
                .and_then(|value| value.trim().parse().ok()),
        };
        Self {
            height: height.filter(|_| payout.is_some()),
            seats,
            payout,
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

/// R2: the record that retires `seat`, which holds `amount_ants`, of which
/// `locked_ants` are still vesting.
pub fn retirement_event(seat: &str, amount_ants: u64, locked_ants: u64) -> ChainEvent {
    ChainEvent::new(SEAT_RETIRED_EVENT)
        .attr("address", seat)
        .attr("amount_ants", amount_ants)
        .attr("locked_ants", locked_ants)
}

/// Producer: applies the retirement `records` to the accounts its block
/// starts from, as `state::debit_anet` debits (activated ANTS first; total
/// activated ANTS stay, so the Web2 sync never credits the burned coins
/// again).
pub fn apply_retirement(
    accounts: &mut HashMap<String, AccountState>,
    records: &[ChainEvent],
) -> Result<()> {
    for record in records {
        let seat = record.attributes.get("address").map_or("", String::as_str);
        let amount: u64 = record
            .attributes
            .get("amount_ants")
            .and_then(|amount| amount.parse().ok())
            .ok_or_else(|| anyhow!("{SEAT_RETIRED_EVENT} record has no valid amount_ants"))?;
        if amount == 0 {
            continue;
        }
        let account = accounts
            .get_mut(seat)
            .ok_or_else(|| anyhow!("the retired bootstrap seat {seat} has no account"))?;
        account.ants_balance = account.ants_balance.checked_sub(amount).ok_or_else(|| {
            anyhow!("the retired bootstrap seat {seat} cannot lose {amount} ANTS")
        })?;
        account.activated_ants = account.activated_ants.saturating_sub(amount);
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

    /// The records that retire the seats, in seat order: each burns what the
    /// seat holds in `accounts` (the state after the previous block); its
    /// `locked_ants` are those still vesting at `now_ms`, the block's time, in
    /// `vesting` (prepared for the block).
    pub fn retirement_records(
        &self,
        accounts: &HashMap<String, AccountState>,
        vesting: &vesting::Ledger,
        now_ms: i64,
    ) -> Vec<ChainEvent> {
        self.rule
            .seats
            .iter()
            .map(|seat| {
                let amount = accounts.get(seat).map_or(0, |account| account.ants_balance);
                let locked = vesting::sum(&vesting.unlocks(seat, now_ms, amount));
                retirement_event(seat, amount, locked)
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
                bail!(
                    "block {height} retires the bootstrap seats: its record {} must retire {}, burning its {} ANTS ({} of them still vesting)",
                    index + 1,
                    attr("address"),
                    attr("amount_ants"),
                    attr("locked_ants")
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
        ledger::LedgerVerifier,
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

    /// What a record seals: its kind and attributes.
    fn fields(events: &[ChainEvent]) -> Vec<(&str, &std::collections::BTreeMap<String, String>)> {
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

        fn end_ms(&self) -> i64 {
            (self.time + 2) * 1_000
        }

        /// A Web2 activation credit, anchored at the block's time.
        fn activate(&mut self, address: &str, credited: u64) {
            let anchor_ms = self.time * 1_000;
            let account = self.account(address);
            account.sessions = 1_000;
            account.ants_balance += credited;
            account.activated_ants += credited;
            account.total_activated_ants += credited;
            let total = account.total_activated_ants;
            self.events.push(
                ChainEvent::new("SessionActivation")
                    .attr("address", address)
                    .attr("sessions", 1_000)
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
            apply_retirement(&mut next, &retirement).unwrap();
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
        let pay = chain.transfer(KEY_M, &d, ANET);
        let block = chain.seal(vec![pay], &miners);
        assert_eq!(block.block_height, H8);
        assert_eq!(block.miners, miners, "the seats stay in miners");
        assert_eq!((chain.balance(&s1), chain.balance(&s2)), (0, 0));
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
    fn the_block_at_the_aip8_height_burns_each_seat_once_with_its_coins_still_vesting() {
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
        let pay = chain.transfer(KEY_M, &d, ANET);
        chain.seal(vec![pay], &miners);

        // Not below H8.
        chain.seal(vec![], &miners);
        let records = vec![retirement_event(&s1, chain.balance(&s1), 0)];
        let verdict = chain.verdict(vec![], &miners, chain.aip8.rule(), records);
        chain.refused(verdict, "seals a seat retirement before AIP-8 activates");
        chain.seal(vec![], &miners);
        assert_eq!(chain.height, H8);

        let (b1, b2) = (chain.balance(&s1), chain.balance(&s2));
        let (l1, l2) = (chain.locked(&s1), chain.locked(&s2));
        assert!(
            b1 > 0 && b2 > 2_000 && l1 > 0 && l2 > 2_000,
            "{b1} {b2} {l1} {l2}"
        );
        let before = chain.follower.report();
        let honest = chain.retirement();
        let records = [retirement_event(&s1, b1, l1), retirement_event(&s2, b2, l2)];
        assert_eq!(fields(&honest), fields(&records));

        // Block H8 must start with exactly these records.
        let fees = chain.aip8.rule().clone();
        let tampered: [(Vec<ChainEvent>, &str); 5] = [
            (Vec::new(), "its record 1 must retire"),
            (
                vec![retirement_event(&s1, b1 - 1, l1), honest[1].clone()],
                "its record 1 must retire",
            ),
            (
                vec![honest[0].clone(), retirement_event(&s2, b2, l2 - 1)],
                "its record 2 must retire",
            ),
            (
                vec![honest[1].clone(), honest[0].clone()],
                "its record 1 must retire",
            ),
            (
                vec![
                    honest[0].clone(),
                    honest[1].clone(),
                    retirement_event(&s1, 0, 0),
                ],
                "retires 3 bootstrap seats, but the chain has 2",
            ),
        ];
        for (records, expected) in tampered {
            let verdict = chain.verdict(vec![], &miners, &fees, records);
            chain.refused(verdict, expected);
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
        let (seat, after) = (&chain.sealed[&s2], chain.follower.report());
        assert_eq!((seat.sessions, seat.total_activated_ants), (1_000, 2_000));
        assert_eq!(after.burned_ants, before.burned_ants + b1 + b2);
        assert_eq!(
            after.native_supply_ants,
            before.native_supply_ants - b1 - b2
        );
        assert_eq!(after.locked_ants, before.locked_ants - l1 - l2);
        let supply = crate::ledger::supply_json(TEST_CHAIN, Some(H8), &after);
        assert_eq!(supply["reconciles"], json!(true), "{supply}");

        // Exactly once: no later block retires a seat.
        let verdict = chain.verdict(vec![], &miners, &fees, vec![retirement_event(&s1, 0, 0)]);
        chain.refused(verdict, "only the first block at or above the AIP-8 height");
        chain.seal(vec![], &miners);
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
        let supply = crate::ledger::supply_json(TEST_CHAIN, Some(H8), &after);
        assert_eq!(supply["reconciles"], json!(true), "{supply}");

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
    }

    #[test]
    fn mainnet_compiles_the_payout_wallet_and_no_activation_height() {
        let rule = Rule::new(activation::CHAIN_ID);
        assert!(published(activation::CHAIN_ID));
        assert_eq!(rule.activation_height(), None);
        assert_eq!(
            rule.payout.as_deref(),
            Some("ANET467DB4EEB1513402D5ACA10A3177FD669CAA")
        );
        assert_eq!(
            rule.seats,
            [
                "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44",
                "ANETE53B24FD164529753D5B2CEA1251D616C923"
            ]
        );
        assert_eq!(rule.fee_recipient(u64::MAX, &rule.seats[1]), rule.seats[1]);
        let error = rule.check_active(u64::MAX).unwrap_err().to_string();
        assert!(error.contains("not active on this chain"), "{error}");
        assert!(!Ledger::new(activation::CHAIN_ID).retires_seats(u64::MAX));
        let report = LedgerVerifier::new(activation::CHAIN_ID).report();
        assert_eq!(serde_json::json!(report)["aip8_height"], json!(null));
        assert!(is_valid_anet_wallet(TEST_PAYOUT));
    }

    /// The seat retirement as the next mainnet block would seal it, on a
    /// downloaded history (`docs/aips/aip-8.md` §6):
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
        let records = Ledger::new(&head.chain_id).retirement_records(
            follower.accounts(),
            follower.vesting_for_test(),
            tip.epoch_end.timestamp_millis(),
        );
        let report = follower.report();
        let mut burned = 0_u64;
        for record in &records {
            println!("{:?}", record.attributes);
            burned += record.attributes["amount_ants"].parse::<u64>().unwrap();
        }
        println!(
            "after block {} the seats hold {burned} ANTS; /supply: burned {} -> {}, outstanding {} -> {}, locked {}",
            tip.block_height,
            report.burned_ants,
            report.burned_ants + burned,
            report.native_supply_ants,
            report.native_supply_ants - burned,
            report.locked_ants
        );
    }
}
