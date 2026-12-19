//! AIP-3 (`docs/aips/aip-3.md`): followers derive the fee-recipient validator
//! set.
//!
//! From the activation height a block's `miners`, who share its fees, must be
//! the validator set derived from the session counts sealed in earlier blocks
//! and the chain's compiled bootstrap seats (R1), and no block may lower a
//! sealed count, except to 0 for the legacy wallet of a `WalletMigration`
//! sealed in the same block (R2). The producer derives `miners` with the same
//! function and checks both rules before it signs and on its startup replay,
//! so every node computes the same set from the blocks alone: no Web2
//! database, environment variable or genesis configuration.

use std::collections::{HashMap, HashSet};

use anyhow::{bail, Context, Result};

use crate::{
    activation::{self, is_session_eligible, MAX_VALIDATORS},
    block::Block,
    fee,
    state::BOOTSTRAP_SUNSET_ORGANIC_QUORUM,
    transaction::is_valid_anet_wallet,
    vesting::WALLET_MIGRATION_EVENT,
};

struct Activation {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change.
const ACTIVATIONS: &[Activation] = &[Activation {
    chain_id: activation::CHAIN_ID,
    height: 53_000,
}];

struct Seats {
    chain_id: &'static str,
    wallets: &'static [&'static str],
}

/// Bootstrap seats compiled for each published chain (§2.1); such a chain
/// ignores `ANET_BOOTSTRAP_VALIDATORS`. Changing a list needs a new AIP.
const BOOTSTRAP_SEATS: &[Seats] = &[Seats {
    chain_id: activation::CHAIN_ID,
    wallets: &[
        "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44",
        "ANETE53B24FD164529753D5B2CEA1251D616C923",
    ],
}];

#[cfg(test)]
pub const TEST_CHAIN: &str = "anet-aip3-test";
#[cfg(test)]
pub const TEST_HEIGHT: u64 = 10;
/// The seats compiled for the test chain.
#[cfg(test)]
pub const TEST_SEATS: [&str; 2] = [
    "ANET5EA7000000000000000000000000000000A1",
    "ANET5EA7000000000000000000000000000000B2",
];

