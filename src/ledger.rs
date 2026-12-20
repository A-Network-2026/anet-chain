//! Independent ledger verification for follower ("computer") nodes.
//!
//! A follower replays every hash-verified block with the producer's own replay
//! rules and rejects any block that breaks the chain's economic invariants:
//!
//! * native ANET never exceeds `MAX_SUPPLY_ANTS`;
//! * after the legacy issuance checkpoint, native ANET grows only through
//!   sealed `SessionActivation` credits, so no node, validator, token or DEX
//!   operation can create ANET;
//! * activation credits go only to eligible wallets and never exceed the
//!   schedule's maximum per-session reward;
//! * from the AIP-3 height, a block's fee recipients (`miners`) are the
//!   validator set derived from the session counts sealed in earlier blocks,
//!   and no block lowers a sealed count (`validator_set`);
//! * ANRC-20 tokens keep their identity, conserve supply, change supply only
//!   through create/mint events, and, from the first block that seals a signed
//!   authorization, every token operation must carry a valid, non-replayed
//!   holder signature;
//! * every `.ant` name operation carries a valid, non-replayed signature, obeys
//!   the naming, ownership, eligibility and market rules, and the market escrow
//!   always equals the open auction bids;
//! * every Creator NFT operation carries a valid, non-replayed signature, is
//!   sealed at or above its activation height, obeys the identity, ownership,
//!   listing, price, royalty and buyer-eligibility rules, and pays its fee;
//! * from the AIP-2 height, locked (vesting) coins move only by transfer to a
//!   wallet with 1,000 sessions, and every other debit except the network fee
//!   uses only unlocked coins (`vesting`);
//! * from the AIP-4 height, every balance change is the effect of one of the
//!   block's own records, and every DEX, wrap, unwrap and export record
//!   carries a valid, non-replayed signature of its wallet (`attribution`);
//! * from the AIP-5 height, every HTLC lock carries a valid, non-replayed
//!   signature of a sender with 1,000 sessions, every claim reveals its
//!   lock's preimage before the expiry height and every refund comes at or
//!   after it, each lock settles once, and the HTLC escrow always equals the
//!   open locks (`htlc`);
//! * from the AIP-8 height, a bootstrap seat's fee share goes to the chain's
//!   payout wallet, the first block at or above the height burns each seat's
//!   balance once, and every native burn carries a valid, non-replayed
//!   signature of its wallet and burns only unlocked coins (`burn`).
//!
//! Native ANET is the conserved quantity "account balances + DEX pool ANET
//! reserves + WANET supply": wrapping moves ANET into WANET 1:1.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::{
    activation::{LAUNCH_REWARD_ANTS, MAX_SUPPLY_ANTS, MIN_SESSIONS_FOR_ANET},
    attribution,
    block::Block,
    burn,
    creator_nft::{self, CreatorNftRegistry},
    dex::DexPool,
    domain::{self, DomainRegistry},
    events::ChainEvent,
    htlc,
    nft_identity::{self, IdentityRegistry},
    state::{self, AccountState, SYSTEM_FEE_RESERVE_ADDRESS, WANET_SYMBOL},
    token::Anrc20Token,
    transaction::{verify_signed_action_authorization, SignedActionAuthorization},
    validator_set, vesting,
};

/// Last block of a chain's legacy era. Up to and including this block, native
/// ANET that did not come from sealed activation (pre-policy bridge credits,
/// operator bootstrap reserves, legacy test transfers) is accepted and itemized
/// as legacy issuance. Every later block is checked strictly.
struct IssuanceCheckpoint {
    chain_id: &'static str,
    position: u64,
    hash: &'static str,
}

const ISSUANCE_CHECKPOINTS: &[IssuanceCheckpoint] = &[IssuanceCheckpoint {
    chain_id: "anet-private-mainnet-1",
    position: 4777,
    hash: "26d0863f29afd71991193dbebfd929de4608f73803b6c83058d9dd00012d5ae7",
}];

/// Native ANET that entered L1 before the checkpoint without a sealed
/// activation credit, itemized by block position.
#[derive(Debug, Clone, Serialize)]
pub struct LegacyIssuance {
    pub position: u64,
    pub ants: u64,
}

/// Public, serializable summary of what a follower has verified.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LedgerReport {
    pub blocks_replayed: u64,
    pub native_supply_ants: u64,
    pub max_supply_ants: u64,
    pub accounts: usize,
    pub activation_credited_ants: u64,
    pub legacy_issuance_ants: u64,
    pub legacy_issuance: Vec<LegacyIssuance>,
    pub issuance_checkpoint: Option<u64>,
    pub tokens: usize,
    pub token_ops_authenticated: u64,
    pub token_ops_unauthenticated_legacy: u64,
    pub token_auth_required_from: Option<u64>,
    pub domains: usize,
    pub domain_ops_verified: u64,
    pub nft_identities: usize,
    pub network_fees_ants: u64,
    pub amendment_height: Option<u64>,
    pub creator_nfts: usize,
    pub creator_nft_ops_verified: u64,
    pub creator_nft_activation_height: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aip2_height: Option<u64>,
    /// AIP-3 (`validator_set`); null while no height is set.
    pub aip3_height: Option<u64>,
    /// `null` while AIP-4 has no activation height on this chain.
    pub aip4_height: Option<u64>,
    /// AIP-5 (`htlc`); null while no height is set.
    pub aip5_height: Option<u64>,
    /// AIP-8 (`burn`); null while no height is set.
    pub aip8_height: Option<u64>,
    /// Native ANET that sealed records destroyed (bridge exports, clawbacks,
    /// and from AIP-8's height retired seats and native burns).
    pub burned_ants: u64,
    /// The burn records behind `burned_ants`, by kind, and the seat moves
    /// (`GET /burns`).
    pub burns: burn::BurnTotals,
    /// Native ANET still vesting at the last block's time (AIP-2).
    pub locked_ants: u64,
    /// `epoch_end` of the last verified block.
    pub tip_time: Option<String>,
}

/// `GET /supply`: the native supply as this follower verified it. Issued
/// minus burned equals outstanding unless coins left without a sealed
/// record before the issuance checkpoint (`reconciles`). Issuance is
/// cumulative: a burn lowers outstanding, never issued, so the remaining
/// capacity under the 21,000,000 ANET cap never grows (AIP-8).
pub fn supply_json(
    chain_id: &str,
    height: Option<u64>,
    report: &LedgerReport,
) -> serde_json::Value {
    let issued = report
        .activation_credited_ants
        .saturating_add(report.legacy_issuance_ants);
    serde_json::json!({
        "chain_id": chain_id,
        "height": height,
        "block_time": report.tip_time,
        "max_supply_ants": report.max_supply_ants,
        "activation_issued_ants": report.activation_credited_ants,
        "legacy_issuance_ants": report.legacy_issuance_ants,
        "issued_ants": issued,
        "burned_ants": report.burned_ants,
        "burned_by_kind": report.burns.by_kind,
        "burn_records": report.burns.records,
        "seat_moved_ants": report.burns.moved_ants,
        "outstanding_ants": report.native_supply_ants,
        "locked_ants": report.locked_ants,
        "spendable_ants": report.native_supply_ants.saturating_sub(report.locked_ants),
        "remaining_ants": report.max_supply_ants.saturating_sub(issued),
        "remaining_basis": "max_supply_ants - issued_ants: cumulative issuance, which burns never lower",
        "reconciles": issued.checked_sub(report.burned_ants) == Some(report.native_supply_ants),
        "source": "ANET Core follower: every block replayed and verified by this node",
    })
}

pub struct LedgerVerifier {
    chain_id: String,
    checkpoint: Option<&'static IssuanceCheckpoint>,
    accounts: HashMap<String, AccountState>,
    pools: HashMap<String, DexPool>,
    tokens: HashMap<String, Anrc20Token>,
    action_nonces: HashMap<(String, &'static str), u64>,
    domains: DomainRegistry,
    identities: IdentityRegistry,
    creator_nfts: CreatorNftRegistry,
    htlcs: htlc::Registry,
    /// Wallets with a sealed Layer 1 settlement in an earlier block.
    settled: HashSet<String>,
    /// Last transfer nonce sealed for each sender.
    transfer_nonces: HashMap<String, u64>,
    vesting: vesting::Ledger,
    validators: validator_set::Ledger,
    aip4: attribution::Rule,
    aip8: burn::Ledger,
    /// Every burn and seat-retirement record verified so far (`GET /burns`).
    burns: burn::BurnIndex,
    report: LedgerReport,
}

impl std::fmt::Debug for LedgerVerifier {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LedgerVerifier")
            .field("chain_id", &self.chain_id)
            .field("blocks_replayed", &self.report.blocks_replayed)
            .finish_non_exhaustive()
    }
}

struct TokenOp {
    symbol: String,
    from: String,
    to: String,
    amount: u64,
}

impl LedgerVerifier {
    pub fn new(chain_id: &str) -> Self {
        let checkpoint = ISSUANCE_CHECKPOINTS
            .iter()
            .find(|checkpoint| checkpoint.chain_id == chain_id);
        let vesting = vesting::Ledger::new(chain_id);
        let validators = validator_set::Ledger::new(chain_id);
        let aip4 = attribution::Rule::new(chain_id);
        let aip8 = burn::Ledger::new(chain_id);
        Self {
            chain_id: chain_id.to_owned(),
            checkpoint,
            accounts: HashMap::new(),
            pools: HashMap::new(),
            tokens: HashMap::new(),
            action_nonces: HashMap::new(),
            domains: DomainRegistry::default(),
            identities: IdentityRegistry::default(),
            creator_nfts: CreatorNftRegistry::default(),
            htlcs: htlc::Registry::default(),
            settled: HashSet::new(),
            transfer_nonces: HashMap::new(),
            report: LedgerReport {
                max_supply_ants: MAX_SUPPLY_ANTS,
                issuance_checkpoint: checkpoint.map(|c| c.position),
                amendment_height: crate::fee::amendment_height(chain_id),
                creator_nft_activation_height: creator_nft::activation_height(chain_id),
                aip2_height: vesting.activation_height(),
                aip3_height: validators.activation_height(),
                aip4_height: aip4.activation_height(),
                aip5_height: htlc::activation_height(chain_id),
                aip8_height: aip8.rule().activation_height(),
                ..LedgerReport::default()
            },
            vesting,
            validators,
            aip4,
            aip8,
            burns: burn::BurnIndex::default(),
        }
    }

    /// The same verifier with AIP-4 active from `height`, for tests and
    /// rehearsals on recorded history.
    #[cfg(test)]
    pub fn with_aip4_height(mut self, height: Option<u64>) -> Self {
        self.aip4 = attribution::Rule::new(&self.chain_id).active_from(height);
        self.report.aip4_height = height;
        self
    }

    #[cfg(test)]
    pub(crate) fn clone_for_test(&self) -> Self {
        Self {
            chain_id: self.chain_id.clone(),
            checkpoint: self.checkpoint,
            accounts: self.accounts.clone(),
            pools: self.pools.clone(),
            tokens: self.tokens.clone(),
            action_nonces: self.action_nonces.clone(),
            domains: self.domains.clone(),
            identities: self.identities.clone(),
            creator_nfts: self.creator_nfts.clone(),
            htlcs: self.htlcs.clone(),
            settled: self.settled.clone(),
            transfer_nonces: self.transfer_nonces.clone(),
            vesting: self.vesting.clone(),
            validators: self.validators.clone(),
            aip4: self.aip4.clone(),
            aip8: self.aip8.clone(),
            burns: self.burns.clone(),
            report: self.report.clone(),
        }
    }

    /// The vesting ledger after the last verified block.
    #[cfg(test)]
    pub(crate) fn vesting_for_test(&self) -> &vesting::Ledger {
        &self.vesting
    }

    pub fn report(&self) -> LedgerReport {
        let mut report = self.report.clone();
        report.accounts = self.accounts.len();
        report.tokens = self.tokens.len();
        report.domains = self.domains.count();
        report.nft_identities = self.identities.count();
        report.creator_nfts = self.creator_nfts.count();
        report
    }

    pub fn domains(&self) -> &DomainRegistry {
        &self.domains
    }

    pub fn identities(&self) -> &IdentityRegistry {
        &self.identities
    }

    pub fn creator_nfts(&self) -> &CreatorNftRegistry {
        &self.creator_nfts
    }

    /// Every burn and seat-retirement record verified so far.
    pub fn burns(&self) -> &burn::BurnIndex {
        &self.burns
    }

    pub fn htlcs(&self) -> &htlc::Registry {
        &self.htlcs
    }

    /// AIP-2, once active: the installments the HTLC lock `id` holds still
    /// locked at `now_ms` (`vesting::Ledger::escrow_unlocks`).
    pub fn htlc_unlocks(&self, id: &str, now_ms: i64) -> Option<Vec<vesting::Unlock>> {
        self.vesting
            .is_active()
            .then(|| self.vesting.escrow_unlocks(id, now_ms))
    }

    pub fn account(&self, address: &str) -> Option<&AccountState> {
        self.accounts.get(address)
    }

    pub fn accounts(&self) -> &HashMap<String, AccountState> {
        &self.accounts
    }

    /// AIP-2, once active: the wallet's installments still locked at
    /// `now_ms`, at most `balance` ANTS (`vesting::Ledger::unlocks`).
    pub fn unlocks(
        &self,
        address: &str,
        now_ms: i64,
        balance: u64,
    ) -> Option<Vec<vesting::Unlock>> {
        self.vesting
            .is_active()
            .then(|| self.vesting.unlocks(address, now_ms, balance))
    }

    /// AIP-2: a block from a peer may be dated at most two hours ahead of
    /// `clock_ms` (`vesting::Ledger::check_block_time`).
    pub fn check_block_time(&self, block: &Block, clock_ms: i64) -> Result<()> {
        self.vesting.check_block_time(block, clock_ms)
    }

    pub fn tokens(&self) -> &HashMap<String, Anrc20Token> {
        &self.tokens
    }

    /// Verify and apply the block at contiguous chain `position`. The caller
    /// must already have checked the block hash and its link to the previous
    /// block; on error the verifier state must be discarded.
    pub fn apply(&mut self, position: u64, block: &Block) -> Result<()> {
        self.apply_checked(position, block, true)
    }

    /// `apply` without the block signing rule: rehearsals of a block that the
    /// producer has not signed (`docs/aips/aip-8.md` §6).
    #[cfg(test)]
    pub(crate) fn apply_unsigned_for_test(&mut self, position: u64, block: &Block) -> Result<()> {
        self.apply_checked(position, block, false)
    }

    fn apply_checked(&mut self, position: u64, block: &Block, signed: bool) -> Result<()> {
        let strict = match self.checkpoint {
            Some(checkpoint) if position < checkpoint.position => false,
            Some(checkpoint) if position == checkpoint.position => {
                if block.hash != checkpoint.hash {
                    bail!(
                        "block at position {position} does not match the issuance checkpoint hash"
                    );
                }
                false
            }
            _ => true,
        };

        let activated = check_activation_receipts(block)?;
        self.check_transfers(position, block, strict)?;
        if signed {
            crate::authority::check(&self.chain_id, position, block).with_context(|| {
                format!("block at position {position} breaks the block signing rule")
            })?;
        }
        let burn_records = burn::records_of(block)?;
        let destroyed = recorded_destruction(&burn_records)?;
        let touched = touched_accounts(block, self.aip8.rule());
        let before = self.native_total(&touched)?;
        state::validate_amendment_rules(&self.chain_id, block).with_context(|| {
            format!("block at position {position} breaks the protocol amendment rules")
        })?;
        self.check_domains(position, block)?;
        // Before this block's NFT Identity records: a creator's identity must
        // be sealed in an earlier block, as the producer judges it.
        self.check_creator_nfts(position, block)?;
        self.check_htlcs(position, block)?;
        self.check_burns(position, block)?;
        for event in &block.events {
            if event.event_type == nft_identity::EVENT_TYPE {
                self.identities
                    .apply_sealed(
                        event,
                        &self.chain_id,
                        Some(block.block_height),
                        Some(&block.hash),
                    )
                    .with_context(|| {
                        format!("block at position {position}: invalid NFT Identity record")
                    })?;
            }
        }
        self.report.network_fees_ants = self
            .report
            .network_fees_ants
            .checked_add(crate::fee::sealed_total(&block.events)?)
            .ok_or_else(|| anyhow!("network fee total overflowed"))?;

        let breaks_aip4 =
            || format!("block at position {position} breaks the AIP-4 attribution rule");
        let attributed = self
            .aip4
            .expect(block, &self.accounts, &self.pools, &self.tokens)
            .with_context(breaks_aip4)?;
        for request in attributed.iter().flat_map(|expected| expected.requests()) {
            let last = self
                .action_nonces
                .entry((request.wallet.clone(), request.route))
                .or_insert(0);
            if request.nonce <= *last {
                bail!(
                    "block at position {position} breaks the AIP-4 attribution rule: {} authorization nonce {} of {} was already used",
                    request.route,
                    request.nonce,
                    request.wallet
                );
            }
            *last = request.nonce;
        }
        self.vesting.prepare(block.block_height, &self.accounts);
        self.aip8
            .check_retirement(block, &self.accounts, &self.vesting)
            .with_context(|| {
                format!("block at position {position} breaks the AIP-8 seat retirement rule")
            })?;
        state::replay_block_incremental(&mut self.accounts, block, self.aip8.rule())
            .with_context(|| format!("block at position {position} failed ledger replay"))?;
        if let Some(attributed) = attributed {
            attributed
                .verify(&self.accounts)
                .with_context(breaks_aip4)?;
        }
        self.vesting
            .finish_block(block, &self.accounts)
            .with_context(|| {
                format!("block at position {position} breaks the AIP-2 vesting rules")
            })?;
        self.validators.finish_block(block).with_context(|| {
            format!("block at position {position} breaks the AIP-3 validator set rules")
        })?;
        self.check_tokens(position, block)?;
        self.pools = block.dex_pools.clone();
        self.tokens = block.token_registry.clone();
        let escrow = self
            .accounts
            .get(domain::ESCROW_ADDRESS)
            .map_or(0, |account| account.ants_balance);
        if u128::from(escrow) != self.domains.escrow_total() {
            bail!(
                "block at position {position}: .ant escrow holds {escrow} ANTS but open auctions hold {} ANTS of bids",
                self.domains.escrow_total()
            );
        }
        let htlc_escrow = self
            .accounts
            .get(htlc::ESCROW_ADDRESS)
            .map_or(0, |account| account.ants_balance);
        if u128::from(htlc_escrow) != self.htlcs.escrow_total() {
            bail!(
                "block at position {position}: the HTLC escrow holds {htlc_escrow} ANTS but open locks hold {} ANTS",
                self.htlcs.escrow_total()
            );
        }
        self.settled.extend(domain::settlement_evidence(block));

        let after = self.native_total(&touched)?;
        let native_supply = u128::from(self.report.native_supply_ants) + after - before;
        if native_supply > u128::from(MAX_SUPPLY_ANTS) {
            bail!("block at position {position} pushes native ANET above the 21,000,000 ANET cap");
        }
        // Gross creation = net change + sealed destruction (bridge exports,
        // clawbacks, AIP-8 burns), so a mint cannot hide behind a burn in the
        // same block.
        let created = (after + u128::from(destroyed)).saturating_sub(before);
        if created > u128::from(activated) {
            let unexplained = u64::try_from(created - u128::from(activated))
                .map_err(|_| anyhow!("native supply increase overflowed"))?;
            if strict {
                bail!(
                    "block at position {position} creates {unexplained} ANTS of native ANET outside sealed mining activation"
                );
            }
            self.report.legacy_issuance_ants = self
                .report
                .legacy_issuance_ants
                .checked_add(unexplained)
                .ok_or_else(|| anyhow!("legacy issuance total overflowed"))?;
            self.report.legacy_issuance.push(LegacyIssuance {
                position,
                ants: unexplained,
            });
        }
        // AIP-8: from its height the cap counts cumulative issuance, which
        // burns never lower, not only the ANET outstanding.
        let issued = u128::from(self.report.activation_credited_ants)
            + u128::from(activated)
            + u128::from(self.report.legacy_issuance_ants);
        self.aip8
            .rule()
            .check_issuance(block.block_height, issued)
            .with_context(|| {
                format!("block at position {position} breaks the AIP-8 issuance cap")
            })?;

        self.report.native_supply_ants =
            u64::try_from(native_supply).map_err(|_| anyhow!("native supply overflowed"))?;
        self.report.activation_credited_ants = self
            .report
            .activation_credited_ants
            .checked_add(activated)
            .ok_or_else(|| anyhow!("activation credit total overflowed"))?;
        self.report.burned_ants = self
            .report
            .burned_ants
            .checked_add(destroyed)
            .ok_or_else(|| anyhow!("burn total overflowed"))?;
        self.report.locked_ants = self.vesting.total_locked();
        self.report.tip_time = Some(block.epoch_end.to_rfc3339());
        self.report.blocks_replayed += 1;
        self.aip8.apply_block(block);
        self.burns.extend(burn_records);
        self.report.burns = self.burns.totals().clone();
        Ok(())
    }