#[cfg(test)]
thread_local! {
    static REHEARSAL: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Test builds only: in the calling thread AIP-3 governs every chain, mainnet
/// included, from `height` (the full-history rehearsals of
/// `docs/aips/aip-3.md` §6).
#[cfg(test)]
pub fn rehearse_from(height: u64) {
    REHEARSAL.with(|rehearsal| rehearsal.set(Some(height)));
}

/// Mainnet and every chain with a published amendment, AIP-3 height or seat
/// list: devnet settings never apply to them.
fn published(chain_id: &str) -> bool {
    chain_id == activation::CHAIN_ID
        || fee::is_published(chain_id)
        || ACTIVATIONS.iter().any(|entry| entry.chain_id == chain_id)
        || BOOTSTRAP_SEATS
            .iter()
            .any(|seats| seats.chain_id == chain_id)
}

fn devnet_setting(chain_id: &str, name: &str) -> Option<String> {
    if published(chain_id) {
        return None;
    }
    std::env::var(name).ok()
}

/// First block height governed by AIP-3. Chains without a published entry
/// (devnets) may set `ANET_TEST_AIP3_HEIGHT`.
fn activation_height(chain_id: &str) -> Option<u64> {
    #[cfg(test)]
    if let Some(height) = REHEARSAL.with(std::cell::Cell::get) {
        return Some(height);
    }
    #[cfg(test)]
    if chain_id == TEST_CHAIN {
        return Some(TEST_HEIGHT);
    }
    match ACTIVATIONS.iter().find(|entry| entry.chain_id == chain_id) {
        Some(entry) => Some(entry.height),
        None => devnet_setting(chain_id, "ANET_TEST_AIP3_HEIGHT")?
            .trim()
            .parse()
            .ok(),
    }
}

/// The bootstrap seats of a chain (§2.1): its compiled list, or on a chain
/// without a published list (a devnet) the wallets in
/// `ANET_BOOTSTRAP_VALIDATORS`.
pub fn bootstrap_seats(chain_id: &str) -> Vec<String> {
    #[cfg(test)]
    if chain_id == TEST_CHAIN {
        return Vec::from(TEST_SEATS.map(str::to_owned));
    }
    if let Some(seats) = BOOTSTRAP_SEATS
        .iter()
        .find(|seats| seats.chain_id == chain_id)
    {
        return seats.wallets.iter().map(|&seat| seat.to_owned()).collect();
    }
    let mut seats: Vec<String> = Vec::new();
    for seat in devnet_setting(chain_id, "ANET_BOOTSTRAP_VALIDATORS")
        .unwrap_or_default()
        .split(|c: char| c == ',' || c.is_whitespace())
    {
        let seat = seat.trim().to_uppercase();
        if is_valid_anet_wallet(&seat) && !seats.contains(&seat) {
            seats.push(seat);
        }
    }
    seats
}

/// The validator set after the sealed counts `sealed` (§2.2): eligible valid
/// wallets not in `seats` (organic) by sealed count descending, then address
/// ascending; with fewer than 21 organic wallets the eligible seats follow,
/// ranked the same way; at most 2,100 in all. This is
/// `state::compute_active_validator_set` applied to the sealed counts.
pub fn derive(sealed: &HashMap<String, u64>, seats: &[String]) -> Vec<String> {
    let mut organic = Vec::new();
    let mut seated = Vec::new();
    for (wallet, &sessions) in sealed {
        if !is_session_eligible(sessions) || !is_valid_anet_wallet(wallet) {
            continue;
        }
        if seats.contains(wallet) {
            seated.push((wallet, sessions));
        } else {
            organic.push((wallet, sessions));
        }
    }
    let rank = |wallets: &mut Vec<(&String, u64)>| {
        wallets.sort_by(|(a, a_sessions), (b, b_sessions)| {
            b_sessions.cmp(a_sessions).then_with(|| a.cmp(b))
        });
    };
    rank(&mut organic);
    if organic.len() < BOOTSTRAP_SUNSET_ORGANIC_QUORUM {
        rank(&mut seated);
        organic.append(&mut seated);
    }
    organic
        .into_iter()
        .take(MAX_VALIDATORS)
        .map(|(wallet, _)| wallet.clone())
        .collect()
}

/// The sealed session counts and the validator set they give, derived from
/// the blocks alone, so the producer and every follower hold the same one.
#[derive(Debug, Clone)]
pub struct Ledger {
    height: Option<u64>,
    seats: Vec<String>,
    /// Set by the first block at or above the activation height: every later
    /// block is governed too, whatever height it is labeled with.
    active: bool,
    /// Sealed session counts above zero (§2.1).
    sealed: HashMap<String, u64>,
}

impl Ledger {
    pub fn new(chain_id: &str) -> Self {
        Self {
            height: activation_height(chain_id),
            seats: bootstrap_seats(chain_id),
            active: false,
            sealed: HashMap::new(),
        }
    }

    /// The producer's startup replay: rebuilds the ledger from its stored
    /// blocks, checking each one.
    pub fn replay(chain_id: &str, blocks: &[Block]) -> Result<Self> {
        let mut ledger = Self::new(chain_id);
        for block in blocks {
            ledger.finish_block(block).with_context(|| {
                format!(
                    "stored block {} breaks the AIP-3 validator set rules",
                    block.block_height
                )
            })?;
        }
        Ok(ledger)
    }

    pub fn activation_height(&self) -> Option<u64> {
        self.height
    }

    /// Whether AIP-3 governs the block at `height`, sealed after the blocks
    /// applied so far.
    pub fn governs(&self, height: u64) -> bool {
        self.active || self.height.is_some_and(|start| height >= start)
    }

    /// The validator set of the next block.
    pub fn validators(&self) -> Vec<String> {
        derive(&self.sealed, &self.seats)
    }

    /// Producer: the validator set of the block at `height`, the next one.
    /// Once AIP-3 governs it, the derived set; before, `current()`, the
    /// producer's own rule.
    pub fn validators_for(
        &self,
        height: u64,
        current: impl FnOnce() -> Vec<String>,
    ) -> Vec<String> {
        if self.governs(height) {
            self.validators()
        } else {
            current()
        }
    }

    /// R1 and R2 for `block`, sealed after the blocks applied so far.
    pub fn check_block(&self, block: &Block) -> Result<()> {
        if !self.governs(block.block_height) {
            return Ok(());
        }
        let validators = self.validators();
        if block.miners != validators {
            bail!(
                "block {}: its miners must be the validator set derived from the sealed session counts, but {}",
                block.block_height,
                first_difference(&block.miners, &validators)
            );
        }
        let migrated: HashSet<&str> = block
            .events
            .iter()
            .filter(|event| event.event_type == WALLET_MIGRATION_EVENT)
            .filter_map(|event| event.attributes.get("legacy"))
            .map(String::as_str)
            .collect();
        for (wallet, account) in &block.account_state_changes {
            let sealed = self.sealed.get(wallet).copied().unwrap_or(0);
            let migration = account.sessions == 0 && migrated.contains(wallet.as_str());
            if account.sessions < sealed && !migration {
                bail!(
                    "block {}: it lowers the sealed session count of {wallet} from {sealed} to {}",
                    block.block_height,
                    account.sessions
                );
            }
        }
        Ok(())
    }

    /// Records the session counts `block` seals.
    pub fn apply_block(&mut self, block: &Block) {
        self.active = self.governs(block.block_height);
        for (wallet, account) in &block.account_state_changes {
            if account.sessions > 0 {
                self.sealed.insert(wallet.clone(), account.sessions);
            } else {
                self.sealed.remove(wallet);
            }
        }
    }

    /// Checks and applies a sealed block.
    pub fn finish_block(&mut self, block: &Block) -> Result<()> {
        self.check_block(block)?;
        self.apply_block(block);
        Ok(())
    }
}

/// Where a block's miners first differ from the validator set.
fn first_difference(miners: &[String], validators: &[String]) -> String {
    match miners
        .iter()
        .zip(validators)
        .position(|(miner, validator)| miner != validator)
    {
        Some(index) => format!(
            "miner {} is {}, where the validator set has {}",
            index + 1,
            miners[index],
            validators[index]
        ),
        None if miners.len() > validators.len() => {
            format!("{} is not a validator", miners[validators.len()])
        }
        None => format!("validator {} is missing", validators[miners.len()]),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone, Utc};

    use super::*;
    use crate::{
        activation::LAUNCH_REWARD_ANTS,
        events::ChainEvent,
        ledger::LedgerVerifier,
        state::{self, AccountState, SYSTEM_FEE_RESERVE_ADDRESS},
        transaction::{sign_transfer_for_test, Transaction},
    };

    const H: u64 = TEST_HEIGHT;
    const KEY_P: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    /// An organic wallet whose address sorts after the test seats.
    const LATE: &str = "ANETF00DF00DF00DF00DF00DF00DF00DF00DF00D";

    /// A valid wallet address that sorts before the test seats.
    fn wallet(n: u64) -> String {
        format!("ANET{n:036X}")
    }

    fn seats() -> Vec<String> {
        Vec::from(TEST_SEATS.map(str::to_owned))
    }

    fn account(address: &str, ants: u64, sessions: u64) -> AccountState {
        AccountState {
            address: address.to_owned(),
            ants_balance: ants,
            activated_ants: ants,
            total_activated_ants: ants,
            sessions,
            asset_balances: HashMap::new(),
        }
    }

    /// Post-states that seal session counts of wallets without coins.
    fn counts(sealed: &[(&str, u64)]) -> Vec<AccountState> {
        sealed
            .iter()
            .map(|&(wallet, sessions)| account(wallet, 0, sessions))
            .collect()
    }

    fn sealed_block(
        height: u64,
        activated: u64,
        transactions: Vec<Transaction>,
        miners: &[String],
        events: Vec<ChainEvent>,
        changes: Vec<AccountState>,
    ) -> Block {
        let start = Utc
            .timestamp_opt(1_700_000_000 + height as i64 * 10, 0)
            .unwrap();
        Block::new(
            height,
            start,
            start + Duration::seconds(2),
            "linked-by-caller".to_owned(),
            transactions,
            activated,
            miners.to_vec(),
            None,
            events,
            changes
                .into_iter()
                .map(|account| (account.address.clone(), account))
                .collect(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
        .unwrap()
    }

    fn block(
        height: u64,
        miners: &[String],
        events: Vec<ChainEvent>,
        changes: Vec<AccountState>,
    ) -> Block {
        sealed_block(height, 0, Vec::new(), miners, events, changes)
    }

    fn migration(legacy: &str, secp: &str) -> ChainEvent {
        ChainEvent::new(WALLET_MIGRATION_EVENT)
            .attr("legacy", legacy)
            .attr("secp", secp)
    }

    /// A follower that has verified `blocks`.
    fn follower(blocks: &[Block]) -> LedgerVerifier {
        let mut ledger = LedgerVerifier::new(TEST_CHAIN);
        for (position, block) in blocks.iter().enumerate() {
            ledger
                .apply(position as u64, block)
                .unwrap_or_else(|error| panic!("position {position}: {error:#}"));
        }
        ledger
    }

    /// Whether a follower that has verified `blocks` accepts `next`.
    fn verdict(blocks: &[Block], next: &Block) -> Result<()> {
        follower(blocks).apply(blocks.len() as u64, next)
    }

    fn rejection(blocks: &[Block], next: &Block) -> String {
        format!("{:#}", verdict(blocks, next).unwrap_err())
    }

    #[test]
    fn from_the_activation_height_miners_must_be_exactly_the_derived_set() {
        let (o1, o2, outsider) = (wallet(1), wallet(2), wallet(3));
        let [s1, s2] = TEST_SEATS;
        let history = vec![block(
            0,
            &[],
            vec![],
            counts(&[(s2, 1_000), (s1, 1_000), (&o1, 1_000), (&o2, 1_200)]),
        )];
        assert_eq!(follower(&history).report().aip3_height, Some(H));
        // Organic wallets by sealed count, then address; then the seats.
        let set = vec![o2.clone(), o1.clone(), s1.to_owned(), s2.to_owned()];
        let wrong = [
            (
                [set.clone(), vec![outsider.clone()]].concat(),
                format!("{outsider} is not a validator"),
            ),
            (set[..3].to_vec(), format!("validator {s2} is missing")),
            (
                vec![o1.clone(), o2.clone(), s1.to_owned(), s2.to_owned()],
                format!("miner 1 is {o1}, where the validator set has {o2}"),
            ),
        ];
        for (miners, reason) in wrong {
            // Below the height followers accept any distinct wallets, as 0.7.1 does.
            verdict(&history, &block(H - 1, &miners, vec![], vec![])).unwrap();
            let error = rejection(&history, &block(H, &miners, vec![], vec![]));
            assert!(
                error.contains(&format!(
                    "block at position 1 breaks the AIP-3 validator set rules: block {H}: its miners must be the validator set derived from the sealed session counts, but {reason}"
                )),
                "{error}"
            );
        }
        let mut accepted = history.clone();
        accepted.push(block(H, &set, vec![], vec![]));
        follower(&accepted);
        // Once active, a later block labeled with a lower height is governed too.
        let relabeled = block(H - 5, &set[..2], vec![], vec![]);
        assert!(rejection(&accepted, &relabeled).contains(&format!("validator {s1} is missing")));
    }

    #[test]
    fn followers_reject_the_block_that_pays_the_fee_to_a_wallet_without_sessions() {
        // docs/aips/aip-3.md §1.2: release 0.7.1 accepts this block.
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let pay = sign_transfer_for_test(KEY_P, LATE, 1_000_000, 25_000, 1, TEST_CHAIN);
        let payer = pay.from.clone();
        let receipt = ChainEvent::new("SessionActivation")
            .attr("address", &payer)
            .attr("sessions", 1_000)
            .attr("credited_ants", credit)
            .attr("total_activated_ants", credit);
        let history = vec![sealed_block(
            0,
            credit,
            vec![],
            &[],
            vec![receipt],
            vec![account(&payer, credit, 1_000)],
        )];
        let paying = |height, miners: &[String]| {
            sealed_block(height, 0, vec![pay.clone()], miners, vec![], vec![])
        };
        let fresh = wallet(9);
        let mut old_rules = follower(&history);
        old_rules
            .apply(1, &paying(H - 1, &[fresh.clone()]))
            .unwrap();
        assert_eq!(old_rules.account(&fresh).unwrap().ants_balance, 25_000);

        let error = rejection(&history, &paying(H, &[fresh.clone()]));
        assert!(
            error.contains(&format!(
                "miner 1 is {fresh}, where the validator set has {payer}"
            )),
            "{error}"
        );
        // The payer is the only validator: its fee comes back to it.
        let mut upgraded = follower(&history);
        upgraded.apply(1, &paying(H, &[payer.clone()])).unwrap();
        assert_eq!(
            upgraded.account(&payer).unwrap().ants_balance,
            credit - 1_000_000
        );
    }

    #[test]
    fn the_set_ranks_sealed_counts_and_seats_fill_in_until_21_organic_validators() {
        let seats = seats();
        let mut sealed: HashMap<String, u64> = HashMap::new();
        assert!(derive(&sealed, &seats).is_empty());
        // A seat counts only with 1,000 sealed sessions.
        sealed.insert(seats[0].clone(), 999);
        sealed.insert(seats[1].clone(), 1_000);
        assert_eq!(derive(&sealed, &seats), [seats[1].as_str()]);
        sealed.insert(seats[0].clone(), 1_001);
        // Ties go to the lower address. Fewer than 1,000 sessions, a system
        // account or an invalid address never count.
        for (wallet, sessions) in [
            (wallet(7), 1_000),
            (wallet(5), 1_000),
            (LATE.to_owned(), 1_500),
            (wallet(8), 999),
            (SYSTEM_FEE_RESERVE_ADDRESS.to_owned(), 5_000),
            (wallet(6).to_lowercase(), 5_000),
        ] {
            sealed.insert(wallet, sessions);
        }
        let organic = [LATE, &wallet(5), &wallet(7)];
        assert_eq!(
            derive(&sealed, &seats),
            [&organic[..], &[&seats[0], &seats[1]]].concat()
        );
        // Up to 20 organic validators the seats fill in; at 21 they retire.
        for n in 10..27 {
            sealed.insert(wallet(n), 1_000 + n);
        }
        let set = derive(&sealed, &seats);
        assert_eq!((set.len(), &set[20..]), (22, &seats[..]));
        sealed.insert(wallet(27), 1_000);
        let set = derive(&sealed, &seats);
        assert_eq!(set.len(), 21);
        assert!(!set.contains(&seats[0]) && !set.contains(&seats[1]));
        // Today's rule (`compute_active_validator_set`) gives the same list.
        let accounts = sealed
            .iter()
            .filter(|(wallet, _)| is_valid_anet_wallet(wallet))
            .map(|(wallet, &sessions)| (wallet.clone(), account(wallet, 0, sessions)))
            .collect();
        assert_eq!(set, state::compute_active_validator_set(&accounts, &seats));
    }

    #[test]
    fn the_set_holds_at_most_2100_validators() {
        let seats = seats();
        let mut ranked: Vec<(u64, String)> =
            (0..2_150).map(|n| (1_000 + n % 7, wallet(n))).collect();
        let mut sealed: HashMap<String, u64> = ranked
            .iter()
            .map(|(sessions, wallet)| (wallet.clone(), *sessions))
            .collect();
        sealed.extend(seats.iter().map(|seat| (seat.clone(), 9_000)));
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let expected: Vec<String> = ranked
            .into_iter()
            .take(MAX_VALIDATORS)
            .map(|(_, wallet)| wallet)
            .collect();
        assert_eq!(derive(&sealed, &seats), expected);
    }

    #[test]
    fn no_block_lowers_a_sealed_count_except_a_migrated_legacy_wallet() {
        let (legacy, secp, other) = (wallet(1), wallet(2), wallet(3));
        let history = vec![block(
            0,
            &[],
            vec![],
            counts(&[(&legacy, 1_500), (&other, 1_200)]),
        )];
        let set = vec![legacy.clone(), other.clone()];
        let lowered = |height| block(height, &set, vec![], counts(&[(&other, 1_100)]));
        verdict(&history, &lowered(H - 1)).unwrap();
        assert!(rejection(&history, &lowered(H)).contains(&format!(
            "block {H}: it lowers the sealed session count of {other} from 1200 to 1100"
        )));

        // A legacy wallet migration moves its count to the secp wallet.
        let mut migrated = history.clone();
        migrated.push(block(
            H,
            &set,
            vec![migration(&legacy, &secp)],
            counts(&[(&legacy, 0), (&secp, 1_500)]),
        ));
        verdict(
            &migrated,
            &block(H + 1, &[secp.clone(), other.clone()], vec![], vec![]),
        )
        .unwrap();
        // Not without the event, not to a count above 0, and only its legacy wallet.
        for (events, changes, wallet, from, to) in [
            (
                vec![],
                counts(&[(&legacy, 0), (&secp, 1_500)]),
                &legacy,
                1_500,
                0,
            ),
            (
                vec![migration(&legacy, &secp)],
                counts(&[(&legacy, 1), (&secp, 1_500)]),
                &legacy,
                1_500,
                1,
            ),
            (
                vec![migration(&legacy, &secp)],
                counts(&[(&other, 0)]),
                &other,
                1_200,
                0,
            ),
        ] {
            let error = rejection(&history, &block(H, &set, events, changes));
            assert!(
                error.contains(&format!(
                    "lowers the sealed session count of {wallet} from {from} to {to}"
                )),
                "{error}"
            );
        }
    }

    #[test]
    fn an_empty_set_leaves_every_fee_to_the_reserve() {
        let ledger = Ledger::new(TEST_CHAIN);
        let pay = sign_transfer_for_test(KEY_P, LATE, 1_000, 25_000, 1, TEST_CHAIN);
        let payer = pay.from.clone();
        let paying =
            |miners: &[String]| sealed_block(H, 0, vec![pay.clone()], miners, vec![], vec![]);
        let empty = paying(&[]);
        assert_eq!((empty.total_fees_ants, empty.fee_per_miner), (25_000, 0));
        ledger.check_block(&empty).unwrap();
        let error = ledger.check_block(&paying(&[wallet(9)])).unwrap_err();
        assert!(error
            .to_string()
            .contains(&format!("{} is not a validator", wallet(9))));
        let mut accounts = HashMap::from([(payer.clone(), account(&payer, 26_000, 0))]);
        state::replay_block_incremental(&mut accounts, &empty, &crate::burn::Rule::new(TEST_CHAIN))
            .unwrap();
        assert_eq!(accounts[SYSTEM_FEE_RESERVE_ADDRESS].ants_balance, 25_000);
    }

    #[test]
    fn after_a_restart_without_the_web2_database_the_producer_derives_the_followers_list() {
        let [s1, s2] = TEST_SEATS;
        let (legacy, secp, unsealed) = (wallet(1), wallet(2), wallet(3));
        let blocks = vec![
            // The seeded seats ("Consensus: Bootstrap Validators").
            block(0, &[], vec![], counts(&[(s1, 1_000), (s2, 1_000)])),
            block(
                1,
                &[s1.to_owned(), s2.to_owned()],
                vec![],
                counts(&[(LATE, 1_000), (&legacy, 1_300)]),
            ),
            block(
                H,
                &[
                    legacy.clone(),
                    LATE.to_owned(),
                    s1.to_owned(),
                    s2.to_owned(),
                ],
                vec![migration(&legacy, &secp)],
                counts(&[(&legacy, 0), (&secp, 1_300)]),
            ),
        ];
        // What the producer's accounts hold after its replay: its genesis
        // configuration, which no block seals, then every sealed post-state.
        let mut accounts = HashMap::from([(unsealed.clone(), account(&unsealed, 0, 4_000))]);
        for (wallet, account) in blocks.iter().flat_map(|block| &block.account_state_changes) {
            accounts.insert(wallet.clone(), account.clone());
        }
        // No Web2 sync and no seeding yet: only the stored blocks decide.
        let producer = Ledger::replay(TEST_CHAIN, &blocks).unwrap();
        let listed =
            producer.validators_for(H + 1, || state::compute_validators_from_accounts(&accounts));
        assert_eq!(listed, [secp.as_str(), LATE, s1, s2]);
        verdict(&blocks, &block(H + 1, &listed, vec![], vec![])).unwrap();
        // Before AIP-3 the restart cache counted the genesis configuration
        // and ranked the seats as organic wallets (§1.1).
        let cache = state::compute_validators_from_accounts(&accounts);
        assert_eq!(cache, [unsealed.as_str(), secp.as_str(), s1, s2, LATE]);
        verdict(&blocks, &block(H + 1, &cache, vec![], vec![])).unwrap_err();
    }

    #[test]
    fn the_producer_refuses_to_seal_miners_its_followers_would_reject() {
        let [s1, s2] = TEST_SEATS;
        let history = vec![block(0, &[], vec![], counts(&[(s1, 1_000), (s2, 1_000)]))];
        let producer = Ledger::replay(TEST_CHAIN, &history).unwrap();
        // A Web2 sync raised a wallet to 1,000 sessions, which the block seals.
        // The cache already pays it; followers count only earlier blocks (§3).
        let newcomer = wallet(4);
        let cache = vec![newcomer.clone(), s1.to_owned(), s2.to_owned()];
        let sealing = |height, miners: &[String]| {
            block(height, miners, vec![], counts(&[(&newcomer, 1_000)]))
        };
        let miners = producer.validators_for(H, || cache.clone());
        assert_eq!(miners, [s1, s2]);
        producer.check_block(&sealing(H, &miners)).unwrap();
        let error = producer.check_block(&sealing(H, &cache)).unwrap_err();
        assert!(
            error.to_string().contains(&format!(
                "miner 1 is {newcomer}, where the validator set has {s1}"
            )),
            "{error}"
        );
        // Below the activation height the producer seals its cache, as before.
        assert_eq!(producer.validators_for(H - 1, || cache.clone()), cache);
        producer.check_block(&sealing(H - 1, &cache)).unwrap();
        // Its startup replay refuses a stored block that breaks the rule.
        let stored = [history, vec![sealing(H, &cache)]].concat();
        let error = format!("{:#}", Ledger::replay(TEST_CHAIN, &stored).unwrap_err());
        assert!(
            error.contains(&format!(
                "stored block {H} breaks the AIP-3 validator set rules"
            )),
            "{error}"
        );
    }

    #[test]
    fn random_sealed_histories_give_the_producer_and_followers_the_same_list() {
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        let seats = seats();
        // 24 wallets, the seats, and an address that is no wallet.
        let mut pool: Vec<String> = (1..=24).map(wallet).chain(seats.clone()).collect();
        pool.push(wallet(25).to_lowercase());
        for _ in 0..20 {
            let mut blocks: Vec<Block> = Vec::new();
            let mut verifier = LedgerVerifier::new(TEST_CHAIN);
            let mut producer = Ledger::new(TEST_CHAIN);
            let mut sealed: HashMap<String, u64> = HashMap::new();
            for height in 0..H + 40 {
                let cache: Vec<String> = pool[..pool.len() - 1]
                    .iter()
                    .filter(|_| random(4) == 0)
                    .cloned()
                    .collect();
                let miners = producer.validators_for(height, || cache.clone());
                if producer.governs(height) {
                    let accounts = sealed
                        .iter()
                        .filter(|(wallet, _)| is_valid_anet_wallet(wallet))
                        .map(|(wallet, &sessions)| (wallet.clone(), account(wallet, 0, sessions)))
                        .collect();
                    assert_eq!(
                        miners,
                        state::compute_active_validator_set(&accounts, &seats)
                    );
                    assert_eq!(
                        miners,
                        Ledger::replay(TEST_CHAIN, &blocks).unwrap().validators()
                    );
                }
                // Counts only rise, some past 1,000; now and then a legacy
                // wallet migrates its count to another wallet.
                let mut changes: HashMap<String, u64> = HashMap::new();
                for _ in 0..random(8) {
                    let wallet = &pool[random(pool.len())];
                    let count = sealed.get(wallet).copied().unwrap_or(0) + random(900) as u64;
                    changes.insert(wallet.clone(), count);
                }
                let mut events = Vec::new();
                let (legacy, secp) = (&pool[random(pool.len())], &pool[random(pool.len())]);
                let moved = sealed.get(legacy).copied().unwrap_or(0);
                if random(3) == 0 && legacy != secp && moved > 0 && changes.is_empty() {
                    events.push(migration(legacy, secp));
                    changes.insert(legacy.clone(), 0);
                    changes.insert(secp.clone(), sealed.get(secp).copied().unwrap_or(0) + moved);
                }
                let changes: Vec<AccountState> = changes
                    .into_iter()
                    .map(|(wallet, sessions)| account(&wallet, 0, sessions))
                    .collect();
                let block = block(height, &miners, events, changes);
                verifier
                    .apply(blocks.len() as u64, &block)
                    .unwrap_or_else(|error| panic!("height {height}: {error:#}"));
                producer.finish_block(&block).unwrap();
                for (wallet, account) in &block.account_state_changes {
                    sealed.insert(wallet.clone(), account.sessions);
                }
                blocks.push(block);
            }
            // Followers notice any other list.
            let last = blocks.pop().unwrap();
            let mut other = last.miners.clone();
            match other.len() {
                0 => other.push(wallet(99)),
                1 => other.clear(),
                _ => other.swap(0, 1),
            }
            let changes = last.account_state_changes.values().cloned().collect();
            verdict(
                &blocks,
                &block(last.block_height, &other, last.events, changes),
            )
            .unwrap_err();
        }
    }

    #[test]
    fn mainnet_compiles_its_seats_and_its_height() {
        let mainnet = Ledger::new(activation::CHAIN_ID);
        assert_eq!(mainnet.activation_height(), Some(53_000));
        assert!(!mainnet.governs(52_999));
        assert!(mainnet.governs(53_000));
        assert_eq!(
            bootstrap_seats(activation::CHAIN_ID),
            [
                "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44",
                "ANETE53B24FD164529753D5B2CEA1251D616C923"
            ]
        );
        // A published chain never reads devnet settings (PATH is always set).
        assert!(devnet_setting(activation::CHAIN_ID, "PATH").is_none());
        assert!(devnet_setting("anet-devnet-1", "PATH").is_some());
        let report =
            serde_json::to_value(LedgerVerifier::new(activation::CHAIN_ID).report()).unwrap();
        assert_eq!(report.get("aip3_height"), Some(&serde_json::json!(53_000)));
        assert_eq!(report.get("aip4_height"), Some(&serde_json::json!(58_000)));
    }
}