    /// Native ANET held by `touched` accounts plus every DEX pool reserve and
    /// the WANET supply. Only touched accounts can change in a block, so the
    /// running total moves by the difference of this value.
    fn native_total(&self, touched: &HashSet<String>) -> Result<u128> {
        let mut total = 0_u128;
        for address in touched {
            if let Some(account) = self.accounts.get(address) {
                total += u128::from(account.ants_balance);
            }
        }
        for pool in self.pools.values() {
            total = total
                .checked_add(pool.anet_reserve_ants)
                .ok_or_else(|| anyhow!("DEX reserve total overflowed"))?;
        }
        if let Some(wanet) = self.tokens.get(WANET_SYMBOL) {
            total += u128::from(wanet.total_supply);
        }
        Ok(total)
    }

    /// `.ant` operations (`docs/ANT_DOMAINS_SPEC.md` §8): each sealed event must
    /// carry a valid, non-replayed signature and replay to exactly its sealed
    /// attributes. Eligibility is judged on the state before this block, as
    /// the producer judges it on its last sealed state.
    /// Each signed transfer must carry its sender's next nonce, the producer's
    /// own rule (`state::rebuild_account_nonces`), so no block can replay a
    /// transfer. After the issuance checkpoint no treasury bridge credit is
    /// valid: the bridge is one-way and the producer refuses them. From the
    /// AIP-2 activation height no Pi settlement marker or migration re-sweep
    /// is valid either (H3): unsigned, they could only be taken on trust, and
    /// release 0.7.1 retired both.
    fn check_transfers(&mut self, position: u64, block: &Block, strict: bool) -> Result<()> {
        let retired = self
            .vesting
            .activation_height()
            .is_some_and(|height| block.block_height >= height);
        for transaction in &block.transactions {
            if strict && transaction.is_legacy_unsigned() && transaction.tx_type == "bridge_credit"
            {
                bail!("block at position {position} contains a bridge credit, which the one-way bridge refuses");
            }
            if retired
                && matches!(
                    transaction.tx_type.as_str(),
                    "pi_settlement" | "migration_sweep"
                )
            {
                bail!(
                    "block at position {position} contains a {} transaction, retired from the AIP-2 activation height",
                    transaction.tx_type
                );
            }
            if transaction.nonce == 0 {
                continue;
            }
            let last = self
                .transfer_nonces
                .entry(transaction.from.clone())
                .or_insert(0);
            let expected = last
                .checked_add(1)
                .ok_or_else(|| anyhow!("transfer nonce overflowed"))?;
            if transaction.nonce != expected {
                bail!(
                    "block at position {position}: transfer from {} has nonce {}, expected {expected}",
                    transaction.from,
                    transaction.nonce
                );
            }
            *last = expected;
        }
        Ok(())
    }

    fn check_domains(&mut self, position: u64, block: &Block) -> Result<()> {
        for event in &block.events {
            if event.event_type != domain::EVENT_TYPE {
                continue;
            }
            let accounts = &self.accounts;
            let settled = &self.settled;
            let eligible = |wallet: &str| {
                domain::check_eligible(
                    wallet,
                    accounts.get(wallet).map_or(0, |account| account.sessions),
                    settled.contains(wallet),
                )
            };
            let op = domain::apply_sealed(&mut self.domains, event, &self.chain_id, &eligible)
                .with_context(|| format!("block at position {position}: invalid .ant operation"))?;
            let last = self
                .action_nonces
                .entry((op.wallet, op.action))
                .or_insert(0);
            if op.nonce <= *last {
                bail!(
                    "block at position {position}: .ant authorization nonce {} was already used",
                    op.nonce
                );
            }
            *last = op.nonce;
            self.report.domain_ops_verified += 1;
        }
        Ok(())
    }

    /// Creator NFT operations (`docs/CREATOR_NFT_SPEC.md` §8): each sealed
    /// event must carry a valid, non-replayed signature and replay to exactly
    /// its sealed attributes at this block's height. The creator's NFT
    /// Identity must be sealed in an earlier block and a buyer must be
    /// eligible on the state before this block, as the producer judges both.
    fn check_creator_nfts(&mut self, position: u64, block: &Block) -> Result<()> {
        let height = block.block_height;
        for event in &block.events {
            if event.event_type != creator_nft::EVENT_TYPE {
                continue;
            }
            let accounts = &self.accounts;
            let settled = &self.settled;
            let identities = &self.identities;
            let identity = |creator: &str| creator_nft::check_identity(identities, creator, height);
            let eligible = |buyer: &str| {
                domain::check_eligible(
                    buyer,
                    accounts.get(buyer).map_or(0, |account| account.sessions),
                    settled.contains(buyer),
                )
            };
            let op = creator_nft::apply_sealed(
                &mut self.creator_nfts,
                event,
                &self.chain_id,
                height,
                &identity,
                &eligible,
            )
            .with_context(|| {
                format!("block at position {position}: invalid Creator NFT operation")
            })?;
            let last = self
                .action_nonces
                .entry((op.wallet, op.action))
                .or_insert(0);
            if op.nonce <= *last {
                bail!(
                    "block at position {position}: Creator NFT authorization nonce {} was already used",
                    op.nonce
                );
            }
            *last = op.nonce;
            self.report.creator_nft_ops_verified += 1;
        }
        Ok(())
    }

    /// HTLC records (`docs/aips/aip-5.md`): each lock must carry a valid,
    /// non-replayed request signed by its sender (any wallet; the vesting
    /// ledger checks coins still vesting), and each claim or refund must settle an open lock sealed
    /// in an earlier block, by its preimage before the expiry height or from
    /// that height (`htlc::Registry::apply_sealed`).
    fn check_htlcs(&mut self, position: u64, block: &Block) -> Result<()> {
        for event in block.events.iter().filter(|event| htlc::is_record(event)) {
            let signed = self
                .htlcs
                .apply_sealed(event, &self.chain_id, block.block_height)
                .with_context(|| format!("block at position {position}: invalid HTLC record"))?;
            let Some((wallet, nonce)) = signed else {
                continue;
            };
            let last = self.action_nonces.entry((wallet, htlc::ROUTE)).or_insert(0);
            if nonce <= *last {
                bail!(
                    "block at position {position}: {} authorization nonce {nonce} was already used",
                    htlc::ROUTE
                );
            }
            *last = nonce;
        }
        Ok(())
    }

    /// Native burns (`docs/aips/aip-8.md` R3): each must carry a valid,
    /// non-replayed request signed by its wallet for exactly its amount
    /// (`burn::check_burn`); the vesting ledger checks that only unlocked
    /// coins are burned.
    fn check_burns(&mut self, position: u64, block: &Block) -> Result<()> {
        for event in block
            .events
            .iter()
            .filter(|e| e.event_type == burn::BURN_EVENT)
        {
            let (wallet, nonce) = burn::check_burn(event, &self.chain_id, block.block_height)
                .with_context(|| format!("block at position {position}: invalid native burn"))?;
            let last = self.action_nonces.entry((wallet, burn::ROUTE)).or_insert(0);
            if nonce <= *last {
                bail!(
                    "block at position {position}: {} authorization nonce {nonce} was already used",
                    burn::ROUTE
                );
            }
            *last = nonce;
        }
        Ok(())
    }

    fn check_tokens(&mut self, position: u64, block: &Block) -> Result<()> {
        let next = &block.token_registry;
        if let Some(symbol) = self
            .tokens
            .keys()
            .find(|symbol| !next.contains_key(*symbol))
        {
            bail!("block at position {position} removes ANRC-20 token {symbol}");
        }

        let mut ops: HashMap<String, Vec<TokenOp>> = HashMap::new();
        let mut created_here: HashSet<String> = HashSet::new();
        for event in &block.events {
            let Some(op) = token_op(event)? else { continue };
            let is_new =
                !self.tokens.contains_key(&op.symbol) && !created_here.contains(&op.symbol);
            let action = match (op.from == "MINT", is_new) {
                (true, true) => "anrc20_create",
                (true, false) => "anrc20_mint",
                (false, _) => "anrc20_transfer",
            };
            if action == "anrc20_create" {
                created_here.insert(op.symbol.clone());
            }
            if let Some(label) = event.attributes.get("op") {
                if Some(label.as_str()) != action.strip_prefix("anrc20_") {
                    bail!(
                        "block at position {position}: token event labelled {label} is a {action}"
                    );
                }
            }
            match event.attributes.get("auth") {
                Some(auth) => {
                    self.verify_token_auth(action, auth, &op, next)
                        .with_context(|| {
                            format!(
                                "block at position {position}: {action} of {} has an invalid authorization",
                                op.symbol
                            )
                        })?;
                    self.report.token_ops_authenticated += 1;
                    self.report.token_auth_required_from.get_or_insert(position);
                }
                None if self.report.token_auth_required_from.is_some() => bail!(
                    "block at position {position}: {action} of {} carries no signed authorization",
                    op.symbol
                ),
                None => self.report.token_ops_unauthenticated_legacy += 1,
            }
            ops.entry(op.symbol.clone()).or_default().push(op);
        }

        for (symbol, token) in next {
            let balance_sum = token
                .balances
                .values()
                .map(|balance| u128::from(*balance))
                .sum::<u128>();
            if balance_sum != u128::from(token.total_supply) {
                bail!("block at position {position}: {symbol} balances do not sum to its total supply");
            }
            if token.symbol != *symbol {
                bail!(
                    "block at position {position}: registry key {symbol} holds token {}",
                    token.symbol
                );
            }

            let token_ops = ops.remove(symbol).unwrap_or_default();
            let previous = self.tokens.get(symbol);
            if let Some(previous) = previous {
                if previous.name != token.name
                    || previous.decimals != token.decimals
                    || previous.owner != token.owner
                    || previous.mintable != token.mintable
                {
                    bail!("block at position {position}: identity of {symbol} changed");
                }
            }
            if symbol == WANET_SYMBOL {
                // Wrapping/unwrapping is covered by the native-supply rule.
                continue;
            }

            let minted = token_ops
                .iter()
                .filter(|op| op.from == "MINT")
                .map(|op| u128::from(op.amount))
                .sum::<u128>();
            let previous_supply = previous.map(|t| u128::from(t.total_supply)).unwrap_or(0);
            if previous.is_none() && !created_here.contains(symbol) {
                bail!("block at position {position}: {symbol} appears without a create event");
            }
            if previous.is_some_and(|t| !t.mintable) && minted > 0 {
                bail!("block at position {position}: non-mintable {symbol} was minted");
            }
            if u128::from(token.total_supply) != previous_supply + minted {
                bail!("block at position {position}: {symbol} supply change is not explained by create/mint events");
            }

            let pooled = self
                .pools
                .values()
                .chain(block.dex_pools.values())
                .any(|pool| pool.token_symbol == *symbol);
            if !pooled {
                let mut expected: BTreeMap<&str, i128> = BTreeMap::new();
                if let Some(previous) = previous {
                    for (holder, balance) in &previous.balances {
                        *expected.entry(holder).or_default() += i128::from(*balance);
                    }
                }
                for op in &token_ops {
                    if op.from != "MINT" {
                        *expected.entry(&op.from).or_default() -= i128::from(op.amount);
                    }
                    *expected.entry(&op.to).or_default() += i128::from(op.amount);
                }
                let mut actual: BTreeMap<&str, i128> = BTreeMap::new();
                for (holder, balance) in &token.balances {
                    actual.insert(holder, i128::from(*balance));
                }
                expected.retain(|_, balance| *balance != 0);
                actual.retain(|_, balance| *balance != 0);
                if expected != actual {
                    bail!("block at position {position}: {symbol} balances changed without matching token events");
                }
            }
        }
        if let Some(symbol) = ops.keys().next() {
            bail!("block at position {position}: token event for unregistered {symbol}");
        }
        Ok(())
    }

    fn verify_token_auth(
        &mut self,
        action: &'static str,
        auth_json: &str,
        op: &TokenOp,
        next: &HashMap<String, Anrc20Token>,
    ) -> Result<()> {
        let auth: SignedActionAuthorization =
            serde_json::from_str(auth_json).context("authorization is not valid JSON")?;
        let wallet = verify_signed_action_authorization(action, &auth, &self.chain_id)?;
        let payload = &auth.payload;
        if payload_str(payload, "route") != Some(action) {
            bail!("authorization route does not match the operation");
        }
        if payload_str(payload, "symbol") != Some(op.symbol.as_str()) {
            bail!("authorization symbol does not match the operation");
        }
        let amount_key = if action == "anrc20_create" {
            "initial_supply"
        } else {
            "amount"
        };
        if payload_u64(payload, amount_key) != Some(op.amount) {
            bail!("authorization amount does not match the operation");
        }
        let token = next
            .get(&op.symbol)
            .ok_or_else(|| anyhow!("token is missing from the registry"))?;
        match action {
            "anrc20_create" => {
                if wallet != op.to || wallet != token.owner {
                    bail!("token creator does not match the signer");
                }
                if payload_str(payload, "name") != Some(token.name.as_str())
                    || payload_u64(payload, "decimals") != Some(u64::from(token.decimals))
                    || payload.get("mintable").and_then(Value::as_bool) != Some(token.mintable)
                {
                    bail!("token metadata does not match the signed request");
                }
            }
            "anrc20_mint" => {
                let owner = self
                    .tokens
                    .get(&op.symbol)
                    .map(|t| t.owner.as_str())
                    .unwrap_or(token.owner.as_str());
                if wallet != owner || payload_str(payload, "to") != Some(op.to.as_str()) {
                    bail!("mint is not signed by the token owner for this recipient");
                }
            }
            _ => {
                if wallet != op.from || payload_str(payload, "to") != Some(op.to.as_str()) {
                    bail!("transfer is not signed by the sender for this recipient");
                }
            }
        }
        let last = self.action_nonces.entry((wallet, action)).or_insert(0);
        if auth.nonce <= *last {
            bail!("authorization nonce {} was already used", auth.nonce);
        }
        *last = auth.nonce;
        Ok(())
    }
}

/// Cross-check the block's `activated_supply_ants` against its sealed
/// `SessionActivation` receipts and return the credited total.
fn check_activation_receipts(block: &Block) -> Result<u64> {
    let mut credited_total = 0_u64;
    for event in &block.events {
        if event.event_type != "SessionActivation" {
            continue;
        }
        let credited = attr_u64(event, "credited_ants")?;
        if credited == 0 {
            continue;
        }
        let sessions = attr_u64(event, "sessions")?;
        let total_activated = attr_u64(event, "total_activated_ants")?;
        if sessions < MIN_SESSIONS_FOR_ANET {
            bail!(
                "block {} credits activation to a wallet below {MIN_SESSIONS_FOR_ANET} sessions",
                block.block_height
            );
        }
        if u128::from(total_activated) > u128::from(sessions) * u128::from(LAUNCH_REWARD_ANTS) {
            bail!(
                "block {} credits more than the maximum per-session reward",
                block.block_height
            );
        }
        credited_total = credited_total
            .checked_add(credited)
            .ok_or_else(|| anyhow!("activation credits overflowed"))?;
    }
    if credited_total != block.activated_supply_ants {
        bail!(
            "block {} activated_supply_ants does not match its SessionActivation receipts",
            block.block_height
        );
    }
    Ok(credited_total)
}

/// ANTS that the block's sealed records say left native supply: its burn
/// records (`burn::records_of`) except seat moves.
fn recorded_destruction(records: &[burn::BurnRecord]) -> Result<u64> {
    records
        .iter()
        .filter(|record| record.burned())
        .try_fold(0_u64, |destroyed, record| {
            destroyed
                .checked_add(record.ants)
                .ok_or_else(|| anyhow!("recorded destruction overflowed"))
        })
}

fn touched_accounts(block: &Block, aip8: &burn::Rule) -> HashSet<String> {
    let mut touched: HashSet<String> = block.account_state_changes.keys().cloned().collect();
    for transaction in &block.transactions {
        touched.insert(transaction.from.clone());
        touched.insert(transaction.to.clone());
    }
    touched.extend(block.miners.iter().cloned());
    touched.extend(aip8.fee_recipients(block).map(str::to_owned));
    // A seat retirement's move destination (AIP-8 R2).
    touched.extend(
        block
            .events
            .iter()
            .filter(|event| event.event_type == burn::SEAT_RETIRED_EVENT)
            .filter_map(|event| event.attributes.get("to").cloned()),
    );
    touched.insert(SYSTEM_FEE_RESERVE_ADDRESS.to_owned());
    touched
}

fn token_op(event: &ChainEvent) -> Result<Option<TokenOp>> {
    if event.event_type != "TokenTransferred" {
        return Ok(None);
    }
    let symbol = event.attributes.get("symbol").cloned().unwrap_or_default();
    if symbol == "ANET" || symbol == WANET_SYMBOL {
        return Ok(None);
    }
    let field = |key: &str| {
        event
            .attributes
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow!("token event for {symbol} is missing {key}"))
    };
    Ok(Some(TokenOp {
        from: field("from")?,
        to: field("to")?,
        amount: attr_u64(event, "amount")?,
        symbol,
    }))
}

fn attr_u64(event: &ChainEvent, key: &str) -> Result<u64> {
    event
        .attributes
        .get(key)
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| anyhow!("{} event has no valid {key}", event.event_type))
}

pub(crate) fn payload_str<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// Signed amounts may be JSON numbers or decimal strings (exact u64).
pub(crate) fn payload_u64(payload: &Value, key: &str) -> Option<u64> {
    match payload.get(key)? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone, Utc};
    use serde_json::json;

    use super::LedgerVerifier;
    use crate::{
        activation::{LAUNCH_REWARD_ANTS, MAX_SUPPLY_ANTS},
        block::Block,
        domain::{self, DomainRegistry},
        events::ChainEvent,
        state::{sealed_token_event, AccountState},
        token::Anrc20Token,
        transaction::{sign_action_for_test, SignedActionAuthorization},
    };

    // No issuance checkpoint is configured for this chain id: strict from block 0.
    const CHAIN: &str = "anet-ledger-test";
    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const KEY_C: &str = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2";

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

    fn block(
        height: u64,
        activated: u64,
        events: Vec<ChainEvent>,
        changes: Vec<AccountState>,
        tokens: HashMap<String, Anrc20Token>,
    ) -> Block {
        let start = Utc
            .timestamp_opt(1_700_000_000 + height as i64 * 10, 0)
            .unwrap();
        Block::new(
            height,
            start,
            start + Duration::seconds(2),
            "linked-by-caller".to_owned(),
            Vec::new(),
            activated,
            Vec::new(),
            None,
            events,
            changes
                .into_iter()
                .map(|a| (a.address.clone(), a))
                .collect(),
            HashMap::new(),
            tokens,
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
        .unwrap()
    }

    fn activation(address: &str, sessions: u64, credited: u64, total: u64) -> ChainEvent {
        ChainEvent::new("SessionActivation")
            .attr("address", address)
            .attr("sessions", sessions)
            .attr("credited_ants", credited)
            .attr("total_activated_ants", total)
    }

    fn wallet(key: &str) -> String {
        sign_action_for_test(key, "probe", 1, Utc::now(), CHAIN, json!({})).wallet
    }

    fn token(symbol: &str, owner: &str, mintable: bool, balances: &[(&str, u64)]) -> Anrc20Token {
        Anrc20Token {
            symbol: symbol.to_owned(),
            name: format!("{symbol} token"),
            decimals: 8,
            total_supply: balances.iter().map(|(_, b)| b).sum(),
            owner: owner.to_owned(),
            mintable,
            balances: balances
                .iter()
                .map(|(h, b)| ((*h).to_owned(), *b))
                .collect(),
        }
    }

    fn auth(
        key: &str,
        action: &str,
        nonce: u64,
        payload: serde_json::Value,
    ) -> SignedActionAuthorization {
        sign_action_for_test(key, action, nonce, Utc::now(), CHAIN, payload)
    }

    #[test]
    fn native_anet_grows_only_through_sealed_activation() {
        let a = wallet(KEY_A);
        let mut ledger = LedgerVerifier::new(CHAIN);
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        ledger
            .apply(
                0,
                &block(
                    0,
                    credit,
                    vec![activation(&a, 1_000, credit, credit)],
                    vec![account(&a, credit, 1_000)],
                    HashMap::new(),
                ),
            )
            .expect("sealed activation credit is accepted");
        assert_eq!(ledger.report().native_supply_ants, credit);

        // A node, validator or operator crediting ANET without an activation
        // receipt is rejected by every follower.
        let b = wallet(KEY_B);
        let err = ledger
            .apply(
                1,
                &block(1, 0, Vec::new(), vec![account(&b, 5, 0)], HashMap::new()),
            )
            .expect_err("unsealed issuance must be rejected");
        assert!(err.to_string().contains("outside sealed mining activation"));
    }

    #[test]
    fn activation_receipts_must_match_eligibility_and_schedule() {
        let a = wallet(KEY_A);
        let cases = [
            (5, Vec::new(), "does not match"),
            (5, vec![activation(&a, 999, 5, 5)], "below 1000 sessions"),
            (
                1_000 * LAUNCH_REWARD_ANTS + 1,
                vec![activation(
                    &a,
                    1_000,
                    1_000 * LAUNCH_REWARD_ANTS + 1,
                    1_000 * LAUNCH_REWARD_ANTS + 1,
                )],
                "maximum per-session reward",
            ),
        ];
        for (activated, events, expected) in cases {
            let err = LedgerVerifier::new(CHAIN)
                .apply(
                    0,
                    &block(
                        0,
                        activated,
                        events,
                        vec![account(&a, activated, 1_000)],
                        HashMap::new(),
                    ),
                )
                .expect_err(expected);
            assert!(err.to_string().contains(expected), "{err}");
        }
    }

    #[test]
    fn native_supply_cap_is_enforced() {
        let a = wallet(KEY_A);
        let over = MAX_SUPPLY_ANTS + 1;
        let sessions = over / LAUNCH_REWARD_ANTS + 1;
        let err = LedgerVerifier::new(CHAIN)
            .apply(
                0,
                &block(
                    0,
                    over,
                    vec![activation(&a, sessions, over, over)],
                    vec![account(&a, over, sessions)],
                    HashMap::new(),
                ),
            )
            .expect_err("cap breach must be rejected");
        assert!(err.to_string().contains("cap"));
    }

    #[test]
    fn burn_is_accounted_and_cannot_hide_a_mint() {
        let a = wallet(KEY_A);
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let seed = block(
            0,
            credit,
            vec![activation(&a, 1_000, credit, credit)],
            vec![account(&a, credit, 1_000)],
            HashMap::new(),
        );
        let burned = || {
            ChainEvent::new("NativeBurned")
                .attr("address", &a)
                .attr("amount_ants", 100)
        };

        let mut ledger = LedgerVerifier::new(CHAIN);
        ledger.apply(0, &seed).unwrap();
        // A recorded burn whose balance never left (net zero) means 100 ANTS
        // were minted in the same block: rejected.
        let err = ledger
            .apply(
                1,
                &block(
                    1,
                    0,
                    vec![burned()],
                    vec![account(&a, credit, 1_000)],
                    HashMap::new(),
                ),
            )
            .expect_err("mint hidden behind a burn must be rejected");
        assert!(err.to_string().contains("outside sealed mining activation"));

        let mut ledger = LedgerVerifier::new(CHAIN);
        ledger.apply(0, &seed).unwrap();
        ledger
            .apply(
                1,
                &block(
                    1,
                    0,
                    vec![burned()],
                    vec![account(&a, credit - 100, 1_000)],
                    HashMap::new(),
                ),
            )
            .expect("a real burn is accepted");
        assert_eq!(ledger.report().native_supply_ants, credit - 100);
    }

    #[test]
    fn replaying_history_is_deterministic_and_never_duplicates_issuance() {
        let a = wallet(KEY_A);
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let history = [
            block(
                0,
                credit,
                vec![activation(&a, 1_000, credit, credit)],
                vec![account(&a, credit, 1_000)],
                HashMap::new(),
            ),
            block(
                1,
                0,
                Vec::new(),
                vec![account(&a, credit, 1_001)],
                HashMap::new(),
            ),
        ];
        let replay = || {
            let mut ledger = LedgerVerifier::new(CHAIN);
            for (position, block) in history.iter().enumerate() {
                ledger.apply(position as u64, block).unwrap();
            }
            ledger
        };
        let (first, mut second) = (replay(), replay());
        assert_eq!(
            first.report().native_supply_ants,
            second.report().native_supply_ants
        );
        assert_eq!(first.account(&a), second.account(&a));

        // Re-applying an already-applied activation record leaves supply
        // unchanged: blocks carry post-states, so syncing a record twice
        // cannot credit it twice. (Duplicate blocks are also rejected earlier
        // by the hash-chain link check.)
        second.apply(2, &history[0]).unwrap();
        assert_eq!(second.report().native_supply_ants, credit);
    }

    #[test]
    fn anrc20_operations_require_valid_non_replayed_holder_signatures() {
        let (a, b) = (wallet(KEY_A), wallet(KEY_B));
        let create = auth(
            KEY_A,
            "anrc20_create",
            1,
            json!({
                "route": "anrc20_create", "symbol": "TKN", "name": "TKN token",
                "decimals": 8, "initial_supply": "1000", "mintable": false,
            }),
        );
        let created = token("TKN", &a, false, &[(&a, 1_000)]);
        let mut ledger = LedgerVerifier::new(CHAIN);
        ledger
            .apply(
                0,
                &block(
                    0,
                    0,
                    vec![sealed_token_event("create", "TKN", "MINT", &a, 1_000, &create).unwrap()],
                    Vec::new(),
                    HashMap::from([("TKN".to_owned(), created.clone())]),
                ),
            )
            .expect("signed creation verifies");

        let transfer_payload =
            json!({"route": "anrc20_transfer", "to": b, "symbol": "TKN", "amount": 400});
        let moved = HashMap::from([(
            "TKN".to_owned(),
            token("TKN", &a, false, &[(&a, 600), (&b, 400)]),
        )]);
        let transfer = |key: &str, nonce: u64| {
            let signed = auth(key, "anrc20_transfer", nonce, transfer_payload.clone());
            sealed_token_event("transfer", "TKN", &a, &b, 400, &signed).unwrap()
        };

        // Signed by someone other than the sender: forged.
        let err = ledger
            .clone_for_test()
            .apply(
                1,
                &block(1, 0, vec![transfer(KEY_B, 1)], Vec::new(), moved.clone()),
            )
            .expect_err("forged transfer must be rejected");
        assert!(
            format!("{err:#}").contains("not signed by the sender"),
            "{err:#}"
        );

        ledger
            .apply(
                1,
                &block(1, 0, vec![transfer(KEY_A, 1)], Vec::new(), moved.clone()),
            )
            .expect("holder-signed transfer verifies");
        assert_eq!(ledger.report().token_ops_authenticated, 2);

        // Replaying the same signed authorization in a later block is rejected.
        let back = HashMap::from([(
            "TKN".to_owned(),
            token("TKN", &a, false, &[(&a, 200), (&b, 800)]),
        )]);
        let err = ledger
            .clone_for_test()
            .apply(
                2,
                &block(2, 0, vec![transfer(KEY_A, 1)], Vec::new(), back.clone()),
            )
            .expect_err("replayed authorization must be rejected");
        assert!(format!("{err:#}").contains("already used"), "{err:#}");

        // Once authorizations are sealed, an unsigned token event is invalid.
        let unsigned = ChainEvent::new("TokenTransferred")
            .attr("symbol", "TKN")
            .attr("from", &a)
            .attr("to", &b)
            .attr("amount", 400);
        let err = ledger
            .clone_for_test()
            .apply(2, &block(2, 0, vec![unsigned], Vec::new(), back))
            .expect_err("unsigned token operation must be rejected");
        assert!(err.to_string().contains("carries no signed authorization"));
    }

    #[test]
    fn anrc20_supply_identity_and_balances_are_conserved() {
        let (a, b) = (wallet(KEY_A), wallet(KEY_B));
        let base = HashMap::from([("TKN".to_owned(), token("TKN", &a, false, &[(&a, 1_000)]))]);
        let legacy_create = ChainEvent::new("TokenTransferred")
            .attr("symbol", "TKN")
            .attr("from", "MINT")
            .attr("to", &a)
            .attr("amount", 1_000);
        let mut ledger = LedgerVerifier::new(CHAIN);
        ledger
            .apply(0, &block(0, 0, vec![legacy_create], Vec::new(), base))
            .unwrap();

        let mut renamed = token("TKN", &a, false, &[(&a, 1_000)]);
        renamed.name = "Other".to_owned();
        let mut inflated = token("TKN", &a, false, &[(&a, 1_000)]);
        inflated.total_supply = 2_000;
        let cases = [
            (renamed, "identity"),
            (inflated, "do not sum"),
            (
                token("TKN", &a, false, &[(&a, 2_000)]),
                "not explained by create/mint",
            ),
            (
                token("TKN", &a, false, &[(&a, 600), (&b, 400)]),
                "without matching token events",
            ),
        ];
        for (next, expected) in cases {
            let err = ledger
                .clone_for_test()
                .apply(
                    1,
                    &block(
                        1,
                        0,
                        Vec::new(),
                        Vec::new(),
                        HashMap::from([("TKN".to_owned(), next)]),
                    ),
                )
                .expect_err(expected);
            assert!(err.to_string().contains(expected), "{err}");
        }
        let err = ledger
            .clone_for_test()
            .apply(1, &block(1, 0, Vec::new(), Vec::new(), HashMap::new()))
            .expect_err("token removal");
        assert!(err.to_string().contains("removes"));
    }

    /// Seal one `.ant` operation exactly as the producer does.
    fn ant(
        producer: &mut DomainRegistry,
        key: &str,
        nonce: u64,
        op: &str,
        payload: serde_json::Value,
        at_ms: i64,
    ) -> ChainEvent {
        let action = domain::action_for_op(op).unwrap();
        let mut payload = payload;
        payload["route"] = json!(action);
        let time = Utc.timestamp_millis_opt(at_ms).unwrap();
        let auth = sign_action_for_test(key, action, nonce, time, CHAIN, payload.clone());
        let prepared = producer
            .prepare(op, &payload, &auth.wallet, at_ms, &|_| Ok(()))
            .unwrap();
        let event = domain::sealed_event(&prepared, &auth).unwrap();
        producer.commit(prepared);
        event
    }

    #[test]
    fn ant_operations_are_reverified_and_escrow_must_back_open_bids() {
        let (a, b, c) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let mut ledger = LedgerVerifier::new(CHAIN);
        // A and C are activated (eligible); B has 999 sessions and no settlement.
        ledger
            .apply(
                0,
                &block(
                    0,
                    2 * credit,
                    vec![
                        activation(&a, 1_000, credit, credit),
                        activation(&c, 1_000, credit, credit),
                    ],
                    vec![
                        account(&a, credit, 1_000),
                        account(&c, credit, 1_000),
                        account(&b, 0, 999),
                    ],
                    HashMap::new(),
                ),
            )
            .unwrap();

        let mut producer = DomainRegistry::default();
        let t = 1_800_000_000_000;
        let register = ant(
            &mut producer,
            KEY_A,
            1,
            "register",
            json!({"name": "gold.ant"}),
            t,
        );
        ledger
            .apply(1, &block(1, 0, vec![register], Vec::new(), HashMap::new()))
            .unwrap();
        assert_eq!(ledger.domains().get("gold.ant").unwrap().owner, a);

        let rejected = |ledger: &LedgerVerifier, event: ChainEvent, changes: Vec<AccountState>| {
            let err = ledger
                .clone_for_test()
                .apply(2, &block(2, 0, vec![event], changes, HashMap::new()))
                .unwrap_err();
            format!("{err:#}")
        };
        let ineligible = ant(
            &mut DomainRegistry::default(),
            KEY_B,
            1,
            "register",
            json!({"name": "nope.ant"}),
            t,
        );
        assert!(rejected(&ledger, ineligible, Vec::new()).contains("completed mining sessions"));
        let mut tampered = ant(
            &mut producer.clone(),
            KEY_A,
            2,
            "resolver",
            json!({"name": "gold.ant", "address": c}),
            t,
        );
        tampered.attributes.insert("address".into(), b.clone());
        assert!(rejected(&ledger, tampered, Vec::new()).contains("does not match the rules"));
        let resolver = ant(
            &mut producer,
            KEY_A,
            2,
            "resolver",
            json!({"name": "gold.ant", "address": c}),
            t,
        );
        ledger
            .apply(2, &block(2, 0, vec![resolver], Vec::new(), HashMap::new()))
            .unwrap();
        // Valid by the rules (points the name back to A) but reuses nonce 2.
        let replayed_nonce = ant(
            &mut producer.clone(),
            KEY_A,
            2,
            "resolver",
            json!({"name": "gold.ant", "address": a}),
            t,
        );
        assert!(rejected(&ledger, replayed_nonce, Vec::new()).contains("already used"));

        // A bid moves 20,000 ANTS from C into escrow; anything else is rejected.
        let list = json!({"name": "gold.ant", "kind": "domain-auction", "price_ants": "10000", "duration_hours": 1});
        let list = ant(&mut producer, KEY_A, 3, "list", list, t);
        ledger
            .apply(3, &block(3, 0, vec![list], Vec::new(), HashMap::new()))
            .unwrap();
        let bid = ant(
            &mut producer,
            KEY_C,
            1,
            "bid",
            json!({"name": "gold.ant", "listing_id": "1", "amount_ants": "20000"}),
            t + 1_000,
        );
        let escrow = |ants: u64| account(domain::ESCROW_ADDRESS, ants, 0);
        let short = rejected(
            &ledger,
            bid.clone(),
            vec![
                account(&c, credit - 20_000, 1_000),
                escrow(10_000),
                account(&a, credit + 10_000, 1_000),
            ],
        );
        assert!(short.contains("escrow"), "{short}");
        ledger
            .apply(
                4,
                &block(
                    4,
                    0,
                    vec![bid],
                    vec![account(&c, credit - 20_000, 1_000), escrow(20_000)],
                    HashMap::new(),
                ),
            )
            .unwrap();
        assert_eq!(ledger.report().domain_ops_verified, 4);
        assert_eq!(ledger.report().native_supply_ants, 2 * credit);
    }

    #[test]
    fn followers_enforce_the_network_fee_and_nft_identity_records() {
        use crate::{
            fee::{self, FIXED_NETWORK_FEE_ANTS, TEST_CHAIN, TEST_HEIGHT},
            nft_identity::{self, IdentityRegistry},
            state::SYSTEM_FEE_RESERVE_ADDRESS,
        };
        let sign = |key: &str, action: &str, payload: serde_json::Value| {
            sign_action_for_test(key, action, 1, Utc::now(), TEST_CHAIN, payload)
        };
        let a = sign(KEY_A, "probe", json!({})).wallet;
        let b = sign(KEY_B, "probe", json!({})).wallet;
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let mut ledger = LedgerVerifier::new(TEST_CHAIN);
        ledger
            .apply(
                0,
                &block(
                    0,
                    credit,
                    vec![activation(&a, 1_000, credit, credit)],
                    vec![account(&a, credit, 1_000)],
                    HashMap::new(),
                ),
            )
            .unwrap();

        // A zero-session wallet's NFT Identity: not before the amendment height.
        let claim = sign(
            KEY_B,
            nft_identity::CLAIM_ACTION,
            json!({
                "route": nft_identity::CLAIM_ACTION,
                "identity_id": nft_identity::identity_id_for(&b),
                "owner": b,
                "metadata_hash": "ab".repeat(32),
                "artwork_hash": "cd".repeat(32),
            }),
        );
        let record = IdentityRegistry::default()
            .prepare(&claim, TEST_CHAIN)
            .unwrap();
        let early = block(
            TEST_HEIGHT - 1,
            0,
            vec![record.clone()],
            vec![],
            HashMap::new(),
        );
        assert!(ledger.clone_for_test().apply(1, &early).is_err());

        // From the amendment height an ANRC-20 create pays the fixed fee.
        let create = sign(
            KEY_A,
            "anrc20_create",
            json!({"route": "anrc20_create", "symbol": "TKN", "name": "TKN token", "decimals": 8,
                   "initial_supply": 100, "mintable": false, "network_fee_ants": FIXED_NETWORK_FEE_ANTS}),
        );
        let op = sealed_token_event("create", "TKN", "MINT", &a, 100, &create).unwrap();
        let fee_event = fee::event(&a, "anrc20_create", &create);
        let tokens = HashMap::from([("TKN".to_owned(), token("TKN", &a, false, &[(&a, 100)]))]);
        let mut payer = account(&a, credit - FIXED_NETWORK_FEE_ANTS, 1_000);
        payer.asset_balances.insert("TKN".to_owned(), 100);
        let mut reserve = account(SYSTEM_FEE_RESERVE_ADDRESS, FIXED_NETWORK_FEE_ANTS, 0);
        (reserve.activated_ants, reserve.total_activated_ants) = (0, 0);

        let unpaid = block(
            TEST_HEIGHT,
            0,
            vec![op.clone()],
            vec![payer.clone()],
            tokens.clone(),
        );
        assert!(
            ledger.clone_for_test().apply(1, &unpaid).is_err(),
            "fee cannot be bypassed"
        );
        let mut not_debited = payer.clone();
        not_debited.ants_balance = credit;
        let minted = block(
            TEST_HEIGHT,
            0,
            vec![op.clone(), fee_event.clone()],
            vec![not_debited, reserve.clone()],
            tokens.clone(),
        );
        assert!(
            ledger.clone_for_test().apply(1, &minted).is_err(),
            "a fee cannot create ANET"
        );

        let paid = block(
            TEST_HEIGHT,
            0,
            vec![op, fee_event, record.clone()],
            vec![payer, reserve],
            tokens,
        );
        assert_eq!(paid.total_fees_ants, FIXED_NETWORK_FEE_ANTS);
        ledger
            .apply(1, &paid)
            .expect("paid fee and NFT Identity are accepted");
        let report = ledger.report();
        assert_eq!(
            report.native_supply_ants, credit,
            "fees move ANET, never create it"
        );
        assert_eq!(report.network_fees_ants, FIXED_NETWORK_FEE_ANTS);
        assert_eq!(report.nft_identities, 1);
        assert_eq!(
            ledger.identities().by_owner(&b).unwrap().block_height,
            Some(TEST_HEIGHT)
        );

        let duplicate = block(TEST_HEIGHT + 1, 0, vec![record], vec![], HashMap::new());
        assert!(
            ledger.apply(2, &duplicate).is_err(),
            "one NFT Identity per wallet"
        );
    }

    /// Seal one Creator NFT action as the producer does: the rule engine, the
    /// `CreatorNft` event and its `NetworkFee` record. The producer's identity
    /// and eligibility checks are left to the follower under test.
    fn cnft(
        producer: &mut crate::creator_nft::CreatorNftRegistry,
        key: &str,
        nonce: u64,
        op: &str,
        payload: serde_json::Value,
        height: u64,
    ) -> Vec<ChainEvent> {
        use crate::{creator_nft, fee};
        let action = creator_nft::action_for_op(op).unwrap();
        let mut payload = payload;
        payload["route"] = json!(action);
        payload[fee::PAYLOAD_KEY] = json!(fee::FIXED_NETWORK_FEE_ANTS);
        let at_ms = 1_800_000_000_000 + height as i64;
        let time = Utc.timestamp_millis_opt(at_ms).unwrap();
        let auth = sign_action_for_test(key, action, nonce, time, fee::TEST_CHAIN, payload.clone());
        let anyone = |_: &str| -> anyhow::Result<()> { Ok(()) };
        let cx = creator_nft::Context {
            chain_id: fee::TEST_CHAIN,
            height,
            at_ms,
            identity: &anyone,
            eligible: &anyone,
        };
        let prepared = producer.prepare(op, &payload, &auth.wallet, &cx).unwrap();
        let event = creator_nft::sealed_event(&prepared, &auth).unwrap();
        producer.commit(prepared);
        vec![event, fee::event(&auth.wallet, action, &auth)]
    }

    #[test]
    fn followers_verify_creator_nft_identity_fee_sale_and_activation_rules() {
        use crate::{
            creator_nft::{self, CreatorNftRegistry, CREATOR_NFT_ACTIVATION_HEIGHT as ACT},
            fee::{FIXED_NETWORK_FEE_ANTS as FEE, TEST_CHAIN},
            nft_identity::{self, IdentityRegistry},
            state::SYSTEM_FEE_RESERVE_ADDRESS,
        };
        let (a, b, c) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let reserve = |ants: u64| {
            let mut reserve = account(SYSTEM_FEE_RESERVE_ADDRESS, ants, 0);
            (reserve.activated_ants, reserve.total_activated_ants) = (0, 0);
            reserve
        };
        let identity = |key: &str, owner: &str| {
            let claim = sign_action_for_test(
                key,
                nft_identity::CLAIM_ACTION,
                1,
                Utc::now(),
                TEST_CHAIN,
                json!({
                    "route": nft_identity::CLAIM_ACTION,
                    "identity_id": nft_identity::identity_id_for(owner),
                    "owner": owner,
                    "metadata_hash": "ab".repeat(32),
                    "artwork_hash": "cd".repeat(32),
                }),
            );
            IdentityRegistry::default()
                .prepare(&claim, TEST_CHAIN)
                .unwrap()
        };

        // A (creator) and C (buyer) are activated; B has 999 sessions and no settlement.
        let mut ledger = LedgerVerifier::new(TEST_CHAIN);
        let genesis = block(
            0,
            2 * credit,
            vec![
                activation(&a, 1_000, credit, credit),
                activation(&c, 1_000, credit, credit),
            ],
            vec![
                account(&a, credit, 1_000),
                account(&c, credit, 1_000),
                account(&b, 0, 999),
            ],
            HashMap::new(),
        );
        ledger.apply(0, &genesis).unwrap();
        let a_identity = block(11, 0, vec![identity(KEY_A, &a)], vec![], HashMap::new());
        ledger.apply(1, &a_identity).unwrap();

        let mut producer = CreatorNftRegistry::default();
        let art = |byte: u8| json!({"content_hash": format!("{byte:02x}").repeat(32), "metadata_hash": "ee".repeat(32), "royalty_bps": 250});
        let minted = cnft(&mut producer, KEY_A, 1, "mint", art(1), ACT);
        let id = minted[0].attributes["token_id"].clone();
        let paid = |ants: u64| vec![account(&a, ants, 1_000), reserve(FEE)];
        let rejected = |ledger: &LedgerVerifier, block: Block| {
            format!(
                "{:#}",
                ledger.clone_for_test().apply(2, &block).unwrap_err()
            )
        };

        let early = block(
            ACT - 1,
            0,
            minted.clone(),
            paid(credit - FEE),
            HashMap::new(),
        );
        assert!(rejected(&ledger, early).contains("before Creator NFTs activate"));
        let unpaid = block(ACT, 0, minted[..1].to_vec(), vec![], HashMap::new());
        assert!(rejected(&ledger, unpaid).contains("without its network fee"));
        let mut tampered = minted.clone();
        tampered[0]
            .attributes
            .insert("royalty_bps".into(), "1000".into());
        let tampered = block(ACT, 0, tampered, paid(credit - FEE), HashMap::new());
        assert!(rejected(&ledger, tampered).contains("does not match the rules"));
        let no_identity = cnft(&mut producer.clone(), KEY_B, 1, "mint", art(2), ACT);
        let no_identity = block(
            ACT,
            0,
            no_identity,
            vec![account(&b, 0, 999), reserve(FEE)],
            HashMap::new(),
        );
        assert!(rejected(&ledger, no_identity).contains("must own a sealed NFT Identity"));
        let mut same_block = vec![identity(KEY_C, &c)];
        same_block.extend(cnft(&mut producer.clone(), KEY_C, 1, "mint", art(3), ACT));
        let same_block = block(
            ACT,
            0,
            same_block,
            vec![account(&c, credit - FEE, 1_000), reserve(FEE)],
            HashMap::new(),
        );
        let same_block = rejected(&ledger, same_block);
        assert!(
            same_block.contains("must own a sealed NFT Identity"),
            "{same_block}"
        );

        ledger
            .apply(
                2,
                &block(ACT, 0, minted, paid(credit - FEE), HashMap::new()),
            )
            .unwrap();
        let replayed = cnft(&mut producer.clone(), KEY_A, 1, "mint", art(4), ACT + 1);
        let replayed = block(
            ACT + 1,
            0,
            replayed,
            vec![account(&a, credit - 2 * FEE, 1_000), reserve(2 * FEE)],
            HashMap::new(),
        );
        assert!(rejected(&ledger, replayed).contains("already used"));
        let listed = cnft(
            &mut producer,
            KEY_A,
            2,
            "list",
            json!({"token_id": id, "price_ants": 1_000_001}),
            ACT + 1,
        );
        let listed = block(
            ACT + 1,
            0,
            listed,
            vec![account(&a, credit - 2 * FEE, 1_000), reserve(2 * FEE)],
            HashMap::new(),
        );
        ledger.apply(3, &listed).unwrap();

        // B is not eligible to buy; C is, and pays 1,000,001 ANTS plus the fee. A is creator
        // and seller: 975,001 ANTS proceeds + 25,000 ANTS royalty (2.5%, rounded down).
        let buy = json!({"token_id": id, "price_ants": 1_000_001});
        let ineligible = cnft(&mut producer.clone(), KEY_B, 1, "buy", buy.clone(), ACT + 2);
        let ineligible = block(ACT + 2, 0, ineligible, vec![], HashMap::new());
        assert!(rejected(&ledger, ineligible).contains("completed mining sessions"));
        let sale = cnft(&mut producer, KEY_C, 1, "buy", buy, ACT + 2);
        assert_eq!(
            (
                &sale[0].attributes["royalty_ants"][..],
                &sale[0].attributes["seller_ants"][..]
            ),
            ("25000", "975001")
        );
        let seller = account(&a, credit - 2 * FEE + 1_000_001, 1_000);
        let minting = block(
            ACT + 2,
            0,
            sale.clone(),
            vec![seller.clone(), reserve(3 * FEE)],
            HashMap::new(),
        );
        assert!(
            rejected(&ledger, minting).contains("outside sealed mining activation"),
            "the buyer must pay"
        );
        let buyer = account(&c, credit - 1_000_001 - FEE, 1_000);
        ledger
            .apply(
                4,
                &block(
                    ACT + 2,
                    0,
                    sale,
                    vec![buyer, seller, reserve(3 * FEE)],
                    HashMap::new(),
                ),
            )
            .expect("a paid, eligible purchase verifies");

        let report = ledger.report();
        assert_eq!(
            (report.creator_nfts, report.creator_nft_ops_verified),
            (1, 3)
        );
        assert_eq!(report.creator_nft_activation_height, ACT);
        assert_eq!(report.network_fees_ants, 3 * FEE);
        assert_eq!(
            report.native_supply_ants,
            2 * credit,
            "sales and fees move ANET, never create it"
        );
        let token = ledger.creator_nfts().view(&id).unwrap();
        assert_eq!(
            (token.owner.as_str(), token.creator.as_str()),
            (c.as_str(), a.as_str())
        );
        assert_eq!(
            (token.last_sale_ants, token.sales_count),
            (Some(1_000_001), 1)
        );
        assert!(token.listing.is_none());
        assert_eq!(
            producer.view(&id),
            Some(token),
            "the follower holds the producer's registry"
        );
        assert_eq!(creator_nft::activation_height(TEST_CHAIN), ACT);
    }

    #[test]
    fn followers_reject_locked_coins_sent_to_a_wallet_below_1000_sessions() {
        use crate::{
            transaction::sign_transfer_for_test,
            vesting::{self, TEST_CHAIN, TEST_HEIGHT},
        };
        let (a, c, fresh) = (wallet(KEY_A), wallet(KEY_C), wallet(KEY_B));
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let mut ledger = LedgerVerifier::new(TEST_CHAIN);
        let changes = vec![account(&a, credit, 1_000), account(&c, 0, 1_200)];
        ledger
            .apply(
                0,
                &block(
                    0,
                    credit,
                    vec![activation(&a, 1_000, credit, credit)],
                    changes,
                    HashMap::new(),
                ),
            )
            .unwrap();
        assert_eq!(ledger.report().aip2_height, Some(TEST_HEIGHT));
        // The miner's coins are all still vesting at the activation height.
        let transfer = |to: &str| {
            let start = Utc
                .timestamp_opt(1_700_000_000 + TEST_HEIGHT as i64 * 10, 0)
                .unwrap();
            let pay = sign_transfer_for_test(KEY_A, to, 1_000_000, 1_000, 1, TEST_CHAIN);
            Block::new(
                TEST_HEIGHT,
                start,
                start + Duration::seconds(2),
                "linked-by-caller".to_owned(),
                vec![pay],
                0,
                Vec::new(),
                None,
                Vec::new(),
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
        let error = ledger
            .clone_for_test()
            .apply(1, &transfer(&fresh))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains(&format!("breaks the AIP-2 vesting rules: block {TEST_HEIGHT}: a transfer from {a} moves 1000000 locked ANTS to {fresh}")),
            "{error:#}"
        );
        ledger
            .apply(1, &transfer(&c))
            .expect("locked coins may move to a wallet with 1,000 sessions");
        assert_eq!(
            ledger
                .unlocks(&c, 0, u64::MAX)
                .map(|unlocks| vesting::sum(&unlocks)),
            Some(1_000_000),
            "and keep their lock"
        );
    }

    #[test]
    fn followers_keep_fees_paid_with_locked_coins_locked_in_the_validators() {
        use crate::{
            transaction::sign_transfer_for_test,
            vesting::{self, TEST_CHAIN, TEST_HEIGHT},
        };
        let (a, c, validator) = (wallet(KEY_A), wallet(KEY_C), wallet(KEY_B));
        let credit = 1_000 * LAUNCH_REWARD_ANTS;
        let mut ledger = LedgerVerifier::new(TEST_CHAIN);
        let changes = vec![
            account(&a, credit, 1_000),
            account(&c, 0, 1_200),
            account(&validator, 0, 1_000),
        ];
        ledger
            .apply(
                0,
                &block(
                    0,
                    credit,
                    vec![activation(&a, 1_000, credit, credit)],
                    changes,
                    HashMap::new(),
                ),
            )
            .unwrap();
        // The only validator takes the 25,000 ANTS fee A pays from locked coins.
        let start = Utc
            .timestamp_opt(1_700_000_000 + TEST_HEIGHT as i64 * 10, 0)
            .unwrap();
        let pay = sign_transfer_for_test(KEY_A, &c, 1_000_000, 25_000, 1, TEST_CHAIN);
        let sealed = Block::new(
            TEST_HEIGHT,
            start,
            start + Duration::seconds(2),
            "linked-by-caller".to_owned(),
            vec![pay],
            0,
            vec![validator.clone()],
            None,
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
        .unwrap();
        ledger.apply(1, &sealed).unwrap();
        let locked = |ledger: &LedgerVerifier, address: &str| {
            ledger
                .unlocks(address, 0, u64::MAX)
                .map(|unlocks| vesting::sum(&unlocks))
        };
        assert_eq!(
            locked(&ledger, &validator),
            Some(25_000),
            "the fee keeps A's lock"
        );
        assert_eq!(ledger.account(&validator).unwrap().ants_balance, 25_000);

        // Spending it before it unlocks, other than by transfer, breaks the rules.
        let spent = block(
            TEST_HEIGHT + 1,
            0,
            vec![],
            vec![account(&validator, 0, 1_000)],
            HashMap::new(),
        );
        let error = ledger.clone_for_test().apply(2, &spent).unwrap_err();
        assert!(
            format!("{error:#}").contains(&format!(
                "{validator} spends 25000 locked ANTS outside a transfer"
            )),
            "{error:#}"
        );
    }

    #[test]
    fn followers_refuse_replayed_transfers_and_bridge_credits() {
        let b = wallet(KEY_B);
        let with = |transactions| {
            let mut block = block(1, 0, Vec::new(), Vec::new(), HashMap::new());
            block.transactions = transactions;
            block
        };
        let pay = |nonce| {
            crate::transaction::sign_transfer_for_test(KEY_A, &b, 1_000, 1_000, nonce, CHAIN)
        };
        let mut ledger = LedgerVerifier::new(CHAIN);
        ledger
            .check_transfers(0, &with(vec![pay(1), pay(2)]), true)
            .unwrap();
        // The same signed transfer again, a skipped nonce and an old one.
        for nonce in [2, 4, 1] {
            let error = ledger
                .clone_for_test()
                .check_transfers(1, &with(vec![pay(nonce)]), true)
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("has nonce {nonce}, expected 3")),
                "{error}"
            );
        }
        ledger
            .check_transfers(1, &with(vec![pay(3)]), true)
            .unwrap();

        // The one-way bridge: an unsigned treasury credit is valid only in the legacy era.
        let credit = crate::transaction::Transaction {
            tx_type: "bridge_credit".to_owned(),
            from: wallet(KEY_C),
            to: b.clone(),
            amount_ants: 5,
            fee_ants: crate::transaction::MIN_FEE_ANTS,
            nonce: 0,
            memo: "bridge:evm:0xabc".to_owned(),
            timestamp: Utc::now(),
            chain_id: CHAIN.to_owned(),
            payload: json!({}),
            signature: String::new(),
            tx_hash: String::new(),
        };
        ledger
            .check_transfers(2, &with(vec![credit.clone()]), false)
            .unwrap();
        let error = ledger
            .check_transfers(3, &with(vec![credit]), true)
            .unwrap_err();
        assert!(error.to_string().contains("one-way bridge"), "{error}");
    }

    #[test]
    fn followers_refuse_retired_system_transactions_from_the_aip2_height() {
        use crate::vesting::{TEST_CHAIN, TEST_HEIGHT};
        let system = |tx_type: &str, memo: &str| crate::transaction::Transaction {
            tx_type: tx_type.to_owned(),
            from: wallet(KEY_A),
            to: wallet(KEY_B),
            amount_ants: 1,
            fee_ants: crate::transaction::MIN_FEE_ANTS,
            nonce: 0,
            memo: memo.to_owned(),
            timestamp: Utc::now(),
            chain_id: TEST_CHAIN.to_owned(),
            payload: json!({}),
            signature: String::new(),
            tx_hash: String::new(),
        };
        let mut ledger = LedgerVerifier::new(TEST_CHAIN);
        for transaction in [
            system(
                "pi_settlement",
                "Pi Payment Settlement: paymentId=p1, txid=t1, amount=1",
            ),
            system("migration_sweep", "migration-sweep"),
        ] {
            let at = |height| {
                let mut block = block(height, 0, Vec::new(), Vec::new(), HashMap::new());
                block.transactions = vec![transaction.clone()];
                block
            };
            ledger
                .check_transfers(5, &at(TEST_HEIGHT - 1), true)
                .unwrap();
            let error = ledger
                .check_transfers(6, &at(TEST_HEIGHT), true)
                .unwrap_err();
            assert!(
                error.to_string().contains(&format!(
                    "contains a {} transaction, retired",
                    transaction.tx_type
                )),
                "{error}"
            );
        }
    }
}
