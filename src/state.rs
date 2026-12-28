use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::{
    activation::{GenesisConfig, ANTS_PER_ANET},
    attribution, bitcoin,
    block::Block,
    burn,
    chain_index::ChainIndex,
    creator_nft::{self, CreatorNftRegistry, CreatorNftView},
    db,
    dex::{
        self, DexLiquidityResult, DexPool, DexPoolAuditView, DexPoolView, DexQuoteView,
        DexRemoveLiquidityResult, DexSwapResult,
    },
    domain::{self, DomainRegistry, DomainView},
    events::ChainEvent,
    fee, htlc,
    ledger::LedgerVerifier,
    nft_identity::{self, IdentityRegistry},
    session_commit::{SessionInclusionProof, SessionTree},
    token::{Anrc20Token, Anrc20TokenView},
    transaction::{
        canonical_json_string, verify_tpow_proof_crypto, SignedActionAuthorization,
        TPoWProofSubmission, Transaction,
    },
    validator_set, vesting,
};

pub const SYSTEM_FEE_RESERVE_ADDRESS: &str = "__tpow_fee_reserve__";
pub const WANET_SYMBOL: &str = "WANET";
const MAX_MEMPOOL_TRANSACTIONS: usize = 10_000;

/// Synthetic, valid-format ANET address used as the sender for durable EVM
/// bridge credits. It never holds real value: it is pre-funded in memory just
/// before a credit block seals, and auto-funded on replay by
/// `reconcile_replay_sender_balances`, so every treasury→recipient credit
/// transaction reconstructs deterministically and nets the treasury to zero.
pub const BRIDGE_TREASURY_ADDRESS: &str = "ANET000000000000000000000000000000000000";

/// Memo prefix that marks a block transaction as an EVM bridge credit. Used to
/// rebuild the idempotency dedup set from durable block history on startup.
pub const BRIDGE_CREDIT_MEMO_PREFIX: &str = "bridge:evm:";

/// Memo prefix that marks a block transaction as a legacy -> secp migration
/// re-sweep: recovery of funds credited to a legacy address *after* it was
/// already migrated. Used to rebuild the bridge-funded spend exemption for the
/// destination secp wallet from durable block history on startup.
pub const MIGRATION_SWEEP_MEMO_PREFIX: &str = "migration:resweep:";

pub type SharedState = Arc<RwLock<NodeState>>;

/// A PostgreSQL restart or failover closes the shared chain-database
/// connection for good. Every few seconds, replace a closed client (connecting
/// outside the state lock) so block production and the RPC handlers recover
/// without a process restart.
pub async fn keep_chain_db_connected(state: SharedState) {
    let mut failing = false;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if !state.read().await.chain_db.is_closed() {
            continue;
        }
        match tokio::time::timeout(std::time::Duration::from_secs(10), db::connect()).await {
            Ok(Ok(client)) => {
                state.write().await.chain_db = client;
                failing = false;
                tracing::info!("chain database connection restored");
            }
            outcome => {
                if !failing {
                    let error = match outcome {
                        Ok(Err(error)) => format!("{error:#}"),
                        _ => "connect timed out".to_owned(),
                    };
                    tracing::warn!(%error, "chain database connection lost; reconnecting");
                }
                failing = true;
            }
        }
    }
}

/// Derive the active validator set from on-chain account state alone.
///
/// Bitcoin-aligned (deterministic, no governance, no off-chain registry):
///   1. Any account with `sessions >= MIN_SESSIONS_FOR_ANET` is eligible.
///   2. Sort by `sessions` DESC (more proof-of-work history → higher seat
///      priority), then by `address` ASC for a deterministic tie-break.
///   3. Take the top `MAX_VALIDATORS` (= 2,100).
///
/// This function is referentially transparent — given the same accounts
/// map it always returns the same vector — so every node arrives at the
/// same validator set without consulting any external service.
pub fn compute_validators_from_accounts(accounts: &HashMap<String, AccountState>) -> Vec<String> {
    let mut eligible: Vec<&AccountState> = accounts
        .values()
        .filter(|a| crate::activation::is_session_eligible(a.sessions))
        .collect();
    eligible.sort_by(|a, b| {
        b.sessions
            .cmp(&a.sessions)
            .then_with(|| a.address.cmp(&b.address))
    });
    eligible
        .into_iter()
        .take(crate::activation::MAX_VALIDATORS)
        .map(|a| a.address.clone())
        .collect()
}

/// Minimum number of independent *organic* validators that must exist before
/// every operator-seeded bootstrap seat is automatically retired.
///
/// An organic validator is any account with `sessions >= MIN_SESSIONS_FOR_ANET`
/// that was **not** placed there by `seed_bootstrap_validators`. Until this many
/// organic validators are eligible, bootstrap seats are used only to *backfill*
/// the active set so block production never halts. The instant organic
/// validators reach this quorum, all bootstrap seats drop out of the active set
/// — no operator action, no governance vote. This mirrors Bitcoin's earliest
/// era ending automatically as independent miners came online (the `21` is a
/// deliberate nod to Bitcoin's recurring 21 motif and a sane decentralization
/// floor).
pub const BOOTSTRAP_SUNSET_ORGANIC_QUORUM: usize = 21;

/// Compute the active validator set with automatic, Bitcoin-style bootstrap
/// sunset.
///
/// This is the bootstrap-aware superset of [`compute_validators_from_accounts`]
/// and is the function the running node uses to seat validators. It is still
/// fully deterministic and referentially transparent: given the same accounts
/// map and the same bootstrap address list, every node computes the identical
/// vector without consulting any external service.
///
/// Rules:
///   1. Organic validators (eligible accounts that are *not* bootstrap seats)
///      always take seats first, ranked by sessions DESC then address ASC.
///   2. If at least [`BOOTSTRAP_SUNSET_ORGANIC_QUORUM`] organic validators are
///      eligible, bootstrap seats are retired entirely — the set is 100%
///      organic.
///   3. Otherwise, bootstrap seats backfill the remaining capacity (also ranked
///      deterministically) only up to `MAX_VALIDATORS`, keeping the chain live
///      during the earliest phase. As organic validators join, the number of
///      backfilled bootstrap seats shrinks automatically.
pub fn compute_active_validator_set(
    accounts: &HashMap<String, AccountState>,
    bootstrap: &[String],
) -> Vec<String> {
    let bootstrap_set: HashSet<&str> = bootstrap.iter().map(|s| s.as_str()).collect();

    let mut organic: Vec<&AccountState> = accounts
        .values()
        .filter(|a| {
            crate::activation::is_session_eligible(a.sessions)
                && !bootstrap_set.contains(a.address.as_str())
        })
        .collect();
    organic.sort_by(|a, b| {
        b.sessions
            .cmp(&a.sessions)
            .then_with(|| a.address.cmp(&b.address))
    });

    // Auto-sunset: enough independent organic validators exist — retire all
    // bootstrap seats and run a fully organic set.
    if organic.len() >= BOOTSTRAP_SUNSET_ORGANIC_QUORUM {
        return organic
            .into_iter()
            .take(crate::activation::MAX_VALIDATORS)
            .map(|a| a.address.clone())
            .collect();
    }

    // Below quorum: organic first, then backfill remaining seats with bootstrap
    // so block production never halts during the bootstrap phase.
    let mut result: Vec<String> = organic
        .iter()
        .take(crate::activation::MAX_VALIDATORS)
        .map(|a| a.address.clone())
        .collect();

    if result.len() < crate::activation::MAX_VALIDATORS {
        let mut boot: Vec<&AccountState> = accounts
            .values()
            .filter(|a| {
                crate::activation::is_session_eligible(a.sessions)
                    && bootstrap_set.contains(a.address.as_str())
            })
            .collect();
        boot.sort_by(|a, b| {
            b.sessions
                .cmp(&a.sessions)
                .then_with(|| a.address.cmp(&b.address))
        });
        for a in boot {
            if result.len() >= crate::activation::MAX_VALIDATORS {
                break;
            }
            result.push(a.address.clone());
        }
    }

    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountState {
    pub address: String,
    pub ants_balance: u64,
    pub activated_ants: u64,
    pub total_activated_ants: u64,
    pub sessions: u64,
    pub asset_balances: HashMap<String, u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountView {
    pub address: String,
    pub ants_balance: u64,
    pub anet_balance: String,
    pub asset_balances: HashMap<String, u64>,
    pub sessions: u64,
    /// Block-derived count of accepted TPoW mining proofs by this wallet,
    /// independently re-verified from chain history alone (no oracle/admin).
    pub mined_proofs: u64,
    pub is_validator: bool,
    /// Lifetime mined (activated) ANTS credited to this wallet.
    pub total_activated_ants: u64,
    /// First-activation timestamp (ms) anchoring the wANET vesting schedule,
    /// derived from sealed `SessionActivation` block events.
    pub vesting_anchor_ms: Option<i64>,
    /// Basis points (0..=10000) of mined coins currently vested for wANET
    /// swap-out: 0 during the 6-month cliff, then +2500 every 3 months.
    /// AIP-2, once active: the unlocked share of the balance.
    pub swap_vested_bps: u64,
    /// ANTS in this wallet that cannot leave via bridge burn / DEX wrap /
    /// ANET-out swaps yet. P2P transfers are unaffected.
    /// AIP-2, once active: `locked_ants`.
    pub swap_locked_ants: u64,
    /// AIP-2, once active: ANTS still vesting. They move only by transfer to
    /// a wallet with 1,000 sessions, keeping their unlock times.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_ants: Option<u64>,
    /// AIP-2, once active: ANTS that go to any address and pay for anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlocked_ants: Option<u64>,
    /// AIP-2, once active: unlocked ANTS not committed to queued transfers,
    /// what the wallet can send to any address or pay with now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spendable_ants: Option<u64>,
    /// AIP-2, once active: the locked ANTS by unlock time, earliest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlocks: Option<Vec<vesting::Unlock>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkSummary {
    pub chain_id: String,
    pub epoch_seconds: u64,
    pub total_ants: u64,
    pub total_anet: String,
    pub used_supply_history_fallback: bool,
    pub active_miners: usize,
    pub used_validator_history_fallback: bool,
    pub latest_block_height: Option<u64>,
    pub current_epoch_start: DateTime<Utc>,
    pub current_epoch_end: DateTime<Utc>,
    pub seconds_until_epoch_end: i64,
    pub mempool_depth: u64,
    pub pending_activated_supply_ants: u64,
    pub has_pending_block_work: bool,
    pub last_web2_sync_at: Option<DateTime<Utc>>,
    pub last_web2_sync_error: Option<String>,
}

/// Phase 0 (decentralization): minimal chain-tip descriptor served at
/// `/sync/head` and consumed by follower nodes. `Deserialize` is derived so a
/// follower can parse a peer's head directly into this type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncHead {
    pub chain_id: String,
    pub genesis_hash: String,
    pub tip_height: Option<u64>,
    pub tip_hash: String,
    pub block_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActivationSyncResult {
    pub accounts_updated: usize,
    pub credited_ants: u64,
}

/// Read-only summary of the latest on-chain session-progress commitment.
#[derive(Debug, Clone, Serialize)]
pub struct SessionRootView {
    /// Latest committed Merkle root (hex), or `None` before the first commit.
    pub root: Option<String>,
    /// Number of miners committed under the root, if a tree is in memory.
    pub leaf_count: Option<usize>,
    pub as_of: Option<DateTime<Utc>>,
    /// Whether per-wallet inclusion proofs can currently be served.
    pub proofs_available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidatorHeartbeatView {
    pub wallet: String,
    pub endpoint: Option<String>,
    pub client_version: Option<String>,
    pub last_seen_at: DateTime<Utc>,
    pub is_eligible: bool,
}

/// One seat in the read-only validator directory served to the explorer.
#[derive(Debug, Clone, Serialize)]
pub struct ValidatorView {
    pub rank: usize,
    pub address: String,
    pub sessions: u64,
    pub anet_balance: String,
    pub ants_balance: u64,
    pub eligible: bool,
    pub is_bootstrap: bool,
    /// Share of total eligible session weight, in basis points (0–10000).
    pub voting_power_bps: u32,
    pub online: bool,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub endpoint: Option<String>,
    pub client_version: Option<String>,
}

/// Aggregate view of the active validator set for the public explorer.
#[derive(Debug, Clone, Serialize)]
pub struct ValidatorDirectory {
    pub threshold_sessions: u64,
    pub max_validators: usize,
    pub total_eligible: usize,
    pub bootstrap_count: usize,
    pub organic_count: usize,
    pub online_count: usize,
    pub total_session_weight: u64,
    /// Number of independent organic validators required before all bootstrap
    /// seats are automatically retired.
    pub sunset_quorum: usize,
    /// True once the network is running fully organic — every operator-seeded
    /// bootstrap validator has been auto-retired from the active set.
    pub bootstrap_retired: bool,
    pub validators: Vec<ValidatorView>,
}

#[derive(Debug, Clone)]
pub struct ValidatorHeartbeatState {
    pub endpoint: Option<String>,
    pub client_version: Option<String>,
    pub last_seen_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingMiningProof {
    /// The complete, self-verifying proof exactly as the miner submitted it.
    /// Sealed verbatim into the block's `tpow_proofs` so any third party can
    /// re-verify the work from chain history alone — no database, oracle, or
    /// admin input required.
    pub submission: TPoWProofSubmission,
    pub submitted_at: DateTime<Utc>,
}

#[derive(Debug)]
pub struct NodeState {
    pub chain_id: String,
    pub genesis_time: DateTime<Utc>,
    pub accounts: HashMap<String, AccountState>,
    persisted_accounts: HashMap<String, AccountState>,
    pub eligible_miners: Vec<String>,
    pub mempool: Vec<Transaction>,
    pub account_nonces: HashMap<String, u64>,
    pub blocks: Vec<Block>,
    pub chain_db: Arc<tokio_postgres::Client>,
    pub pending_activated_supply_ants: u64,
    pub pending_state_commit: bool,
    pub pending_block_event: Option<String>,
    pub pending_events: Vec<ChainEvent>,
    pub dex_pools: HashMap<String, DexPool>,
    pub token_registry: HashMap<String, Anrc20Token>,
    pub genesis_path: PathBuf,
    pub epoch_seconds: u64,
    pub last_web2_sync_at: Option<DateTime<Utc>>,
    pub last_web2_sync_error: Option<String>,
    pub validator_heartbeats: HashMap<String, ValidatorHeartbeatState>,
    /// Operator-seeded bootstrap (Satoshi-mode) validator addresses. Tracked
    /// only so the read-only explorer can label seats as bootstrap vs organic.
    /// Has no effect on consensus or validator selection (which is derived
    /// purely from on-chain session counts).
    pub bootstrap_validators: Vec<String>,
    pub pending_mining_proofs: Vec<PendingMiningProof>,
    /// In-memory dedup set for EVM bridge credits — prevents double-crediting the
    /// same BSC tx hash within a server session. Populated in post_admin_bridge_evm_credit.
    /// NOTE: cleared on restart; the pi-backend `processed` flag provides the primary
    /// persistence-layer guard across restarts.
    pub processed_evm_bridge_hashes: HashSet<String>,
    /// In-memory dedup set for EVM wallet activity events (send/swap) — prevents
    /// duplicate block events for the same BSC tx hash within a server session.
    pub processed_evm_activity_hashes: HashSet<String>,
    /// In-memory dedup set for protocol/whitepaper update attestations — prevents
    /// duplicate block events for the same document hash within a server session.
    /// See `/admin/protocol/update` — sealing a version's document hash into a
    /// block makes "whitepaper vX.Y was published with hash Z at block N" an
    /// independently verifiable historical fact, not just a claim on a website.
    pub processed_protocol_update_hashes: HashSet<String>,
    /// Addresses that have received at least one EVM bridge credit. These
    /// holders paid real value (USDC/BNB) for their ANET, so — unlike mined
    /// ANTS — their balance is NOT subject to the `MIN_SESSIONS_FOR_ANET`
    /// activation gate that guards spending/transfer/DEX. Rebuilt durably on
    /// startup from block memos (`bridge:evm:<hash>`) via
    /// `collect_bridge_funded_accounts`, so the exemption survives restarts.
    pub bridge_funded_accounts: HashSet<String>,
    /// Block-derived ledger of accepted TPoW mining proofs per miner. Rebuilt
    /// purely from block history (`collect_mining_accrual_from_blocks`) on
    /// startup and incremented as each new block is sealed. Every counted proof
    /// is independently re-verified from the sealed block bytes alone (no
    /// database, oracle, or admin), so this is the chain's own trustless record
    /// of mining work — the foundation for deriving issuance from on-chain
    /// history rather than a trusted Web2 feed.
    pub mined_proof_counts: HashMap<String, u64>,
    /// Per-wallet vesting anchor for mined coins: the millisecond timestamp of
    /// the wallet's FIRST sealed `SessionActivation` credit event. Drives the
    /// wANET swap-out vesting schedule (6-month cliff, then 25% per 3 months —
    /// see `activation::vested_fraction_bps`). Rebuilt purely from block
    /// history on startup (`collect_activation_anchors`), so the schedule is
    /// an immutable function of the chain's own records.
    pub activation_anchors: HashMap<String, i64>,
    /// Latest in-memory session-progress commitment (a Merkle tree over EVERY
    /// miner's completed-session count, including sub-threshold miners). The
    /// root is sealed on-chain as a `SessionProgressRoot` event each time it
    /// changes; this tree serves per-wallet inclusion proofs. Rebuilt on the
    /// next Web2 sync after a restart (the on-chain roots persist regardless).
    pub session_commitment: Option<SessionTree>,
    /// The most recently committed session-progress root (hex). Used to avoid
    /// re-sealing an identical root every sync. Restored from block history on
    /// startup so a restart does not emit a duplicate commitment.
    pub last_session_root: Option<String>,
    /// When the in-memory `session_commitment` was last built.
    pub session_committed_at: Option<DateTime<Utc>>,
    /// Legacy -> secp map for completed (revealed) wallet migrations. Lets the
    /// node forward any later credit (e.g. a bridge credit) addressed to an
    /// already-migrated legacy address to its signable secp wallet, so funds
    /// can never strand again on an address that cannot sign. Loaded from the
    /// `wallet_migrations` table on startup and updated as migrations complete.
    pub migrated_secp: HashMap<String, String>,
    /// `.ant` names, including operations accepted but not yet sealed.
    pub domains: DomainRegistry,
    /// Wallets with a sealed Layer 1 settlement (`.ant` eligibility rule 2).
    domain_settled: HashSet<String>,
    /// Sealed `AntDomain` events per name, as (block index, event index).
    domain_index: HashMap<String, Vec<(usize, usize)>>,
    pub sealed_action_nonces: SealedActionNonces,
    /// Native NFT Identity records, including claims queued but not yet sealed.
    pub nft_identities: IdentityRegistry,
    /// Claims the producer refused, by identity id, with the reason.
    pub nft_identity_rejections: HashMap<String, String>,
    /// Creator NFTs, including operations accepted but not yet sealed.
    pub creator_nfts: CreatorNftRegistry,
    /// AIP-5 HTLC locks, including operations accepted but not yet sealed.
    pub htlcs: htlc::Registry,
    /// Network fee debited for the action currently executing (payer, ANTS).
    /// The swap-out vesting check adds it back: fees stay inside L1.
    fee_in_flight: Option<(String, u64)>,
    /// AIP-2 installments as of the last sealed block (`vesting::Ledger`).
    vesting: vesting::Ledger,
    /// `vesting` prepared for the next block, with the pending credits,
    /// clawbacks and wallet migrations applied: what admission checks against.
    vesting_pending: vesting::Ledger,
    /// AIP-3: the session counts sealed in the stored blocks and the
    /// validator set they give (`validator_set::Ledger`).
    validator_set: validator_set::Ledger,
    /// AIP-8: the fee recipients of the seats and whether they are retired
    /// (`burn::Ledger`).
    aip8: burn::Ledger,
    /// ANTS that the sealed blocks' records destroyed (`burn::records_of`):
    /// the cap counts them as issued.
    destroyed_ants: u64,
    /// A follower ledger over this node's own blocks, which reports the
    /// verified supply and burn records (`GET /supply`, `GET /burns`, the
    /// explorer). `None` if it rejected a block, which it never should.
    supply: Option<LedgerVerifier>,
    /// The read index of the blocks `supply` verified (`chain_index`): set
    /// and dropped with it.
    index: Option<ChainIndex>,
}

/// One sealed or pending operation on a `.ant` name.
#[derive(Debug, Clone, Serialize)]
pub struct DomainHistoryEntry {
    pub op: String,
    pub sealed: bool,
    pub block_height: Option<u64>,
    pub block_hash: Option<String>,
    pub confirmations: u64,
    pub timestamp: DateTime<Utc>,
    pub actor: String,
    pub action_hash: String,
    pub attributes: BTreeMap<String, String>,
}

/// Highest accepted nonce per (wallet, action) for authorizations sealed in
/// blocks (ANRC-20, `.ant`, Creator NFT, HTLC lock and native burn requests,
/// and from the AIP-4 height DEX, wrap, unwrap, export and portal-lock
/// requests). The database nonce check runs before the state lock, so two
/// concurrent actions could otherwise be sealed out of order and every
/// follower (which requires strictly increasing nonces) would reject the
/// block. Checking and advancing here, under the write lock, keeps sealed
/// order strictly increasing.
#[derive(Debug, Default)]
pub struct SealedActionNonces(HashMap<(String, String), u64>);

impl SealedActionNonces {
    pub fn from_blocks(blocks: &[Block]) -> Self {
        let mut nonces = Self::default();
        for event in blocks.iter().flat_map(|block| &block.events) {
            let Some(auth) = event
                .attributes
                .get("auth")
                .and_then(|auth| serde_json::from_str::<SignedActionAuthorization>(auth).ok())
            else {
                continue;
            };
            let op = event.attributes.get("op").map(String::as_str).unwrap_or("");
            let action = match event.event_type.as_str() {
                "TokenTransferred" => format!("anrc20_{op}"),
                domain::EVENT_TYPE => domain::action_for_op(op).unwrap_or_default().to_owned(),
                creator_nft::EVENT_TYPE => creator_nft::action_for_op(op)
                    .unwrap_or_default()
                    .to_owned(),
                htlc::LOCK_EVENT => htlc::ROUTE.to_owned(),
                burn::BURN_EVENT => burn::ROUTE.to_owned(),
                _ => match attribution::request_route(event, &auth) {
                    Some(route) => route.to_owned(),
                    None => continue,
                },
            };
            let key = (auth.wallet.trim().to_uppercase(), action);
            let last = nonces.0.entry(key).or_insert(0);
            *last = (*last).max(auth.nonce);
        }
        nonces
    }

    pub fn check(&self, wallet: &str, action: &str, nonce: u64) -> Result<()> {
        let last = self
            .0
            .get(&(wallet.to_owned(), action.to_owned()))
            .copied()
            .unwrap_or(0);
        if nonce <= last {
            return Err(anyhow!(
                "replayed or stale signed action nonce: it must be greater than {last}"
            ));
        }
        Ok(())
    }

    pub fn record(&mut self, wallet: &str, action: &str, nonce: u64) {
        self.0.insert((wallet.to_owned(), action.to_owned()), nonce);
    }
}

impl NodeState {
    pub async fn from_genesis(
        genesis: GenesisConfig,
        genesis_path: PathBuf,
        _chain_path: PathBuf,
        epoch_seconds: u64,
    ) -> Result<Self> {
        let mut accounts = HashMap::new();
        for account in genesis.accounts {
            let total_activated_ants = account.total_activated_ants.max(account.ants_balance);
            accounts.insert(
                account.address.clone(),
                AccountState {
                    address: account.address,
                    ants_balance: account.ants_balance,
                    activated_ants: account.ants_balance,
                    total_activated_ants,
                    sessions: account.sessions,
                    asset_balances: HashMap::new(),
                },
            );
        }

        let chain_db = db::connect().await?;
        db::ensure_chain_initialized(chain_db.as_ref(), &genesis.chain_id, genesis.genesis_time)
            .await?;
        let blocks = db::load_chain_blocks(chain_db.as_ref()).await?;
        validate_block_sequence(&blocks, &genesis.chain_id)?;
        let mut vesting = vesting::Ledger::new(&genesis.chain_id);
        let mut aip8 = burn::Ledger::new(&genesis.chain_id);
        replay_blocks(&mut accounts, &blocks, &mut vesting, &mut aip8)?;
        let next_height = blocks
            .last()
            .map_or(0, |block| block.block_height.saturating_add(1));
        let mut vesting_pending = vesting.clone();
        vesting_pending.prepare(next_height, &accounts);
        let validator_set = validator_set::Ledger::replay(&genesis.chain_id, &blocks)?;
        // Replay can restore newer session snapshots, so validator selection
        // must run after replay rather than against the genesis-only accounts.
        // Once AIP-3 governs the next block, the set comes from the sealed
        // counts alone, as followers derive it.
        let eligible_miners = validator_set
            .validators_for(next_height, || compute_validators_from_accounts(&accounts));
        let persisted_accounts = accounts.clone();
        let account_nonces = rebuild_account_nonces(&blocks)?;
        let dex_pools = rebuild_dex_pools_from_blocks(&blocks);
        let token_registry = rebuild_token_registry_from_blocks(&blocks);
        // Reconstruct the EVM bridge dedup set from durable block history so a
        // restart cannot allow the same BSC tx hash to be credited twice.
        let processed_evm_bridge_hashes = collect_processed_bridge_hashes(&blocks);
        // Reconstruct the set of bridge-funded recipients so the
        // session-gate exemption for real (paid-for) ANET survives restarts.
        let bridge_funded_accounts = collect_bridge_funded_accounts(&blocks);
        // Rebuild the trustless, block-derived TPoW mining ledger by
        // re-verifying every proof sealed in block history. No DB/oracle input.
        let mined_proof_counts = collect_mining_accrual_from_blocks(&blocks, &genesis.chain_id);
        // Rebuild each wallet's first-activation vesting anchor from the
        // sealed SessionActivation events, so the wANET vesting schedule is
        // derived from immutable chain history alone.
        let activation_anchors = collect_activation_anchors(&blocks);
        // Restore the last sealed session-progress root so a restart does not
        // re-emit an identical commitment before the next sync rebuilds the
        // in-memory tree.
        let last_session_root = collect_last_session_root(&blocks);
        let (domains, domain_settled, domain_index) =
            rebuild_domains_from_blocks(&blocks, &genesis.chain_id)?;
        let sealed_action_nonces = SealedActionNonces::from_blocks(&blocks);
        let nft_identities = rebuild_nft_identities_from_blocks(&blocks, &genesis.chain_id)?;
        let creator_nfts =
            rebuild_creator_nfts_from_blocks(&blocks, &genesis.chain_id, &nft_identities)?;
        let htlcs = rebuild_htlcs_from_blocks(&blocks, &genesis.chain_id)?;
        let destroyed_ants = blocks.iter().try_fold(0_u64, |total, block| {
            let destroyed = burn::records_of(block)?
                .iter()
                .filter(|record| record.burned())
                .fold(0_u64, |sum, record| sum.saturating_add(record.ants));
            anyhow::Ok(total.saturating_add(destroyed))
        })?;
        let (supply, index) = verify_own_blocks(&genesis.chain_id, &blocks).unzip();

        // Load the completed (revealed) migration map so credits to an
        // already-migrated legacy address are forwarded to its signable secp
        // wallet. Degrade gracefully if the lookup fails — forwarding simply
        // stays inactive until the next restart rather than blocking startup.
        let migrated_secp = match db::list_revealed_wallet_migrations(chain_db.as_ref()).await {
            Ok(rows) => rows
                .into_iter()
                .map(|row| {
                    (
                        row.legacy_address.trim().to_uppercase(),
                        row.secp_address.trim().to_uppercase(),
                    )
                })
                .filter(|(legacy, secp)| legacy != secp)
                .collect(),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "failed to load wallet migration map; bridge credit forwarding inactive until restart"
                );
                HashMap::new()
            }
        };

        Ok(Self {
            chain_id: genesis.chain_id,
            genesis_time: genesis.genesis_time,
            accounts,
            persisted_accounts,
            eligible_miners,
            mempool: Vec::new(),
            account_nonces,
            blocks,
            chain_db,
            pending_activated_supply_ants: 0,
            pending_state_commit: false,
            pending_block_event: None,
            pending_events: Vec::new(),
            dex_pools,
            token_registry,
            genesis_path,
            epoch_seconds,
            last_web2_sync_at: None,
            last_web2_sync_error: None,
            validator_heartbeats: HashMap::new(),
            bootstrap_validators: Vec::new(),
            pending_mining_proofs: Vec::new(),
            processed_evm_bridge_hashes,
            processed_evm_activity_hashes: HashSet::new(),
            processed_protocol_update_hashes: HashSet::new(),
            bridge_funded_accounts,
            mined_proof_counts,
            activation_anchors,
            session_commitment: None,
            last_session_root,
            session_committed_at: None,
            migrated_secp,
            domains,
            domain_settled,
            domain_index,
            sealed_action_nonces,
            nft_identities,
            nft_identity_rejections: HashMap::new(),
            creator_nfts,
            htlcs,
            fee_in_flight: None,
            vesting,
            vesting_pending,
            validator_set,
            aip8,
            destroyed_ants,
            supply,
            index,
        })
    }

    pub fn mark_web2_sync_success(&mut self) {
        self.last_web2_sync_at = Some(Utc::now());
        self.last_web2_sync_error = None;
    }

    pub fn mark_web2_sync_failure(&mut self, error: impl Into<String>) {
        self.last_web2_sync_error = Some(error.into());
    }

    /// Accept an externally-supplied validator candidate list (currently
    /// from the pi-backend sync). The list itself is treated as advisory:
    /// it is used only to materialize stub accounts for addresses the L1
    /// has not seen yet, so that on-chain session counts can later be
    /// applied to them. The authoritative validator set is then re-derived
    /// from on-chain account state via `compute_validators_from_accounts`.
    ///
    /// This makes the validator set Bitcoin-style autonomous: pi-backend
    /// cannot promote, demote, or override which accounts are validating.
    /// Only on-chain sessions (≥ `MIN_SESSIONS_FOR_ANET`) decide.
    pub fn replace_validators(&mut self, validators: Vec<String>) {
        let mut validators = validators;
        validators.sort();
        validators.dedup();
        for validator in &validators {
            self.accounts
                .entry(validator.clone())
                .or_insert(AccountState {
                    address: validator.clone(),
                    ants_balance: 0,
                    activated_ants: 0,
                    total_activated_ants: 0,
                    sessions: 0,
                    asset_balances: HashMap::new(),
                });
        }
        // On-chain truth wins. The `validators` argument is informational.
        self.refresh_eligible_miners();
    }

    /// Re-derives `eligible_miners`, the validator set of the next block: from
    /// the AIP-3 height, the set derived from the sealed session counts and
    /// the chain's bootstrap seats, which followers require as its `miners`;
    /// before it, today's rule over the pending accounts.
    fn refresh_eligible_miners(&mut self) {
        self.eligible_miners = self
            .validator_set
            .validators_for(self.next_block_height(), || {
                compute_active_validator_set(&self.accounts, &self.bootstrap_validators)
            });
    }

    /// Apply a *verified* signed session-oracle snapshot.
    ///
    /// This is the consistent, auditable replacement for trusting raw
    /// PostgreSQL session counts: the caller MUST have already verified the
    /// snapshot signature against the configured oracle address
    /// (`oracle::verify_session_snapshot`) before calling this. Session counts
    /// are applied **monotonically** — a wallet's session count is never
    /// lowered by a snapshot — so a replayed or out-of-order snapshot can only
    /// ever be a no-op, never a demotion. After applying, the validator set is
    /// re-derived from on-chain account state by the same deterministic rule
    /// used everywhere else, so Web2 supplies the input and the chain alone
    /// decides eligibility.
    ///
    /// Returns the number of accounts whose session count increased.
    pub fn apply_session_oracle(&mut self, entries: &[(String, u64)]) -> usize {
        let mut updated = 0_usize;
        let mut session_events: Vec<ChainEvent> = Vec::new();
        for (raw_wallet, sessions) in entries {
            let wallet = raw_wallet.trim().to_uppercase();
            if !crate::transaction::is_valid_anet_wallet(&wallet) {
                continue;
            }
            let entry = self.accounts.entry(wallet.clone()).or_insert(AccountState {
                address: wallet.clone(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
                asset_balances: HashMap::new(),
            });
            if *sessions > entry.sessions {
                let sessions_delta = *sessions - entry.sessions;
                entry.sessions = *sessions;
                updated += 1;
                // Record the session increase as an immutable on-chain receipt,
                // attributed to the signed oracle (the future verifiable feed).
                // Mint-neutral: the oracle path only raises session counts.
                session_events.push(session_activation_event(
                    &wallet,
                    entry.sessions,
                    sessions_delta,
                    0,
                    entry.total_activated_ants,
                    "signed_oracle",
                ));
            }
        }
        if updated > 0 {
            self.refresh_eligible_miners();
            self.pending_events.append(&mut session_events);
            self.pending_block_event = Some("Oracle: Session Snapshot".to_owned());
            self.pending_state_commit = true;
        }
        updated
    }

    /// Commit a Merkle root over EVERY miner's completed-session count to the
    /// chain. This is the "both" model: the single root is sealed on-chain (so
    /// even sub-threshold miners' session progress is committed and tamper-
    /// evident, while every node stores just one hash), and the in-memory tree
    /// serves per-wallet inclusion proofs (`/sessions/proof/:wallet`).
    ///
    /// In addition to the root, this emits a **bounded** set of per-wallet
    /// `SessionMilestone` events for miners — including sub-threshold miners —
    /// whose progress crossed a meaningful boundary since the previous
    /// commitment: first appearance on-chain (`joined`) and crossing the
    /// 1,000-session spend threshold (`eligible`). These are once-per-miner
    /// lifetime events, so they make each miner's key milestones explicit
    /// on-chain without the unbounded bloat of one event per session (which the
    /// Merkle root already commits). Per-session granularity stays in the root;
    /// individual events stay milestone-only.
    ///
    /// Strictly mint-neutral and balance-neutral: it records a commitment to
    /// session data; it never credits, mints, or changes any balance. Spend
    /// eligibility is still governed solely by `MIN_SESSIONS_FOR_ANET`.
    ///
    /// Returns the new root hex when the commitment changed (and was sealed for
    /// the next block), or `None` when the root is unchanged (no-op, no block).
    pub fn commit_session_progress(
        &mut self,
        entries: Vec<(String, u64)>,
        as_of: DateTime<Utc>,
    ) -> Option<String> {
        // Defensive cap so a pathological sync (e.g. the first commit after a
        // long outage) can never seal an enormous block of milestone events.
        const MILESTONE_EVENT_CAP: usize = 5_000;

        let tree = SessionTree::build(&entries);
        let root = tree.root();
        let leaf_count = tree.leaf_count();
        let unchanged = self.last_session_root.as_deref() == Some(root.as_str());

        // Detect per-wallet milestone crossings against the PREVIOUS in-memory
        // commitment. Skipped when there is no previous tree (first sync, or
        // just after a restart) so a cold start never re-emits a `joined`
        // milestone for every existing miner — the Merkle root remains the
        // authoritative record across that gap.
        let (mut milestones, milestones_truncated) = if unchanged {
            (Vec::new(), false)
        } else {
            detect_session_milestones(self.session_commitment.as_ref(), &tree, MILESTONE_EVENT_CAP)
        };

        // Refresh the in-memory tree so proofs reflect the latest data, even
        // when the root is unchanged. Done after the diff, which needs the
        // previous tree.
        self.session_commitment = Some(tree);
        self.session_committed_at = Some(as_of);

        if unchanged {
            return None;
        }

        let milestone_count = milestones.len() as u64;
        self.pending_events.push(
            ChainEvent::new("SessionProgressRoot")
                .attr("root", &root)
                .attr("leaf_count", leaf_count as u64)
                .attr("milestones", milestone_count)
                .attr("milestones_truncated", milestones_truncated)
                .attr("as_of", as_of.to_rfc3339()),
        );
        self.pending_events.append(&mut milestones);
        if self.pending_block_event.is_none() {
            self.pending_block_event = Some(format!(
                "Sessions: Progress Commitment ({leaf_count} miners)"
            ));
        }
        self.pending_state_commit = true;
        self.last_session_root = Some(root.clone());
        Some(root)
    }

    /// Inclusion proof that a wallet's committed session count is sealed under
    /// the latest on-chain session-progress root. `None` if no commitment has
    /// been built yet (e.g. immediately after restart, before the next sync) or
    /// the wallet has no committed sessions.
    pub fn session_inclusion_proof(&self, wallet: &str) -> Option<SessionInclusionProof> {
        self.session_commitment
            .as_ref()
            .and_then(|tree| tree.inclusion_proof(wallet))
    }

    /// Summary of the current session-progress commitment for `/sessions/root`.
    pub fn session_root_view(&self) -> SessionRootView {
        SessionRootView {
            root: self.last_session_root.clone(),
            leaf_count: self
                .session_commitment
                .as_ref()
                .map(|tree| tree.leaf_count()),
            as_of: self.session_committed_at,
            proofs_available: self.session_commitment.is_some(),
        }
    }

    /// Seed bootstrap validators (Satoshi-mode).
    ///
    /// During the first phase of the chain — before any organic account has
    /// crossed `MIN_SESSIONS_FOR_ANET` — block production would halt because
    /// the deterministic validator-selection rule would return an empty set.
    ///
    /// To mirror Bitcoin's earliest era (Satoshi mining the first ~14k blocks
    /// largely alone, with no governance vote to enable him), this method
    /// admits a small operator-controlled set of addresses into the on-chain
    /// accounts map at exactly `MIN_SESSIONS_FOR_ANET` sessions and records
    /// them as bootstrap seats. They keep the chain producing blocks during the
    /// earliest phase via the backfill rule in [`compute_active_validator_set`].
    ///
    /// Sunset is fully automatic and requires no operator action: organic
    /// validators always outrank bootstrap seats, so the number of seated
    /// bootstrap validators shrinks as the network grows, and once
    /// [`BOOTSTRAP_SUNSET_ORGANIC_QUORUM`] independent organic validators are
    /// eligible, every bootstrap seat is retired from the active set at once.
    ///
    /// This call is idempotent and never decreases an existing session count,
    /// so re-running it on every periodic Web2 sync is safe.
    pub fn seed_bootstrap_validators(&mut self, addresses: &[String]) -> usize {
        let mut seeded = 0_usize;
        for raw in addresses {
            let normalized = raw.trim().to_uppercase();
            if !crate::transaction::is_valid_anet_wallet(&normalized) {
                continue;
            }
            // Remember the seat as bootstrap so the explorer can label it.
            // This is display-only metadata; it never alters selection.
            if !self.bootstrap_validators.contains(&normalized) {
                self.bootstrap_validators.push(normalized.clone());
            }
            let entry = self
                .accounts
                .entry(normalized.clone())
                .or_insert(AccountState {
                    address: normalized.clone(),
                    ants_balance: 0,
                    activated_ants: 0,
                    total_activated_ants: 0,
                    sessions: 0,
                    asset_balances: HashMap::new(),
                });
            if entry.sessions < crate::activation::MIN_SESSIONS_FOR_ANET {
                entry.sessions = crate::activation::MIN_SESSIONS_FOR_ANET;
                seeded += 1;
            }
        }
        if seeded > 0 {
            self.refresh_eligible_miners();
            self.pending_block_event = Some("Consensus: Bootstrap Validators".to_owned());
            self.pending_state_commit = true;
        }
        seeded
    }

    pub fn record_validator_heartbeat(
        &mut self,
        wallet: String,
        endpoint: Option<String>,
        client_version: Option<String>,
    ) {
        let normalized_wallet = wallet.trim().to_uppercase();
        if normalized_wallet.is_empty() {
            return;
        }

        self.validator_heartbeats.insert(
            normalized_wallet,
            ValidatorHeartbeatState {
                endpoint: endpoint
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                client_version: client_version
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                last_seen_at: Utc::now(),
            },
        );
    }

    pub fn validator_heartbeat_views(&self, max_age_seconds: i64) -> Vec<ValidatorHeartbeatView> {
        let cutoff = Utc::now() - chrono::Duration::seconds(max_age_seconds.max(1));
        let mut entries = self
            .validator_heartbeats
            .iter()
            .filter(|(_, heartbeat)| heartbeat.last_seen_at >= cutoff)
            .map(|(wallet, heartbeat)| ValidatorHeartbeatView {
                wallet: wallet.clone(),
                endpoint: heartbeat.endpoint.clone(),
                client_version: heartbeat.client_version.clone(),
                last_seen_at: heartbeat.last_seen_at,
                is_eligible: self.eligible_miners.iter().any(|miner| miner == wallet),
            })
            .collect::<Vec<_>>();

        entries.sort_by(|left, right| right.last_seen_at.cmp(&left.last_seen_at));
        entries
    }

    /// Build a rich, read-only directory of the active validator set for the
    /// public explorer. Combines the deterministically-derived eligible set
    /// (sessions DESC) with live heartbeat status and a session-weight voting
    /// power share. Pure read — never mutates state or touches consensus.
    pub fn validator_directory(&self, online_window_seconds: i64) -> ValidatorDirectory {
        let cutoff = Utc::now() - chrono::Duration::seconds(online_window_seconds.max(1));
        let total_session_weight: u64 = self
            .eligible_miners
            .iter()
            .filter_map(|addr| self.accounts.get(addr))
            .fold(0_u64, |total, account| {
                total.saturating_add(account.sessions)
            });

        let mut validators = Vec::with_capacity(self.eligible_miners.len());
        let mut bootstrap_count = 0_usize;
        let mut online_count = 0_usize;

        for (idx, addr) in self.eligible_miners.iter().enumerate() {
            let account = self.accounts.get(addr);
            let sessions = account.map(|a| a.sessions).unwrap_or(0);
            let ants_balance = account.map(|a| a.ants_balance).unwrap_or(0);
            let is_bootstrap = self.bootstrap_validators.iter().any(|b| b == addr);
            if is_bootstrap {
                bootstrap_count += 1;
            }
            let heartbeat = self.validator_heartbeats.get(addr);
            let online = heartbeat.map(|h| h.last_seen_at >= cutoff).unwrap_or(false);
            if online {
                online_count += 1;
            }
            let voting_power_bps = if total_session_weight > 0 {
                ((sessions as u128 * 10_000u128) / total_session_weight as u128) as u32
            } else {
                0
            };

            validators.push(ValidatorView {
                rank: idx + 1,
                address: addr.clone(),
                sessions,
                anet_balance: format_anet_fixed(ants_balance),
                ants_balance,
                eligible: true,
                is_bootstrap,
                voting_power_bps,
                online,
                last_seen_at: heartbeat.map(|h| h.last_seen_at),
                endpoint: heartbeat.and_then(|h| h.endpoint.clone()),
                client_version: heartbeat.and_then(|h| h.client_version.clone()),
            });
        }

        let total_eligible = validators.len();
        let organic_count = total_eligible.saturating_sub(bootstrap_count);
        ValidatorDirectory {
            threshold_sessions: crate::activation::MIN_SESSIONS_FOR_ANET,
            max_validators: crate::activation::MAX_VALIDATORS,
            total_eligible,
            bootstrap_count,
            organic_count,
            online_count,
            total_session_weight,
            sunset_quorum: BOOTSTRAP_SUNSET_ORGANIC_QUORUM,
            bootstrap_retired: bootstrap_count == 0 && !self.bootstrap_validators.is_empty(),
            validators,
        }
    }

    /// Buffer a freshly-verified TPoW proof for inclusion in the next block.
    ///
    /// The caller MUST have already verified the proof (signature, difficulty
    /// floor, chain id, freshness) via `verify_tpow_proof_submission`. The
    /// complete submission is stored verbatim so it can be sealed into the
    /// block unchanged and re-verified by anyone from chain history.
    pub fn record_mining_proof(&mut self, submission: TPoWProofSubmission) -> Result<()> {
        let normalized_miner = submission.miner.trim().to_uppercase();
        if !self
            .eligible_miners
            .iter()
            .any(|wallet| wallet == &normalized_miner)
        {
            return Err(anyhow!("mining proof wallet is not an active validator"));
        }
        if self.pending_mining_proofs.len() >= 10_000 {
            return Err(anyhow!("pending mining proof queue is full"));
        }
        // One proof per validator per block, so no validator can fill blocks.
        if self.pending_mining_proofs.iter().any(|proof| {
            proof
                .submission
                .miner
                .trim()
                .eq_ignore_ascii_case(&normalized_miner)
        }) {
            return Err(anyhow!(
                "this validator already has a proof waiting for the next block"
            ));
        }

        self.pending_mining_proofs.push(PendingMiningProof {
            submission,
            submitted_at: Utc::now(),
        });
        Ok(())
    }

    pub fn pending_proofs_for_block(&self, max_age_seconds: i64) -> Vec<serde_json::Value> {
        let cutoff = Utc::now() - chrono::Duration::seconds(max_age_seconds.max(60));
        self.pending_mining_proofs
            .iter()
            .filter(|proof| proof.submitted_at >= cutoff)
            .map(|proof| {
                // Serialize the proof through its own `Serialize` impl so the
                // sealed bytes round-trip exactly back into a
                // `TPoWProofSubmission` during trustless re-verification. The
                // extra `submitted_at` field is informational and ignored on
                // re-parse.
                let mut value = serde_json::to_value(&proof.submission)
                    .unwrap_or_else(|_| serde_json::json!({}));
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "submitted_at".to_owned(),
                        serde_json::Value::String(proof.submitted_at.to_rfc3339()),
                    );
                }
                value
            })
            .collect()
    }

    pub fn sync_activated_accounts(
        &mut self,
        activated_accounts: Vec<crate::activation::GenesisAccount>,
    ) -> Result<ActivationSyncResult> {
        let mut accounts_updated = 0_usize;
        let mut credited_ants = 0_u64;
        let mut removed_ants = 0_u64;
        let mut metadata_changed = false;

        let mut active_addresses = std::collections::HashSet::new();

        // Running total of all issued ANTS, used to enforce the hard supply cap
        // on-chain as accounts are credited below. The chain validates issuance
        // independently of Web2: even a buggy or compromised Web2 feed can never
        // mint ANET past `MAX_SUPPLY_ANTS` (21,000,000 ANET). Issuance is
        // cumulative: the ANET outstanding plus every ANT ever burned, so a
        // burn never makes room for new issuance (AIP-8).
        let mut current_supply_ants = self.cumulative_issuance_ants();
        let mut supply_cap_logged = false;
        let mut over_bound_accounts = 0_usize;
        let mut withheld_ants = 0_u64;

        // B1: immutable, mint-NEUTRAL on-chain session receipts. We record one
        // structured `SessionActivation` event per account whose sessions rise
        // or whose activation is credited, then seal them into the block
        // alongside the existing account-state changes. These events never mint
        // — the credit math below is unchanged and still bounded by the supply
        // cap; the events only make each activation an explicit, immutable,
        // independently-replayable on-chain record.
        let mut session_events: Vec<ChainEvent> = Vec::new();
        let next_height = self.next_block_height();

        for mut activated in activated_accounts {
            // A credit can only go to an address a wallet can spend from.
            activated.address = activated.address.trim().to_uppercase();
            if !crate::transaction::is_valid_anet_wallet(&activated.address) {
                tracing::warn!(address = %activated.address, "skipped activation for an invalid wallet address");
                continue;
            }
            active_addresses.insert(activated.address.clone());
            let credit_open = self
                .aip8
                .rule()
                .takes_activation_credit(next_height, &activated.address);
            let entry = self
                .accounts
                .entry(activated.address.clone())
                .or_insert(AccountState {
                    address: activated.address.clone(),
                    ants_balance: 0,
                    activated_ants: 0,
                    total_activated_ants: 0,
                    sessions: 0,
                    asset_balances: HashMap::new(),
                });

            let mut sessions_delta = 0_u64;
            if activated.sessions > entry.sessions {
                sessions_delta = activated.sessions - entry.sessions;
                entry.sessions = activated.sessions;
                metadata_changed = true;
            }

            let mut credited_delta = 0_u64;
            if credit_open && activated.ants_balance > entry.total_activated_ants {
                let requested = activated
                    .ants_balance
                    .checked_sub(entry.total_activated_ants)
                    .ok_or_else(|| anyhow!("activation delta underflowed"))?;
                // Per-account bound: Web2 can never activate more for a wallet
                // than its sessions could earn at the highest per-session
                // reward, so a bad or compromised Web2 row cannot mint freely.
                let account_room = crate::activation::max_activation_for_sessions(entry.sessions)
                    .saturating_sub(entry.total_activated_ants);
                if requested > account_room {
                    over_bound_accounts += 1;
                    withheld_ants = withheld_ants.saturating_add(requested - account_room);
                }
                let requested = requested.min(account_room);
                // Bitcoin-style hard ceiling, enforced ON-CHAIN: total issued
                // ANTS may never exceed `MAX_SUPPLY_ANTS`. Once the cap is
                // reached the node refuses to mint further activation, no matter
                // what Web2 reports — this is the chain validating its own
                // monetary policy.
                let room = crate::activation::MAX_SUPPLY_ANTS.saturating_sub(current_supply_ants);
                let delta = requested.min(room);
                if delta == 0 {
                    if room == 0 && !supply_cap_logged {
                        tracing::warn!(
                            max_supply_ants = crate::activation::MAX_SUPPLY_ANTS,
                            current_supply_ants,
                            address = %activated.address,
                            "ANET hard supply cap reached; refusing further activation issuance"
                        );
                        supply_cap_logged = true;
                    }
                } else {
                    entry.ants_balance = entry
                        .ants_balance
                        .checked_add(delta)
                        .ok_or_else(|| anyhow!("account activation overflowed"))?;
                    entry.activated_ants = entry
                        .activated_ants
                        .checked_add(delta)
                        .ok_or_else(|| anyhow!("account activation remainder overflowed"))?;
                    // Advance the credited high-water mark only by what was
                    // actually minted. In the normal (uncapped) case this equals
                    // `activated.ants_balance`; if the cap clamps the credit, a
                    // later sync can mint the remainder only if cap room ever
                    // reopens — never more than `MAX_SUPPLY_ANTS` in aggregate.
                    entry.total_activated_ants = entry
                        .total_activated_ants
                        .checked_add(delta)
                        .ok_or_else(|| anyhow!("account activation high-water overflowed"))?;
                    current_supply_ants = current_supply_ants.saturating_add(delta);
                    credited_ants = credited_ants
                        .checked_add(delta)
                        .ok_or_else(|| anyhow!("credited activation total overflowed"))?;
                    self.pending_activated_supply_ants = self
                        .pending_activated_supply_ants
                        .checked_add(delta)
                        .ok_or_else(|| anyhow!("pending activation total overflowed"))?;
                    accounts_updated += 1;
                    metadata_changed = true;
                    credited_delta = delta;
                }
            }

            if sessions_delta > 0 || credited_delta > 0 {
                // First credited activation seals this wallet's vesting anchor.
                let now_ms = Utc::now().timestamp_millis();
                if credited_delta > 0 {
                    self.activation_anchors
                        .entry(activated.address.clone())
                        .or_insert(now_ms);
                }
                let anchor_ms = self.activation_anchors.get(&activated.address).copied();
                let mut event = session_activation_event(
                    &activated.address,
                    entry.sessions,
                    sessions_delta,
                    credited_delta,
                    entry.total_activated_ants,
                    "web2_sync",
                );
                if let Some(anchor) = anchor_ms {
                    event = event.attr("vesting_anchor_ms", anchor);
                }
                session_events.push(event);
            }
        }

        if over_bound_accounts > 0 {
            tracing::warn!(
                over_bound_accounts,
                withheld_ants,
                "Web2 balances exceed what their sessions could earn; excess not activated"
            );
        }

        for entry in self.accounts.values_mut() {
            if entry.sessions < crate::activation::MIN_SESSIONS_FOR_ANET
                && entry.activated_ants > 0
                && !active_addresses.contains(&entry.address)
            {
                let removed = entry.activated_ants;
                entry.ants_balance = entry
                    .ants_balance
                    .checked_sub(removed)
                    .ok_or_else(|| anyhow!("retroactive activation clawback underflowed"))?;
                removed_ants = removed_ants
                    .checked_add(removed)
                    .ok_or_else(|| anyhow!("removed activation total overflowed"))?;
                entry.activated_ants = 0;
                entry.total_activated_ants = 0;
                metadata_changed = true;
                // Record the clawback too, so the on-chain event log stays a
                // faithful, immutable mirror of activation state transitions.
                session_events.push(
                    ChainEvent::new("SessionActivationClawback")
                        .attr("address", &entry.address)
                        .attr("sessions", entry.sessions)
                        .attr("removed_ants", removed)
                        .attr("eligible", false),
                );
            }
        }

        // Seal the receipts into the next block (events are committed to the
        // block hash). Done before the metadata-changed bookkeeping below so a
        // block is produced whenever any receipt was emitted.
        if !session_events.is_empty() {
            let now_ms = Utc::now().timestamp_millis();
            for event in &session_events {
                self.vesting_pending.apply_event(event, now_ms);
            }
            self.pending_events.append(&mut session_events);
            metadata_changed = true;
        }

        if metadata_changed {
            // The genesis configuration is never rewritten: a restart replays
            // the sealed blocks from it, and their account post-states already
            // hold every activation.
            self.pending_state_commit = true;
            if self.pending_block_event.is_none() {
                self.pending_block_event = Some("Activation: Account Sync".to_owned());
            }
        }

        // Re-derive validator set whenever session counts may have changed.
        // Bitcoin-style: validation eligibility is an automatic, deterministic
        // function of on-chain state; any account that just crossed
        // `MIN_SESSIONS_FOR_ANET` becomes a validator on the next block, and
        // any account that fell below (e.g. via clawback above) drops out.
        // Bootstrap seats auto-sunset once enough organic validators exist.
        self.refresh_eligible_miners();

        if removed_ants > 0 {
            tracing::info!(
                accounts_updated = accounts_updated,
                credited_ants = credited_ants,
                removed_ants = removed_ants,
                min_sessions = crate::activation::MIN_SESSIONS_FOR_ANET,
                "removed legacy Web2-derived ANET from under-threshold wallets"
            );
        }

        Ok(ActivationSyncResult {
            accounts_updated,
            credited_ants,
        })
    }

    pub fn latest_blocks(&self, limit: usize) -> Vec<Block> {
        self.blocks.iter().rev().take(limit).cloned().collect()
    }

    pub fn block_by_id(&self, id: &str) -> Option<Block> {
        if let Ok(height) = id.parse::<u64>() {
            return self
                .blocks
                .iter()
                .find(|block| block.block_height == height)
                .cloned();
        }

        self.blocks.iter().find(|block| block.hash == id).cloned()
    }

    pub fn blocks_in_range(&self, from: u64, to: u64, max: usize) -> Vec<Block> {
        if to < from || max == 0 {
            return Vec::new();
        }
        self.blocks
            .iter()
            .filter(|block| block.block_height >= from && block.block_height <= to)
            .take(max)
            .cloned()
            .collect()
    }

    /// Contiguous range by linked-chain position, not the legacy height label.
    /// Early production history contains a few non-contiguous labels, so sync
    /// verification uses this mode to avoid gaps or early exit.
    pub fn blocks_in_position_range(&self, from: u64, to: u64, max: usize) -> Vec<Block> {
        if to < from || max == 0 {
            return Vec::new();
        }
        let requested = to.saturating_sub(from).saturating_add(1).min(max as u64) as usize;
        let start = usize::try_from(from).unwrap_or(usize::MAX);
        self.blocks
            .iter()
            .skip(start)
            .take(requested)
            .cloned()
            .collect()
    }

    /// Phase 0 (decentralization): the minimal chain-tip descriptor a follower
    /// needs to (a) confirm it is talking to the same chain (chain_id +
    /// genesis_hash) and (b) know how far it must sync (tip height + hash).
    /// `genesis_hash` is the hash of block 0; if the chain has no blocks yet
    /// both hashes are empty strings.
    pub fn sync_head(&self) -> SyncHead {
        let genesis_hash = self
            .blocks
            .first()
            .map(|block| block.hash.clone())
            .unwrap_or_default();
        let (tip_height, tip_hash) = self
            .blocks
            .last()
            .map(|block| (Some(block.block_height), block.hash.clone()))
            .unwrap_or((None, String::new()));
        SyncHead {
            chain_id: self.chain_id.clone(),
            genesis_hash,
            tip_height,
            tip_hash,
            block_count: self.blocks.len() as u64,
        }
    }

    pub fn account_view(&self, address: &str) -> Option<AccountView> {
        self.accounts.get(address).map(|account| {
            let now_ms = Utc::now().timestamp_millis();
            let anchor_ms = self.activation_anchors.get(address).copied();
            let unvested = crate::activation::unvested_activated_ants(
                account.total_activated_ants,
                anchor_ms,
                now_ms,
            );
            let vested_bps = match anchor_ms {
                Some(anchor) => crate::activation::vested_fraction_bps(anchor, now_ms),
                None => 0,
            };
            let unlocks = self.vesting_pending.is_active().then(|| {
                self.vesting_pending
                    .unlocks(address, now_ms, account.ants_balance)
            });
            let locked = unlocks.as_deref().map(vesting::sum);
            let unlocked = locked.map(|locked| account.ants_balance.saturating_sub(locked));
            let (swap_vested_bps, swap_locked_ants) = match (locked, unlocked) {
                // AIP-2: only unlocked ANET leaves Layer 1.
                (Some(locked), Some(unlocked)) => {
                    let bps = (u128::from(unlocked) * 10_000)
                        .checked_div(u128::from(account.ants_balance))
                        .map_or(10_000, |bps| bps as u64);
                    (bps, locked)
                }
                _ => (vested_bps, unvested.min(account.ants_balance)),
            };
            AccountView {
                address: account.address.clone(),
                ants_balance: account.ants_balance,
                anet_balance: format_anet_fixed(account.ants_balance),
                asset_balances: account.asset_balances.clone(),
                sessions: account.sessions,
                mined_proofs: self.mined_proof_counts.get(address).copied().unwrap_or(0),
                is_validator: self.eligible_miners.iter().any(|miner| miner == address),
                total_activated_ants: account.total_activated_ants,
                vesting_anchor_ms: anchor_ms,
                swap_vested_bps,
                swap_locked_ants,
                locked_ants: locked,
                unlocked_ants: unlocked,
                spendable_ants: unlocked.map(|unlocked| {
                    unlocked.saturating_sub(self.mempool_debits(address).unwrap_or(u64::MAX))
                }),
                unlocks,
            }
        })
    }

    /// All native ANET: wallet balances, DEX pool reserves and the ANET backing
    /// WANET, the same total followers report as `native_supply_ants`.
    pub fn native_supply_ants(&self) -> u64 {
        native_supply_of(&self.accounts, &self.dex_pools, &self.token_registry)
    }

    /// Cumulative issuance as the 21,000,000 ANET cap counts it: the native
    /// ANET outstanding, pending operations included, plus every ANT that a
    /// sealed or pending record destroyed (`cumulative_issuance`).
    pub fn cumulative_issuance_ants(&self) -> u64 {
        cumulative_issuance(
            self.native_supply_ants(),
            self.destroyed_ants,
            &self.pending_events,
        )
    }

    /// `GET /supply` from this node's own verification of its blocks (the
    /// follower ledger it runs on them); `None` if it is unavailable.
    pub fn supply_json(&self) -> Option<serde_json::Value> {
        let ledger = self.supply.as_ref()?;
        let mut supply = crate::ledger::supply_json(
            &self.chain_id,
            self.blocks.last().map(|block| block.block_height),
            &ledger.report(),
        );
        supply["source"] = serde_json::json!(
            "ANET Core producer: every sealed block replayed and verified by this node's follower ledger"
        );
        Some(supply)
    }

    /// The follower ledger this node runs on its own blocks.
    pub fn supply_ledger(&self) -> Option<&LedgerVerifier> {
        self.supply.as_ref()
    }

    /// The read index of the same blocks (`chain_index`).
    pub fn read_index(&self) -> Option<&ChainIndex> {
        self.index.as_ref()
    }

    pub fn network_summary(&self) -> NetworkSummary {
        let now = Utc::now();
        let (current_epoch_start, current_epoch_end) =
            crate::consensus::current_epoch_window(now, self.epoch_seconds);
        let accounts_total_ants: u64 = self.accounts.values().fold(0_u64, |total, account| {
            total.saturating_add(account.ants_balance)
        });
        let chain_activated_ants: u64 = self.blocks.iter().fold(0_u64, |total, block| {
            total.saturating_add(block.activated_supply_ants)
        });
        // If runtime account state is empty after restart/sync drift, preserve a stable
        // supply display from finalized block history instead of showing a false zero.
        let total_ants = if accounts_total_ants == 0 && chain_activated_ants > 0 {
            chain_activated_ants
        } else {
            accounts_total_ants
        };
        let used_supply_history_fallback = accounts_total_ants == 0 && chain_activated_ants > 0;
        let active_miners = if self.eligible_miners.is_empty() {
            self.blocks
                .last()
                .map(|block| block.miners.len())
                .unwrap_or(0)
        } else {
            self.eligible_miners.len()
        };
        let used_validator_history_fallback = self.eligible_miners.is_empty()
            && self
                .blocks
                .last()
                .map(|block| !block.miners.is_empty())
                .unwrap_or(false);
        let has_pending_block_work = self.has_pending_block_work();

        NetworkSummary {
            chain_id: self.chain_id.clone(),
            epoch_seconds: self.epoch_seconds,
            total_ants,
            total_anet: format_anet_fixed(total_ants),
            used_supply_history_fallback,
            active_miners,
            used_validator_history_fallback,
            latest_block_height: self.blocks.last().map(|block| block.block_height),
            current_epoch_start,
            current_epoch_end,
            seconds_until_epoch_end: (current_epoch_end - now).num_seconds().max(0),
            mempool_depth: self.mempool.len() as u64,
            pending_activated_supply_ants: self.pending_activated_supply_ants,
            has_pending_block_work,
            last_web2_sync_at: self.last_web2_sync_at,
            last_web2_sync_error: self.last_web2_sync_error.clone(),
        }
    }

    pub fn queue_transaction(&mut self, transaction: Transaction) -> Result<String> {
        transaction.validate_signed_for_chain(&self.chain_id)?;
        if self.amendment_active() && transaction.fee_ants != fee::FIXED_NETWORK_FEE_ANTS {
            return Err(anyhow!(
                "the network fee is exactly 25,000 ANTS (0.00025 ANET): sign the transfer with fee_ants = {}",
                fee::FIXED_NETWORK_FEE_ANTS
            ));
        }

        if self.mempool.len() >= MAX_MEMPOOL_TRANSACTIONS {
            return Err(anyhow!("mempool is full"));
        }

        // Bridge-funded holders paid real value for their ANET, so their
        // balance is exempt from the mined-ANTS activation gate on both the
        // send and receive side.
        let sender_bridge_funded = self.bridge_funded_accounts.contains(&transaction.from);
        let recipient_bridge_funded = self.bridge_funded_accounts.contains(&transaction.to);
        // AIP-2: unlocked ANET moves between any addresses; only the locked
        // part of a transfer needs a recipient with 1,000 sessions (below).
        let aip2 = self.vesting_pending.is_active();

        let sender = self
            .accounts
            .get(&transaction.from)
            .ok_or_else(|| anyhow!("sender account not found in state"))?;

        if !aip2
            && !Self::allow_ineligible_wallet_test_mode()
            && !sender_bridge_funded
            && sender.sessions < crate::activation::MIN_SESSIONS_FOR_ANET
        {
            return Err(anyhow!(
                "sender must complete at least {} Web2 sessions before spending mined ANTS/ANET or sending P2P",
                crate::activation::MIN_SESSIONS_FOR_ANET
            ));
        }

        if !aip2 {
            let recipient = self.accounts.get(&transaction.to).ok_or_else(|| {
                anyhow!("recipient must complete at least 1000 Web2 sessions before receiving ANET")
            })?;

            if !Self::allow_ineligible_wallet_test_mode()
                && !recipient_bridge_funded
                && recipient.sessions < crate::activation::MIN_SESSIONS_FOR_ANET
            {
                return Err(anyhow!(
                    "recipient must complete at least {} Web2 sessions before participating in P2P ANET transfers",
                    crate::activation::MIN_SESSIONS_FOR_ANET
                ));
            }
        }

        let committed_nonce = self
            .account_nonces
            .get(&transaction.from)
            .copied()
            .unwrap_or(0);
        if transaction.nonce <= committed_nonce {
            return Err(anyhow!(
                "stale nonce: expected nonce greater than {committed_nonce}"
            ));
        }

        let mut pending_nonces = self
            .mempool
            .iter()
            .filter(|tx| tx.from == transaction.from)
            .map(|tx| tx.nonce)
            .collect::<Vec<_>>();
        pending_nonces.sort_unstable();

        if pending_nonces.contains(&transaction.nonce) {
            return Err(anyhow!("duplicate nonce already queued for sender"));
        }

        let mut expected_nonce = committed_nonce
            .checked_add(1)
            .ok_or_else(|| anyhow!("nonce overflowed"))?;
        for pending in pending_nonces {
            match pending.cmp(&expected_nonce) {
                std::cmp::Ordering::Equal => {
                    expected_nonce = expected_nonce
                        .checked_add(1)
                        .ok_or_else(|| anyhow!("nonce overflowed"))?;
                }
                std::cmp::Ordering::Greater => break,
                std::cmp::Ordering::Less => {}
            }
        }

        if transaction.nonce != expected_nonce {
            return Err(anyhow!(
                "invalid nonce: expected {}, got {}",
                expected_nonce,
                transaction.nonce
            ));
        }

        let transaction_id = transaction.id()?;
        if self
            .mempool
            .iter()
            .any(|queued| queued.id().map(|id| id == transaction_id).unwrap_or(false))
        {
            return Err(anyhow!("duplicate transaction already queued"));
        }

        let pending_outgoing = self.mempool_debits(&transaction.from)?;

        let required = transaction.total_debit()?;
        let available = sender
            .ants_balance
            .checked_sub(pending_outgoing)
            .ok_or_else(|| anyhow!("sender has no spendable balance left"))?;

        if available < required {
            return Err(anyhow!("insufficient ANTS balance for transaction and fee"));
        }
        if aip2 {
            // Queued transfers spend unlocked coins first, so what they leave
            // unlocked is what this one may send to any address.
            let unlocked = available.saturating_sub(self.locked_now(&transaction.from));
            if required > unlocked && !self.vesting_pending.is_eligible(&transaction.to) {
                return Err(anyhow!(
                    "this transfer needs {required} ANTS (amount plus fee) and {unlocked} ANTS are unlocked beyond your queued transfers; ANET still vesting can go only to a wallet with at least {} sessions (AIP-2)",
                    crate::activation::MIN_SESSIONS_FOR_ANET
                ));
            }
        }

        self.mempool.push(transaction);
        Ok(transaction_id)
    }

    /// ANTS that `address` has already committed to queued transfers. These
    /// are debited only when the block is built, so anything that debits a
    /// balance immediately must leave them covered.
    fn mempool_debits(&self, address: &str) -> Result<u64> {
        self.mempool
            .iter()
            .filter(|tx| tx.from == address)
            .try_fold(0_u64, |sum, tx| {
                sum.checked_add(tx.total_debit()?)
                    .ok_or_else(|| anyhow!("pending debit overflowed"))
            })
    }

    /// Immediate debits (DEX, bridge) must leave queued transfers funded and,
    /// under AIP-2, may use only unlocked ANET.
    fn ensure_spendable(&self, address: &str, amount_ants: u64) -> Result<()> {
        let balance = self
            .accounts
            .get(address)
            .map_or(0, |account| account.ants_balance);
        let free = balance.saturating_sub(self.mempool_debits(address)?);
        if free < amount_ants {
            return Err(anyhow!(
                "insufficient ANET balance: this needs {amount_ants} ANTS beyond your queued transfers"
            ));
        }
        let unlocked = free.saturating_sub(self.locked_now(address));
        if unlocked < amount_ants {
            return Err(vesting::only_unlocked(amount_ants, unlocked));
        }
        Ok(())
    }

    /// AIP-2: ANTS of `address` still vesting now, as of the pending state
    /// (always 0 before the activation height).
    fn locked_now(&self, address: &str) -> u64 {
        self.vesting_pending
            .locked(address, Utc::now().timestamp_millis())
    }

    pub fn has_pending_block_work(&self) -> bool {
        !self.mempool.is_empty()
            || self.pending_activated_supply_ants > 0
            || self.pending_state_commit
            || !self.pending_mining_proofs.is_empty()
            || htlc::heartbeat_due(
                self.htlcs.has_open(),
                self.blocks.last().map(|block| block.epoch_end),
                Utc::now(),
            )
    }

    /// Height of the block that will seal anything accepted now: the mempool
    /// and pending events are sealed together in the next block, except a
    /// queued transfer that only a credit of that block funds, which waits
    /// for the block after it.
    pub fn next_block_height(&self) -> u64 {
        self.blocks
            .last()
            .map_or(0, |block| block.block_height.saturating_add(1))
    }

    /// Whether the v4.9 amendment (fixed fee, NFT Identity) governs the next block.
    pub fn amendment_active(&self) -> bool {
        fee::is_active(&self.chain_id, self.next_block_height())
    }

    /// AIP-4 governs the next block: every balance change is the effect of
    /// one of its records.
    fn aip4_active(&self) -> bool {
        attribution::Rule::new(&self.chain_id).is_active(self.next_block_height())
    }

    /// A DEX, wrap or unwrap record as it is sealed: from the AIP-4 height
    /// with what it moves (and a new pool's fee) and the wallet's signed
    /// request.
    fn sealed_record(
        &self,
        mut event: ChainEvent,
        amounts: &[(&str, u64)],
        auth: &SignedActionAuthorization,
    ) -> Result<ChainEvent> {
        if self.aip4_active() {
            for (key, value) in amounts {
                event = event.attr(key, value);
            }
            event = event.attr("auth", sealed_auth(auth)?);
        }
        Ok(event)
    }

    /// From the AIP-4 height a portal lock's export record carries the
    /// wallet's signed request, as a bridge burn's does at every height.
    pub fn seal_portal_lock_request(
        &mut self,
        address: &str,
        amount_ants: u64,
        auth: &SignedActionAuthorization,
    ) -> Result<()> {
        if !self.aip4_active() {
            return Ok(());
        }
        self.seal_export_release(address, amount_ants, vec![("auth", sealed_auth(auth)?)])
    }

    /// Run a signed action that pays the fixed network fee. The fee is debited
    /// from the signer before `op` runs and restored if `op` fails, so rejected
    /// actions pay nothing; on success it is sealed as a `NetworkFee` event and
    /// distributed with the block's fees. Below the amendment height this only
    /// checks that the payload does not declare a fee.
    pub fn with_network_fee<T>(
        &mut self,
        payer: &str,
        route: &str,
        auth: &SignedActionAuthorization,
        op: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let active = self.amendment_active();
        fee::check_payload(route, &auth.payload, active)?;
        if !active || !fee::is_fee_route(route) {
            return op(self);
        }
        let payer = payer.trim().to_uppercase();
        let before = self.accounts.get(&payer).cloned().ok_or_else(|| {
            anyhow!("insufficient ANET for the 0.00025 ANET (25,000 ANTS) network fee")
        })?;
        let spendable = before
            .ants_balance
            .saturating_sub(self.mempool_debits(&payer)?);
        if spendable < fee::FIXED_NETWORK_FEE_ANTS {
            return Err(anyhow!(
                "insufficient ANET for the 0.00025 ANET (25,000 ANTS) network fee"
            ));
        }
        let mut charged = before.clone();
        debit_anet(&mut charged, fee::FIXED_NETWORK_FEE_ANTS)?;
        self.accounts.insert(payer.clone(), charged);
        self.fee_in_flight = Some((payer.clone(), fee::FIXED_NETWORK_FEE_ANTS));
        let result = op(self);
        self.fee_in_flight = None;
        match result {
            Ok(value) => {
                self.emit_event(fee::event(&payer, route, auth));
                self.pending_state_commit = true;
                Ok(value)
            }
            Err(error) => {
                self.accounts.insert(payer, before);
                Err(error)
            }
        }
    }

    /// Seal NFT Identity claims the backend queued after a verified payment.
    /// Each claim is checked here exactly as followers will re-check it; a
    /// claim that fails is recorded as rejected so the backend can resolve it.
    pub fn queue_nft_identity_claims(
        &mut self,
        claims: Vec<(
            String,
            std::result::Result<SignedActionAuthorization, String>,
        )>,
    ) -> usize {
        if !self.amendment_active() {
            return 0;
        }
        let mut queued = 0;
        for (identity_id, claim) in claims {
            if self.nft_identities.by_id(&identity_id).is_some() {
                continue;
            }
            let prepared = claim
                .map_err(|reason| anyhow!(reason))
                .and_then(|claim| self.nft_identities.prepare(&claim, &self.chain_id))
                .and_then(|event| {
                    if event.attributes.get("identity_id") != Some(&identity_id) {
                        Err(anyhow!(
                            "queued identity id does not match the signed claim"
                        ))
                    } else if event.attributes.values().any(|value| value.contains('\0')) {
                        // A block holding it could not be stored.
                        Err(anyhow!("the signed claim contains a NUL character"))
                    } else {
                        Ok(event)
                    }
                });
            match prepared {
                Ok(event) => {
                    self.nft_identities.insert(&event, None, None);
                    self.emit_event(event);
                    self.nft_identity_rejections.remove(&identity_id);
                    queued += 1;
                }
                Err(error) => {
                    self.nft_identity_rejections
                        .insert(identity_id, error.to_string());
                }
            }
        }
        if queued > 0 {
            self.pending_state_commit = true;
            if self.pending_block_event.is_none() {
                self.pending_block_event = Some("Identity: NFT Identity issued".to_owned());
            }
        }
        queued
    }

    pub fn dex_pool_list(&self) -> Vec<DexPoolView> {
        let mut pools = self
            .dex_pools
            .values()
            .filter(|pool| self.is_l1_price_discovery_pool(pool))
            .map(|pool| pool.view(true))
            .collect::<Vec<_>>();
        pools.sort_by(|left, right| left.pair_id.cmp(&right.pair_id));
        pools
    }

    pub fn dex_pool_view(&self, token_symbol: &str) -> Result<Option<DexPoolView>> {
        let key = dex::pool_key(token_symbol)?;
        let Some(pool) = self.dex_pools.get(&key) else {
            return Ok(None);
        };
        if !self.is_l1_price_discovery_pool(pool) {
            return Ok(None);
        }
        Ok(Some(pool.view(true)))
    }

    pub fn dex_pool_audit_view(&self, token_symbol: &str) -> Result<Option<DexPoolAuditView>> {
        let key = dex::pool_key(token_symbol)?;
        let Some(pool) = self.dex_pools.get(&key) else {
            return Ok(None);
        };
        Ok(Some(build_dex_pool_audit(
            pool,
            self.token_registry.get(&pool.token_symbol),
            &self.blocks,
        )))
    }

    fn is_l1_price_discovery_pool(&self, pool: &DexPool) -> bool {
        build_dex_pool_audit(
            pool,
            self.token_registry.get(&pool.token_symbol),
            &self.blocks,
        )
        .suitable_for_l1_price_discovery
    }

    fn require_l1_price_discovery_pool(&self, token_symbol: &str) -> Result<DexPool> {
        let pair_id = dex::pool_key(token_symbol)?;
        let pool = self
            .dex_pools
            .get(&pair_id)
            .cloned()
            .ok_or_else(|| anyhow!("pool not found"))?;
        let audit = build_dex_pool_audit(
            &pool,
            self.token_registry.get(&pool.token_symbol),
            &self.blocks,
        );
        if !audit.suitable_for_l1_price_discovery {
            return Err(anyhow!(
                "pool is not an eligible native L1 price-discovery market: {}",
                audit.status
            ));
        }
        Ok(pool)
    }

    /// Durably credit a bridged EVM swap to `recipient` by encoding it as a
    /// real block transaction (a treasury → recipient transfer) rather than a
    /// bare in-memory balance bump.
    ///
    /// ⚠️  LEGACY L1 PATH — NOT an L2 canonical mint. This credit mirrors a real
    /// off-chain BSC/USDC deposit onto the *custom L1* using a synthetic bridge
    /// treasury. Per the June 11, 2026 Architecture Decision (BSC ANET = the
    /// designated L2 native gas asset; the L1 remains separate until a future
    /// migration), this is **not** part of the mining-only supply guarantee and
    /// must **not** be treated as a canonical L2 supply source. It exists solely
    /// to keep legacy L1 bridge balances consistent across restarts/replays.
    ///
    /// The legacy in-memory test-credit path only mutated `accounts` in RAM
    /// and stamped a cosmetic block-event label; because the credit was never a
    /// block transaction, `replay_blocks` could not reconstruct it and the
    /// balance evaporated on every node restart/redeploy. This path instead
    /// appends a transaction to the block, which is persisted to Postgres and
    /// re-applied on replay, so the credit is permanent.
    ///
    /// The synthetic sender (`BRIDGE_TREASURY_ADDRESS`) is pre-funded in memory
    /// here so the next live `apply_block` debit cannot underflow; on replay the
    /// identical top-up is reproduced by `reconcile_replay_sender_balances`,
    /// keeping live and replay state byte-identical and netting the treasury to
    /// zero. Returns the recipient's projected ANTS balance once the next block
    /// seals.
    pub fn queue_bridge_credit(
        &mut self,
        recipient: &str,
        amount_ants: u64,
        evm_tx_hash: &str,
    ) -> Result<u64> {
        // ONE-WAY BRIDGE POLICY (protocol invariant, 2026-08-14, whitepaper
        // v3.5): external deposits — BSC ANET/wANET, BNB, stablecoins, or any
        // spoke-chain burn — can NEVER mint native L1 ANET again. Native ANET
        // originates exclusively from the mining/activation schedule. Historical
        // bridge_credit transactions already sealed in blocks remain valid and
        // replay normally (replay applies block transactions directly and never
        // calls this function). No env var, admin key, or signer set may bypass
        // this refusal.
        if one_way_bridge_in_active() {
            return Err(anyhow!(
                "one-way bridge policy: external deposits (wANET/BSC/spoke burns) can no \
                 longer mint native L1 ANET. Native ANET originates only from mining. \
                 Market-acquired wANET carries no redemption right against L1 supply."
            ));
        }

        if amount_ants == 0 {
            return Err(anyhow!("bridge credit amount must be greater than zero"));
        }

        let requested_recipient = recipient.trim().to_uppercase();
        if !crate::transaction::is_valid_anet_wallet(&requested_recipient) {
            return Err(anyhow!(
                "bridge credit recipient must be a valid ANET wallet"
            ));
        }
        // If the recipient is an already-migrated legacy address, forward the
        // credit to its signable secp wallet so the funds land somewhere the
        // owner can actually spend from, instead of stranding on a legacy
        // address that can never sign. Durable: the resulting bridge_credit
        // transaction records the secp as its recipient.
        let recipient_norm =
            match resolve_forwarded_recipient(&self.migrated_secp, &requested_recipient) {
                Some(secp) => {
                    tracing::info!(
                        legacy = %requested_recipient,
                        secp = %secp,
                        "bridge credit forwarded from migrated legacy to secp wallet"
                    );
                    secp
                }
                None => requested_recipient,
            };
        if recipient_norm == BRIDGE_TREASURY_ADDRESS {
            return Err(anyhow!("bridge credit recipient must not be the treasury"));
        }

        let fee_ants = crate::transaction::MIN_FEE_ANTS;
        let total_debit = amount_ants
            .checked_add(fee_ants)
            .ok_or_else(|| anyhow!("bridge credit total overflowed"))?;

        // Pre-fund the in-memory treasury so the next live `apply_block` can
        // debit it without underflowing. On replay this top-up is reproduced by
        // `reconcile_replay_sender_balances`, so live and replay stay identical.
        let treasury = self
            .accounts
            .entry(BRIDGE_TREASURY_ADDRESS.to_owned())
            .or_insert_with(|| empty_account_state(BRIDGE_TREASURY_ADDRESS.to_owned()));
        treasury.ants_balance = treasury
            .ants_balance
            .checked_add(total_debit)
            .ok_or_else(|| anyhow!("bridge treasury balance overflowed"))?;

        let memo = format!(
            "{BRIDGE_CREDIT_MEMO_PREFIX}{}",
            evm_tx_hash.trim().to_lowercase()
        );

        // A legacy (unsigned) transaction: `Transaction::validate` accepts it on
        // the strength of `validate_basic` alone, and `rebuild_account_nonces`
        // skips `nonce == 0`, so repeated treasury credits never break nonce
        // ordering for any real wallet.
        let mint_tx = Transaction {
            tx_type: "bridge_credit".to_owned(),
            from: BRIDGE_TREASURY_ADDRESS.to_owned(),
            to: recipient_norm.clone(),
            amount_ants,
            fee_ants,
            nonce: 0,
            memo,
            timestamp: Utc::now(),
            chain_id: self.chain_id.clone(),
            payload: serde_json::Value::Object(serde_json::Map::new()),
            signature: String::new(),
            tx_hash: String::new(),
        };
        self.mempool.push(mint_tx);

        self.pending_block_event = Some(format!(
            "EVM Bridge Credit: {amount_ants} ANTS → {recipient_norm}"
        ));
        self.pending_state_commit = true;

        // Mark the recipient as bridge-funded so their paid-for ANET is exempt
        // from the mined-ANTS activation gate (they can swap/transfer it even
        // with fewer than MIN_SESSIONS_FOR_ANET sessions).
        self.bridge_funded_accounts.insert(recipient_norm.clone());

        let projected = self
            .accounts
            .get(&recipient_norm)
            .map(|account| account.ants_balance)
            .unwrap_or(0)
            .saturating_add(amount_ants);
        Ok(projected)
    }

    /// Permanently burn `amount_ants` from `address` for an L1 → BSC
    /// bridge transfer. The ants disappear from L1 supply entirely;
    /// the relayer is responsible for releasing the equivalent wANET
    /// (or USDC/USDT) on BSC. Returns the new L1 ants balance.
    ///
    /// Validator fee (Bitcoin-style, sender-pays-on-top):
    /// in addition to `amount_ants`, the sender is charged
    /// `MIN_FEE_ANTS` (1,000 ANTS) which is distributed equally to the
    /// current active validator set. The bridged amount stays clean —
    /// L1 ants destroyed equals wANET minted on BSC, exactly — so the
    /// fee never reduces the user's bridged value.
    pub fn bridge_burn_anet(&mut self, address: &str, amount_ants: u64) -> Result<u64> {
        if amount_ants == 0 {
            return Err(anyhow!("burn amount must be greater than zero"));
        }

        // From the v4.9 amendment the bridge pays the fixed network fee through
        // `with_network_fee` instead of this legacy validator fee.
        let fee_ants = if self.amendment_active() {
            0
        } else {
            crate::transaction::MIN_FEE_ANTS
        };
        let total_debit = amount_ants
            .checked_add(fee_ants)
            .ok_or_else(|| anyhow!("burn amount + validator fee overflowed u64"))?;

        let normalized = address.trim().to_uppercase();
        if !crate::transaction::is_valid_anet_wallet(&normalized) {
            return Err(anyhow!("burn sender must be a valid ANET wallet"));
        }
        // ONE-WAY BRIDGE POLICY: exports are reserved for eligible miners (or
        // historical bridge-funded wallets). This closes the transfer-shuffle
        // bypass — P2P-received coins cannot exit through a fresh wallet that
        // never mined; the holder must reach eligibility first.
        if !Self::allow_ineligible_wallet_test_mode() {
            let sessions = self
                .accounts
                .get(&normalized)
                .map(|a| a.sessions)
                .unwrap_or(0);
            if let Some(reason) = export_eligibility_error(
                sessions,
                self.bridge_funded_accounts.contains(&normalized),
            ) {
                return Err(anyhow!(reason));
            }
        }
        // Bridging out to wANET honors the mined-coin vesting schedule.
        self.ensure_vested_for_swap_out(&normalized, total_debit)?;
        self.ensure_spendable(&normalized, total_debit)?;

        // Snapshot validator set before mutable account borrows.
        let validators: Vec<String> = self.eligible_miners.clone();
        let new_balance = execute_bridge_burn(
            &mut self.accounts,
            &validators,
            &normalized,
            amount_ants,
            fee_ants,
        )?;

        self.pending_block_event = Some(if fee_ants > 0 {
            format!(
                "Bridge: Burn {amount_ants} ants from {normalized} for BSC release \
                 (+{fee_ants} ANTS validator fee, split across {} validators)",
                validators.len()
            )
        } else {
            format!("Bridge: Burn {amount_ants} ants from {normalized} for BSC release")
        });
        // Sealed so followers can account for every unit of native ANET that
        // leaves L1 (the fee is paid to validators, not destroyed).
        self.emit_event(
            ChainEvent::new("NativeBurned")
                .attr("address", &normalized)
                .attr("amount_ants", amount_ants)
                .attr("reason", "export"),
        );
        self.pending_state_commit = true;
        Ok(new_balance)
    }

    /// Adds the release details of the export `bridge_burn_anet` queued last for `address`; see
    /// [`seal_export_release`].
    pub fn seal_export_release(
        &mut self,
        address: &str,
        amount_ants: u64,
        details: Vec<(&'static str, String)>,
    ) -> Result<()> {
        seal_export_release(&mut self.pending_events, address, amount_ants, details)
    }

    /// One-shot legacy-derivation → secp-derivation wallet migration.
    /// Moves ALL balance (ants + activated + total_activated + sessions +
    /// asset balances) from `legacy` to `secp`, atomically. Used after the
    /// caller has proven, via the dual-derivation reveal in
    /// `/wallet/migrate-legacy/reveal`, that the same private key controls
    /// both addresses. After migration the legacy address is left at zero
    /// and effectively retired; future deposits to it (e.g. delayed mining
    /// rewards) can be claimed by running migrate-legacy again. Retired from
    /// the AIP-4 height: followers cannot check the reveal, so they refuse it.
    pub fn migrate_legacy_to_secp(&mut self, legacy: &str, secp: &str) -> Result<(u64, u64, u64)> {
        if self.aip4_active() {
            return Err(anyhow!(
                "legacy wallet migration is retired from the AIP-4 activation height"
            ));
        }
        let legacy_norm = legacy.trim().to_uppercase();
        let secp_norm = secp.trim().to_uppercase();
        if legacy_norm == secp_norm {
            return Err(anyhow!("legacy and secp addresses must differ"));
        }
        if !crate::transaction::is_valid_anet_wallet(&legacy_norm)
            || !crate::transaction::is_valid_anet_wallet(&secp_norm)
        {
            return Err(anyhow!(
                "legacy and secp addresses must be valid ANET wallets"
            ));
        }
        let legacy_acct = self
            .accounts
            .get(&legacy_norm)
            .cloned()
            .ok_or_else(|| anyhow!("legacy account not found"))?;
        let ants_moved = legacy_acct.ants_balance;
        let activated_moved = legacy_acct.activated_ants;
        let total_activated_moved = legacy_acct.total_activated_ants;
        let sessions_moved = legacy_acct.sessions;

        let mut secp_acct = self
            .accounts
            .get(&secp_norm)
            .cloned()
            .unwrap_or_else(|| empty_account_state(secp_norm.clone()));
        secp_acct.ants_balance = secp_acct
            .ants_balance
            .checked_add(ants_moved)
            .ok_or_else(|| anyhow!("ANET balance overflowed on secp side"))?;
        secp_acct.activated_ants = secp_acct
            .activated_ants
            .checked_add(activated_moved)
            .ok_or_else(|| anyhow!("activated_ants overflowed on secp side"))?;
        secp_acct.total_activated_ants = secp_acct
            .total_activated_ants
            .checked_add(total_activated_moved)
            .ok_or_else(|| anyhow!("total_activated_ants overflowed on secp side"))?;
        secp_acct.sessions = secp_acct
            .sessions
            .checked_add(sessions_moved)
            .ok_or_else(|| anyhow!("sessions overflowed on secp side"))?;
        for (sym, amt) in &legacy_acct.asset_balances {
            let entry = secp_acct.asset_balances.entry(sym.clone()).or_insert(0);
            *entry = entry
                .checked_add(*amt)
                .ok_or_else(|| anyhow!("asset balance overflowed on secp side"))?;
        }
        // AIP-2: the installments move with the balance, so the secp wallet
        // must be able to hold locked coins.
        if self.locked_now(&legacy_norm) > 0
            && !crate::activation::is_session_eligible(secp_acct.sessions)
        {
            return Err(anyhow!(
                "the legacy wallet holds ANET still vesting, which can move only to a wallet with at least {} sessions",
                crate::activation::MIN_SESSIONS_FOR_ANET
            ));
        }

        let mut next_accounts = self.accounts.clone();
        let legacy_next = next_accounts
            .get_mut(&legacy_norm)
            .ok_or_else(|| anyhow!("legacy account not found"))?;
        legacy_next.ants_balance = 0;
        legacy_next.activated_ants = 0;
        // Preserve historical total_activated on legacy for auditability.
        legacy_next.sessions = 0;
        legacy_next.asset_balances.clear();
        next_accounts.insert(secp_norm.clone(), secp_acct);

        self.accounts = next_accounts;
        // Sealed when AIP-2 or AIP-3 governs the next block: the installments
        // move with the balance, and the legacy count may fall to 0 (AIP-3 R2).
        if self.vesting_pending.is_active() || self.validator_set.governs(self.next_block_height())
        {
            let event = ChainEvent::new(vesting::WALLET_MIGRATION_EVENT)
                .attr("legacy", &legacy_norm)
                .attr("secp", &secp_norm);
            self.vesting_pending
                .apply_event(&event, Utc::now().timestamp_millis());
            self.emit_event(event);
        }
        self.pending_block_event = Some(format!(
            "WalletMigration: {legacy_norm} -> {secp_norm} ants={ants_moved} sessions={sessions_moved}"
        ));
        self.pending_state_commit = true;
        Ok((ants_moved, sessions_moved, total_activated_moved))
    }

    /// Record a completed legacy -> secp migration so any later credit to the
    /// legacy address is forwarded to the signable secp wallet. Idempotent.
    pub fn register_migrated_secp(&mut self, legacy: &str, secp: &str) {
        let legacy_norm = legacy.trim().to_uppercase();
        let secp_norm = secp.trim().to_uppercase();
        if crate::transaction::is_valid_anet_wallet(&legacy_norm)
            && crate::transaction::is_valid_anet_wallet(&secp_norm)
            && legacy_norm != secp_norm
        {
            self.migrated_secp.insert(legacy_norm, secp_norm);
        }
    }

    pub fn dex_create_pool(
        &mut self,
        provider: &str,
        token_symbol: &str,
        anet_amount_ants: u64,
        token_amount_units: u64,
        fee_bps: Option<u16>,
        auth: &SignedActionAuthorization,
    ) -> Result<DexLiquidityResult> {
        let provider = provider.trim().to_uppercase();
        if !crate::transaction::is_valid_anet_wallet(&provider) {
            return Err(anyhow!("liquidity provider must be a valid ANET wallet"));
        }
        let symbol = dex::normalize_token_symbol(token_symbol)?;
        let pair_id = dex::pool_key(&symbol)?;

        if self.dex_pools.contains_key(&pair_id) {
            return Err(anyhow!("pool already exists"));
        }
        if anet_amount_ants == 0 || token_amount_units == 0 {
            return Err(anyhow!("initial liquidity must be greater than zero"));
        }

        let fee_bps = dex::validate_fee_bps(fee_bps.unwrap_or(dex::DEFAULT_FEE_BPS))?;
        let total_lp_units =
            dex::initial_lp_units(u128::from(anet_amount_ants), u128::from(token_amount_units))?;
        let record = self.sealed_record(
            ChainEvent::new("PoolCreated")
                .attr("pair_id", &pair_id)
                .attr("provider", &provider)
                .attr("token_symbol", &symbol),
            &[
                ("anet_amount_ants", anet_amount_ants),
                ("token_amount_units", token_amount_units),
                ("fee_bps", fee_bps.into()),
            ],
            auth,
        )?;

        let mut account = self.ensure_eligible_account(&provider)?.clone();
        self.ensure_spendable(&provider, anet_amount_ants)?;
        debit_anet(&mut account, anet_amount_ants)?;
        debit_asset(&mut account, &symbol, token_amount_units)?;
        move_token_registry_balance(
            &mut self.token_registry,
            &symbol,
            &provider,
            &dex_pool_escrow_account(&pair_id),
            token_amount_units,
        )?;

        let mut lp_positions = HashMap::new();
        lp_positions.insert(provider.clone(), total_lp_units);

        let pool = DexPool {
            pair_id: pair_id.clone(),
            token_symbol: symbol.clone(),
            anet_reserve_ants: u128::from(anet_amount_ants),
            token_reserve_units: u128::from(token_amount_units),
            total_lp_units,
            fee_bps,
            lp_positions,
            updated_at: Utc::now(),
        };

        self.accounts.insert(provider.clone(), account);
        self.dex_pools.insert(pair_id.clone(), pool);
        self.pending_block_event = Some("DEX: Create Pool".to_string());
        self.emit_event(record);
        self.pending_state_commit = true;

        Ok(DexLiquidityResult {
            pair_id,
            provider,
            lp_minted: total_lp_units.to_string(),
            total_lp_units: total_lp_units.to_string(),
        })
    }

    pub fn dex_wrap_anet(
        &mut self,
        wallet: &str,
        amount_ants: u64,
        auth: &SignedActionAuthorization,
    ) -> Result<u64> {
        if amount_ants == 0 {
            return Err(anyhow!("wrap amount must be greater than zero"));
        }

        let wallet = wallet.trim().to_uppercase();
        let record = self.sealed_record(
            ChainEvent::new(attribution::WRAP_EVENT)
                .attr("wallet", &wallet)
                .attr("amount_ants", amount_ants),
            &[],
            auth,
        )?;
        // Wrapping is the on-ramp for swapping mined coins out to wANET, so
        // it honors the mined-coin vesting schedule.
        self.ensure_vested_for_swap_out(&wallet, amount_ants)?;
        let mut account = self.ensure_eligible_account(&wallet)?.clone();
        self.ensure_spendable(&wallet, amount_ants)?;
        debit_anet(&mut account, amount_ants)?;
        credit_asset(&mut account, WANET_SYMBOL, amount_ants)?;
        credit_wanet_registry_balance(&mut self.token_registry, &wallet, amount_ants)?;
        let wanet_balance = account
            .asset_balances
            .get(WANET_SYMBOL)
            .copied()
            .unwrap_or(0);
        if self.aip4_active() {
            self.emit_event(record);
        }
        self.accounts.insert(wallet, account);
        self.pending_block_event = Some("DEX: Wrap ANET -> WANET".to_string());
        self.pending_state_commit = true;

        Ok(wanet_balance)
    }

    pub fn dex_unwrap_wanet(
        &mut self,
        wallet: &str,
        amount_units: u64,
        auth: &SignedActionAuthorization,
    ) -> Result<u64> {
        if amount_units == 0 {
            return Err(anyhow!("unwrap amount must be greater than zero"));
        }

        let wallet = wallet.trim().to_uppercase();
        let record = self.sealed_record(
            ChainEvent::new(attribution::UNWRAP_EVENT)
                .attr("wallet", &wallet)
                .attr("amount_ants", amount_units),
            &[],
            auth,
        )?;
        let mut account = self.ensure_eligible_account(&wallet)?.clone();
        debit_asset(&mut account, WANET_SYMBOL, amount_units)?;
        debit_wanet_registry_balance(&mut self.token_registry, &wallet, amount_units)?;
        credit_anet(&mut account, amount_units)?;
        let anet_balance = account.ants_balance;
        if self.aip4_active() {
            self.emit_event(record);
        }
        self.accounts.insert(wallet, account);
        self.pending_block_event = Some("DEX: Unwrap WANET -> ANET".to_string());
        self.pending_state_commit = true;

        Ok(anet_balance)
    }

    pub fn dex_add_liquidity(
        &mut self,
        provider: &str,
        token_symbol: &str,
        anet_amount_ants: u64,
        token_amount_units: u64,
        auth: &SignedActionAuthorization,
    ) -> Result<DexLiquidityResult> {
        let provider = provider.trim().to_uppercase();
        let market_pool = self.require_l1_price_discovery_pool(token_symbol)?;
        let pair_id = market_pool.pair_id.clone();
        if anet_amount_ants == 0 || token_amount_units == 0 {
            return Err(anyhow!("liquidity amounts must be greater than zero"));
        }

        let (pool_token_symbol, pool_anet_reserve, pool_token_reserve, pool_total_lp) = (
            market_pool.token_symbol.clone(),
            market_pool.anet_reserve_ants,
            market_pool.token_reserve_units,
            market_pool.total_lp_units,
        );

        let required_token = u128::from(anet_amount_ants)
            .checked_mul(pool_token_reserve)
            .ok_or_else(|| anyhow!("required token overflowed"))?
            / pool_anet_reserve;
        let provided_token = u128::from(token_amount_units);
        let drift = required_token.abs_diff(provided_token);
        if drift > 1 {
            return Err(anyhow!(
                "liquidity ratio mismatch: expected roughly {required_token} {pool_token_symbol}, got {provided_token}"
            ));
        }

        // The smaller of the two shares, so a contribution one token unit
        // short of the ratio cannot take units from the other providers.
        let minted_lp = (u128::from(anet_amount_ants)
            .checked_mul(pool_total_lp)
            .ok_or_else(|| anyhow!("LP mint overflowed"))?
            / pool_anet_reserve)
            .min(
                provided_token
                    .checked_mul(pool_total_lp)
                    .ok_or_else(|| anyhow!("LP mint overflowed"))?
                    .checked_div(pool_token_reserve)
                    .ok_or_else(|| anyhow!("pool has no token reserve"))?,
            );
        if minted_lp == 0 {
            return Err(anyhow!("liquidity contribution is too small"));
        }
        let record = self.sealed_record(
            ChainEvent::new("LiquidityAdded")
                .attr("pair_id", &pair_id)
                .attr("provider", &provider)
                .attr("lp_minted", minted_lp.to_string()),
            &[
                ("anet_amount_ants", anet_amount_ants),
                ("token_amount_units", token_amount_units),
            ],
            auth,
        )?;

        let mut account = self.ensure_eligible_account(&provider)?.clone();
        self.ensure_spendable(&provider, anet_amount_ants)?;
        debit_anet(&mut account, anet_amount_ants)?;
        debit_asset(&mut account, &pool_token_symbol, token_amount_units)?;
        move_token_registry_balance(
            &mut self.token_registry,
            &pool_token_symbol,
            &provider,
            &dex_pool_escrow_account(&pair_id),
            token_amount_units,
        )?;

        let mut pool = self
            .dex_pools
            .get(&pair_id)
            .cloned()
            .ok_or_else(|| anyhow!("pool not found"))?;
        pool.anet_reserve_ants = pool
            .anet_reserve_ants
            .checked_add(u128::from(anet_amount_ants))
            .ok_or_else(|| anyhow!("pool ANET reserve overflowed"))?;
        pool.token_reserve_units = pool
            .token_reserve_units
            .checked_add(u128::from(token_amount_units))
            .ok_or_else(|| anyhow!("pool token reserve overflowed"))?;
        pool.total_lp_units = pool
            .total_lp_units
            .checked_add(minted_lp)
            .ok_or_else(|| anyhow!("pool LP overflowed"))?;
        let provider_lp = pool.lp_positions.get(&provider).copied().unwrap_or(0);
        pool.lp_positions.insert(
            provider.clone(),
            provider_lp
                .checked_add(minted_lp)
                .ok_or_else(|| anyhow!("provider LP balance overflowed"))?,
        );
        pool.updated_at = Utc::now();
        let total_lp_units = pool.total_lp_units.to_string();

        self.accounts.insert(provider.clone(), account);
        self.dex_pools.insert(pair_id.clone(), pool);

        self.pending_block_event = Some("DEX: Add Liquidity".to_string());
        self.emit_event(record);
        self.pending_state_commit = true;

        Ok(DexLiquidityResult {
            pair_id,
            provider,
            lp_minted: minted_lp.to_string(),
            total_lp_units,
        })
    }

    pub fn dex_remove_liquidity(
        &mut self,
        provider: &str,
        token_symbol: &str,
        lp_units: u128,
        auth: &SignedActionAuthorization,
    ) -> Result<DexRemoveLiquidityResult> {
        if lp_units == 0 {
            return Err(anyhow!("LP units must be greater than zero"));
        }

        let provider = provider.trim().to_uppercase();
        if !crate::transaction::is_valid_anet_wallet(&provider) {
            return Err(anyhow!("liquidity provider must be a valid ANET wallet"));
        }

        let market_pool = self.require_l1_price_discovery_pool(token_symbol)?;
        let pair_id = market_pool.pair_id.clone();
        let provider_lp = market_pool
            .lp_positions
            .get(&provider)
            .copied()
            .unwrap_or(0);
        if provider_lp < lp_units {
            return Err(anyhow!("insufficient LP balance"));
        }
        if market_pool.total_lp_units == 0 {
            return Err(anyhow!("pool has no LP supply"));
        }

        let anet_out = lp_units
            .checked_mul(market_pool.anet_reserve_ants)
            .ok_or_else(|| anyhow!("ANET withdrawal math overflowed"))?
            / market_pool.total_lp_units;
        let token_out = lp_units
            .checked_mul(market_pool.token_reserve_units)
            .ok_or_else(|| anyhow!("token withdrawal math overflowed"))?
            / market_pool.total_lp_units;
        if anet_out == 0 || token_out == 0 {
            return Err(anyhow!("LP withdrawal is too small"));
        }
        let anet_out_u64 =
            u64::try_from(anet_out).map_err(|_| anyhow!("ANET withdrawal overflowed"))?;
        let token_out_u64 =
            u64::try_from(token_out).map_err(|_| anyhow!("token withdrawal overflowed"))?;
        let record = self.sealed_record(
            ChainEvent::new("LiquidityRemoved")
                .attr("pair_id", &pair_id)
                .attr("provider", &provider)
                .attr("lp_burned", lp_units.to_string())
                .attr("anet_amount_ants", anet_out.to_string())
                .attr("token_amount_units", token_out.to_string()),
            &[],
            auth,
        )?;

        let mut account = self
            .accounts
            .get(&provider)
            .cloned()
            .unwrap_or_else(|| empty_account_state(provider.clone()));
        credit_anet(&mut account, anet_out_u64)?;
        credit_asset(&mut account, &market_pool.token_symbol, token_out_u64)?;
        move_token_registry_balance(
            &mut self.token_registry,
            &market_pool.token_symbol,
            &dex_pool_escrow_account(&pair_id),
            &provider,
            token_out_u64,
        )?;

        let mut pool = market_pool;
        pool.anet_reserve_ants = pool
            .anet_reserve_ants
            .checked_sub(anet_out)
            .ok_or_else(|| anyhow!("pool ANET reserve underflowed"))?;
        pool.token_reserve_units = pool
            .token_reserve_units
            .checked_sub(token_out)
            .ok_or_else(|| anyhow!("pool token reserve underflowed"))?;
        pool.total_lp_units = pool
            .total_lp_units
            .checked_sub(lp_units)
            .ok_or_else(|| anyhow!("pool LP supply underflowed"))?;
        let remaining_provider_lp = provider_lp
            .checked_sub(lp_units)
            .ok_or_else(|| anyhow!("provider LP balance underflowed"))?;
        if remaining_provider_lp == 0 {
            pool.lp_positions.remove(&provider);
        } else {
            pool.lp_positions
                .insert(provider.clone(), remaining_provider_lp);
        }
        pool.updated_at = Utc::now();

        let remaining_lp_units = pool.total_lp_units.to_string();
        self.accounts.insert(provider.clone(), account);
        if pool.total_lp_units == 0 {
            self.dex_pools.remove(&pair_id);
        } else {
            self.dex_pools.insert(pair_id.clone(), pool);
        }

        self.pending_block_event = Some("DEX: Remove Liquidity".to_string());
        self.emit_event(record);
        self.pending_state_commit = true;

        Ok(DexRemoveLiquidityResult {
            pair_id,
            provider,
            lp_burned: lp_units.to_string(),
            anet_amount_ants: anet_out.to_string(),
            token_amount_units: token_out.to_string(),
            remaining_lp_units,
        })
    }

    pub fn dex_quote(
        &self,
        token_symbol: &str,
        amount_in: u64,
        anet_to_token: bool,
    ) -> Result<DexQuoteView> {
        let pool = self.require_l1_price_discovery_pool(token_symbol)?;

        let (reserve_in, reserve_out, direction) = if anet_to_token {
            (
                pool.anet_reserve_ants,
                pool.token_reserve_units,
                format!("ANET->{}", pool.token_symbol),
            )
        } else {
            (
                pool.token_reserve_units,
                pool.anet_reserve_ants,
                format!("{}->ANET", pool.token_symbol),
            )
        };

        let (amount_out, fee_paid, price_impact_bps) =
            dex::quote_amount_out(reserve_in, reserve_out, u128::from(amount_in), pool.fee_bps)?;
        let min_out_1pct_slippage = amount_out
            .checked_mul(99)
            .ok_or_else(|| anyhow!("slippage math overflowed"))?
            / 100;

        Ok(DexQuoteView {
            pair_id: pool.pair_id,
            direction,
            amount_in: amount_in.to_string(),
            amount_out: amount_out.to_string(),
            fee_paid: fee_paid.to_string(),
            min_out_1pct_slippage: min_out_1pct_slippage.to_string(),
            price_impact_bps,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dex_swap(
        &mut self,
        trader: &str,
        token_symbol: &str,
        amount_in: u64,
        anet_to_token: bool,
        min_amount_out: Option<u64>,
        deadline_block: Option<u64>,
        auth: &SignedActionAuthorization,
    ) -> Result<DexSwapResult> {
        let current_height = self
            .blocks
            .last()
            .map(|block| block.block_height)
            .unwrap_or(0);
        if let Some(deadline_block) = deadline_block {
            let settlement_height = current_height
                .checked_add(1)
                .ok_or_else(|| anyhow!("block height overflowed"))?;
            if settlement_height > deadline_block {
                return Err(anyhow!(
                    "swap deadline expired: settlement block {settlement_height} exceeds deadline {deadline_block}"
                ));
            }
        }

        let trader = trader.trim().to_uppercase();
        let market_pool = self.require_l1_price_discovery_pool(token_symbol)?;
        let pair_id = market_pool.pair_id.clone();
        if amount_in == 0 {
            return Err(anyhow!("swap amount must be greater than zero"));
        }
        if anet_to_token {
            // Swapping mined ANET into another asset honors the vesting schedule.
            self.ensure_vested_for_swap_out(&trader, amount_in)?;
        }

        let (pool_token_symbol, pool_fee_bps, reserve_in, reserve_out, direction) = {
            let (reserve_in, reserve_out, direction) = if anet_to_token {
                (
                    market_pool.anet_reserve_ants,
                    market_pool.token_reserve_units,
                    format!("ANET->{}", market_pool.token_symbol),
                )
            } else {
                (
                    market_pool.token_reserve_units,
                    market_pool.anet_reserve_ants,
                    format!("{}->ANET", market_pool.token_symbol),
                )
            };
            (
                market_pool.token_symbol.clone(),
                market_pool.fee_bps,
                reserve_in,
                reserve_out,
                direction,
            )
        };

        let (amount_out, fee_paid, _) =
            dex::quote_amount_out(reserve_in, reserve_out, u128::from(amount_in), pool_fee_bps)?;

        let min_expected = u128::from(min_amount_out.unwrap_or(0));
        if amount_out < min_expected {
            return Err(anyhow!(
                "slippage exceeded: amount_out {amount_out} is below min_amount_out {min_expected}"
            ));
        }

        let amount_out_u64 =
            u64::try_from(amount_out).map_err(|_| anyhow!("swap output overflowed"))?;
        let record = self.sealed_record(
            ChainEvent::new("SwapExecuted")
                .attr("pair_id", &pair_id)
                .attr("trader", &trader)
                .attr("direction", &direction)
                .attr("amount_in", amount_in)
                .attr("amount_out", amount_out),
            &[],
            auth,
        )?;
        let mut account = self.ensure_eligible_account(&trader)?.clone();
        if anet_to_token {
            self.ensure_spendable(&trader, amount_in)?;
            debit_anet(&mut account, amount_in)?;
            credit_asset(&mut account, &pool_token_symbol, amount_out_u64)?;
            move_token_registry_balance(
                &mut self.token_registry,
                &pool_token_symbol,
                &dex_pool_escrow_account(&pair_id),
                &trader,
                amount_out_u64,
            )?;
        } else {
            debit_asset(&mut account, &pool_token_symbol, amount_in)?;
            credit_anet(&mut account, amount_out_u64)?;
            move_token_registry_balance(
                &mut self.token_registry,
                &pool_token_symbol,
                &trader,
                &dex_pool_escrow_account(&pair_id),
                amount_in,
            )?;
        }

        let mut pool = self
            .dex_pools
            .get(&pair_id)
            .cloned()
            .ok_or_else(|| anyhow!("pool not found"))?;
        let k_before = pool
            .anet_reserve_ants
            .checked_mul(pool.token_reserve_units)
            .ok_or_else(|| anyhow!("pool invariant overflowed before swap"))?;

        if anet_to_token {
            pool.anet_reserve_ants = pool
                .anet_reserve_ants
                .checked_add(u128::from(amount_in))
                .ok_or_else(|| anyhow!("pool reserve overflowed"))?;
            pool.token_reserve_units = pool
                .token_reserve_units
                .checked_sub(amount_out)
                .ok_or_else(|| anyhow!("pool token reserve underflowed"))?;
        } else {
            pool.token_reserve_units = pool
                .token_reserve_units
                .checked_add(u128::from(amount_in))
                .ok_or_else(|| anyhow!("pool reserve overflowed"))?;
            pool.anet_reserve_ants = pool
                .anet_reserve_ants
                .checked_sub(amount_out)
                .ok_or_else(|| anyhow!("pool ANET reserve underflowed"))?;
        }

        let k_after = pool
            .anet_reserve_ants
            .checked_mul(pool.token_reserve_units)
            .ok_or_else(|| anyhow!("pool invariant overflowed after swap"))?;
        if k_after < k_before {
            return Err(anyhow!(
                "pool invariant violation detected after swap execution"
            ));
        }

        pool.updated_at = Utc::now();
        self.accounts.insert(trader.clone(), account);
        self.dex_pools.insert(pair_id.clone(), pool);
        self.pending_block_event = Some("DEX: Swap".to_string());
        self.emit_event(record);
        self.pending_state_commit = true;

        Ok(DexSwapResult {
            pair_id,
            trader,
            direction,
            amount_in: amount_in.to_string(),
            amount_out: amount_out.to_string(),
            fee_paid: fee_paid.to_string(),
        })
    }

    pub fn anrc20_list_tokens(&self) -> Vec<Anrc20TokenView> {
        let mut tokens = self
            .token_registry
            .values()
            .map(Anrc20Token::view)
            .collect::<Vec<_>>();
        tokens.sort_by(|left, right| left.symbol.cmp(&right.symbol));
        tokens
    }

    pub fn anrc20_token_view(&self, symbol: &str) -> Option<Anrc20TokenView> {
        let key = dex::normalize_token_symbol(symbol).ok()?;
        self.token_registry.get(&key).map(Anrc20Token::view)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn anrc20_create_token(
        &mut self,
        owner: &str,
        symbol: &str,
        name: &str,
        decimals: u8,
        initial_supply: u64,
        mintable: bool,
        auth: &SignedActionAuthorization,
    ) -> Result<Anrc20TokenView> {
        let symbol = dex::normalize_token_symbol(symbol)?;
        ensure_public_anrc20_symbol_allowed(&symbol)?;
        if self.token_registry.contains_key(&symbol) {
            return Err(anyhow!("token already exists"));
        }
        if name.trim().is_empty() || name.chars().count() > 64 {
            return Err(anyhow!("token name must be between 1 and 64 characters"));
        }
        if decimals > 18 {
            return Err(anyhow!("token decimals must be <= 18"));
        }

        let owner = owner.trim().to_uppercase();
        let is_bootstrap = self.bootstrap_validators.contains(&owner);
        ensure_anrc20_creator_eligible(
            self.accounts.get(&owner).map(|account| account.sessions),
            is_bootstrap,
        )?;
        let event = sealed_token_event("create", &symbol, "MINT", &owner, initial_supply, auth)?;
        let owner_account = self
            .accounts
            .entry(owner.clone())
            .or_insert_with(|| AccountState {
                address: owner.clone(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
                asset_balances: HashMap::new(),
            });

        if initial_supply > 0 {
            credit_asset(owner_account, &symbol, initial_supply)?;
        }

        let mut balances = HashMap::new();
        if initial_supply > 0 {
            balances.insert(owner.clone(), initial_supply);
        }

        let token = Anrc20Token {
            symbol: symbol.clone(),
            name: name.trim().to_owned(),
            decimals,
            total_supply: initial_supply,
            owner: owner.clone(),
            mintable,
            balances,
        };
        self.token_registry.insert(symbol.clone(), token);

        self.pending_block_event = Some("ANRC20: Create Token".to_string());
        self.emit_event(event);
        self.pending_state_commit = true;

        self.token_registry
            .get(&symbol)
            .map(Anrc20Token::view)
            .ok_or_else(|| anyhow!("token creation failed"))
    }

    pub fn anrc20_mint(
        &mut self,
        caller: &str,
        to: &str,
        symbol: &str,
        amount: u64,
        auth: &SignedActionAuthorization,
    ) -> Result<Anrc20TokenView> {
        if amount == 0 {
            return Err(anyhow!("mint amount must be greater than zero"));
        }
        let symbol = dex::normalize_token_symbol(symbol)?;
        ensure_public_anrc20_symbol_allowed(&symbol)?;
        let caller = caller.trim().to_uppercase();
        let to = to.trim().to_uppercase();
        if !crate::transaction::is_valid_anet_wallet(&to) {
            return Err(anyhow!("mint recipient must be a valid ANET wallet"));
        }

        let mut token = self
            .token_registry
            .get(&symbol)
            .cloned()
            .ok_or_else(|| anyhow!("token not found"))?;
        if !token.mintable {
            return Err(anyhow!("token is not mintable"));
        }
        if token.owner != caller {
            return Err(anyhow!("only token owner can mint"));
        }
        token.total_supply = token
            .total_supply
            .checked_add(amount)
            .ok_or_else(|| anyhow!("token total supply overflowed"))?;
        let balance = token.balances.get(&to).copied().unwrap_or(0);
        token.balances.insert(
            to.clone(),
            balance
                .checked_add(amount)
                .ok_or_else(|| anyhow!("token balance overflowed"))?,
        );

        let mut to_account = self
            .accounts
            .get(&to)
            .cloned()
            .unwrap_or_else(|| empty_account_state(to.clone()));
        credit_asset(&mut to_account, &symbol, amount)?;
        let event = sealed_token_event("mint", &symbol, "MINT", &to, amount, auth)?;

        self.token_registry.insert(symbol.clone(), token);
        self.accounts.insert(to.clone(), to_account);
        self.pending_block_event = Some("ANRC20: Mint".to_string());
        self.emit_event(event);
        self.pending_state_commit = true;

        self.token_registry
            .get(&symbol)
            .map(Anrc20Token::view)
            .ok_or_else(|| anyhow!("token mint failed"))
    }

    pub fn anrc20_transfer(
        &mut self,
        from: &str,
        to: &str,
        symbol: &str,
        amount: u64,
        auth: &SignedActionAuthorization,
    ) -> Result<()> {
        if amount == 0 {
            return Err(anyhow!("transfer amount must be greater than zero"));
        }

        let symbol = dex::normalize_token_symbol(symbol)?;
        ensure_public_anrc20_symbol_allowed(&symbol)?;
        let from = from.trim().to_uppercase();
        let to = to.trim().to_uppercase();
        if !crate::transaction::is_valid_anet_wallet(&to) {
            return Err(anyhow!("token recipient must be a valid ANET wallet"));
        }
        if from == to {
            return Err(anyhow!("token sender and recipient must differ"));
        }

        let mut token = self
            .token_registry
            .get(&symbol)
            .cloned()
            .ok_or_else(|| anyhow!("token not found"))?;
        let token_from_balance = token.balances.get(&from).copied().unwrap_or(0);
        if token_from_balance < amount {
            return Err(anyhow!("insufficient token balance"));
        }
        let token_to_balance = token.balances.get(&to).copied().unwrap_or(0);
        let next_token_to_balance = token_to_balance
            .checked_add(amount)
            .ok_or_else(|| anyhow!("token balance overflowed"))?;

        let mut from_account = self
            .accounts
            .get(&from)
            .cloned()
            .ok_or_else(|| anyhow!("sender account not found"))?;
        debit_asset(&mut from_account, &symbol, amount)?;

        let mut to_account = self
            .accounts
            .get(&to)
            .cloned()
            .unwrap_or_else(|| empty_account_state(to.clone()));
        credit_asset(&mut to_account, &symbol, amount)?;

        token
            .balances
            .insert(from.clone(), token_from_balance - amount);
        token.balances.insert(to.clone(), next_token_to_balance);
        let event = sealed_token_event("transfer", &symbol, &from, &to, amount, auth)?;

        self.accounts.insert(from.clone(), from_account);
        self.accounts.insert(to.clone(), to_account);
        self.token_registry.insert(symbol.clone(), token);

        self.pending_block_event = Some("ANRC20: Transfer".to_string());
        self.emit_event(event);
        self.pending_state_commit = true;

        Ok(())
    }

    /// Apply a signed `.ant` operation (`docs/ANT_DOMAINS_SPEC.md`). `wallet`
    /// is the signer the RPC layer already verified for `auth`. Eligibility is
    /// judged on sealed state only, exactly as follower nodes re-check it.
    pub fn domain_action(
        &mut self,
        action: &str,
        wallet: &str,
        auth: &SignedActionAuthorization,
    ) -> Result<DomainView> {
        let op =
            domain::op_for_action(action).ok_or_else(|| anyhow!("unknown .ant action {action}"))?;
        let persisted = &self.persisted_accounts;
        let settled = &self.domain_settled;
        let bootstrap = &self.bootstrap_validators;
        let eligible = |candidate: &str| -> Result<()> {
            if bootstrap.iter().any(|seat| seat == candidate) {
                return Err(anyhow!("operator bootstrap seats cannot hold .ant names"));
            }
            domain::check_eligible(
                candidate,
                persisted
                    .get(candidate)
                    .map_or(0, |account| account.sessions),
                settled.contains(candidate),
            )
        };
        let prepared =
            self.domains
                .prepare(op, &auth.payload, wallet, domain::now_ms(), &eligible)?;

        let touched = stage_payments(
            &self.accounts,
            &prepared.payments,
            &|address| self.mempool_debits(address),
            &|address| self.locked_now(address),
        )?;

        let event = domain::sealed_event(&prepared, auth)?;
        let name = prepared.name.clone();
        let label = match op {
            "register" => "Register",
            "transfer" => "Transfer",
            "resolver" => "Set Resolver",
            "primary" => "Set Primary Name",
            "list" => "List",
            "cancel" => "Cancel Listing",
            "buy" => "Buy",
            "bid" => "Bid",
            _ => "Settle Auction",
        };
        self.accounts.extend(touched);
        self.domains.commit(prepared);
        self.emit_event(event);
        self.pending_block_event = Some(format!("ANT: {label}"));
        self.pending_state_commit = true;
        Ok(self.domain_view(&name))
    }

    /// `name` must be canonical (`domain::normalize_name`).
    pub fn domain_view(&self, name: &str) -> DomainView {
        let mut view = self.domains.view(name, domain::now_ms());
        view.pending = self
            .pending_events
            .iter()
            .any(|event| is_domain_event_for(event, name));
        view
    }

    /// Newest first: pending operations, then sealed ones with confirmations.
    pub fn domain_history(&self, name: &str, limit: usize) -> Vec<DomainHistoryEntry> {
        let tip = self.blocks.last().map(|block| block.block_height);
        let pending = self
            .pending_events
            .iter()
            .rev()
            .filter(|event| is_domain_event_for(event, name))
            .map(|event| domain_history_entry(event, None, tip));
        let sealed = self
            .domain_index
            .get(name)
            .into_iter()
            .flatten()
            .rev()
            .filter_map(|&(block_index, event_index)| {
                let block = self.blocks.get(block_index)?;
                let event = block.events.get(event_index)?;
                Some(domain_history_entry(event, Some(block), tip))
            });
        pending.chain(sealed).take(limit).collect()
    }

    /// Apply a signed Creator NFT operation (`docs/CREATOR_NFT_SPEC.md`).
    /// `wallet` is the signer the RPC layer already verified for `auth`. The
    /// rules are judged for the block that will seal the operation and on
    /// sealed records (NFT Identity, buyer eligibility), exactly as follower
    /// nodes re-check them; a purchase moves ANET like `ant_buy`. Nothing can
    /// fail once state changes, so the network fee and the sealed operation
    /// always go together.
    pub fn creator_nft_action(
        &mut self,
        action: &str,
        wallet: &str,
        auth: &SignedActionAuthorization,
    ) -> Result<Option<CreatorNftView>> {
        let op = creator_nft::op_for_action(action)
            .ok_or_else(|| anyhow!("unknown Creator NFT action {action}"))?;
        let height = self.next_block_height();
        let identities = &self.nft_identities;
        let persisted = &self.persisted_accounts;
        let settled = &self.domain_settled;
        let bootstrap = &self.bootstrap_validators;
        let identity = |creator: &str| creator_nft::check_identity(identities, creator, height);
        let eligible = |buyer: &str| -> Result<()> {
            if bootstrap.iter().any(|seat| seat == buyer) {
                return Err(anyhow!("operator bootstrap seats cannot buy Creator NFTs"));
            }
            domain::check_eligible(
                buyer,
                persisted.get(buyer).map_or(0, |account| account.sessions),
                settled.contains(buyer),
            )
        };
        let context = creator_nft::Context {
            chain_id: &self.chain_id,
            height,
            at_ms: domain::now_ms(),
            identity: &identity,
            eligible: &eligible,
        };
        let prepared = self
            .creator_nfts
            .prepare(op, &auth.payload, wallet, &context)?;

        let fee_ants = match &self.fee_in_flight {
            Some((payer, fee)) if *payer == prepared.actor => *fee,
            _ => 0,
        };
        let touched = stage_creator_nft_payments(
            &self.accounts,
            &prepared,
            &|address| self.mempool_debits(address),
            &|address| self.locked_now(address),
            fee_ants,
        )?;

        let event = creator_nft::sealed_event(&prepared, auth)?;
        let token_id = prepared.token_id.clone();
        let label = match prepared.op {
            "mint" => "Mint",
            "transfer" => "Transfer",
            "list" => "List",
            "cancel" => "Cancel Listing",
            _ => "Buy",
        };
        self.accounts.extend(touched);
        self.creator_nfts.commit(prepared);
        self.emit_event(event);
        self.pending_block_event = Some(format!("Creator NFT: {label}"));
        self.pending_state_commit = true;
        Ok(self.creator_nft_view(&token_id))
    }

    /// `token_id` must be canonical (`creator_nft::is_token_id`).
    pub fn creator_nft_view(&self, token_id: &str) -> Option<CreatorNftView> {
        let mut view = self.creator_nfts.view(token_id)?;
        view.pending = self.creator_nft_pending(token_id);
        Some(view)
    }

    /// Flag views of tokens with an accepted operation that awaits sealing.
    pub fn mark_creator_nft_pending(&self, views: &mut [CreatorNftView]) {
        for view in views {
            view.pending = self.creator_nft_pending(&view.token_id);
        }
    }

    fn creator_nft_pending(&self, token_id: &str) -> bool {
        self.pending_events.iter().any(|event| {
            event.event_type == creator_nft::EVENT_TYPE
                && event.attributes.get("token_id").map(String::as_str) == Some(token_id)
        })
    }

    /// AIP-5: lock the signer's ANET in the escrow for the recipient of the
    /// signed request `auth` (`htlc::check_request`) until the lock is
    /// claimed or refunded. `wallet` is the signer the RPC layer already
    /// verified. Any wallet may lock (White Paper v6.0); coins still vesting may be locked only
    /// to a wallet with 1,000 sessions (AIP-2). Nothing can fail once state
    /// changes, so the network fee and the sealed lock always go together.
    pub fn htlc_lock(
        &mut self,
        wallet: &str,
        auth: &SignedActionAuthorization,
    ) -> Result<htlc::LockView> {
        let height = self.next_block_height();
        htlc::check_active(&self.chain_id, height)?;
        let lock = htlc::check_request(auth, wallet, height)?;
        if lock
            .deadline
            .as_deref()
            .and_then(htlc::deadline_time)
            .is_some_and(|deadline| deadline <= Utc::now())
        {
            return Err(anyhow!("the lock's deadline has already passed"));
        }
        if self.htlcs.get(&lock.id).is_some() {
            return Err(anyhow!("HTLC {} already exists", lock.id));
        }
        let event = htlc::lock_event(&lock, auth)?;
        let mut sender = self
            .accounts
            .get(wallet)
            .cloned()
            .ok_or_else(|| anyhow!("account {wallet} not found"))?;
        let queued = self.mempool_debits(wallet)?;
        htlc::check_funds(
            lock.amount_ants,
            sender.ants_balance.saturating_sub(queued),
            queued,
            self.locked_now(wallet),
            self.vesting_pending.is_eligible(&lock.recipient),
        )?;
        let mut escrow = self
            .accounts
            .get(htlc::ESCROW_ADDRESS)
            .cloned()
            .unwrap_or_else(|| empty_account_state(htlc::ESCROW_ADDRESS.to_owned()));
        debit_anet(&mut sender, lock.amount_ants)?;
        credit_anet(&mut escrow, lock.amount_ants)?;
        let id = lock.id.clone();
        self.htlcs.open(lock)?;
        self.accounts.insert(wallet.to_owned(), sender);
        self.accounts
            .insert(htlc::ESCROW_ADDRESS.to_owned(), escrow);
        self.emit_event(event);
        self.pending_block_event = Some("HTLC: Lock".to_owned());
        self.pending_state_commit = true;
        self.htlc_view(&id)
            .ok_or_else(|| anyhow!("HTLC {id} was not recorded"))
    }

    /// AIP-5: claim the open lock `id` for its recipient with `preimage`, the
    /// 32-byte secret as 64 lowercase hex characters, while the block that
    /// seals the claim is below the expiry height. Anyone may claim; the
    /// coins go to the recipient. The producer refuses a claim at or after
    /// the deadline the sender signed (`htlc::check_deadline`): its own
    /// policy, which followers do not check, so it can never stall a block.
    /// The lock reports the claim at once, pending until sealed; its
    /// preimage shows once sealed (`htlc::LockView::new`), so keepers act
    /// only on a claim that can no longer be lost.
    pub fn htlc_claim(&mut self, id: &str, preimage: &str) -> Result<htlc::LockView> {
        let height = self.next_block_height();
        htlc::check_active(&self.chain_id, height)?;
        let lock = self.htlcs.check_claim(id, preimage, height)?.clone();
        htlc::check_deadline(&lock, Utc::now())?;
        let event = htlc::claim_event(&lock, preimage);
        self.htlc_settle(&lock, &lock.recipient, event, height, Some(preimage))
    }

    /// AIP-5 producer policy (`htlc::claim_too_late`): the ids of the claims
    /// accepted but not yet sealed that are too late to seal at `now`.
    pub fn late_htlc_claims(&self, now: DateTime<Utc>) -> Vec<String> {
        self.pending_events
            .iter()
            .filter(|event| event.event_type == htlc::CLAIM_EVENT)
            .filter_map(|event| event.attributes.get("id"))
            .filter(|id| {
                self.htlcs
                    .get(id)
                    .is_some_and(|lock| htlc::claim_too_late(lock, now))
            })
            .cloned()
            .collect()
    }

    /// AIP-5: refund the open lock `id` to its sender once the block that
    /// seals the refund is at or above the expiry height. Anyone may refund.
    pub fn htlc_refund(&mut self, id: &str) -> Result<htlc::LockView> {
        let height = self.next_block_height();
        htlc::check_active(&self.chain_id, height)?;
        let lock = self.htlcs.check_refund(id, height)?.clone();
        let event = htlc::refund_event(&lock);
        self.htlc_settle(&lock, &lock.sender, event, height, None)
    }

    /// Pays a settled lock out of the escrow to `to`. Its coins still
    /// vesting go with it, so the next admission checks see them (AIP-2).
    fn htlc_settle(
        &mut self,
        lock: &htlc::Lock,
        to: &str,
        event: ChainEvent,
        height: u64,
        preimage: Option<&str>,
    ) -> Result<htlc::LockView> {
        let mut escrow = self
            .accounts
            .get(htlc::ESCROW_ADDRESS)
            .cloned()
            .ok_or_else(|| anyhow!("the HTLC escrow account is missing"))?;
        let mut payee = self
            .accounts
            .get(to)
            .cloned()
            .unwrap_or_else(|| empty_account_state(to.to_owned()));
        debit_anet(&mut escrow, lock.amount_ants)?;
        credit_anet(&mut payee, lock.amount_ants)?;
        self.accounts
            .insert(htlc::ESCROW_ADDRESS.to_owned(), escrow);
        self.accounts.insert(to.to_owned(), payee);
        self.htlcs.settle(&lock.id, height, preimage);
        self.vesting_pending
            .apply_event(&event, Utc::now().timestamp_millis());
        self.emit_event(event);
        self.pending_block_event = Some(
            if preimage.is_some() {
                "HTLC: Claim"
            } else {
                "HTLC: Refund"
            }
            .to_owned(),
        );
        self.pending_state_commit = true;
        self.htlc_view(&lock.id)
            .ok_or_else(|| anyhow!("HTLC {} was not recorded", lock.id))
    }

    /// `id` must be canonical (64 lowercase hex characters).
    pub fn htlc_view(&self, id: &str) -> Option<htlc::LockView> {
        self.htlcs.get(id).map(|lock| self.lock_view(lock))
    }

    pub fn htlc_list(&self, wallet: Option<&str>, status: Option<&str>) -> Vec<htlc::LockView> {
        self.htlcs
            .list(wallet, status)
            .into_iter()
            .map(|lock| self.lock_view(lock))
            .collect()
    }

    /// A lock with the unlock times of its coins still vesting in escrow, as
    /// sealed, so the producer reports what followers report.
    fn lock_view(&self, lock: &htlc::Lock) -> htlc::LockView {
        let now_ms = Utc::now().timestamp_millis();
        htlc::LockView::new(
            lock,
            self.vesting
                .is_active()
                .then(|| self.vesting.escrow_unlocks(&lock.id, now_ms)),
            self.pending_events.iter().any(|event| {
                htlc::is_record(event) && event.attributes.get("id") == Some(&lock.id)
            }),
        )
    }

    /// AIP-8 R3: whether the next block takes native burns.
    pub fn check_native_burn_active(&self) -> Result<()> {
        self.aip8.rule().check_active(self.next_block_height())
    }

    /// AIP-8 R3: burn the ANTS that the signed `native_burn` request `auth`
    /// names from `wallet`, the signer the RPC layer already verified, after
    /// `with_network_fee` debited the fee. Only unlocked ANET beyond queued
    /// transfers can be burned: coins still vesting cannot (AIP-2). Returns
    /// the wallet's ANTS after the burn.
    pub fn native_burn(&mut self, wallet: &str, auth: &SignedActionAuthorization) -> Result<u64> {
        self.check_native_burn_active()?;
        let amount = burn::check_request(auth, wallet)?;
        let event = burn::burn_event(wallet, amount, auth)?;
        self.ensure_spendable(wallet, amount)?;
        let mut account = self
            .accounts
            .get(wallet)
            .cloned()
            .ok_or_else(|| anyhow!("account {wallet} not found"))?;
        debit_anet(&mut account, amount)?;
        let balance = account.ants_balance;
        self.accounts.insert(wallet.to_owned(), account);
        self.emit_event(event);
        self.pending_block_event = Some("Burn: Native ANET".to_owned());
        self.pending_state_commit = true;
        Ok(balance)
    }

    /// `GET /accounts/eligible`, from the sealed state, as followers serve it.
    pub fn eligible_accounts(
        &self,
        offset: Option<&str>,
        limit: Option<&str>,
    ) -> Result<serde_json::Value> {
        let now_ms = Utc::now().timestamp_millis();
        let unlocked = |account: &AccountState| {
            self.vesting.is_active().then(|| {
                let unlocks = self
                    .vesting
                    .unlocks(&account.address, now_ms, account.ants_balance);
                account.ants_balance.saturating_sub(vesting::sum(&unlocks))
            })
        };
        htlc::eligible_json(
            &self.persisted_accounts,
            &validator_set::bootstrap_seats(&self.chain_id),
            &unlocked,
            offset,
            limit,
        )
    }

    /// White Paper v6.0: from the AIP-5 height the native DEX takes the
    /// unlocked ANET of any wallet, whatever its sessions. Coins still
    /// vesting stay out of it (`ensure_spendable`, and every follower's
    /// vesting ledger), so mining rewards keep the 1,000-session rule.
    pub fn unlocked_anet_trades_freely(&self) -> bool {
        htlc::is_active(&self.chain_id, self.next_block_height())
    }

    fn ensure_eligible_account(&self, address: &str) -> Result<&AccountState> {
        let bridge_funded = self.bridge_funded_accounts.contains(address);
        let account = self
            .accounts
            .get(address)
            .ok_or_else(|| anyhow!("account not found"))?;
        if !Self::allow_ineligible_wallet_test_mode()
            && !self.unlocked_anet_trades_freely()
            && !bridge_funded
            && account.sessions < crate::activation::MIN_SESSIONS_FOR_ANET
        {
            return Err(anyhow!(
                "wallet must complete at least {} sessions before spending mined ANTS/ANET on native DEX",
                crate::activation::MIN_SESSIONS_FOR_ANET
            ));
        }
        Ok(account)
    }

    /// Value-protection gate for moving mined coins OUT of the L1 economy
    /// (bridge burn to wANET, DEX wrap to WANET, ANET-out swaps). The wallet's
    /// balance after the debit must still cover the unvested share of its
    /// mined (activated) coins: nothing unlocks for 6 months from first
    /// activation, then 25% unlocks every 3 months. Bridge-purchased coins
    /// are on top of the mined total and stay freely swappable; P2P transfers
    /// are never gated by this rule.
    fn ensure_vested_for_swap_out(&self, address: &str, debit_ants: u64) -> Result<()> {
        // AIP-2 replaces this rule with the unlocked check in `ensure_spendable`.
        if self.vesting_pending.is_active() {
            return Ok(());
        }
        let Some(account) = self.accounts.get(address) else {
            return Ok(()); // no account -> the debit path reports its own error
        };
        if account.total_activated_ants == 0 {
            return Ok(()); // bridge-only wallet: nothing mined, nothing vests
        }
        let fee_in_flight = match &self.fee_in_flight {
            Some((payer, fee)) if payer == address => *fee,
            _ => 0,
        };
        let balance = account.ants_balance.saturating_add(fee_in_flight);
        let now_ms = Utc::now().timestamp_millis();
        let anchor_ms = self.activation_anchors.get(address).copied();
        let unvested = crate::activation::unvested_activated_ants(
            account.total_activated_ants,
            anchor_ms,
            now_ms,
        )
        .min(balance);
        let balance_after = balance.saturating_sub(debit_ants);
        if balance_after < unvested {
            let locked_over = unvested.saturating_sub(balance_after);
            let vested_bps = match anchor_ms {
                Some(anchor) => crate::activation::vested_fraction_bps(anchor, now_ms),
                None => 0,
            };
            return Err(anyhow!(
                "mined coins are still vesting: this swap-out would move {} locked ANTS. \
                 {}% of mined coins are unlocked today; the rest unlocks 25% every 3 months \
                 after a 6-month cliff from first activation. P2P transfers are not affected.",
                locked_over,
                vested_bps / 100
            ));
        }
        Ok(())
    }

    fn emit_event(&mut self, event: ChainEvent) {
        self.pending_events.push(event);
    }

    pub fn record_app_activity_event(
        &mut self,
        action: &str,
        wallet: Option<&str>,
        detail: Option<&str>,
    ) {
        let action = action.trim();
        if action.is_empty() {
            return;
        }

        let mut event = ChainEvent::new("AppActivity").attr("action", action);
        if let Some(wallet) = wallet {
            let wallet = wallet.trim().to_uppercase();
            if !wallet.is_empty() {
                event = event.attr("wallet", wallet);
            }
        }
        if let Some(detail) = detail {
            let detail = detail.trim();
            if !detail.is_empty() {
                event = event.attr("detail", detail);
            }
        }

        self.emit_event(event);
        if self.pending_block_event.is_none() {
            self.pending_block_event = Some("App: Activity Audit".to_owned());
        }
        self.pending_state_commit = true;
    }

    fn allow_ineligible_wallet_test_mode() -> bool {
        std::env::var("ANET_ALLOW_INELIGIBLE_WALLET_TEST")
            .map(|value| {
                let normalized = value.trim().to_ascii_lowercase();
                normalized == "1"
                    || normalized == "true"
                    || normalized == "yes"
                    || normalized == "on"
            })
            .unwrap_or(false)
    }

    pub fn has_block_in_epoch(&self, epoch_start: DateTime<Utc>) -> bool {
        epoch_taken(self.blocks.last(), epoch_start)
    }

    pub async fn create_block(
        &mut self,
        epoch_start: DateTime<Utc>,
        epoch_end: DateTime<Utc>,
    ) -> Result<Block> {
        crate::authority::ensure_can_sign(
            &self.chain_id,
            self.blocks.len() as u64,
            crate::block::producer_address().as_deref(),
        )?;
        crate::pq::ensure_can_sign(&self.chain_id, self.blocks.len() as u64)?;
        let block_height = self
            .blocks
            .last()
            .map(|block| {
                block
                    .block_height
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("block height overflowed"))
            })
            .transpose()?
            .unwrap_or(0);
        let previous_hash = self
            .blocks
            .last()
            .map(|block| block.hash.clone())
            .unwrap_or_else(|| "GENESIS".to_owned());
        let persisted_previous_hash = db::get_last_hash(self.chain_db.as_ref())
            .await?
            .unwrap_or_else(|| "GENESIS".to_owned());
        if persisted_previous_hash != previous_hash {
            return Err(anyhow!(
                "database chain tip does not match in-memory chain tip"
            ));
        }
        // AIP-3: from its height the miners are derived from the sealed
        // session counts, as followers derive them, never from the cache.
        let miners = self
            .validator_set
            .validators_for(block_height, || self.eligible_miners.clone());
        let mut transactions = self.mempool.clone();
        let waiting = select_transactions(
            &self.persisted_accounts,
            &self.accounts,
            &self.vesting_pending,
            epoch_end.timestamp_millis(),
            &mut transactions,
        );
        let activated_supply_ants = self.pending_activated_supply_ants;
        let pending_block_event = self.pending_block_event.clone();
        // AIP-2: the installments this block starts from.
        let mut vesting = self.vesting.clone();
        vesting.prepare(block_height, &self.persisted_accounts);
        // AIP-8 R2: the first block at or above its height starts by burning
        // what each bootstrap seat held after the previous block.
        let retirement = if self.aip8.retires_seats(block_height) {
            self.aip8.retirement_records(
                &self.persisted_accounts,
                &vesting,
                epoch_end.timestamp_millis(),
            )
        } else {
            Vec::new()
        };
        let mut events = retirement.clone();
        events.extend(self.pending_events.iter().cloned());
        let reanchored = self
            .vesting
            .reanchor_stale_first_credits(&mut events, epoch_start.timestamp_millis());

        for transaction in &transactions {
            events.push(
                ChainEvent::new("TokenTransferred")
                    .with_tx_hash(transaction.id()?)
                    .attr("symbol", "ANET")
                    .attr("from", &transaction.from)
                    .attr("to", &transaction.to)
                    .attr("amount", transaction.amount_ants),
            );
        }

        let dex_snapshot = self.dex_pools.clone();
        let token_snapshot = self.token_registry.clone();
        let tpow_proofs = self.pending_proofs_for_block(300);
        let proof_root = bitcoin_merkle_root_for_json_value_slice(&tpow_proofs)?;
        // Prefer an explicit pending event; otherwise, if this block seals
        // mining proofs, label it so the sealed work is visible in the explorer
        // and block history.
        let block_event = pending_block_event.or_else(|| {
            if !retirement.is_empty() {
                Some("AIP-8: Bootstrap Seats Retired".to_owned())
            } else if tpow_proofs.is_empty() {
                None
            } else {
                Some(format!(
                    "Consensus: TPoW Proofs sealed ({})",
                    tpow_proofs.len()
                ))
            }
        });

        let mut block = Block::new(
            block_height,
            epoch_start,
            epoch_end,
            previous_hash,
            transactions,
            activated_supply_ants,
            miners,
            block_event,
            events,
            HashMap::new(),
            dex_snapshot,
            token_snapshot,
            tpow_proofs,
            Vec::new(),
            String::new(),
            proof_root,
        )?;

        let mut next_accounts = self.accounts.clone();
        burn::apply_retirement(&mut next_accounts, &self.persisted_accounts, &retirement)
            .context("refusing to seal a block that retires a seat it cannot debit")?;
        apply_block(&mut next_accounts, &block, self.aip8.rule())?;
        block.account_state_changes = post_states(
            &self.persisted_accounts,
            &next_accounts,
            &block,
            self.aip8.rule(),
        );
        block.state_root = bitcoin_merkle_root_for_serializable(&block.account_state_changes)?;
        block.validate_structure()?;
        validate_amendment_rules(&self.chain_id, &block)?;
        // Followers run the same checks; never seal a block they would reject.
        self.aip8
            .check_retirement(&block, &self.persisted_accounts, &vesting)
            .context("refusing to seal a block that breaks the AIP-8 seat retirement rule")?;
        vesting
            .finish_block(&block, &next_accounts)
            .context("refusing to seal a block that breaks the AIP-2 vesting rules")?;
        self.validator_set
            .check_block(&block)
            .context("refusing to seal a block that breaks the AIP-3 validator set rules")?;
        let none = (HashMap::new(), HashMap::new());
        let (pools, tokens) = self.blocks.last().map_or((&none.0, &none.1), |last| {
            (&last.dex_pools, &last.token_registry)
        });
        attribution::Rule::new(&self.chain_id)
            .check(
                &block,
                &self.persisted_accounts,
                pools,
                tokens,
                &next_accounts,
            )
            .context("refusing to seal a block that breaks the AIP-4 attribution rule")?;
        // What this block's records destroy: the cap counts it as issued.
        let destroyed = burn::records_of(&block)
            .context("refusing to seal a block with an invalid burn record")?
            .iter()
            .filter(|record| record.burned())
            .fold(0_u64, |sum, record| sum.saturating_add(record.ants));
        block.hash = block.compute_hash()?;

        if !block.validate_hash()? {
            return Err(anyhow!("generated block hash failed validation"));
        }
        if let Some(key) = crate::block::producer_signing_key() {
            block.sign_as_producer(&self.chain_id, key)?;
        }
        if crate::pq::rule(&self.chain_id).is_some() {
            if let Some(key) = crate::pq::signing_key() {
                crate::pq::sign(&mut block, &self.chain_id, key)?;
            }
        }

        db::store_block_and_update_tip(self.chain_db.as_ref(), &block).await?;

        self.accounts = next_accounts;
        self.persisted_accounts = self.accounts.clone();
        self.vesting_pending = vesting.clone();
        self.vesting_pending
            .prepare(block_height.saturating_add(1), &self.persisted_accounts);
        self.vesting = vesting;
        // Later credits of these wallets carry the anchor this block sealed.
        self.activation_anchors.extend(reanchored);
        self.validator_set.apply_block(&block);
        self.aip8.apply_block(&block);
        if self.validator_set.governs(block_height.saturating_add(1)) {
            self.eligible_miners = self.validator_set.validators();
        }
        for transaction in &block.transactions {
            if transaction.nonce > 0 {
                self.account_nonces
                    .insert(transaction.from.clone(), transaction.nonce);
            }
        }
        self.blocks.push(block.clone());
        let block_index = self.blocks.len() - 1;
        self.destroyed_ants = self.destroyed_ants.saturating_add(destroyed);
        if let (Some(ledger), Some(index)) = (self.supply.as_mut(), self.index.as_mut()) {
            if let Err(error) = index.apply_verified(ledger, block_index as u64, &block) {
                tracing::error!(
                    block_height = block.block_height,
                    error = %format!("{error:#}"),
                    "this node's follower ledger rejects its own block; supply reports are off until a restart"
                );
                (self.supply, self.index) = (None, None);
            }
        }
        for (event_index, event) in block.events.iter().enumerate() {
            if event.event_type == nft_identity::EVENT_TYPE {
                self.nft_identities
                    .insert(event, Some(block.block_height), Some(&block.hash));
                continue;
            }
            if event.event_type != domain::EVENT_TYPE {
                continue;
            }
            if let Some(name) = event.attributes.get("name").filter(|name| !name.is_empty()) {
                self.domain_index
                    .entry(name.clone())
                    .or_default()
                    .push((block_index, event_index));
            }
        }
        self.domain_settled
            .extend(domain::settlement_evidence(&block));
        // Extend the block-derived mining ledger with the proofs just sealed,
        // re-verifying each one so the live ledger is byte-identical to what a
        // cold replay of this block would independently compute.
        for proof_value in &block.tpow_proofs {
            if let Some(miner) = verify_sealed_proof(proof_value, &self.chain_id) {
                *self.mined_proof_counts.entry(miner).or_insert(0) += 1;
            }
        }
        self.mempool = waiting;
        self.pending_activated_supply_ants = 0;
        self.pending_block_event = None;
        self.pending_events.clear();
        self.pending_mining_proofs.clear();
        self.pending_state_commit = false;

        tracing::info!(
            block_height = block.block_height,
            hash = %block.hash,
            tx_count = block.transactions.len(),
            activated_supply_ants = block.activated_supply_ants,
            miners = block.miners.len(),
            total_fees_ants = block.total_fees_ants,
            "created TPoW block"
        );

        Ok(block)
    }
}

pub async fn bootstrap_chain_store(
    genesis: &GenesisConfig,
    _chain_path: &std::path::Path,
) -> Result<()> {
    let chain_db = db::connect().await?;
    db::ensure_chain_initialized(chain_db.as_ref(), &genesis.chain_id, genesis.genesis_time).await
}

/// All native ANET in `accounts`, DEX `pools` and backing WANET: the
/// outstanding supply followers report as `native_supply_ants`.
pub(crate) fn native_supply_of(
    accounts: &HashMap<String, AccountState>,
    pools: &HashMap<String, DexPool>,
    tokens: &HashMap<String, Anrc20Token>,
) -> u64 {
    let wallets: u128 = accounts
        .values()
        .map(|account| u128::from(account.ants_balance))
        .sum();
    let pools: u128 = pools.values().map(|pool| pool.anet_reserve_ants).sum();
    let wanet = tokens
        .get(WANET_SYMBOL)
        .map_or(0, |token| u128::from(token.total_supply));
    u64::try_from(wallets + pools + wanet).unwrap_or(u64::MAX)
}

/// Cumulative issuance as the producer's 21,000,000 ANET cap counts it
/// (AIP-8): `outstanding` ANTS plus every ANT that sealed (`destroyed`) or
/// pending records destroyed. A burn moves ANTS from the first term to the
/// others, so it never makes room for new issuance.
pub(crate) fn cumulative_issuance(outstanding: u64, destroyed: u64, pending: &[ChainEvent]) -> u64 {
    outstanding
        .saturating_add(destroyed)
        .saturating_add(burn::destroyed_by(pending))
}

/// A follower ledger over the producer's own stored blocks, for the supply
/// and burn reports, and the read index of those blocks; `None` (logged) if
/// the ledger rejects one.
fn verify_own_blocks(chain_id: &str, blocks: &[Block]) -> Option<(LedgerVerifier, ChainIndex)> {
    let mut ledger = LedgerVerifier::new(chain_id);
    let mut index = ChainIndex::default();
    for (position, block) in blocks.iter().enumerate() {
        if let Err(error) = index.apply_verified(&mut ledger, position as u64, block) {
            tracing::error!(
                position,
                error = %format!("{error:#}"),
                "this node's follower ledger rejects a stored block; supply reports are off"
            );
            return None;
        }
    }
    Some((ledger, index))
}

fn replay_blocks(
    accounts: &mut HashMap<String, AccountState>,
    blocks: &[Block],
    vesting: &mut vesting::Ledger,
    aip8: &mut burn::Ledger,
) -> Result<()> {
    reconcile_replay_sender_balances(accounts, blocks, aip8.rule())?;

    for block in blocks {
        vesting.prepare(block.block_height, accounts);
        aip8.check_retirement(block, accounts, vesting)
            .with_context(|| {
                format!(
                    "stored block {} breaks the AIP-8 seat retirement rule",
                    block.block_height
                )
            })?;
        apply_block(accounts, block, aip8.rule())?;
        for (address, account) in &block.account_state_changes {
            accounts.insert(address.clone(), account.clone());
        }
        vesting.finish_block(block, accounts)?;
        aip8.apply_block(block);
    }

    Ok(())
}

/// Follower replay of a single block: the same rules as the producer's restart
/// replay (`reconcile_replay_sender_balances` + `apply_block` + committed
/// account post-states), applied one block at a time so a follower can verify
/// as it syncs. Returns the ANTS added by legacy replay top-ups.
pub(crate) fn replay_block_incremental(
    accounts: &mut HashMap<String, AccountState>,
    block: &Block,
    aip8: &burn::Rule,
) -> Result<u64> {
    let mut topped_up = 0_u64;
    for transaction in &block.transactions {
        let debit = transaction.total_debit()?;
        let sender = accounts
            .entry(transaction.from.clone())
            .or_insert_with(|| empty_account_state(transaction.from.clone()));
        if sender.ants_balance < debit {
            if !allows_replay_sender_topup(transaction) {
                return Err(anyhow!(
                    "block {} contains transaction from {} without sufficient balance",
                    block.block_height,
                    transaction.from
                ));
            }
            let deficit = debit - sender.ants_balance;
            sender.ants_balance = debit;
            sender.activated_ants = sender.activated_ants.saturating_add(deficit);
            sender.total_activated_ants = sender.total_activated_ants.saturating_add(deficit);
            topped_up = topped_up
                .checked_add(deficit)
                .ok_or_else(|| anyhow!("replay top-up overflowed"))?;
        }
        sender.ants_balance -= debit;
        sender.activated_ants = sender.activated_ants.saturating_sub(debit);

        let recipient = accounts
            .entry(transaction.to.clone())
            .or_insert_with(|| empty_account_state(transaction.to.clone()));
        recipient.ants_balance = recipient
            .ants_balance
            .checked_add(transaction.amount_ants)
            .ok_or_else(|| anyhow!("recipient balance overflow while replaying block"))?;
    }
    distribute_fees(accounts, block, aip8)?;
    for (address, account) in &block.account_state_changes {
        accounts.insert(address.clone(), account.clone());
    }
    Ok(topped_up)
}

/// Rebuild the EVM bridge idempotency set from durable block history. Each
/// bridge credit is recorded as a transaction whose memo is
/// `bridge:evm:<lowercase tx hash>`; scanning those once on startup restores
/// the dedup guard that previously lived only in RAM.
fn collect_processed_bridge_hashes(blocks: &[Block]) -> HashSet<String> {
    let mut hashes = HashSet::new();
    for block in blocks {
        for transaction in &block.transactions {
            if let Some(hash) = canonical_bridge_credit_hash(transaction) {
                hashes.insert(hash);
            }
        }
    }
    hashes
}

/// Rebuild the set of bridge-funded recipient addresses from durable block
/// history. Each bridge credit is a `BRIDGE_TREASURY_ADDRESS` → recipient
/// transfer whose memo is `bridge:evm:<hash>`; the recipient (`to`) of any such
/// transaction holds paid-for ANET and is therefore exempt from the
/// `MIN_SESSIONS_FOR_ANET` spend gate. Scanning once on startup restores the
/// exemption that would otherwise live only in RAM.
fn collect_bridge_funded_accounts(blocks: &[Block]) -> HashSet<String> {
    let mut funded = HashSet::new();
    for block in blocks {
        for transaction in &block.transactions {
            if canonical_bridge_credit_hash(transaction).is_some()
                || is_migration_sweep_tx(transaction)
            {
                let recipient = transaction.to.trim().to_uppercase();
                funded.insert(recipient);
            }
        }
    }
    funded
}

/// Resolve a bridge credit recipient through the completed-migration map: if
/// `requested` is an already-migrated legacy address, returns its secp wallet;
/// otherwise returns `None` (the requested address is used unchanged).
fn resolve_forwarded_recipient(
    migrated_secp: &HashMap<String, String>,
    requested: &str,
) -> Option<String> {
    migrated_secp.get(requested).cloned()
}

/// True when `transaction` is a durable legacy -> secp migration re-sweep, the
/// admin recovery retired in 0.7.1 (mainnet has four, at heights 4,768 to
/// 4,770). The destination (`to`) of such a transaction holds recovered
/// paid-for ANET and inherits the bridge-funded spend exemption, just like a
/// direct bridge credit.
fn is_migration_sweep_tx(transaction: &Transaction) -> bool {
    transaction.tx_type == "migration_sweep"
        && transaction.nonce == 0
        && transaction.fee_ants == crate::transaction::MIN_FEE_ANTS
        && transaction.amount_ants > 0
        && transaction.is_legacy_unsigned()
        && crate::transaction::is_valid_anet_wallet(&transaction.from)
        && crate::transaction::is_valid_anet_wallet(&transaction.to)
        && transaction
            .memo
            .strip_prefix(MIGRATION_SWEEP_MEMO_PREFIX)
            .is_some()
}

fn canonical_bridge_credit_hash(transaction: &Transaction) -> Option<String> {
    if transaction.tx_type != "bridge_credit"
        || transaction.from != BRIDGE_TREASURY_ADDRESS
        || transaction.nonce != 0
        || transaction.fee_ants != crate::transaction::MIN_FEE_ANTS
        || transaction.amount_ants == 0
        || !transaction.is_legacy_unsigned()
        || !crate::transaction::is_valid_anet_wallet(&transaction.to)
    {
        return None;
    }

    let hash = transaction
        .memo
        .strip_prefix(BRIDGE_CREDIT_MEMO_PREFIX)?
        .trim()
        .to_ascii_lowercase();
    if is_valid_evm_tx_hash(&hash) {
        Some(hash)
    } else {
        None
    }
}

fn is_valid_evm_tx_hash(hash: &str) -> bool {
    hash.len() == 66
        && hash.starts_with("0x")
        && hash[2..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Re-verify a single proof sealed in a block's `tpow_proofs` array, returning
/// the normalized miner address only if it is a cryptographically valid,
/// self-verifying TPoW proof for this chain.
///
/// This is freshness-exempt on purpose: sealed proofs are historical, so the
/// wall-clock window in `verify_tpow_proof_submission` must not apply. Proofs
/// that fail to parse (e.g. legacy decorative proofs sealed before the
/// self-verifying format, which carry no signature) or fail cryptographic
/// verification yield `None` and are never counted.
pub(crate) fn verify_sealed_proof(
    proof_value: &serde_json::Value,
    chain_id: &str,
) -> Option<String> {
    let submission: TPoWProofSubmission = serde_json::from_value(proof_value.clone()).ok()?;
    verify_tpow_proof_crypto(&submission, chain_id).ok()
}

/// Rebuild the trustless, block-derived TPoW mining ledger from durable block
/// history. Each block seals the full, self-verifying proofs in `tpow_proofs`;
/// this re-verifies every one of them cryptographically and tallies the
/// accepted count per miner. The result is a pure function of the chain's own
/// history — no database, oracle, or admin input — so any node (or third-party
/// auditor) computes exactly the same ledger from the same blocks.
fn collect_mining_accrual_from_blocks(blocks: &[Block], chain_id: &str) -> HashMap<String, u64> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    for block in blocks {
        for proof_value in &block.tpow_proofs {
            if let Some(miner) = verify_sealed_proof(proof_value, chain_id) {
                *counts.entry(miner).or_insert(0) += 1;
            }
        }
    }
    counts
}

/// Rebuild each wallet's first-activation vesting anchor from durable block
/// history. The anchor is the timestamp of the wallet's FIRST sealed
/// `SessionActivation` event that credited coins (`credited_ants > 0`);
/// events that carry an explicit `vesting_anchor_ms` attribute use it
/// verbatim. A pure function of the chain's own records — any node computes
/// the same schedule from the same blocks.
fn collect_activation_anchors(blocks: &[Block]) -> HashMap<String, i64> {
    let mut anchors: HashMap<String, i64> = HashMap::new();
    for event in blocks.iter().flat_map(|block| &block.events) {
        vesting::record_anchor(&mut anchors, event);
    }
    anchors
}

/// Recover the most recently sealed session-progress root from block history,
/// so a restarted node does not re-emit an identical commitment before its next
/// sync. Scans blocks newest-first for the latest `SessionProgressRoot` event.
fn collect_last_session_root(blocks: &[Block]) -> Option<String> {
    for block in blocks.iter().rev() {
        for event in block.events.iter().rev() {
            if event.event_type == "SessionProgressRoot" {
                if let Some(root) = event.attributes.get("root") {
                    return Some(root.clone());
                }
            }
        }
    }
    None
}

/// Pure milestone detection: compare a new session-progress tree against the
/// previous one and emit a bounded set of `SessionMilestone` events for miners
/// whose progress crossed a meaningful boundary — first appearance on-chain
/// (`joined`) and crossing the 1,000-session spend threshold (`eligible`).
///
/// When `previous` is `None` (cold start / first sync) no events are produced:
/// the new tree only establishes the baseline, so a restart never re-emits a
/// `joined` milestone for every existing miner. Returns the events plus a flag
/// indicating the per-commit cap was hit (events truncated).
fn detect_session_milestones(
    previous: Option<&SessionTree>,
    new_tree: &SessionTree,
    cap: usize,
) -> (Vec<ChainEvent>, bool) {
    let Some(previous) = previous else {
        return (Vec::new(), false);
    };
    let previous_map: HashMap<&str, u64> = previous
        .entries()
        .iter()
        .map(|(wallet, sessions)| (wallet.as_str(), *sessions))
        .collect();
    let threshold = crate::activation::MIN_SESSIONS_FOR_ANET;

    let mut events = Vec::new();
    let mut truncated = false;
    for (wallet, sessions) in new_tree.entries() {
        let old = previous_map.get(wallet.as_str()).copied().unwrap_or(0);
        if *sessions <= old {
            continue; // only record forward progress
        }
        if old == 0 {
            events.push(
                ChainEvent::new("SessionMilestone")
                    .attr("address", wallet)
                    .attr("milestone", "joined")
                    .attr("sessions", *sessions)
                    .attr("eligible", *sessions >= threshold),
            );
        }
        if old < threshold && *sessions >= threshold {
            events.push(
                ChainEvent::new("SessionMilestone")
                    .attr("address", wallet)
                    .attr("milestone", "eligible")
                    .attr("sessions", *sessions)
                    .attr("eligible", true),
            );
        }
        if events.len() >= cap {
            truncated = true;
            break;
        }
    }
    (events, truncated)
}

/// Build the immutable on-chain receipt for a session activation.
///
/// This is the B1 "session = on-chain coin record": every time the verified
/// Web2/oracle feed raises a wallet's completed-session count or credits its
/// activation, the chain seals a structured `SessionActivation` event into the
/// block (events are committed to the v4 block hash, so the record is
/// immutable). It is **mint-neutral** — it records the credit the activation
/// path already applies under the 21,000,000 ANET cap; it never mints anything
/// itself. `eligible` reflects the single source-of-truth spend gate
/// (`is_session_eligible`): a wallet's coins exist on-chain immediately but
/// stay unspendable until it has completed `MIN_SESSIONS_FOR_ANET` sessions.
fn session_activation_event(
    address: &str,
    sessions: u64,
    sessions_delta: u64,
    credited_ants: u64,
    total_activated_ants: u64,
    source: &str,
) -> ChainEvent {
    ChainEvent::new("SessionActivation")
        .attr("address", address)
        .attr("sessions", sessions)
        .attr("sessions_delta", sessions_delta)
        .attr("credited_ants", credited_ants)
        .attr("total_activated_ants", total_activated_ants)
        .attr("eligible", crate::activation::is_session_eligible(sessions))
        .attr("source", source)
}

fn bitcoin_merkle_root_for_serializable<T: Serialize>(value: &T) -> Result<String> {
    let json = serde_json::to_value(value)?;
    bitcoin_merkle_root_for_json_value(&json)
}

fn bitcoin_merkle_root_for_json_value(value: &serde_json::Value) -> Result<String> {
    let canonical = canonical_json_string(value)?;
    let leaf = bitcoin::sha256d(canonical.as_bytes());
    Ok(bitcoin::display_hash(&bitcoin::merkle_root(&[leaf])))
}

fn bitcoin_merkle_root_for_json_value_slice(values: &[serde_json::Value]) -> Result<String> {
    let leaves = values
        .iter()
        .map(|value| {
            let canonical = canonical_json_string(value)?;
            Ok(bitcoin::sha256d(canonical.as_bytes()))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(bitcoin::display_hash(&bitcoin::merkle_root(&leaves)))
}

fn rebuild_account_nonces(blocks: &[Block]) -> Result<HashMap<String, u64>> {
    let mut nonces = HashMap::new();
    for block in blocks {
        for transaction in &block.transactions {
            if transaction.nonce == 0 {
                continue;
            }

            let expected = nonces
                .get(&transaction.from)
                .copied()
                .unwrap_or(0_u64)
                .checked_add(1)
                .ok_or_else(|| anyhow!("nonce overflow while rebuilding history"))?;
            if transaction.nonce != expected {
                return Err(anyhow!(
                    "invalid nonce sequence for {} in stored block {}: expected {}, found {}",
                    transaction.from,
                    block.block_height,
                    expected,
                    transaction.nonce
                ));
            }
            nonces.insert(transaction.from.clone(), transaction.nonce);
        }
    }
    Ok(nonces)
}

fn rebuild_dex_pools_from_blocks(blocks: &[Block]) -> HashMap<String, DexPool> {
    blocks
        .last()
        .map(|block| block.dex_pools.clone())
        .unwrap_or_default()
}

fn rebuild_token_registry_from_blocks(blocks: &[Block]) -> HashMap<String, Anrc20Token> {
    blocks
        .last()
        .map(|block| block.token_registry.clone())
        .unwrap_or_default()
}

type DomainIndex = HashMap<String, Vec<(usize, usize)>>;

/// Rebuild the `.ant` registry, the settlement evidence and the per-name event
/// index from sealed history, re-verifying every sealed domain operation.
/// Eligibility was judged against the sealed state of its time; follower
/// nodes re-check it block by block.
fn rebuild_domains_from_blocks(
    blocks: &[Block],
    chain_id: &str,
) -> Result<(DomainRegistry, HashSet<String>, DomainIndex)> {
    let mut registry = DomainRegistry::default();
    let mut settled = HashSet::new();
    let mut index = DomainIndex::new();
    for (block_index, block) in blocks.iter().enumerate() {
        for (event_index, event) in block.events.iter().enumerate() {
            if event.event_type != domain::EVENT_TYPE {
                continue;
            }
            let op = domain::apply_sealed(&mut registry, event, chain_id, &|_| Ok(()))
                .with_context(|| {
                    format!("block {} has an invalid .ant operation", block.block_height)
                })?;
            if !op.name.is_empty() {
                index
                    .entry(op.name)
                    .or_default()
                    .push((block_index, event_index));
            }
        }
        settled.extend(domain::settlement_evidence(block));
    }
    Ok((registry, settled, index))
}

fn is_domain_event_for(event: &ChainEvent, name: &str) -> bool {
    event.event_type == domain::EVENT_TYPE
        && event.attributes.get("name").map(String::as_str) == Some(name)
}

fn domain_history_entry(
    event: &ChainEvent,
    block: Option<&Block>,
    tip: Option<u64>,
) -> DomainHistoryEntry {
    let action_hash = event
        .attributes
        .get("auth")
        .and_then(|auth| serde_json::from_str::<serde_json::Value>(auth).ok())
        .and_then(|auth| auth.get("action_hash")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    let height = block.map(|block| block.block_height);
    DomainHistoryEntry {
        op: event.attributes.get("op").cloned().unwrap_or_default(),
        sealed: block.is_some(),
        block_height: height,
        block_hash: block.map(|block| block.hash.clone()),
        confirmations: match (height, tip) {
            (Some(height), Some(tip)) => tip.saturating_sub(height) + 1,
            _ => 0,
        },
        timestamp: event.timestamp,
        actor: event.attributes.get("actor").cloned().unwrap_or_default(),
        action_hash,
        attributes: event.attributes.clone(),
    }
}

fn block_has_pool_event(block: &Block, pair_id: &str, event_type: &str) -> bool {
    block.events.iter().any(|event| {
        event.event_type == event_type
            && event.attributes.get("pair_id").map(String::as_str) == Some(pair_id)
    })
}

fn build_dex_pool_audit(
    current_pool: &DexPool,
    token: Option<&Anrc20Token>,
    blocks: &[Block],
) -> DexPoolAuditView {
    let mut creation_index = None;
    let mut was_present = false;
    for (index, block) in blocks.iter().enumerate() {
        let is_present = block.dex_pools.contains_key(&current_pool.pair_id);
        if is_present && !was_present {
            creation_index = Some(index);
        }
        was_present = is_present;
    }
    let creation = creation_index.and_then(|index| blocks.get(index));
    let initial_pool = creation
        .and_then(|block| block.dex_pools.get(&current_pool.pair_id))
        .unwrap_or(current_pool);
    // A block keeps only the label of its last action, so a later action in
    // the same block can hide how a pool was created. The PoolCreated event
    // names the pair itself; the label is only trusted for the historical
    // admin bootstrap, which never emitted events.
    let creation_event = creation.and_then(|block| block.block_event.clone());
    let creation_source = if creation
        .is_some_and(|block| block_has_pool_event(block, &current_pool.pair_id, "PoolCreated"))
    {
        "wallet_debited"
    } else if creation_event.as_deref() == Some("Genesis: Bootstrap DEX Pool") {
        "bootstrap_admin_generated"
    } else {
        "unknown"
    }
    .to_owned();

    let mut admin_top_up_detected = false;
    let mut post_creation_swap_detected = false;
    if let Some(index) = creation_index {
        for block in blocks.iter().skip(index.saturating_add(1)) {
            if !block.dex_pools.contains_key(&current_pool.pair_id) {
                continue;
            }
            if block_has_pool_event(block, &current_pool.pair_id, "SwapExecuted") {
                post_creation_swap_detected = true;
            }
            match block.block_event.as_deref() {
                Some("Admin: Top Up Liquidity") => admin_top_up_detected = true,
                Some("DEX: Swap") => post_creation_swap_detected = true,
                _ => {}
            }
        }
    }

    let reserves_unchanged_since_creation = current_pool.anet_reserve_ants
        == initial_pool.anet_reserve_ants
        && current_pool.token_reserve_units == initial_pool.token_reserve_units
        && current_pool.total_lp_units == initial_pool.total_lp_units;
    let onchain_funding_auditable = creation_source == "wallet_debited" && !admin_top_up_detected;
    let external_backing_auditable = false;
    let token_pool_escrow_units = token.and_then(|item| {
        item.balances
            .get(&dex_pool_escrow_account(&current_pool.pair_id))
            .copied()
    });
    let token_pool_escrow_matches_reserve = token_pool_escrow_units
        .map(u128::from)
        .is_some_and(|units| units == current_pool.token_reserve_units);
    let suitable_for_l1_price_discovery =
        onchain_funding_auditable && token.is_some() && token_pool_escrow_matches_reserve;
    let suitable_for_external_price_discovery =
        suitable_for_l1_price_discovery && external_backing_auditable;

    let mut lp_providers = current_pool
        .lp_positions
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    lp_providers.sort();

    let mut warnings = Vec::new();
    if creation_source == "bootstrap_admin_generated" {
        warnings.push(
            "pool reserves were generated directly by an admin bootstrap and were not debited from a provider wallet"
                .to_owned(),
        );
    } else if creation_source == "unknown" {
        warnings.push("pool creation source could not be proven from block history".to_owned());
    }
    if admin_top_up_detected {
        warnings.push("an admin-generated liquidity top-up exists in pool history".to_owned());
    }
    if token.is_none() {
        warnings.push(
            "paired asset is absent from the ANRC-20 registry, so supply and ownership are not tracked"
                .to_owned(),
        );
    } else if !token_pool_escrow_matches_reserve {
        warnings.push(
            "paired asset registry does not show a pool escrow balance matching the pool reserve"
                .to_owned(),
        );
    }
    if !suitable_for_l1_price_discovery {
        warnings.push(
            "pool is excluded from native L1 price discovery until it is wallet-funded, token-registered, and free of admin liquidity history"
                .to_owned(),
        );
    }
    warnings.push(
        "external reserve backing is not part of native L1 AMM price discovery; do not present this pool as a USD redeemability guarantee without separate reserve proof"
            .to_owned(),
    );

    let status = if creation_source == "bootstrap_admin_generated" {
        "bootstrap_not_real"
    } else if admin_top_up_detected {
        "admin_liquidity_not_real"
    } else if token.is_none() {
        "wallet_funded_asset_unregistered"
    } else if !token_pool_escrow_matches_reserve {
        "pool_escrow_unverified"
    } else if suitable_for_l1_price_discovery {
        "l1_price_discovery"
    } else {
        "not_l1_price_discovery"
    }
    .to_owned();

    DexPoolAuditView {
        pair_id: current_pool.pair_id.clone(),
        token_symbol: current_pool.token_symbol.clone(),
        creation_block_height: creation.map(|block| block.block_height),
        creation_block_hash: creation.map(|block| block.hash.clone()),
        creation_event,
        creation_source,
        initial_anet_reserve_ants: initial_pool.anet_reserve_ants.to_string(),
        initial_token_reserve_units: initial_pool.token_reserve_units.to_string(),
        current_anet_reserve_ants: current_pool.anet_reserve_ants.to_string(),
        current_token_reserve_units: current_pool.token_reserve_units.to_string(),
        current_total_lp_units: current_pool.total_lp_units.to_string(),
        lp_providers,
        token_registered: token.is_some(),
        token_total_supply_units: token.map(|item| item.total_supply),
        token_pool_escrow_units,
        token_pool_escrow_matches_reserve,
        admin_top_up_detected,
        post_creation_swap_detected,
        reserves_unchanged_since_creation,
        onchain_funding_auditable,
        external_backing_auditable,
        suitable_for_l1_price_discovery,
        suitable_for_external_price_discovery,
        status,
        warnings,
    }
}

fn sort_transactions_for_block(transactions: &mut [Transaction]) {
    transactions.sort_by(|left, right| {
        left.from
            .cmp(&right.from)
            .then_with(|| left.nonce.cmp(&right.nonce))
            .then_with(|| left.timestamp.cmp(&right.timestamp))
            .then_with(|| left.tx_hash.cmp(&right.tx_hash))
    });
}

fn reconcile_replay_sender_balances(
    accounts: &mut HashMap<String, AccountState>,
    blocks: &[Block],
    aip8: &burn::Rule,
) -> Result<()> {
    let mut simulation_accounts = accounts.clone();
    let mut sender_topups: HashMap<String, u64> = HashMap::new();

    for block in blocks {
        for transaction in &block.transactions {
            let sender = simulation_accounts
                .entry(transaction.from.clone())
                .or_insert_with(|| empty_account_state(transaction.from.clone()));
            let debit = transaction.total_debit()?;

            if sender.ants_balance < debit {
                if !allows_replay_sender_topup(transaction) {
                    return Err(anyhow!(
                        "stored block {} contains transaction from {} without sufficient replay balance",
                        block.block_height,
                        transaction.from
                    ));
                }
                let deficit = debit - sender.ants_balance;
                let topup = sender_topups.entry(transaction.from.clone()).or_insert(0);
                *topup = topup
                    .checked_add(deficit)
                    .ok_or_else(|| anyhow!("replay sender topup overflowed"))?;
                sender.ants_balance = sender
                    .ants_balance
                    .checked_add(deficit)
                    .ok_or_else(|| anyhow!("replay sender balance overflowed"))?;
                sender.activated_ants = sender.activated_ants.saturating_add(deficit);
                sender.total_activated_ants = sender.total_activated_ants.saturating_add(deficit);
            }

            sender.ants_balance = sender
                .ants_balance
                .checked_sub(debit)
                .ok_or_else(|| anyhow!("sender balance underflow while reconciling replay"))?;
            sender.activated_ants = sender.activated_ants.saturating_sub(debit);

            let recipient = simulation_accounts
                .entry(transaction.to.clone())
                .or_insert_with(|| empty_account_state(transaction.to.clone()));
            recipient.ants_balance = recipient
                .ants_balance
                .checked_add(transaction.amount_ants)
                .ok_or_else(|| anyhow!("recipient balance overflow while reconciling replay"))?;
        }

        distribute_fees(&mut simulation_accounts, block, aip8)?;
        // The sealed post-states, as the replay itself applies them: an
        // activation credit lives there, not in the genesis configuration.
        for (address, account) in &block.account_state_changes {
            simulation_accounts.insert(address.clone(), account.clone());
        }
    }

    for (address, amount) in sender_topups {
        let account = accounts
            .entry(address.clone())
            .or_insert_with(|| empty_account_state(address.clone()));
        account.ants_balance = account
            .ants_balance
            .checked_add(amount)
            .ok_or_else(|| anyhow!("sender replay topup overflowed"))?;
        account.activated_ants = account.activated_ants.saturating_add(amount);
        account.total_activated_ants = account.total_activated_ants.saturating_add(amount);

        tracing::warn!(
            wallet = %address,
            amount_ants = amount,
            "replay reconciliation credited sender balance to satisfy historical block debits"
        );
    }

    Ok(())
}

fn allows_replay_sender_topup(transaction: &Transaction) -> bool {
    // Legacy-unsigned transactions predate on-chain sender balances: the
    // pre-signed-payload bootstrap era (early integration-test transfers),
    // bridge-treasury credits, and Pi settlements. Their senders were funded by
    // the Web2 ledger rather than by a prior on-chain credit, so reconciling
    // replay must reconstruct that funding instead of refusing to load the
    // chain. Signed transactions, by contrast, were only ever accepted by the
    // live node after a sufficient-balance check, so a signed debit that
    // exceeds the replayed balance signals a genuinely corrupt block and must
    // still error (see `replay_rejects_insufficient_balance_for_user_transaction`).
    //
    // This cannot mint money for new activity: `queue_transaction` requires a
    // signature, and `Block::validate_structure` (run in
    // `validate_block_sequence`, before replay) rejects any unauthorized
    // unsigned transaction in a v4 block. Only immutable historical blocks and
    // already-validated system transactions can reach here unsigned.
    transaction.is_legacy_unsigned()
        || canonical_bridge_credit_hash(transaction).is_some()
        || is_canonical_pi_settlement_transaction(transaction)
}

fn is_canonical_pi_settlement_transaction(transaction: &Transaction) -> bool {
    transaction.tx_type == "pi_settlement"
        && transaction.memo.starts_with("Pi Payment Settlement: ")
        && transaction.nonce == 0
        && transaction.amount_ants == 1
        && transaction.fee_ants == crate::transaction::MIN_FEE_ANTS
        && transaction.is_legacy_unsigned()
        && crate::transaction::is_valid_anet_wallet(&transaction.from)
        && crate::transaction::is_valid_anet_wallet(&transaction.to)
}

fn empty_account_state(address: String) -> AccountState {
    AccountState {
        address,
        ants_balance: 0,
        activated_ants: 0,
        total_activated_ants: 0,
        sessions: 0,
        asset_balances: HashMap::new(),
    }
}

/// A window can take a block only if it starts at or after the tip's window
/// ends, the rule followers and `validate_block_sequence` apply. Matching the
/// tip's start is not enough: the genesis block's window is off the epoch grid,
/// and a clock that steps back reopens an earlier window.
pub(crate) fn epoch_taken(tip: Option<&Block>, epoch_start: DateTime<Utc>) -> bool {
    tip.map(|block| block.epoch_end > epoch_start)
        .unwrap_or(false)
}

pub(crate) fn validate_block_sequence(blocks: &[Block], chain_id: &str) -> Result<()> {
    let mut previous_hash = "GENESIS".to_owned();
    let mut previous_epoch_end = None;
    let mut label_mismatch_count = 0_usize;
    let mut first_label_mismatch: Option<(u64, usize)> = None;
    let mut last_label_mismatch: Option<(u64, usize)> = None;

    for (index, block) in blocks.iter().enumerate() {
        block.validate_structure()?;
        if !block.validate_hash()? {
            return Err(anyhow!(
                "stored block {} failed hash validation",
                block.block_height
            ));
        }
        validate_block_commitment_roots(block)?;
        validate_amendment_rules(chain_id, block)?;
        crate::authority::check(chain_id, index as u64, block)?;
        // The cryptographic chain (each block's hash bound to the previous
        // block's hash via `previous_hash`) is the authoritative integrity
        // check. The `block_height` field is just a label; in early production
        // history a small number of blocks were minted with non-contiguous
        // height labels. We aggregate any mismatches into a single summary
        // line at the end so logs stay readable, but we do NOT refuse to load
        // the chain over a label mismatch — that would take a fully-intact,
        // hash-linked history offline for a cosmetic field.
        if block.block_height != index as u64 {
            label_mismatch_count += 1;
            if first_label_mismatch.is_none() {
                first_label_mismatch = Some((block.block_height, index));
            }
            last_label_mismatch = Some((block.block_height, index));
        }
        if block.previous_hash != previous_hash {
            return Err(anyhow!(
                "stored block {} has invalid previous hash linkage",
                block.block_height
            ));
        }
        if let Some(previous_epoch_end) = previous_epoch_end {
            if block.epoch_start < previous_epoch_end {
                return Err(anyhow!(
                    "stored block {} overlaps an earlier epoch",
                    block.block_height
                ));
            }
        }

        previous_hash = block.hash.clone();
        previous_epoch_end = Some(block.epoch_end);
    }

    if label_mismatch_count > 0 {
        let (first_stored, first_pos) = first_label_mismatch.unwrap_or((0, 0));
        let (last_stored, last_pos) = last_label_mismatch.unwrap_or((0, 0));
        tracing::warn!(
            count = label_mismatch_count,
            first_stored_height = first_stored,
            first_position = first_pos,
            last_stored_height = last_stored,
            last_position = last_pos,
            "block height labels diverge from linked-list position on {} legacy block(s); cryptographic chain is intact, continuing",
            label_mismatch_count
        );
    }

    Ok(())
}

/// Protocol amendment rules every node enforces on every block: the fixed
/// network fee and native NFT Identity records only from the v4.9 amendment
/// height, Creator NFT operations only from their activation height (5.1),
/// HTLC records only from AIP-5's and seat retirements and native burns only
/// from AIP-8's.
pub(crate) fn validate_amendment_rules(chain_id: &str, block: &Block) -> Result<()> {
    fee::check_block(chain_id, block)?;
    htlc::check_block(chain_id, block)?;
    burn::check_block(chain_id, block)?;
    if !fee::is_active(chain_id, block.block_height)
        && block
            .events
            .iter()
            .any(|event| event.event_type == nft_identity::EVENT_TYPE)
    {
        return Err(anyhow!(
            "block {} seals an NFT Identity before the amendment height",
            block.block_height
        ));
    }
    if !creator_nft::is_active(chain_id, block.block_height)
        && block
            .events
            .iter()
            .any(|event| event.event_type == creator_nft::EVENT_TYPE)
    {
        return Err(anyhow!(
            "block {} seals a Creator NFT operation before Creator NFTs activate at block {}",
            block.block_height,
            creator_nft::activation_height(chain_id)
        ));
    }
    Ok(())
}

fn rebuild_nft_identities_from_blocks(
    blocks: &[Block],
    chain_id: &str,
) -> Result<IdentityRegistry> {
    let mut registry = IdentityRegistry::default();
    for block in blocks {
        for event in &block.events {
            if event.event_type != nft_identity::EVENT_TYPE {
                continue;
            }
            registry
                .apply_sealed(event, chain_id, Some(block.block_height), Some(&block.hash))
                .with_context(|| {
                    format!(
                        "block {} has an invalid NFT Identity record",
                        block.block_height
                    )
                })?;
        }
    }
    Ok(registry)
}

/// Rebuild the Creator NFT registry from sealed history, re-verifying every
/// sealed operation, including the creator's NFT Identity sealed in an earlier
/// block. Buyer eligibility was judged against the sealed state of its time;
/// follower nodes re-check it block by block.
fn rebuild_creator_nfts_from_blocks(
    blocks: &[Block],
    chain_id: &str,
    identities: &IdentityRegistry,
) -> Result<CreatorNftRegistry> {
    let mut registry = CreatorNftRegistry::default();
    for block in blocks {
        let height = block.block_height;
        let identity = |creator: &str| creator_nft::check_identity(identities, creator, height);
        for event in &block.events {
            if event.event_type != creator_nft::EVENT_TYPE {
                continue;
            }
            creator_nft::apply_sealed(&mut registry, event, chain_id, height, &identity, &|_| {
                Ok(())
            })
            .with_context(|| format!("block {height} has an invalid Creator NFT operation"))?;
        }
    }
    Ok(registry)
}

/// Rebuild the HTLC locks from sealed history, re-verifying every sealed
/// record. Sender eligibility was judged against the sealed state of its
/// time; follower nodes re-check it block by block.
fn rebuild_htlcs_from_blocks(blocks: &[Block], chain_id: &str) -> Result<htlc::Registry> {
    let mut registry = htlc::Registry::default();
    for block in blocks {
        let height = block.block_height;
        for event in block.events.iter().filter(|event| htlc::is_record(event)) {
            registry
                .apply_sealed(event, chain_id, height)
                .with_context(|| format!("block {height} has an invalid HTLC record"))?;
        }
    }
    Ok(registry)
}

pub(crate) fn validate_block_commitment_roots(block: &Block) -> Result<()> {
    if block.hash_version < 4 {
        return Ok(());
    }
    if is_legacy_blank_genesis_roots(block) {
        return Ok(());
    }

    // Early v4 blocks were minted during the transition before commitment-root
    // computation was wired in, so they carry EMPTY `state_root` / `proof_root`
    // strings even though they have real account-state changes. Their integrity
    // is NOT weakened by skipping the root re-derivation here: the v4 block hash
    // already commits `account_state_changes`, `tpow_proofs`, `state_root` and
    // `proof_root`, and `validate_hash` (run before this) has already confirmed
    // the stored block matches that hash, while the `previous_hash` chain
    // prevents any historical rewrite. A current producer always emits
    // non-empty roots (the Merkle root of even an empty set is a fixed non-empty
    // hash), so an empty string is an unambiguous "legacy, pre-roots" marker —
    // never a current block trying to skip validation. Validate each root only
    // when it was actually populated.
    if !block.state_root.is_empty() {
        let expected_state_root =
            bitcoin_merkle_root_for_serializable(&block.account_state_changes)?;
        if block.state_root != expected_state_root {
            return Err(anyhow!(
                "stored block {} has invalid state_root",
                block.block_height
            ));
        }
    }

    if !block.proof_root.is_empty() {
        let expected_proof_root = bitcoin_merkle_root_for_json_value_slice(&block.tpow_proofs)?;
        if block.proof_root != expected_proof_root {
            return Err(anyhow!(
                "stored block {} has invalid proof_root",
                block.block_height
            ));
        }
    }

    Ok(())
}

fn is_legacy_blank_genesis_roots(block: &Block) -> bool {
    block.block_height == 0
        && block.previous_hash == "GENESIS"
        && block.transactions.is_empty()
        && block.account_state_changes.is_empty()
        && block.tpow_proofs.is_empty()
        && block.state_root.is_empty()
        && block.proof_root.is_empty()
}

/// Sorts the queued transfers into block order and keeps those the next block
/// seals (`retain_applicable_transactions`, then AIP-2's lock check); returns
/// those that wait for a later block. A transfer AIP-2 drops may have funded
/// a later one, so both checks run again until nothing more is dropped.
fn select_transactions(
    sealed: &HashMap<String, AccountState>,
    accounts: &HashMap<String, AccountState>,
    vesting: &vesting::Ledger,
    now_ms: i64,
    transactions: &mut Vec<Transaction>,
) -> Vec<Transaction> {
    sort_transactions_for_block(transactions);
    let mut waiting = Vec::new();
    loop {
        let (wait, dropped) = retain_applicable_transactions(sealed, accounts, transactions);
        waiting.extend(wait);
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "dropped queued transfers whose funds were spent before sealing"
            );
        }
        if !vesting.is_active() {
            break;
        }
        let dropped = vesting.retain_transfers(now_ms, accounts, transactions);
        if dropped == 0 {
            break;
        }
        tracing::warn!(
            dropped,
            "dropped queued transfers that would move locked ANET to an ineligible wallet (AIP-2)"
        );
    }
    if !waiting.is_empty() {
        tracing::info!(
            waiting = waiting.len(),
            "queued transfers that only a credit of this block funds wait for the next block"
        );
    }
    waiting
}

/// Keeps, in block order, the queued transfers the next block can seal:
/// followers apply a block's transfers to the balances before the block
/// (`replay_block_incremental`), the producer to its balances after the
/// block's other operations (`apply_block`), so both must fund each one,
/// counting the transfers kept before it. A transfer that only a credit of
/// the same block funds (an activation credit, a swap or unwrap, sale
/// proceeds) waits for a later block and is returned. One that nothing funds
/// any more (its funds were spent before sealing) is dropped, otherwise it
/// would fail every block attempt; returns how many. A sender's later
/// transfers wait or go with an earlier one, so its nonces stay contiguous:
/// replay (`rebuild_account_nonces`) and followers require it.
fn retain_applicable_transactions(
    sealed: &HashMap<String, AccountState>,
    accounts: &HashMap<String, AccountState>,
    transactions: &mut Vec<Transaction>,
) -> (Vec<Transaction>, usize) {
    fn balance<'a>(
        balances: &'a mut HashMap<String, Option<u64>>,
        accounts: &HashMap<String, AccountState>,
        address: &str,
    ) -> &'a mut Option<u64> {
        balances
            .entry(address.to_owned())
            .or_insert_with(|| accounts.get(address).map(|account| account.ants_balance))
    }
    // Followers' balances, then the producer's, with the transfers kept.
    let mut views = [(sealed, HashMap::new()), (accounts, HashMap::new())];
    let mut waiting = Vec::new();
    let mut dropped = 0;
    // Senders whose earlier transfer waits (`false`) or was dropped (`true`).
    let mut held: HashMap<String, bool> = HashMap::new();
    transactions.retain(|transaction| {
        let gone = match held.get(&transaction.from) {
            Some(&gone) => gone,
            None => {
                let debit = transaction.total_debit().ok();
                let funded = views.each_mut().map(|(accounts, balances)| {
                    let sender = balance(balances, accounts, &transaction.from);
                    debit.is_some_and(|debit| sender.is_some_and(|ants| ants >= debit))
                });
                if let (Some(debit), [true, true]) = (debit, funded) {
                    for (accounts, balances) in &mut views {
                        let sender = balance(balances, accounts, &transaction.from);
                        *sender = sender.map(|ants| ants - debit);
                        let recipient = balance(balances, accounts, &transaction.to);
                        *recipient = Some(
                            recipient
                                .unwrap_or(0)
                                .saturating_add(transaction.amount_ants),
                        );
                    }
                    return true;
                }
                !funded[1]
            }
        };
        if transaction.nonce > 0 {
            held.entry(transaction.from.clone()).or_insert(gone);
        }
        if gone {
            dropped += 1;
        } else {
            waiting.push(transaction.clone());
        }
        false
    });
    (waiting, dropped)
}

fn apply_block(
    accounts: &mut HashMap<String, AccountState>,
    block: &Block,
    aip8: &burn::Rule,
) -> Result<()> {
    for transaction in &block.transactions {
        let sender = accounts
            .get_mut(&transaction.from)
            .ok_or_else(|| anyhow!("sender account not found while applying block"))?;
        let debit = transaction.total_debit()?;
        sender.ants_balance = sender
            .ants_balance
            .checked_sub(debit)
            .ok_or_else(|| anyhow!("sender balance underflow while applying block"))?;
        sender.activated_ants = sender.activated_ants.saturating_sub(debit);

        let recipient = accounts
            .entry(transaction.to.clone())
            .or_insert(AccountState {
                address: transaction.to.clone(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
                asset_balances: HashMap::new(),
            });
        recipient.ants_balance = recipient
            .ants_balance
            .checked_add(transaction.amount_ants)
            .ok_or_else(|| anyhow!("recipient balance overflow while applying block"))?;
    }

    distribute_fees(accounts, block, aip8)
}

/// Accounts a follower's ledger replay changes before it applies a block's
/// post-states (`replay_block_incremental`): the parties of its transfers and
/// the accounts its fee split credits (`distribute_fees`).
fn replayed_accounts(block: &Block, aip8: &burn::Rule) -> BTreeSet<String> {
    let mut accounts: BTreeSet<String> = block
        .transactions
        .iter()
        .flat_map(|transaction| [transaction.from.clone(), transaction.to.clone()])
        .collect();
    if block.total_fees_ants > 0 {
        accounts.extend(aip8.fee_recipients(block).map(str::to_owned));
        let miners = block.miners.len() as u64;
        if miners == 0 || block.total_fees_ants % miners > 0 {
            accounts.insert(SYSTEM_FEE_RESERVE_ADDRESS.to_owned());
        }
    }
    accounts
}

/// The post-states a block seals: every account that differs from `sealed`
/// (the state after the previous block) in `next`, and every account its
/// transfers and fee split touch, changed or not, so that no follower keeps
/// a transfer or a fee share that other records offset in the producer's
/// state.
pub(crate) fn post_states(
    sealed: &HashMap<String, AccountState>,
    next: &HashMap<String, AccountState>,
    block: &Block,
    aip8: &burn::Rule,
) -> HashMap<String, AccountState> {
    let replayed = replayed_accounts(block, aip8);
    next.iter()
        .filter(|(address, account)| {
            sealed.get(*address) != Some(*account) || replayed.contains(*address)
        })
        .map(|(address, account)| (address.clone(), account.clone()))
        .collect()
}

/// Splits the block's fees over its miners, each credited `fee_per_miner`
/// (a bootstrap seat's share goes to the payout wallet from AIP-8's height,
/// R1), and the remainder, or every fee without miners, to the fee reserve.
fn distribute_fees(
    accounts: &mut HashMap<String, AccountState>,
    block: &Block,
    aip8: &burn::Rule,
) -> Result<()> {
    if block.total_fees_ants == 0 {
        return Ok(());
    }

    if block.miners.is_empty() {
        let reserve = accounts
            .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
            .or_insert(AccountState {
                address: SYSTEM_FEE_RESERVE_ADDRESS.to_owned(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
                asset_balances: HashMap::new(),
            });
        reserve.ants_balance = reserve
            .ants_balance
            .checked_add(block.total_fees_ants)
            .ok_or_else(|| anyhow!("fee reserve overflowed"))?;
        return Ok(());
    }

    let remainder = block.total_fees_ants % block.miners.len() as u64;
    for recipient in aip8.fee_recipients(block) {
        let account = accounts
            .entry(recipient.to_owned())
            .or_insert(AccountState {
                address: recipient.to_owned(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
                asset_balances: HashMap::new(),
            });
        account.ants_balance = account
            .ants_balance
            .checked_add(block.fee_per_miner)
            .ok_or_else(|| anyhow!("miner fee distribution overflowed"))?;
    }

    if remainder > 0 {
        let reserve = accounts
            .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
            .or_insert(AccountState {
                address: SYSTEM_FEE_RESERVE_ADDRESS.to_owned(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
                asset_balances: HashMap::new(),
            });
        reserve.ants_balance = reserve
            .ants_balance
            .checked_add(remainder)
            .ok_or_else(|| anyhow!("fee reserve overflowed"))?;
    }

    Ok(())
}

pub fn format_anet_fixed(ants: u64) -> String {
    let whole = ants / ANTS_PER_ANET;
    let fractional = ants % ANTS_PER_ANET;
    format!("{whole}.{fractional:08}")
}

fn debit_anet(account: &mut AccountState, amount: u64) -> Result<()> {
    account.ants_balance = account
        .ants_balance
        .checked_sub(amount)
        .ok_or_else(|| anyhow!("insufficient ANET balance"))?;
    account.activated_ants = account.activated_ants.saturating_sub(amount);
    Ok(())
}

fn credit_anet(account: &mut AccountState, amount: u64) -> Result<()> {
    account.ants_balance = account
        .ants_balance
        .checked_add(amount)
        .ok_or_else(|| anyhow!("ANET balance overflowed"))?;
    Ok(())
}

/// Apply native ANET payments, in order, to copies of the accounts they touch.
/// Each payer must cover its payment beyond the ANTS it has already committed
/// to queued transfers. `.ant` and Creator NFT operations share it, so both
/// move ANET by exactly the same rules.
fn stage_payments(
    accounts: &HashMap<String, AccountState>,
    payments: &[domain::Payment],
    queued_debits: &dyn Fn(&str) -> Result<u64>,
    locked: &dyn Fn(&str) -> u64,
) -> Result<HashMap<String, AccountState>> {
    let mut touched: HashMap<String, AccountState> = HashMap::new();
    for payment in payments {
        for address in [&payment.from, &payment.to] {
            if !touched.contains_key(address) {
                let account = accounts
                    .get(address)
                    .cloned()
                    .unwrap_or_else(|| empty_account_state(address.clone()));
                touched.insert(address.clone(), account);
            }
        }
        let reserved = queued_debits(&payment.from)?;
        let payer = touched
            .get_mut(&payment.from)
            .ok_or_else(|| anyhow!("payer missing"))?;
        if payer.ants_balance.saturating_sub(reserved) < payment.amount_ants {
            return Err(anyhow!(
                "insufficient ANET balance: this needs {} ANTS beyond your queued transfers",
                payment.amount_ants
            ));
        }
        let unlocked = payer
            .ants_balance
            .saturating_sub(reserved)
            .saturating_sub(locked(&payment.from));
        if unlocked < payment.amount_ants {
            return Err(vesting::only_unlocked(payment.amount_ants, unlocked));
        }
        debit_anet(payer, payment.amount_ants)?;
        let payee = touched
            .get_mut(&payment.to)
            .ok_or_else(|| anyhow!("payee missing"))?;
        credit_anet(payee, payment.amount_ants)?;
    }
    Ok(touched)
}

/// A Creator NFT purchase must be covered as a whole (the network fee,
/// `fee_ants`, is already debited from `accounts`) before its payments to the
/// seller and the creator are staged like `.ant` payments.
fn stage_creator_nft_payments(
    accounts: &HashMap<String, AccountState>,
    prepared: &creator_nft::Prepared,
    queued_debits: &dyn Fn(&str) -> Result<u64>,
    locked: &dyn Fn(&str) -> u64,
    fee_ants: u64,
) -> Result<HashMap<String, AccountState>> {
    let balance = accounts
        .get(&prepared.actor)
        .map_or(0, |account| account.ants_balance);
    if balance.saturating_sub(queued_debits(&prepared.actor)?) < prepared.spend_ants {
        let fee = if fee_ants > 0 {
            format!(" plus the {fee_ants} ANTS network fee")
        } else {
            String::new()
        };
        return Err(anyhow!(
            "insufficient ANET balance: buying {} needs {} ANTS{fee} beyond your queued transfers",
            prepared.token_id,
            prepared.spend_ants
        ));
    }
    stage_payments(accounts, &prepared.payments, queued_debits, locked)
}

fn debit_asset(account: &mut AccountState, symbol: &str, amount: u64) -> Result<()> {
    let balance = account.asset_balances.get(symbol).copied().unwrap_or(0);
    if balance < amount {
        return Err(anyhow!("insufficient {symbol} balance"));
    }
    let next = balance
        .checked_sub(amount)
        .ok_or_else(|| anyhow!("asset balance underflowed"))?;
    account.asset_balances.insert(symbol.to_owned(), next);
    Ok(())
}

pub(crate) fn dex_pool_escrow_account(pair_id: &str) -> String {
    format!("__dex_pool_{}__", pair_id.to_ascii_uppercase())
}

fn move_token_registry_balance(
    token_registry: &mut HashMap<String, Anrc20Token>,
    symbol: &str,
    from: &str,
    to: &str,
    amount: u64,
) -> Result<()> {
    if amount == 0 {
        return Err(anyhow!("token movement amount must be greater than zero"));
    }
    let token = token_registry
        .get_mut(symbol)
        .ok_or_else(|| anyhow!("token must be registered before it can back a DEX pool"))?;
    let from_balance = token.balances.get(from).copied().unwrap_or(0);
    if from_balance < amount {
        return Err(anyhow!("insufficient registered {symbol} balance"));
    }
    let to_balance = token.balances.get(to).copied().unwrap_or(0);
    let next_to = to_balance
        .checked_add(amount)
        .ok_or_else(|| anyhow!("registered token balance overflowed"))?;
    token
        .balances
        .insert(from.to_owned(), from_balance - amount);
    token.balances.insert(to.to_owned(), next_to);
    Ok(())
}

fn ensure_wanet_token(token_registry: &mut HashMap<String, Anrc20Token>) -> &mut Anrc20Token {
    token_registry
        .entry(WANET_SYMBOL.to_owned())
        .or_insert_with(|| Anrc20Token {
            symbol: WANET_SYMBOL.to_owned(),
            name: "Wrapped ANET".to_owned(),
            decimals: 8,
            total_supply: 0,
            owner: BRIDGE_TREASURY_ADDRESS.to_owned(),
            mintable: false,
            balances: HashMap::new(),
        })
}

fn credit_wanet_registry_balance(
    token_registry: &mut HashMap<String, Anrc20Token>,
    to: &str,
    amount: u64,
) -> Result<()> {
    if amount == 0 {
        return Err(anyhow!("WANET wrap amount must be greater than zero"));
    }
    let token = ensure_wanet_token(token_registry);
    let current_balance = token.balances.get(to).copied().unwrap_or(0);
    let next_total_supply = token
        .total_supply
        .checked_add(amount)
        .ok_or_else(|| anyhow!("WANET total supply overflowed"))?;
    let next_balance = current_balance
        .checked_add(amount)
        .ok_or_else(|| anyhow!("WANET balance overflowed"))?;
    token.total_supply = next_total_supply;
    token.balances.insert(to.to_owned(), next_balance);
    Ok(())
}

fn debit_wanet_registry_balance(
    token_registry: &mut HashMap<String, Anrc20Token>,
    from: &str,
    amount: u64,
) -> Result<()> {
    if amount == 0 {
        return Err(anyhow!("WANET unwrap amount must be greater than zero"));
    }
    let token = token_registry
        .get_mut(WANET_SYMBOL)
        .ok_or_else(|| anyhow!("WANET registry is missing"))?;
    let current_balance = token.balances.get(from).copied().unwrap_or(0);
    if current_balance < amount {
        return Err(anyhow!("insufficient registered WANET balance"));
    }
    let next_total_supply = token
        .total_supply
        .checked_sub(amount)
        .ok_or_else(|| anyhow!("WANET total supply underflowed"))?;
    token.total_supply = next_total_supply;
    token
        .balances
        .insert(from.to_owned(), current_balance - amount);
    Ok(())
}

fn credit_asset(account: &mut AccountState, symbol: &str, amount: u64) -> Result<()> {
    let balance = account.asset_balances.get(symbol).copied().unwrap_or(0);
    let next = balance
        .checked_add(amount)
        .ok_or_else(|| anyhow!("asset balance overflowed"))?;
    account.asset_balances.insert(symbol.to_owned(), next);
    Ok(())
}

/// A signed authorization as a record seals it: canonical JSON.
fn sealed_auth(auth: &SignedActionAuthorization) -> Result<String> {
    canonical_json_string(&serde_json::to_value(auth)?)
}

/// ANRC-20 event carrying the holder's signed authorization, so any follower can
/// re-verify who authorized the operation.
pub(crate) fn sealed_token_event(
    op: &str,
    symbol: &str,
    from: &str,
    to: &str,
    amount: u64,
    auth: &SignedActionAuthorization,
) -> Result<ChainEvent> {
    let auth = sealed_auth(auth)?;
    Ok(ChainEvent::new("TokenTransferred")
        .attr("symbol", symbol)
        .attr("from", from)
        .attr("to", to)
        .attr("amount", amount)
        .attr("op", op)
        .attr("auth", auth))
}

fn ensure_public_anrc20_symbol_allowed(symbol: &str) -> Result<()> {
    if symbol == WANET_SYMBOL {
        return Err(anyhow!(
            "token symbol WANET is reserved for internal wrap/unwrap accounting"
        ));
    }
    Ok(())
}

fn ensure_anrc20_creator_eligible(sessions: Option<u64>, is_bootstrap: bool) -> Result<()> {
    if !is_bootstrap && sessions.is_some_and(crate::activation::is_session_eligible) {
        return Ok(());
    }
    Err(anyhow!(
        "ANRC-20 creation requires at least {} completed sessions from a non-bootstrap miner",
        crate::activation::MIN_SESSIONS_FOR_ANET
    ))
}

/// One-way bridge policy tripwire. `true` means every live wANET/EVM/spoke
/// → native credit is refused at the state layer, with no env or admin
/// override. Changing this to `false` is an intentional protocol change and
/// must fail the accompanying invariant test.
fn one_way_bridge_in_active() -> bool {
    true
}

/// One-way bridge policy: native ANET may leave L1 only from an eligible
/// miner wallet (≥ MIN_SESSIONS_FOR_ANET on-chain sessions) or a historical
/// bridge-funded wallet. Returns the refusal reason, or None when allowed.
/// Pure so the attack matrix is directly unit-testable.
fn export_eligibility_error(sessions: u64, bridge_funded: bool) -> Option<String> {
    if bridge_funded {
        return None;
    }
    if sessions >= crate::activation::MIN_SESSIONS_FOR_ANET {
        return None;
    }
    Some(format!(
        "bridge export requires an eligible miner wallet: at least {} on-chain \
         sessions are needed before native ANET can leave L1 (wallet has {})",
        crate::activation::MIN_SESSIONS_FOR_ANET,
        sessions
    ))
}

/// Adds `details` to the queued `NativeBurned` export record of `amount_ants` from `address` that
/// has no burn id yet. The bridge seals the burn id, the BSC recipient and token, the release
/// deadline and the wallet's signed request this way, so each vault signer checks a burn on its own
/// node, signature included, before it signs a release. Not consensus: followers read only
/// `address` and `amount_ants`.
pub(crate) fn seal_export_release(
    events: &mut [ChainEvent],
    address: &str,
    amount_ants: u64,
    details: Vec<(&'static str, String)>,
) -> Result<()> {
    let amount = amount_ants.to_string();
    let event = events
        .iter_mut()
        .rev()
        .find(|event| {
            let attr = |key: &str| event.attributes.get(key).map(String::as_str);
            event.event_type == "NativeBurned"
                && attr("reason") == Some("export")
                && attr("address") == Some(address)
                && attr("amount_ants") == Some(amount.as_str())
                && attr("burn_id").is_none()
        })
        .ok_or_else(|| anyhow!("no queued export of {amount_ants} ants from {address}"))?;
    for (key, value) in details {
        event.attributes.insert(key.to_owned(), value);
    }
    Ok(())
}

/// Applies an L1 → external bridge burn to the account map: debits
/// `amount_ants + fee_ants` from `normalized`, destroys `amount_ants` from
/// L1 supply, and redistributes only the fee (validators, or the system fee
/// reserve when the validator set is empty). All-or-nothing: failures leave
/// `accounts` untouched. Free function so supply conservation is provable in
/// unit tests without a live database.
fn execute_bridge_burn(
    accounts: &mut HashMap<String, AccountState>,
    validators: &[String],
    normalized: &str,
    amount_ants: u64,
    fee_ants: u64,
) -> Result<u64> {
    let total_debit = amount_ants
        .checked_add(fee_ants)
        .ok_or_else(|| anyhow!("burn amount + validator fee overflowed u64"))?;
    let mut next_accounts = accounts.clone();

    // Build the complete next account state off to the side so any fee
    // credit overflow leaves the live state untouched.
    let new_balance = {
        let account = next_accounts
            .get_mut(normalized)
            .ok_or_else(|| anyhow!("account not found"))?;
        if account.ants_balance < total_debit {
            return Err(anyhow!(
                "insufficient ANET balance: have {} ants, need {} ants \
                 ({} bridge + {} validator fee)",
                account.ants_balance,
                total_debit,
                amount_ants,
                fee_ants
            ));
        }
        debit_anet(account, total_debit)?;
        account.ants_balance
    };

    // Distribute the validator fee. If there are no validators (genesis
    // race or post-clawback empty set), the fee goes to the system fee
    // reserve so it isn't lost.
    if fee_ants == 0 {
        // v4.9: the network fee is charged and distributed separately.
    } else if validators.is_empty() {
        let reserve = next_accounts
            .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
            .or_insert_with(|| empty_account_state(SYSTEM_FEE_RESERVE_ADDRESS.to_owned()));
        reserve.ants_balance = reserve
            .ants_balance
            .checked_add(fee_ants)
            .ok_or_else(|| anyhow!("fee reserve overflow"))?;
    } else {
        let n = validators.len() as u64;
        let per = fee_ants / n;
        let remainder = fee_ants % n;
        if per > 0 {
            for v in validators {
                let acc = next_accounts
                    .entry(v.clone())
                    .or_insert_with(|| AccountState {
                        address: v.clone(),
                        ants_balance: 0,
                        activated_ants: 0,
                        total_activated_ants: 0,
                        sessions: 0,
                        asset_balances: HashMap::new(),
                    });
                acc.ants_balance = acc
                    .ants_balance
                    .checked_add(per)
                    .ok_or_else(|| anyhow!("validator fee credit overflow"))?;
            }
        }
        if remainder > 0 {
            let reserve = next_accounts
                .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
                .or_insert_with(|| empty_account_state(SYSTEM_FEE_RESERVE_ADDRESS.to_owned()));
            reserve.ants_balance = reserve
                .ants_balance
                .checked_add(remainder)
                .ok_or_else(|| anyhow!("fee reserve remainder overflow"))?;
        }
    }

    *accounts = next_accounts;
    Ok(new_balance)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    /// The producer's restart replay of a downloaded history from its pinned
    /// genesis configuration, with a digest of the state it rebuilds, so a
    /// change to the replay can be shown to leave mainnet's state unchanged:
    /// `ANET_VERIFY_DIR=dir ANET_PRODUCER_GENESIS=file cargo test --release -- --ignored producer_restart_replay --nocapture`
    #[test]
    #[ignore]
    fn producer_restart_replay_of_downloaded_history() {
        use sha2::{Digest, Sha256};
        let dir = std::env::var("ANET_VERIFY_DIR").expect("set ANET_VERIFY_DIR");
        let file = std::env::var("ANET_PRODUCER_GENESIS").expect("set ANET_PRODUCER_GENESIS");
        let genesis =
            crate::activation::load_genesis(std::path::Path::new(&file)).expect("genesis");
        let (_, blocks) = crate::sync::read_history(std::path::Path::new(&dir)).expect("history");
        let mut vesting = vesting::Ledger::new(&genesis.chain_id);
        let mut accounts: HashMap<String, AccountState> = genesis
            .accounts
            .into_iter()
            .map(|account| {
                let state = AccountState {
                    address: account.address.clone(),
                    ants_balance: account.ants_balance,
                    activated_ants: account.ants_balance,
                    total_activated_ants: account.total_activated_ants.max(account.ants_balance),
                    sessions: account.sessions,
                    asset_balances: HashMap::new(),
                };
                (account.address, state)
            })
            .collect();
        let mut aip8 = burn::Ledger::new(&genesis.chain_id);
        replay_blocks(&mut accounts, &blocks, &mut vesting, &mut aip8)
            .expect("producer restart replay");
        let mut rows: Vec<String> = accounts
            .values()
            .map(|account| {
                let mut assets: Vec<_> = account.asset_balances.iter().collect();
                assets.sort();
                format!(
                    "{}:{}:{}:{}:{}:{assets:?}",
                    account.address,
                    account.ants_balance,
                    account.activated_ants,
                    account.total_activated_ants,
                    account.sessions
                )
            })
            .collect();
        rows.sort();
        let digest = hex::encode(Sha256::digest(rows.join("\n").as_bytes()));
        println!(
            "producer restart replay: {} accounts, state digest {digest}",
            rows.len()
        );
    }

    use chrono::{TimeZone, Utc};
    use serde_json::Value;

    use super::{
        build_dex_pool_audit, collect_bridge_funded_accounts, collect_processed_bridge_hashes,
        credit_wanet_registry_balance, debit_wanet_registry_balance, detect_session_milestones,
        dex_pool_escrow_account, ensure_anrc20_creator_eligible, epoch_taken,
        move_token_registry_balance, rebuild_account_nonces, replay_blocks,
        session_activation_event, sort_transactions_for_block, validate_block_sequence,
        AccountState, SealedActionNonces, BRIDGE_CREDIT_MEMO_PREFIX, BRIDGE_TREASURY_ADDRESS,
        SYSTEM_FEE_RESERVE_ADDRESS, WANET_SYMBOL,
    };
    use crate::block::Block;
    use crate::burn;
    use crate::chain_index::ChainIndex;
    use crate::dex::DexPool;
    use crate::ledger::LedgerVerifier;
    use crate::session_commit::SessionTree;
    use crate::token::Anrc20Token;
    use crate::transaction::{sign_transfer_for_test, Transaction};
    use crate::vesting;

    #[test]
    fn sealed_action_nonces_refuse_reordered_or_replayed_authorizations() {
        use crate::{
            events::ChainEvent,
            transaction::{canonical_json_string, sign_action_for_test},
        };
        let key = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
        let wallet = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";
        let at = Utc.timestamp_opt(1_800_000_000, 0).single().unwrap();
        let auth = |action: &str, nonce: u64| {
            let payload = serde_json::json!({ "route": action });
            let signed = sign_action_for_test(key, action, nonce, at, "c", payload);
            canonical_json_string(&serde_json::to_value(signed).unwrap()).unwrap()
        };
        let events = vec![
            ChainEvent::new("TokenTransferred")
                .attr("op", "transfer")
                .attr("auth", auth("anrc20_transfer", 7)),
            ChainEvent::new(crate::domain::EVENT_TYPE)
                .attr("op", "register")
                .attr("auth", auth("ant_register", 3)),
            ChainEvent::new("TokenTransferred").attr("symbol", "ANET"),
            // From the AIP-4 height: DEX and export records.
            ChainEvent::new("SwapExecuted").attr("auth", auth("dex_swap", 4)),
            ChainEvent::new("NativeBurned").attr("auth", auth("portal_lock", 2)),
            // From the AIP-5 height: HTLC locks.
            ChainEvent::new(crate::htlc::LOCK_EVENT).attr("auth", auth("htlc_lock", 6)),
        ];
        let block = Block::new(
            0,
            at,
            at + chrono::Duration::seconds(2),
            "GENESIS".to_owned(),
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
        .unwrap();

        let mut nonces = SealedActionNonces::from_blocks(&[block]);
        assert!(nonces.check(wallet, "anrc20_transfer", 7).is_err());
        assert!(nonces.check(wallet, "anrc20_transfer", 8).is_ok());
        assert!(nonces.check(wallet, "ant_register", 3).is_err());
        assert!(nonces.check(wallet, "ant_transfer", 1).is_ok());
        assert!(nonces.check(wallet, "dex_swap", 4).is_err());
        assert!(nonces.check(wallet, "dex_swap", 5).is_ok());
        assert!(nonces.check(wallet, "portal_lock", 2).is_err());
        assert!(nonces.check(wallet, "bridge_burn", 1).is_ok());
        assert!(nonces.check(wallet, "htlc_lock", 6).is_err());
        assert!(nonces.check(wallet, "htlc_lock", 7).is_ok());
        // A request that reaches the state lock after a higher nonce was
        // accepted is refused, so sealed order stays strictly increasing.
        nonces.record(wallet, "ant_register", 10);
        assert!(nonces.check(wallet, "ant_register", 9).is_err());
        assert!(nonces.check(wallet, "ant_register", 11).is_ok());
    }

    fn tx(from: &str, nonce: u64, ts_seconds: i64, tx_hash: &str) -> Transaction {
        Transaction {
            tx_type: "transfer".to_owned(),
            from: from.to_owned(),
            to: "ANETFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF".to_owned(),
            amount_ants: 1,
            fee_ants: 1_000,
            nonce,
            memo: String::new(),
            timestamp: Utc
                .timestamp_opt(ts_seconds, 0)
                .single()
                .expect("valid timestamp"),
            chain_id: "anet-mainnet".to_owned(),
            payload: Value::Object(serde_json::Map::new()),
            signature: "sig".to_owned(),
            tx_hash: tx_hash.to_owned(),
        }
    }

    fn historical_block(
        block_height: u64,
        previous_hash: &str,
        transactions: Vec<Transaction>,
    ) -> Block {
        Block {
            hash_version: 0,
            block_height,
            epoch_start: Utc
                .timestamp_opt(block_height as i64 * 60, 0)
                .single()
                .expect("valid timestamp"),
            epoch_end: Utc
                .timestamp_opt(block_height as i64 * 60 + 30, 0)
                .single()
                .expect("valid timestamp"),
            previous_hash: previous_hash.to_owned(),
            hash: format!("block-hash-{block_height}"),
            transactions,
            activated_supply_ants: 0,
            total_fees_ants: 0,
            miners: Vec::new(),
            fee_per_miner: 0,
            block_event: None,
            events: Vec::new(),
            account_state_changes: HashMap::new(),
            dex_pools: HashMap::new(),
            token_registry: HashMap::new(),
            tpow_proofs: Vec::new(),
            validator_votes: Vec::new(),
            state_root: String::new(),
            proof_root: String::new(),
            producer_signature: None,
            producer_pq_signature: None,
        }
    }

    fn sweep_tx(legacy: &str, secp: &str, amount: u64) -> Transaction {
        Transaction {
            tx_type: "migration_sweep".to_owned(),
            from: legacy.to_owned(),
            to: secp.to_owned(),
            amount_ants: amount,
            fee_ants: crate::transaction::MIN_FEE_ANTS,
            nonce: 0,
            memo: format!("{}{}", super::MIGRATION_SWEEP_MEMO_PREFIX, legacy),
            timestamp: Utc
                .timestamp_opt(1_000, 0)
                .single()
                .expect("valid timestamp"),
            chain_id: "anet-mainnet".to_owned(),
            payload: Value::Object(serde_json::Map::new()),
            signature: String::new(),
            tx_hash: String::new(),
        }
    }

    #[test]
    fn migration_resweep_marks_secp_bridge_funded_on_replay() {
        let legacy = "ANETE53B24FD164529753D5B2CEA1251D616C923";
        let secp = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA";
        let transaction = sweep_tx(legacy, secp, 10_000);
        assert!(super::is_migration_sweep_tx(&transaction));

        let block = historical_block(1, "genesis", vec![transaction]);
        let funded = collect_bridge_funded_accounts(std::slice::from_ref(&block));
        assert!(
            funded.contains(secp),
            "swept secp must inherit the bridge-funded spend exemption on restart"
        );
        assert!(!funded.contains(legacy));
        // A re-sweep is NOT a bridge credit, so it must not pollute the bridge
        // idempotency dedup set.
        assert!(collect_processed_bridge_hashes(std::slice::from_ref(&block)).is_empty());
    }

    #[test]
    fn activation_anchors_rebuild_from_sealed_events() {
        let wallet = "ANETE53B24FD164529753D5B2CEA1251D616C923";
        let mut first = historical_block(1, "genesis", Vec::new());
        first.events.push(
            crate::events::ChainEvent::new("SessionActivation")
                .attr("address", wallet)
                .attr("credited_ants", 5_000_u64)
                .attr("vesting_anchor_ms", 111_i64),
        );
        // A later credit must NOT move the anchor.
        let mut second = historical_block(2, "block-hash-1", Vec::new());
        second.events.push(
            crate::events::ChainEvent::new("SessionActivation")
                .attr("address", wallet)
                .attr("credited_ants", 9_000_u64)
                .attr("vesting_anchor_ms", 999_999_i64),
        );
        // Session-only updates (credited_ants = 0) never seal an anchor.
        let other = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA";
        second.events.push(
            crate::events::ChainEvent::new("SessionActivation")
                .attr("address", other)
                .attr("credited_ants", 0_u64),
        );

        let anchors = super::collect_activation_anchors(&[first, second]);
        assert_eq!(anchors.get(wallet).copied(), Some(111));
        assert!(!anchors.contains_key(other));
    }

    #[test]
    fn migration_resweep_recognizer_rejects_malformed() {
        let legacy = "ANETE53B24FD164529753D5B2CEA1251D616C923";
        let secp = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA";

        let mut signed = sweep_tx(legacy, secp, 10_000);
        signed.signature = "deadbeef".to_owned();
        signed.tx_hash = "abc".to_owned();
        assert!(
            !super::is_migration_sweep_tx(&signed),
            "signed tx must be rejected"
        );

        let mut wrong_type = sweep_tx(legacy, secp, 10_000);
        wrong_type.tx_type = "transfer".to_owned();
        assert!(!super::is_migration_sweep_tx(&wrong_type));

        let mut bad_memo = sweep_tx(legacy, secp, 10_000);
        bad_memo.memo = "bridge:evm:abc".to_owned();
        assert!(!super::is_migration_sweep_tx(&bad_memo));

        let mut nonced = sweep_tx(legacy, secp, 10_000);
        nonced.nonce = 5;
        assert!(!super::is_migration_sweep_tx(&nonced));
    }

    #[test]
    fn bridge_credit_forwards_to_migrated_secp() {
        let legacy = "ANETE53B24FD164529753D5B2CEA1251D616C923".to_owned();
        let secp = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA".to_owned();
        let mut map = HashMap::new();
        map.insert(legacy.clone(), secp.clone());

        // A migrated legacy address forwards to its secp wallet.
        assert_eq!(
            super::resolve_forwarded_recipient(&map, &legacy),
            Some(secp)
        );
        // A non-migrated address is left unchanged (None => caller keeps it).
        assert_eq!(
            super::resolve_forwarded_recipient(&map, "ANET1111111111111111111111111111111111AA"),
            None
        );
    }

    // ── One-way bridge policy: attack matrix ────────────────────────────

    #[test]
    fn one_way_bridge_in_policy_is_hardwired_on() {
        // Tripwire: if someone flips the policy off, this fails loudly.
        // Attacks 1/6/7/10 (buy wANET → request L1 credit, with or without
        // 1,000 sessions, with or without the admin key) all funnel through
        // queue_bridge_credit, whose first act is this refusal.
        assert!(super::one_way_bridge_in_active());
    }

    #[test]
    fn export_gate_blocks_ineligible_and_transfer_shuffled_wallets() {
        let min = crate::activation::MIN_SESSIONS_FOR_ANET;
        // Attack 2/5: buy or receive coins on a fresh wallet (or shuffle
        // through many wallets) — none of them can export without mining.
        assert!(super::export_eligibility_error(0, false).is_some());
        assert!(super::export_eligibility_error(min - 1, false).is_some());
        // Eligible miner exports (subject to vesting, tested separately).
        assert!(super::export_eligibility_error(min, false).is_none());
        // Historical bridge-funded wallets keep their export right.
        assert!(super::export_eligibility_error(0, true).is_none());
        // The refusal names the requirement so wallets can explain it.
        let msg = super::export_eligibility_error(3, false).unwrap();
        assert!(msg.contains(&min.to_string()));
        assert!(msg.contains("wallet has 3"));
    }

    #[test]
    fn export_release_details_are_sealed_once_on_the_queued_record() {
        use crate::events::ChainEvent;
        let sender = "ANET1111111111111111111111111111111111AA";
        let export = |amount: u64| {
            ChainEvent::new("NativeBurned")
                .attr("address", sender)
                .attr("amount_ants", amount)
                .attr("reason", "export")
        };
        let mut events = vec![
            export(5),
            ChainEvent::new("NetworkFee").attr("payer", sender),
        ];
        let details = |id: &str| {
            vec![
                ("burn_id", id.to_owned()),
                (
                    "bsc_recipient",
                    "0x00000000000000000000000000000000000000aa".to_owned(),
                ),
            ]
        };

        assert!(super::seal_export_release(&mut events, sender, 6, details("7")).is_err());
        super::seal_export_release(&mut events, sender, 5, details("7")).expect("sealed");
        let sealed = &events[0].attributes;
        assert_eq!(sealed.get("burn_id").map(String::as_str), Some("7"));
        assert_eq!(sealed.get("amount_ants").map(String::as_str), Some("5"));
        assert_eq!(sealed.get("reason").map(String::as_str), Some("export"));
        assert!(!events[1].attributes.contains_key("burn_id"));
        // One record backs one burn id.
        assert!(super::seal_export_release(&mut events, sender, 5, details("8")).is_err());
        events.push(export(5));
        super::seal_export_release(&mut events, sender, 5, details("8")).expect("second burn");
        assert_eq!(
            events[0].attributes.get("burn_id").map(String::as_str),
            Some("7")
        );
        assert_eq!(
            events[2].attributes.get("burn_id").map(String::as_str),
            Some("8")
        );
    }

    /// The `auth` a bridge burn seals, byte for byte. anet-vault-signer's tests verify this same
    /// string, so the node and the signers agree on the wallet signature scheme.
    #[test]
    fn sealed_bridge_burn_auth_matches_the_signer_vector() {
        use crate::transaction::{
            sign_action_for_test, verify_signed_action_authorization_for_payload,
        };
        let key = "11".repeat(32);
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-13T08:30:00.123456789Z")
            .expect("time")
            .with_timezone(&Utc);
        let chain = crate::activation::CHAIN_ID;
        let wallet =
            sign_action_for_test(&key, "probe", 1, at, chain, serde_json::json!({})).wallet;
        let payload = serde_json::json!({
            "route": "bridge_burn",
            "sender": wallet,
            "bsc_recipient": "0x5a7a00000000000000000000000000000000beef",
            "amount_ants": 123_456_789_u64,
            "token_symbol": "ANET",
            "network_fee_ants": 25_000_u64,
        });
        let auth = sign_action_for_test(
            &key,
            "bridge_burn",
            9_007_199_254_740_993,
            at,
            chain,
            payload.clone(),
        );
        verify_signed_action_authorization_for_payload("bridge_burn", &auth, chain, &payload)
            .expect("valid");
        assert_eq!(serde_json::to_string(&auth).expect("json"), SIGNER_VECTOR);
    }

    const SIGNER_VECTOR: &str = r#"{"wallet":"ANET46B53E98F3101794A79D423DB583DA02454C","nonce":9007199254740993,"timestamp":"2026-12-13T08:30:00.123456789Z","chain_id":"anet-private-mainnet-1","payload":{"amount_ants":123456789,"bsc_recipient":"0x5a7a00000000000000000000000000000000beef","network_fee_ants":25000,"route":"bridge_burn","sender":"ANET46B53E98F3101794A79D423DB583DA02454C","token_symbol":"ANET"},"signature":"2c2dd86915adde82e320a6143d3e807358da4f39977146c94d0871ef717a15a05b8a4f7351973b333f28afeabfa358f7c95a60d5f48457233d0b327544716f8600","action_hash":"69fffba115cd1adb9f373efc7046ec8f40fa43602bc9559157e6511dfc1331c1"}"#;

    #[test]
    fn bridge_burn_conserves_and_reduces_native_supply() {
        let sender = "ANET1111111111111111111111111111111111AA".to_owned();
        let v1 = "ANET2222222222222222222222222222222222BB".to_owned();
        let v2 = "ANET3333333333333333333333333333333333CC".to_owned();
        let amount = 5_0000_0000_u64; // 5 ANET
        let fee = crate::transaction::MIN_FEE_ANTS;

        let mut accounts: HashMap<String, AccountState> = HashMap::new();
        accounts.insert(
            sender.clone(),
            AccountState {
                address: sender.clone(),
                ants_balance: amount + fee + 7,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 1_000,
                asset_balances: HashMap::new(),
            },
        );
        let total_before: u64 = accounts.values().map(|a| a.ants_balance).sum();

        let new_balance = super::execute_bridge_burn(
            &mut accounts,
            &[v1.clone(), v2.clone()],
            &sender,
            amount,
            fee,
        )
        .expect("burn ok");
        assert_eq!(new_balance, 7);

        // Attack 12: the exported value cannot stay spendable on L1. Exactly
        // `amount` left native supply; only the fee was redistributed.
        let total_after: u64 = accounts.values().map(|a| a.ants_balance).sum();
        assert_eq!(total_before - amount, total_after);
        assert_eq!(accounts.get(&v1).unwrap().ants_balance, fee / 2);
        assert_eq!(accounts.get(&v2).unwrap().ants_balance, fee / 2);

        // Insufficient balance is all-or-nothing: state stays untouched.
        let snapshot = accounts.clone();
        let err = super::execute_bridge_burn(&mut accounts, &[v1], &sender, 1_000_000, fee);
        assert!(err.is_err());
        assert_eq!(
            accounts.get(&sender).unwrap().ants_balance,
            snapshot.get(&sender).unwrap().ants_balance
        );
    }

    #[test]
    fn bridge_burn_fee_flows_to_reserve_without_validators() {
        let sender = "ANET1111111111111111111111111111111111AA".to_owned();
        let amount = 1_0000_0000_u64;
        let fee = crate::transaction::MIN_FEE_ANTS;
        let mut accounts: HashMap<String, AccountState> = HashMap::new();
        accounts.insert(
            sender.clone(),
            AccountState {
                address: sender.clone(),
                ants_balance: amount + fee,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 1_000,
                asset_balances: HashMap::new(),
            },
        );
        let total_before: u64 = accounts.values().map(|a| a.ants_balance).sum();
        super::execute_bridge_burn(&mut accounts, &[], &sender, amount, fee).expect("burn ok");
        let total_after: u64 = accounts.values().map(|a| a.ants_balance).sum();
        assert_eq!(total_before - amount, total_after);
        assert_eq!(
            accounts
                .get(SYSTEM_FEE_RESERVE_ADDRESS)
                .unwrap()
                .ants_balance,
            fee
        );
    }

    #[test]
    fn migration_resweep_apply_conserves_supply() {
        let legacy = "ANETE53B24FD164529753D5B2CEA1251D616C923".to_owned();
        let secp = "ANET467DB4EEB1513402D5ACA10A3177FD669CAA".to_owned();
        let miner = "ANET1111111111111111111111111111111111AA".to_owned();
        let balance = 10_230_799_007_u64; // 102.30799007 ANET
        let fee = crate::transaction::MIN_FEE_ANTS;
        let amount = balance - fee;

        let mut accounts: HashMap<String, AccountState> = HashMap::new();
        accounts.insert(
            legacy.clone(),
            AccountState {
                address: legacy.clone(),
                ants_balance: balance,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 1_000,
                asset_balances: HashMap::new(),
            },
        );

        let mut block = historical_block(1, "genesis", vec![sweep_tx(&legacy, &secp, amount)]);
        block.miners = vec![miner.clone()];
        block.total_fees_ants = fee;
        block.fee_per_miner = fee;

        let total_before: u64 = accounts.values().map(|a| a.ants_balance).sum();
        super::apply_block(&mut accounts, &block, &burn::Rule::new("anet-test-chain"))
            .expect("apply_block ok");
        let total_after: u64 = accounts.values().map(|a| a.ants_balance).sum();

        assert_eq!(
            accounts.get(&legacy).map(|a| a.ants_balance),
            Some(0),
            "legacy fully drained"
        );
        assert_eq!(
            accounts.get(&secp).map(|a| a.ants_balance),
            Some(amount),
            "secp credited the balance net of the producer fee"
        );
        assert_eq!(
            accounts.get(&miner).map(|a| a.ants_balance),
            Some(fee),
            "the fee is redistributed to the block producer (not burned)"
        );
        assert_eq!(total_before, total_after, "total supply is conserved");
        assert_eq!(total_after, balance);
    }

    #[test]
    fn session_activation_receipt_records_eligibility_and_is_mint_neutral() {
        // Below the threshold: coins may exist on-chain but the receipt marks
        // the wallet ineligible to spend.
        let below = session_activation_event(
            "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            999,
            10,
            4_882_812,
            4_882_812,
            "web2_sync",
        );
        assert_eq!(below.event_type, "SessionActivation");
        assert_eq!(
            below.attributes.get("eligible").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            below.attributes.get("sessions").map(String::as_str),
            Some("999")
        );
        assert_eq!(
            below.attributes.get("credited_ants").map(String::as_str),
            Some("4882812")
        );
        assert_eq!(
            below.attributes.get("source").map(String::as_str),
            Some("web2_sync")
        );

        // At the threshold: the same receipt shape now marks the wallet
        // eligible — exactly the single source-of-truth spend gate.
        let at = session_activation_event(
            "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            crate::activation::MIN_SESSIONS_FOR_ANET,
            1,
            0,
            4_882_812,
            "signed_oracle",
        );
        assert_eq!(
            at.attributes.get("eligible").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            at.attributes.get("source").map(String::as_str),
            Some("signed_oracle")
        );
    }

    #[test]
    fn session_milestones_fire_on_progress_not_on_cold_start() {
        let w_a = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned();
        let w_b = "ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB".to_owned();

        // Cold start: a previous tree of None must yield NO milestones, even
        // though both miners exist — otherwise a restart would re-emit a
        // "joined" event for every existing miner.
        let baseline = SessionTree::build(&[(w_a.clone(), 5), (w_b.clone(), 999)]);
        let (cold, _) = detect_session_milestones(None, &baseline, 5_000);
        assert!(cold.is_empty(), "cold start must not emit milestones");

        // Next commit: C is brand-new (joined), B crosses 1,000 (eligible),
        // and an unchanged miner (A) produces nothing.
        let next = SessionTree::build(&[
            (w_a.clone(), 5),                                           // unchanged -> no event
            (w_b.clone(), 1_000),                                       // 999 -> 1000 = eligible
            ("ANETCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC".to_owned(), 3), // new = joined
        ]);
        let (events, truncated) = detect_session_milestones(Some(&baseline), &next, 5_000);
        assert!(!truncated);

        let kinds: Vec<(String, String)> = events
            .iter()
            .map(|e| {
                (
                    e.attributes.get("address").cloned().unwrap_or_default(),
                    e.attributes.get("milestone").cloned().unwrap_or_default(),
                )
            })
            .collect();
        assert!(kinds.contains(&(
            "ANETCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC".to_owned(),
            "joined".to_owned()
        )));
        assert!(kinds.contains(&(w_b.clone(), "eligible".to_owned())));
        // The unchanged miner A must not appear.
        assert!(!kinds.iter().any(|(addr, _)| addr == &w_a));
        // Every event is a SessionMilestone.
        assert!(events.iter().all(|e| e.event_type == "SessionMilestone"));
    }

    #[test]
    fn session_milestones_respect_the_per_commit_cap() {
        let baseline = SessionTree::build(&[]);
        let many: Vec<(String, u64)> = (0..50).map(|i| (format!("ANET{i:036X}"), 1_u64)).collect();
        let next = SessionTree::build(&many);
        let (events, truncated) = detect_session_milestones(Some(&baseline), &next, 10);
        assert_eq!(events.len(), 10);
        assert!(truncated);
    }

    #[test]
    fn deterministic_ordering_uses_timestamp_sender_nonce_hash() {
        let mut transactions = vec![
            tx("ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB", 2, 10, "bb"),
            tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 2, 10, "cc"),
            tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 1, 10, "dd"),
            tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 1, 9, "ee"),
            tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 2, 10, "aa"),
        ];

        sort_transactions_for_block(&mut transactions);

        let ordered = transactions
            .iter()
            .map(|item| {
                format!(
                    "{}:{}:{}:{}",
                    item.timestamp.timestamp(),
                    item.from,
                    item.nonce,
                    item.tx_hash
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            ordered,
            vec![
                "9:ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:1:ee",
                "10:ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:1:dd",
                "10:ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:2:aa",
                "10:ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:2:cc",
                "10:ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB:2:bb",
            ]
        );
    }

    #[test]
    fn deterministic_ordering_preserves_sender_nonce_sequence_before_timestamp() {
        let sender = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut transactions = vec![
            tx(sender, 2, 1, "nonce-2-earlier-timestamp"),
            tx(sender, 1, 9, "nonce-1-later-timestamp"),
        ];

        sort_transactions_for_block(&mut transactions);

        assert_eq!(
            transactions
                .iter()
                .map(|transaction| transaction.nonce)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn rebuild_account_nonces_from_history_tracks_latest_nonce_per_sender() {
        let blocks = vec![
            historical_block(
                0,
                "GENESIS",
                vec![
                    tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 1, 1, "h1"),
                    tx("ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB", 1, 1, "h2"),
                ],
            ),
            historical_block(
                1,
                "block-hash-0",
                vec![
                    tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 2, 2, "h3"),
                    tx("ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB", 2, 2, "h4"),
                    tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 3, 2, "h5"),
                ],
            ),
        ];

        let nonces = rebuild_account_nonces(&blocks).expect("nonce rebuild succeeds");

        assert_eq!(
            nonces
                .get("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
                .copied(),
            Some(3)
        );
        assert_eq!(
            nonces
                .get("ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB")
                .copied(),
            Some(2)
        );
    }

    #[test]
    fn rebuild_account_nonces_rejects_out_of_sequence_history() {
        let blocks = vec![historical_block(
            0,
            "GENESIS",
            vec![
                tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 1, 1, "h1"),
                tx("ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 3, 1, "h2"),
            ],
        )];

        let error = rebuild_account_nonces(&blocks).expect_err("nonce gap must fail");
        assert!(error
            .to_string()
            .contains("invalid nonce sequence for ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"));
    }

    #[test]
    fn bridge_replay_scanner_ignores_user_memos_that_look_like_bridge_credits() {
        let evm_hash = format!("0x{}", "a".repeat(64));
        let recipient = "ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let mut spoofed = tx(
            "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            1,
            1,
            "user-transfer",
        );
        spoofed.to = recipient.to_owned();
        spoofed.memo = format!("{BRIDGE_CREDIT_MEMO_PREFIX}{evm_hash}");

        let block = historical_block(0, "GENESIS", vec![spoofed]);

        assert!(!collect_processed_bridge_hashes(std::slice::from_ref(&block)).contains(&evm_hash));
        assert!(!collect_bridge_funded_accounts(&[block]).contains(recipient));
    }

    #[test]
    fn bridge_replay_scanner_accepts_only_canonical_bridge_credits() {
        let evm_hash = format!("0x{}", "b".repeat(64));
        let recipient = "ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let bridge_credit = Transaction {
            tx_type: "bridge_credit".to_owned(),
            from: BRIDGE_TREASURY_ADDRESS.to_owned(),
            to: recipient.to_owned(),
            amount_ants: 42,
            fee_ants: crate::transaction::MIN_FEE_ANTS,
            nonce: 0,
            memo: format!("{BRIDGE_CREDIT_MEMO_PREFIX}{evm_hash}"),
            timestamp: Utc.timestamp_opt(1, 0).single().expect("timestamp"),
            chain_id: "anet-mainnet".to_owned(),
            payload: Value::Object(serde_json::Map::new()),
            signature: String::new(),
            tx_hash: String::new(),
        };
        let block = historical_block(0, "GENESIS", vec![bridge_credit]);

        assert!(collect_processed_bridge_hashes(std::slice::from_ref(&block)).contains(&evm_hash));
        assert!(collect_bridge_funded_accounts(&[block]).contains(recipient));
    }

    #[test]
    fn replay_rejects_insufficient_balance_for_user_transaction() {
        let sender = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut accounts = HashMap::from([(sender.to_owned(), account(sender, 1_000))]);
        let block = historical_block(0, "GENESIS", vec![tx(sender, 1, 1, "user-transfer")]);

        let error = replay_blocks(
            &mut accounts,
            &[block],
            &mut vesting::Ledger::new("anet-test-chain"),
            &mut burn::Ledger::new("anet-test-chain"),
        )
        .expect_err("ordinary user debits must not be synthetically funded");

        assert!(error
            .to_string()
            .contains("without sufficient replay balance"));
    }

    #[test]
    fn replay_allows_legacy_unsigned_bootstrap_transfer_topup() {
        // Reproduces the production startup failure "stored block 1 contains
        // transaction from ANETE53B... without sufficient replay balance".
        // Early bootstrap blocks contain legacy-unsigned transfers (empty
        // signature + tx_hash, e.g. a "live integration test") from senders
        // that had no prior on-chain balance. Replay must reconstruct that
        // funding rather than refuse to load the immutable historical chain.
        let sender = "ANETE53B24FD164529753D5B2CEA1251D616C923";
        let recipient = "ANETA2BF52F6B2D171B6CEEA2AF5810809FDA3FD";
        let legacy_transfer = Transaction {
            tx_type: "transfer".to_owned(),
            from: sender.to_owned(),
            to: recipient.to_owned(),
            amount_ants: 1_000,
            fee_ants: crate::transaction::MIN_FEE_ANTS,
            nonce: 0,
            memo: "live integration test".to_owned(),
            timestamp: Utc.timestamp_opt(1, 0).single().expect("timestamp"),
            chain_id: "anet-mainnet".to_owned(),
            payload: Value::Object(serde_json::Map::new()),
            signature: String::new(),
            tx_hash: String::new(),
        };
        assert!(legacy_transfer.is_legacy_unsigned());

        let mut accounts: HashMap<String, AccountState> = HashMap::new();
        let block = historical_block(0, "GENESIS", vec![legacy_transfer]);
        replay_blocks(
            &mut accounts,
            &[block],
            &mut vesting::Ledger::new("anet-test-chain"),
            &mut burn::Ledger::new("anet-test-chain"),
        )
        .expect("legacy-unsigned bootstrap transfers must replay via sender topup");
    }

    #[test]
    fn replay_allows_canonical_bridge_credit_sender_topup() {
        let evm_hash = format!("0x{}", "c".repeat(64));
        let recipient = "ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let bridge_credit = Transaction {
            tx_type: "bridge_credit".to_owned(),
            from: BRIDGE_TREASURY_ADDRESS.to_owned(),
            to: recipient.to_owned(),
            amount_ants: 42,
            fee_ants: crate::transaction::MIN_FEE_ANTS,
            nonce: 0,
            memo: format!("{BRIDGE_CREDIT_MEMO_PREFIX}{evm_hash}"),
            timestamp: Utc.timestamp_opt(1, 0).single().expect("timestamp"),
            chain_id: "anet-mainnet".to_owned(),
            payload: Value::Object(serde_json::Map::new()),
            signature: String::new(),
            tx_hash: String::new(),
        };
        let mut block = historical_block(0, "GENESIS", vec![bridge_credit]);
        block.total_fees_ants = crate::transaction::MIN_FEE_ANTS;
        let mut accounts = HashMap::new();

        replay_blocks(
            &mut accounts,
            &[block],
            &mut vesting::Ledger::new("anet-test-chain"),
            &mut burn::Ledger::new("anet-test-chain"),
        )
        .expect("bridge credit replay should top up treasury");

        assert_eq!(accounts[recipient].ants_balance, 42);
        assert_eq!(
            accounts[SYSTEM_FEE_RESERVE_ADDRESS].ants_balance,
            crate::transaction::MIN_FEE_ANTS
        );
    }

    #[test]
    fn validate_block_sequence_rejects_v4_blocks_with_mismatched_roots() {
        let block = Block::new(
            1,
            Utc.timestamp_opt(1, 0).single().expect("timestamp"),
            Utc.timestamp_opt(2, 0).single().expect("timestamp"),
            "GENESIS".to_owned(),
            Vec::new(),
            0,
            Vec::new(),
            None,
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            "not-the-state-root".to_owned(),
            "not-the-proof-root".to_owned(),
        )
        .expect("block hash can commit mismatched roots before replay validation");

        assert!(block.validate_hash().expect("hash validation"));
        let error = validate_block_sequence(&[block], "anet-test-chain")
            .expect_err("v4 replay must verify roots against committed payloads");

        assert!(error.to_string().contains("invalid state_root"));
    }

    #[test]
    fn validate_block_sequence_accepts_legacy_v4_blocks_with_empty_roots() {
        // Early v4 blocks were minted with EMPTY state_root/proof_root before
        // commitment-root computation was wired in, yet they carry real
        // account-state changes. Their v4 hash commits those changes, so the
        // hash check guarantees integrity; replay must NOT reject them over the
        // (redundant) root re-derivation. Regression for the production startup
        // failure "stored block 1861 has invalid state_root".
        let mut account_changes = HashMap::new();
        account_changes.insert(
            "ANETE53B24FD164529753D5B2CEA1251D616C923".to_owned(),
            AccountState {
                address: "ANETE53B24FD164529753D5B2CEA1251D616C923".to_owned(),
                ants_balance: 10_230_799_007,
                activated_ants: 0,
                total_activated_ants: 2_000,
                sessions: 1_000,
                asset_balances: HashMap::new(),
            },
        );
        let block = Block::new(
            1,
            Utc.timestamp_opt(1, 0).single().expect("timestamp"),
            Utc.timestamp_opt(2, 0).single().expect("timestamp"),
            "GENESIS".to_owned(),
            Vec::new(),
            0,
            Vec::new(),
            None,
            Vec::new(),
            account_changes,
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            String::new(), // empty state_root (legacy transition block)
            String::new(), // empty proof_root
        )
        .expect("legacy v4 block builds");

        assert_eq!(block.hash_version, 4);
        assert!(block.validate_hash().expect("hash validation"));
        validate_block_sequence(&[block], "anet-test-chain")
            .expect("legacy v4 blocks with empty roots must replay successfully");
    }

    #[test]
    fn producer_seals_only_in_a_window_after_the_tip() {
        let at = |ms: i64| Utc.timestamp_millis_opt(ms).single().expect("timestamp");
        let block = |height: u64, start: i64, end: i64, previous: String| {
            Block::new(
                height,
                at(start),
                at(end),
                previous,
                Vec::new(),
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
            .expect("block builds")
        };
        // A new chain's genesis window, [genesis, genesis + 1 s), is off the
        // 2-second grid: the grid window that holds it overlaps it (S15).
        let genesis = block(0, 1_700, 2_700, "GENESIS".to_owned());
        assert!(epoch_taken(Some(&genesis), at(0)));
        assert!(epoch_taken(Some(&genesis), at(2_000)));
        assert!(!epoch_taken(Some(&genesis), at(4_000)));
        assert!(!epoch_taken(None, at(0)));

        let sealed = block(1, 4_000, 6_000, genesis.hash.clone());
        assert!(epoch_taken(Some(&sealed), at(4_000)));
        // The clock stepped back: an earlier window would overlap the tip.
        assert!(epoch_taken(Some(&sealed), at(2_000)));
        assert!(!epoch_taken(Some(&sealed), at(6_000)));
        validate_block_sequence(&[genesis, sealed], "anet-test-chain")
            .expect("the first window the producer may use follows the genesis block");
    }

    #[test]
    fn pool_audit_identifies_unchanged_admin_bootstrap() {
        let provider = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let pool = DexPool {
            pair_id: "ANET-USDC".to_owned(),
            token_symbol: "USDC".to_owned(),
            anet_reserve_ants: 1_000_000_000,
            token_reserve_units: 10_000_000_000,
            total_lp_units: 3_162_277_660,
            fee_bps: 30,
            lp_positions: HashMap::from([(provider.to_owned(), 3_162_277_660)]),
            updated_at: Utc.timestamp_opt(100, 0).single().expect("timestamp"),
        };
        let mut old_pool_block = historical_block(0, "GENESIS", Vec::new());
        old_pool_block.block_event = Some("DEX: Create Pool".to_owned());
        old_pool_block
            .dex_pools
            .insert(pool.pair_id.clone(), pool.clone());
        let absent = historical_block(1, "block-hash-0", Vec::new());
        let mut genesis = historical_block(2, "block-hash-1", Vec::new());
        genesis.block_event = Some("Genesis: Bootstrap DEX Pool".to_owned());
        genesis.dex_pools.insert(pool.pair_id.clone(), pool.clone());
        let mut later = historical_block(3, "block-hash-2", Vec::new());
        later.dex_pools.insert(pool.pair_id.clone(), pool.clone());

        let audit = build_dex_pool_audit(&pool, None, &[old_pool_block, absent, genesis, later]);

        assert_eq!(audit.creation_source, "bootstrap_admin_generated");
        assert_eq!(audit.creation_block_height, Some(2));
        assert!(audit.reserves_unchanged_since_creation);
        assert!(!audit.onchain_funding_auditable);
        assert!(!audit.suitable_for_l1_price_discovery);
        assert!(!audit.suitable_for_external_price_discovery);
        assert_eq!(audit.status, "bootstrap_not_real");
        assert_eq!(audit.lp_providers, vec![provider.to_owned()]);
    }

    #[test]
    fn pool_audit_accepts_wallet_debited_registered_l1_market() {
        let provider = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let pool = DexPool {
            pair_id: "ANET-USDA".to_owned(),
            token_symbol: "USDA".to_owned(),
            anet_reserve_ants: 2_000_000_000,
            token_reserve_units: 200_000_000,
            total_lp_units: 632_455_532,
            fee_bps: 30,
            lp_positions: HashMap::from([(provider.to_owned(), 632_455_532)]),
            updated_at: Utc.timestamp_opt(100, 0).single().expect("timestamp"),
        };
        let token = Anrc20Token {
            symbol: "USDA".to_owned(),
            name: "User Dollar Asset".to_owned(),
            decimals: 6,
            total_supply: 200_000_000,
            owner: provider.to_owned(),
            mintable: false,
            balances: HashMap::from([(
                dex_pool_escrow_account(&pool.pair_id),
                pool.token_reserve_units as u64,
            )]),
        };
        let mut created = historical_block(0, "GENESIS", Vec::new());
        created.block_event = Some("DEX: Create Pool".to_owned());
        created
            .events
            .push(crate::events::ChainEvent::new("PoolCreated").attr("pair_id", &pool.pair_id));
        created.dex_pools.insert(pool.pair_id.clone(), pool.clone());
        created
            .token_registry
            .insert(token.symbol.clone(), token.clone());
        let mut later = historical_block(1, "block-hash-0", Vec::new());
        later.dex_pools.insert(pool.pair_id.clone(), pool.clone());
        later
            .token_registry
            .insert(token.symbol.clone(), token.clone());

        let audit = build_dex_pool_audit(&pool, Some(&token), &[created, later]);

        assert_eq!(audit.creation_source, "wallet_debited");
        assert!(audit.onchain_funding_auditable);
        assert!(audit.token_pool_escrow_matches_reserve);
        assert!(audit.suitable_for_l1_price_discovery);
        assert!(!audit.suitable_for_external_price_discovery);
        assert_eq!(audit.status, "l1_price_discovery");
    }

    #[test]
    fn pool_audit_ignores_a_create_label_left_by_another_pool() {
        let pool = DexPool {
            pair_id: "ANET-MASK".to_owned(),
            token_symbol: "MASK".to_owned(),
            anet_reserve_ants: 1_000,
            token_reserve_units: 1_000,
            total_lp_units: 1_000,
            fee_bps: 30,
            lp_positions: HashMap::new(),
            updated_at: Utc.timestamp_opt(100, 0).single().expect("timestamp"),
        };
        // Another pair was created later in the same block and left its label.
        let mut created = historical_block(0, "GENESIS", Vec::new());
        created.block_event = Some("DEX: Create Pool".to_owned());
        created
            .events
            .push(crate::events::ChainEvent::new("PoolCreated").attr("pair_id", "ANET-OTHER"));
        created.dex_pools.insert(pool.pair_id.clone(), pool.clone());

        let audit = build_dex_pool_audit(&pool, None, &[created]);

        assert_eq!(audit.creation_source, "unknown");
        assert!(!audit.onchain_funding_auditable);
        assert!(!audit.suitable_for_l1_price_discovery);
    }

    #[test]
    fn wanet_registry_tracks_wrap_and_unwrap_supply() {
        let provider = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut registry = HashMap::new();

        credit_wanet_registry_balance(&mut registry, provider, 1_000)
            .expect("wrap should register WANET");
        credit_wanet_registry_balance(&mut registry, provider, 500)
            .expect("second wrap should add supply");

        let token = registry.get(WANET_SYMBOL).expect("WANET token exists");
        assert_eq!(token.symbol, WANET_SYMBOL);
        assert_eq!(token.decimals, 8);
        assert_eq!(token.total_supply, 1_500);
        assert_eq!(token.balances.get(provider).copied(), Some(1_500));

        debit_wanet_registry_balance(&mut registry, provider, 600)
            .expect("unwrap should burn registered WANET");
        let token = registry.get(WANET_SYMBOL).expect("WANET token remains");
        assert_eq!(token.total_supply, 900);
        assert_eq!(token.balances.get(provider).copied(), Some(900));

        let error = debit_wanet_registry_balance(&mut registry, provider, 901)
            .expect_err("cannot unwrap more registered WANET than held");
        assert!(error
            .to_string()
            .contains("insufficient registered WANET balance"));
    }

    #[test]
    fn public_anrc20_operations_cannot_use_internal_wanet_symbol() {
        let create_err = super::ensure_public_anrc20_symbol_allowed(WANET_SYMBOL)
            .expect_err("WANET must stay reserved for internal accounting");
        assert!(create_err
            .to_string()
            .contains("token symbol WANET is reserved"));

        super::ensure_public_anrc20_symbol_allowed("USDC")
            .expect("non-WANET symbols should remain available");
    }

    #[test]
    fn anrc20_creation_uses_exactly_the_1000_session_threshold() {
        assert!(ensure_anrc20_creator_eligible(None, false).is_err());
        assert!(ensure_anrc20_creator_eligible(Some(999), false).is_err());
        assert!(ensure_anrc20_creator_eligible(Some(1_000), true).is_err());
        assert!(ensure_anrc20_creator_eligible(Some(1_000), false).is_ok());
        assert!(ensure_anrc20_creator_eligible(Some(1_001), false).is_ok());
    }

    #[test]
    fn pool_audit_accepts_wallet_wrapped_wanet_l1_market() {
        let provider = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let pool = DexPool {
            pair_id: "ANET-WANET".to_owned(),
            token_symbol: WANET_SYMBOL.to_owned(),
            anet_reserve_ants: 1_000_000_000,
            token_reserve_units: 1_000_000_000,
            total_lp_units: 1_000_000_000,
            fee_bps: 30,
            lp_positions: HashMap::from([(provider.to_owned(), 1_000_000_000)]),
            updated_at: Utc.timestamp_opt(100, 0).single().expect("timestamp"),
        };
        let mut registry = HashMap::new();
        credit_wanet_registry_balance(&mut registry, provider, pool.token_reserve_units as u64)
            .expect("provider wraps ANET into WANET");
        move_token_registry_balance(
            &mut registry,
            WANET_SYMBOL,
            provider,
            &dex_pool_escrow_account(&pool.pair_id),
            pool.token_reserve_units as u64,
        )
        .expect("pool escrow receives registered WANET");

        let token = registry.get(WANET_SYMBOL).expect("WANET token exists");
        let mut created = historical_block(0, "GENESIS", Vec::new());
        created.block_event = Some("DEX: Create Pool".to_owned());
        created
            .events
            .push(crate::events::ChainEvent::new("PoolCreated").attr("pair_id", &pool.pair_id));
        created.dex_pools.insert(pool.pair_id.clone(), pool.clone());
        created
            .token_registry
            .insert(WANET_SYMBOL.to_owned(), token.clone());

        let audit = build_dex_pool_audit(&pool, Some(token), &[created]);

        assert_eq!(audit.creation_source, "wallet_debited");
        assert!(audit.token_registered);
        assert_eq!(
            audit.token_pool_escrow_units,
            Some(pool.token_reserve_units as u64)
        );
        assert!(audit.token_pool_escrow_matches_reserve);
        assert!(audit.suitable_for_l1_price_discovery);
        assert_eq!(audit.status, "l1_price_discovery");
    }

    #[test]
    fn replay_applies_hash_committed_account_state_changes() {
        let address = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut accounts = HashMap::from([(address.to_owned(), account(address, 1_000))]);
        let mut block = historical_block(0, "GENESIS", Vec::new());
        let mut updated = account(address, 2_000);
        updated.ants_balance = 42;
        block
            .account_state_changes
            .insert(address.to_owned(), updated);

        replay_blocks(
            &mut accounts,
            &[block],
            &mut vesting::Ledger::new("anet-test-chain"),
            &mut burn::Ledger::new("anet-test-chain"),
        )
        .expect("state delta replay succeeds");
        assert_eq!(accounts[address].ants_balance, 42);
        assert_eq!(accounts[address].sessions, 2_000);
    }

    fn account(addr: &str, sessions: u64) -> super::AccountState {
        super::AccountState {
            address: addr.to_owned(),
            ants_balance: 0,
            activated_ants: 0,
            total_activated_ants: 0,
            sessions,
            asset_balances: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn unfunded_queued_transfers_are_dropped_instead_of_failing_the_block() {
        let a = "ANETAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let b = "ANETBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let mut accounts = HashMap::new();
        let mut funded = account(a, 0);
        funded.ants_balance = 5_000;
        accounts.insert(a.to_owned(), funded);

        // a -> b (4,000 debit); b forwards using that credit (3,000 debit);
        // a's second transfer (1,500) exceeds the 1,000 a has left.
        let mut first = tx(a, 1, 10, "h1");
        first.to = b.to_owned();
        first.amount_ants = 3_000;
        let mut second = tx(b, 1, 11, "h2");
        second.amount_ants = 2_000;
        let mut third = tx(a, 2, 12, "h3");
        third.amount_ants = 500;
        let mut transactions = vec![first, second, third];

        let (waiting, dropped) =
            super::retain_applicable_transactions(&accounts, &accounts, &mut transactions);
        assert_eq!((waiting.len(), dropped), (0, 1));
        let kept: Vec<_> = transactions.iter().map(|t| t.tx_hash.as_str()).collect();
        assert_eq!(kept, ["h1", "h2"]);
        let block = historical_block(1, "GENESIS", transactions);
        super::apply_block(&mut accounts, &block, &burn::Rule::new("anet-test-chain"))
            .expect("filtered block applies");
        assert_eq!(accounts[a].ants_balance, 1_000);
        assert_eq!(accounts[b].ants_balance, 0);

        // When a's first transfer no longer fits, its smaller second one goes
        // too: sealing nonce 2 without nonce 1 would break replay.
        let mut funded = account(a, 0);
        funded.ants_balance = 5_000;
        let accounts = HashMap::from([(a.to_owned(), funded)]);
        let mut big = tx(a, 1, 13, "h4");
        big.amount_ants = 4_500;
        let small = tx(a, 2, 14, "h5");
        let mut later = vec![big, small];
        let (waiting, dropped) =
            super::retain_applicable_transactions(&accounts, &accounts, &mut later);
        assert_eq!(
            (waiting.len(), dropped),
            (0, 2),
            "the 1,001 ANTS transfer fits the 5,000 balance but follows a dropped nonce"
        );
        assert!(later.is_empty());
    }

    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const KEY_C: &str = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2";
    const CREDIT: u64 = 1_000 * crate::activation::LAUNCH_REWARD_ANTS;
    const FEE: u64 = crate::fee::FIXED_NETWORK_FEE_ANTS;

    fn wallet(key: &str) -> String {
        sign_transfer_for_test(key, "ANET0", 1, FEE, 1, "c").from
    }

    fn hashes(transactions: &[Transaction]) -> Vec<&str> {
        transactions.iter().map(|t| t.tx_hash.as_str()).collect()
    }

    /// `NodeState::create_block` without the database: the queued transfers
    /// it seals, the post-states it lists and the transfers it keeps queued.
    /// A follower verifies every block it seals.
    struct Producer {
        follower: LedgerVerifier,
        position: u64,
        height: u64,
        /// `persisted_accounts`: the state after the last block.
        sealed: HashMap<String, AccountState>,
        /// `accounts`: with the operations of the pending block.
        accounts: HashMap<String, AccountState>,
        vesting: vesting::Ledger,
        mempool: Vec<Transaction>,
        events: Vec<crate::events::ChainEvent>,
        activated: u64,
        tokens: HashMap<String, Anrc20Token>,
        /// AIP-8: who receives each fee share.
        fees: burn::Rule,
    }

    impl Producer {
        fn new(chain: &str) -> Self {
            Self {
                follower: LedgerVerifier::new(chain),
                position: 0,
                height: 0,
                sealed: HashMap::new(),
                accounts: HashMap::new(),
                vesting: vesting::Ledger::new(chain),
                mempool: Vec::new(),
                events: Vec::new(),
                activated: 0,
                tokens: HashMap::new(),
                fees: burn::Rule::new(chain),
            }
        }

        fn at(&self) -> chrono::DateTime<Utc> {
            Utc.timestamp_opt(1_800_000_000 + self.height as i64 * 10, 0)
                .unwrap()
        }

        /// A Web2 activation credit (`NodeState::sync_web2_activations`).
        fn activate(&mut self, address: &str, sessions: u64, credited: u64) {
            let account = self
                .accounts
                .entry(address.to_owned())
                .or_insert_with(|| super::empty_account_state(address.to_owned()));
            account.sessions = sessions;
            account.ants_balance += credited;
            account.activated_ants += credited;
            account.total_activated_ants += credited;
            self.events.push(
                session_activation_event(
                    address,
                    sessions,
                    sessions,
                    credited,
                    account.total_activated_ants,
                    "web2_sync",
                )
                .attr("vesting_anchor_ms", self.at().timestamp_millis()),
            );
            self.activated += credited;
        }

        fn seal(&mut self, miners: &[String]) -> Block {
            let at = self.at();
            let mut transactions = self.mempool.clone();
            let waiting = super::select_transactions(
                &self.sealed,
                &self.accounts,
                &self.vesting,
                at.timestamp_millis(),
                &mut transactions,
            );
            let mut block = Block::new(
                self.height,
                at,
                at + chrono::Duration::seconds(2),
                "linked-by-caller".to_owned(),
                transactions,
                std::mem::take(&mut self.activated),
                miners.to_vec(),
                None,
                std::mem::take(&mut self.events),
                HashMap::new(),
                HashMap::new(),
                self.tokens.clone(),
                Vec::new(),
                Vec::new(),
                String::new(),
                String::new(),
            )
            .unwrap();
            let mut next = self.accounts.clone();
            super::apply_block(&mut next, &block, &self.fees).unwrap();
            block.account_state_changes =
                super::post_states(&self.sealed, &next, &block, &self.fees);
            (self.accounts, self.sealed) = (next.clone(), next);
            self.mempool = waiting;
            self.height += 1;
            self.follower
                .apply(self.position, &block)
                .unwrap_or_else(|error| panic!("a follower rejects the block: {error:#}"));
            self.position += 1;
            block
        }
    }

    /// Followers apply a block's transfers before its other records, so a
    /// transfer that only a credit of its own block funds (here the sender's
    /// first activation credit) is not sealed with it: it stays queued, with
    /// the sender's later transfers, and the next block seals them.
    #[test]
    fn a_transfer_funded_by_a_credit_of_its_block_waits_for_the_next_block() {
        let chain = crate::fee::TEST_CHAIN;
        let (v, w, x) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
        let mut producer = Producer::new(chain);
        producer.activate(&v, 1_000, CREDIT);
        producer.seal(&[]);
        producer.activate(&w, 1_000, CREDIT);
        let spend = |nonce| sign_transfer_for_test(KEY_B, &x, CREDIT / 4, FEE, nonce, chain);
        let spends = [spend(1), spend(2)];
        let pay = sign_transfer_for_test(KEY_A, &x, 1_000, FEE, 1, chain);
        producer.mempool = vec![spends[0].clone(), spends[1].clone(), pay.clone()];
        let credited = producer.seal(&[v.clone()]);
        assert_eq!(
            hashes(&credited.transactions),
            hashes(&[pay]),
            "V's balance before the block funds it"
        );
        let waiting: Vec<_> = producer
            .mempool
            .iter()
            .map(|t| (&t.from, t.nonce))
            .collect();
        assert_eq!(
            waiting,
            [(&w, 1), (&w, 2)],
            "W's transfers wait, nothing is dropped"
        );
        let spent = producer.seal(&[v.clone()]);
        assert_eq!(hashes(&spent.transactions), hashes(&spends));
        assert!(producer.mempool.is_empty());
    }

    /// The only miner pays a network fee and earns it back as its fee share:
    /// here it mints its token to another wallet, so its state does not
    /// change (its coins came by transfer: it holds no activated ANTS), but
    /// followers replay the share, so the block lists it. Unlisted, followers
    /// (0.7.2 too) reject the block: its replay credits 25,000 ANTS that no
    /// record debits.
    #[test]
    fn a_miner_whose_fee_share_offsets_its_network_fee_is_listed() {
        let chain = crate::fee::TEST_CHAIN;
        let (a, m) = (wallet(KEY_B), wallet(KEY_A));
        let mut producer = Producer::new(chain);
        producer.activate(&a, 1_000, CREDIT);
        producer.seal(&[]);
        producer.height = crate::fee::TEST_HEIGHT;
        producer.mempool = vec![sign_transfer_for_test(KEY_B, &m, CREDIT / 2, FEE, 1, chain)];
        producer.seal(&[a.clone()]);
        // `NodeState::with_network_fee` around `anrc20_create_token`, then
        // around `anrc20_mint`.
        let paid = |producer: &mut Producer, route: &str, mut payload: serde_json::Value| {
            payload["route"] = serde_json::json!(route);
            payload[crate::fee::PAYLOAD_KEY] = serde_json::json!(FEE);
            let auth = crate::transaction::sign_action_for_test(
                KEY_A,
                route,
                1,
                producer.at(),
                chain,
                payload,
            );
            super::debit_anet(producer.accounts.get_mut(&m).unwrap(), FEE).unwrap();
            auth
        };
        let create = serde_json::json!({"symbol": "ZRO", "name": "ZRO token", "decimals": 8, "initial_supply": "5", "mintable": true});
        let auth = paid(&mut producer, "anrc20_create", create);
        let mut token = Anrc20Token {
            symbol: "ZRO".to_owned(),
            name: "ZRO token".to_owned(),
            decimals: 8,
            total_supply: 5,
            owner: m.clone(),
            mintable: true,
            balances: HashMap::from([(m.clone(), 5)]),
        };
        producer.tokens.insert("ZRO".to_owned(), token.clone());
        super::credit_asset(producer.accounts.get_mut(&m).unwrap(), "ZRO", 5).unwrap();
        let created = super::sealed_token_event("create", "ZRO", "MINT", &m, 5, &auth).unwrap();
        producer.events.push(created);
        producer
            .events
            .push(crate::fee::event(&m, "anrc20_create", &auth));
        producer.seal(&[m.clone()]);

        let before = producer.sealed[&m].clone();
        let mint = serde_json::json!({"to": a, "symbol": "ZRO", "amount": "3"});
        let auth = paid(&mut producer, "anrc20_mint", mint);
        token.total_supply += 3;
        token.balances.insert(a.clone(), 3);
        producer.tokens.insert("ZRO".to_owned(), token);
        super::credit_asset(producer.accounts.get_mut(&a).unwrap(), "ZRO", 3).unwrap();
        let minted = super::sealed_token_event("mint", "ZRO", "MINT", &a, 3, &auth).unwrap();
        producer.events.push(minted);
        producer
            .events
            .push(crate::fee::event(&m, "anrc20_mint", &auth));
        let block = producer.seal(&[m.clone()]);
        assert_eq!(block.total_fees_ants, FEE);
        assert_eq!(producer.sealed[&m], before, "the fee share repays the fee");
        assert_eq!(
            block.account_state_changes.get(&m),
            Some(&before),
            "listed, unchanged"
        );
    }

    /// 0.11.1: the read index changes nothing a node verifies. The blocks a
    /// producer seals give the same follower ledger with the index as
    /// without, and their transfers and signed actions are found by hash.
    #[test]
    fn the_read_index_finds_sealed_records_and_changes_no_verified_state() {
        let chain = crate::fee::TEST_CHAIN;
        let (a, m) = (wallet(KEY_B), wallet(KEY_A));
        let mut producer = Producer::new(chain);
        producer.activate(&a, 1_000, CREDIT);
        let mut blocks = vec![producer.seal(&[])];
        producer.height = crate::fee::TEST_HEIGHT;
        let transfer = sign_transfer_for_test(KEY_B, &m, CREDIT / 2, FEE, 1, chain);
        producer.mempool = vec![transfer.clone()];
        blocks.push(producer.seal(&[a.clone()]));
        // A signed ANRC-20 creation and its network fee, as sealed by
        // `NodeState::with_network_fee` around `anrc20_create_token`.
        let payload = serde_json::json!({"route": "anrc20_create", "symbol": "ZRO",
            "name": "ZRO", "decimals": 8, "initial_supply": "5", "mintable": false,
            crate::fee::PAYLOAD_KEY: FEE});
        let auth = crate::transaction::sign_action_for_test(
            KEY_A,
            "anrc20_create",
            1,
            producer.at(),
            chain,
            payload,
        );
        super::debit_anet(producer.accounts.get_mut(&m).unwrap(), FEE).unwrap();
        super::credit_asset(producer.accounts.get_mut(&m).unwrap(), "ZRO", 5).unwrap();
        producer.tokens.insert(
            "ZRO".to_owned(),
            Anrc20Token {
                symbol: "ZRO".to_owned(),
                name: "ZRO".to_owned(),
                decimals: 8,
                total_supply: 5,
                owner: m.clone(),
                mintable: false,
                balances: HashMap::from([(m.clone(), 5)]),
            },
        );
        let created = super::sealed_token_event("create", "ZRO", "MINT", &m, 5, &auth).unwrap();
        producer.events.push(created);
        producer
            .events
            .push(crate::fee::event(&m, "anrc20_create", &auth));
        blocks.push(producer.seal(&[m.clone()]));

        let mut plain = LedgerVerifier::new(chain);
        let mut ledger = LedgerVerifier::new(chain);
        let mut index = ChainIndex::default();
        for (position, block) in blocks.iter().enumerate() {
            plain.apply(position as u64, block).unwrap();
            index
                .apply_verified(&mut ledger, position as u64, block)
                .unwrap();
        }
        let report = |ledger: &LedgerVerifier| serde_json::to_value(ledger.report()).unwrap();
        assert_eq!(report(&ledger), report(&plain));
        assert_eq!(ledger.accounts(), plain.accounts());

        let found = |hash: &str| {
            let position = index.position(hash).unwrap();
            crate::chain_index::sealed_json(hash, &blocks[position as usize], position, 3).unwrap()
        };
        let sent = found(&transfer.tx_hash);
        assert_eq!(
            (&sent["kind"], &sent["block_position"]),
            (&Value::from("transaction"), &Value::from(1))
        );
        assert_eq!(
            (&sent["index"], &sent["confirmations"]),
            (&Value::from(0), &Value::from(2))
        );
        assert_eq!(sent["transaction"]["tx_hash"], transfer.tx_hash.as_str());
        let action = found(&auth.action_hash);
        assert_eq!(
            (&action["kind"], &action["block_position"]),
            (&Value::from("action"), &Value::from(2))
        );
        let records: Vec<&Value> = action["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| &event["event_type"])
            .collect();
        assert_eq!(records, ["TokenTransferred", crate::fee::EVENT_TYPE]);

        // Every account of the ledger, by balance; the last block's miner is a validator.
        let top =
            crate::chain_index::top_accounts_json(&ledger, chain, blocks.last(), 0, None, None)
                .unwrap();
        let listed = top["accounts"].as_array().unwrap();
        assert_eq!(top["total"], ledger.accounts().len());
        assert_eq!(listed.len(), ledger.accounts().len());
        assert!(listed
            .windows(2)
            .all(|pair| pair[0]["ants_balance"].as_u64() >= pair[1]["ants_balance"].as_u64()));
        for account in listed {
            let address = account["address"].as_str().unwrap();
            assert_eq!(
                account["ants_balance"],
                ledger.accounts()[address].ants_balance
            );
            assert_eq!(account["validator"], address == m);
            let kind = if address == SYSTEM_FEE_RESERVE_ADDRESS {
                "fee_reserve"
            } else {
                "wallet"
            };
            assert_eq!(account["kind"], kind);
        }
        // Each account counts once as new, on the day of its first block.
        let daily = index.daily_json(chain, None, None).unwrap();
        let opened: u64 = daily["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|day| day["new_accounts"].as_u64().unwrap())
            .sum();
        assert_eq!(opened, ledger.accounts().len() as u64);
    }

    /// A transfer AIP-2 drops (it would move locked ANET to a wallet with
    /// fewer than 1,000 sessions) funds nothing, so a later transfer that
    /// only it funded before the block waits, even though its sender's own
    /// pending credit covers it.
    #[test]
    fn a_transfer_only_a_transfer_dropped_by_aip2_funded_waits() {
        let chain = vesting::TEST_CHAIN;
        let mut wallets = [wallet(KEY_A), wallet(KEY_B), wallet(KEY_C)];
        wallets.sort();
        let [w, x, y] = wallets;
        let key = |address: &str| {
            [KEY_A, KEY_B, KEY_C]
                .into_iter()
                .find(|key| wallet(key) == address)
                .unwrap()
        };
        let mut producer = Producer::new(chain);
        producer.height = vesting::TEST_HEIGHT;
        producer.activate(&w, 1_000, CREDIT);
        for event in &producer.events {
            producer
                .vesting
                .apply_event(event, producer.at().timestamp_millis());
        }
        producer.sealed = producer.accounts.clone();
        producer.vesting.prepare(producer.height, &producer.sealed);
        assert!(
            producer
                .vesting
                .locked(&w, producer.at().timestamp_millis())
                > 0
        );
        // x's own pending credit (a swap, say) covers its transfer; before
        // the block only w's transfer, which AIP-2 drops, would fund it.
        producer.accounts.insert(x.clone(), account(&x, 0));
        producer.accounts.get_mut(&x).unwrap().ants_balance = CREDIT;
        let locked = sign_transfer_for_test(key(&w), &x, CREDIT / 2, FEE, 1, chain);
        let forward = sign_transfer_for_test(key(&x), &y, CREDIT / 4, FEE, 1, chain);
        producer.mempool = vec![locked, forward.clone()];

        let mut transactions = producer.mempool.clone();
        let waiting = super::select_transactions(
            &producer.sealed,
            &producer.accounts,
            &producer.vesting,
            producer.at().timestamp_millis(),
            &mut transactions,
        );
        assert!(transactions.is_empty(), "{transactions:?}");
        assert_eq!(hashes(&waiting), hashes(&[forward]));
    }

    #[test]
    fn validator_compute_filters_below_min_sessions() {
        let mut accounts = std::collections::HashMap::new();
        accounts.insert("A".to_owned(), account("A", 1_000));
        accounts.insert("B".to_owned(), account("B", 999));
        accounts.insert("C".to_owned(), account("C", 5_000));

        let validators = super::compute_validators_from_accounts(&accounts);
        // B excluded (< MIN_SESSIONS_FOR_ANET); C first (more sessions), then A.
        assert_eq!(validators, vec!["C".to_owned(), "A".to_owned()]);
    }

    #[test]
    fn validator_compute_ties_broken_by_address_asc() {
        let mut accounts = std::collections::HashMap::new();
        accounts.insert("Z".to_owned(), account("Z", 2_000));
        accounts.insert("A".to_owned(), account("A", 2_000));
        accounts.insert("M".to_owned(), account("M", 2_000));

        let validators = super::compute_validators_from_accounts(&accounts);
        assert_eq!(
            validators,
            vec!["A".to_owned(), "M".to_owned(), "Z".to_owned()]
        );
    }

    #[test]
    fn validator_compute_caps_at_max_validators() {
        let mut accounts = std::collections::HashMap::new();
        // Insert MAX_VALIDATORS + 50 eligible accounts.
        let total = crate::activation::MAX_VALIDATORS + 50;
        for i in 0..total {
            let addr = format!("ANET{i:040}");
            accounts.insert(addr.clone(), account(&addr, 1_000 + i as u64));
        }
        let validators = super::compute_validators_from_accounts(&accounts);
        assert_eq!(validators.len(), crate::activation::MAX_VALIDATORS);
    }

    #[test]
    fn validator_compute_is_deterministic() {
        let mut accounts = std::collections::HashMap::new();
        accounts.insert("X".to_owned(), account("X", 1_500));
        accounts.insert("Y".to_owned(), account("Y", 1_500));
        accounts.insert("W".to_owned(), account("W", 3_000));

        let a = super::compute_validators_from_accounts(&accounts);
        let b = super::compute_validators_from_accounts(&accounts);
        assert_eq!(a, b);
        assert_eq!(a[0], "W"); // highest sessions
    }

    #[test]
    fn bootstrap_backfills_when_no_organic_validators() {
        // Only bootstrap seats are eligible — they must keep the chain live.
        let mut accounts = std::collections::HashMap::new();
        accounts.insert("BOOT1".to_owned(), account("BOOT1", 1_000));
        accounts.insert("BOOT2".to_owned(), account("BOOT2", 1_000));
        let bootstrap = vec!["BOOT1".to_owned(), "BOOT2".to_owned()];

        let validators = super::compute_active_validator_set(&accounts, &bootstrap);
        assert_eq!(validators.len(), 2);
        assert!(validators.contains(&"BOOT1".to_owned()));
        assert!(validators.contains(&"BOOT2".to_owned()));
    }

    #[test]
    fn organic_validators_outrank_bootstrap_below_quorum() {
        // One organic validator + bootstrap seats, still below the sunset
        // quorum: organic is seated first, bootstrap backfills the rest.
        let mut accounts = std::collections::HashMap::new();
        accounts.insert("ORGANIC".to_owned(), account("ORGANIC", 5_000));
        accounts.insert("BOOT1".to_owned(), account("BOOT1", 1_000));
        let bootstrap = vec!["BOOT1".to_owned()];

        let validators = super::compute_active_validator_set(&accounts, &bootstrap);
        assert_eq!(validators[0], "ORGANIC"); // organic ranked first
        assert!(validators.contains(&"BOOT1".to_owned())); // bootstrap backfills
    }

    #[test]
    fn bootstrap_fully_retires_at_organic_quorum() {
        // Exactly the quorum of organic validators exists — every bootstrap
        // seat must drop out of the active set automatically.
        let mut accounts = std::collections::HashMap::new();
        for i in 0..super::BOOTSTRAP_SUNSET_ORGANIC_QUORUM {
            let addr = format!("ORG{i:040}");
            accounts.insert(addr.clone(), account(&addr, 2_000));
        }
        accounts.insert("BOOT1".to_owned(), account("BOOT1", 1_000));
        accounts.insert("BOOT2".to_owned(), account("BOOT2", 1_000));
        let bootstrap = vec!["BOOT1".to_owned(), "BOOT2".to_owned()];

        let validators = super::compute_active_validator_set(&accounts, &bootstrap);
        assert_eq!(validators.len(), super::BOOTSTRAP_SUNSET_ORGANIC_QUORUM);
        assert!(!validators.contains(&"BOOT1".to_owned()));
        assert!(!validators.contains(&"BOOT2".to_owned()));
    }

    const CNFT_KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const CNFT_KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const CNFT_A: &str = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";
    const CNFT_B: &str = "ANET55F4D76633104076B891E2DD56F391EC84BF";
    const CNFT_S: &str = "ANETC97F3D380594DB96CB67FF4202BC4E49CA98";

    /// Creator NFT payload as a wallet signs it while the network fee applies.
    fn cnft_payload(op: &str, mut payload: Value) -> Value {
        payload["route"] = serde_json::json!(crate::creator_nft::action_for_op(op).unwrap());
        payload[crate::fee::PAYLOAD_KEY] = serde_json::json!(crate::fee::FIXED_NETWORK_FEE_ANTS);
        payload
    }

    #[test]
    fn creator_nft_purchases_need_the_whole_price_and_move_anet_like_ant_buy() {
        use crate::creator_nft::{Context, CreatorNftRegistry, CREATOR_NFT_ACTIVATION_HEIGHT};
        use serde_json::json;

        let anyone = |_: &str| -> anyhow::Result<()> { Ok(()) };
        let cx = Context {
            chain_id: crate::fee::TEST_CHAIN,
            height: CREATOR_NFT_ACTIVATION_HEIGHT,
            at_ms: 1_800_000_000_000,
            identity: &anyone,
            eligible: &anyone,
        };
        let mut reg = CreatorNftRegistry::default();
        let mut run = |op: &str, payload: Value, signer: &str| {
            let prepared = reg
                .prepare(op, &cnft_payload(op, payload), signer, &cx)
                .unwrap();
            reg.commit(prepared.clone());
            prepared
        };
        let mint = json!({"content_hash": "ab".repeat(32), "metadata_hash": "cd".repeat(32), "royalty_bps": 1_000});
        let id = run("mint", mint, CNFT_A).token_id;
        run("transfer", json!({"token_id": id, "to": CNFT_S}), CNFT_A);
        run(
            "list",
            json!({"token_id": id, "price_ants": 100_000}),
            CNFT_S,
        );
        let buy = reg
            .prepare(
                "buy",
                &cnft_payload("buy", json!({"token_id": id, "price_ants": 100_000})),
                CNFT_B,
                &cx,
            )
            .unwrap();

        // The buyer's network fee is already debited when the purchase runs.
        let fee = crate::fee::FIXED_NETWORK_FEE_ANTS;
        let accounts = |buyer_ants: u64| {
            HashMap::from([
                (CNFT_B.to_owned(), account_with_balance(CNFT_B, buyer_ants)),
                (CNFT_A.to_owned(), account_with_balance(CNFT_A, 7)),
            ])
        };
        let none = |_: &str| -> anyhow::Result<u64> { Ok(0) };
        let queued_one = |wallet: &str| -> anyhow::Result<u64> { Ok(u64::from(wallet == CNFT_B)) };
        let unlocked = |_: &str| 0;

        let short =
            super::stage_creator_nft_payments(&accounts(99_999), &buy, &none, &unlocked, fee)
                .unwrap_err();
        assert_eq!(
            short.to_string(),
            format!("insufficient ANET balance: buying {id} needs 100000 ANTS plus the 25000 ANTS network fee beyond your queued transfers")
        );
        assert!(
            super::stage_creator_nft_payments(
                &accounts(100_000),
                &buy,
                &queued_one,
                &unlocked,
                fee
            )
            .is_err(),
            "ANET committed to queued transfers cannot pay"
        );

        let touched =
            super::stage_creator_nft_payments(&accounts(100_000), &buy, &none, &unlocked, fee)
                .unwrap();
        assert_eq!(touched[CNFT_B].ants_balance, 0);
        assert_eq!(touched[CNFT_B].activated_ants, 0);
        assert_eq!(
            touched[CNFT_S].ants_balance, 90_000,
            "the seller gets price - royalty"
        );
        assert_eq!(
            touched[CNFT_A].ants_balance,
            7 + 10_000,
            "the creator gets the 10% royalty"
        );
        let total: u64 = touched.values().map(|account| account.ants_balance).sum();
        assert_eq!(total, 100_000 + 7, "a sale moves ANET, never creates it");

        // Exactly the `.ant` mechanics: the same staging rejects the same shortfall.
        let ant_sale = [crate::domain::Payment {
            from: CNFT_B.into(),
            to: CNFT_S.into(),
            amount_ants: 100_000,
        }];
        let err =
            super::stage_payments(&accounts(99_999), &ant_sale, &none, &unlocked).unwrap_err();
        assert!(err
            .to_string()
            .contains("needs 100000 ANTS beyond your queued transfers"));
        // AIP-2: coins still vesting cannot pay.
        let vesting = |_: &str| 1;
        let err =
            super::stage_payments(&accounts(100_000), &ant_sale, &none, &vesting).unwrap_err();
        assert!(
            err.to_string().contains("only unlocked ANET can pay"),
            "{err}"
        );
    }

    fn account_with_balance(address: &str, ants: u64) -> AccountState {
        AccountState {
            address: address.to_owned(),
            ants_balance: ants,
            activated_ants: ants,
            total_activated_ants: ants,
            sessions: 1_000,
            asset_balances: HashMap::new(),
        }
    }

    #[test]
    fn creator_nfts_persist_with_their_blocks_and_rebuild_identically() {
        use crate::{
            creator_nft::{self, CreatorNftRegistry, CREATOR_NFT_ACTIVATION_HEIGHT as ACT},
            events::ChainEvent,
            fee::{self, TEST_CHAIN},
            nft_identity::{self, IdentityRegistry},
            transaction::sign_action_for_test,
        };
        use serde_json::json;

        let at = |height: u64| {
            Utc.timestamp_millis_opt(1_800_000_000_000 + height as i64 * 1_000)
                .unwrap()
        };
        let claim = sign_action_for_test(
            CNFT_KEY_A,
            nft_identity::CLAIM_ACTION,
            1,
            at(0),
            TEST_CHAIN,
            json!({
                "route": nft_identity::CLAIM_ACTION,
                "identity_id": nft_identity::identity_id_for(CNFT_A),
                "owner": CNFT_A,
                "metadata_hash": "ab".repeat(32),
                "artwork_hash": "cd".repeat(32),
            }),
        );
        let identity_record = IdentityRegistry::default()
            .prepare(&claim, TEST_CHAIN)
            .unwrap();
        // What the producer holds once the identity block (height 11) is sealed.
        let mut identities = IdentityRegistry::default();
        identities.insert(&identity_record, Some(11), Some("sealed"));

        let mut live = CreatorNftRegistry::default();
        let mut seal = |key: &str,
                        nonce: u64,
                        op: &str,
                        payload: Value,
                        height: u64|
         -> Vec<ChainEvent> {
            let action = creator_nft::action_for_op(op).unwrap();
            let payload = cnft_payload(op, payload);
            let auth =
                sign_action_for_test(key, action, nonce, at(height), TEST_CHAIN, payload.clone());
            let identity = |wallet: &str| creator_nft::check_identity(&identities, wallet, height);
            let anyone = |_: &str| -> anyhow::Result<()> { Ok(()) };
            let cx = creator_nft::Context {
                chain_id: TEST_CHAIN,
                height,
                at_ms: at(height).timestamp_millis(),
                identity: &identity,
                eligible: &anyone,
            };
            let prepared = live.prepare(op, &payload, &auth.wallet, &cx).unwrap();
            let event = creator_nft::sealed_event(&prepared, &auth).unwrap();
            live.commit(prepared);
            vec![event, fee::event(&auth.wallet, action, &auth)]
        };
        let art = |byte: u8| json!({"content_hash": format!("{byte:02x}").repeat(32), "metadata_hash": "ee".repeat(32), "royalty_bps": 500});
        let first = creator_nft::token_id_for(CNFT_A, &"01".repeat(32));
        let second = creator_nft::token_id_for(CNFT_A, &"02".repeat(32));
        let mut sealed_events = vec![(0, Vec::new()), (11, vec![identity_record.clone()])];
        sealed_events.push((ACT, seal(CNFT_KEY_A, 1, "mint", art(1), ACT)));
        let mut listed = seal(
            CNFT_KEY_A,
            1,
            "list",
            json!({"token_id": first, "price_ants": 50_000}),
            ACT + 1,
        );
        listed.extend(seal(CNFT_KEY_A, 2, "mint", art(2), ACT + 1));
        sealed_events.push((ACT + 1, listed));
        let mut sold = seal(
            CNFT_KEY_B,
            1,
            "buy",
            json!({"token_id": first, "price_ants": 50_000}),
            ACT + 2,
        );
        sold.extend(seal(
            CNFT_KEY_A,
            1,
            "transfer",
            json!({"token_id": second, "to": CNFT_B}),
            ACT + 2,
        ));
        sealed_events.push((ACT + 2, sold));

        let mut blocks: Vec<Block> = Vec::new();
        for (height, events) in sealed_events {
            let previous = blocks
                .last()
                .map_or("GENESIS".to_owned(), |block| block.hash.clone());
            let start = at(height);
            blocks.push(
                Block::new(
                    height,
                    start,
                    start + chrono::Duration::milliseconds(500),
                    previous,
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
                .unwrap(),
            );
        }
        // Stored and loaded exactly as `db::store_block_and_update_tip` / `db::load_chain_blocks` do.
        let stored: Vec<Block> = blocks
            .iter()
            .map(|block| serde_json::from_value(serde_json::to_value(block).unwrap()).unwrap())
            .collect();
        validate_block_sequence(&stored, TEST_CHAIN)
            .expect("startup validation of the stored chain");

        let identities = super::rebuild_nft_identities_from_blocks(&stored, TEST_CHAIN).unwrap();
        let rebuilt =
            super::rebuild_creator_nfts_from_blocks(&stored, TEST_CHAIN, &identities).unwrap();
        assert_eq!(rebuilt, live);
        assert_eq!(rebuilt.view(&first).unwrap().owner, CNFT_B);
        assert_eq!(rebuilt.view(&first).unwrap().last_sale_ants, Some(50_000));
        assert_eq!(rebuilt.view(&second).unwrap().owner, CNFT_B);
        let nonces = SealedActionNonces::from_blocks(&stored);
        assert!(nonces.check(CNFT_A, "cnft_mint", 2).is_err());
        assert!(nonces.check(CNFT_A, "cnft_mint", 3).is_ok());
        assert!(nonces.check(CNFT_B, "cnft_buy", 1).is_err());

        // No Creator NFT operation below the activation height, on any node.
        let mint = &blocks[2].events;
        let early = Block::new(
            ACT - 1,
            at(ACT - 1),
            at(ACT),
            "x".to_owned(),
            Vec::new(),
            0,
            Vec::new(),
            None,
            mint.clone(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        )
        .unwrap();
        let err = super::validate_amendment_rules(TEST_CHAIN, &early).unwrap_err();
        assert!(
            err.to_string().contains("before Creator NFTs activate"),
            "{err}"
        );

        // A creator whose identity is sealed in the mint's own block is refused on rebuild.
        let mut same_block = stored[..1].to_vec();
        let mut events = vec![identity_record];
        events.extend(mint.iter().cloned());
        same_block.push(
            Block::new(
                ACT,
                at(ACT),
                at(ACT + 1),
                stored[0].hash.clone(),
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
            .unwrap(),
        );
        let identities =
            super::rebuild_nft_identities_from_blocks(&same_block, TEST_CHAIN).unwrap();
        let err = super::rebuild_creator_nfts_from_blocks(&same_block, TEST_CHAIN, &identities)
            .unwrap_err();
        assert!(format!("{err:#}").contains("not sealed yet"), "{err:#}");
    }

    /// White Paper v6.0 (owner directive §6): the economic scenarios A to F,
    /// on the producer's block building and a follower that re-verifies
    /// every block with AIP-2 (vesting), AIP-4 (attribution) and AIP-5.
    mod v6_scenarios {
        use super::*;
        use crate::activation::{ANTS_PER_ANET as ANET, LAUNCH_REWARD_ANTS, VESTING_CLIFF_MS};
        use crate::state::{
            apply_block, compute_validators_from_accounts, empty_account_state,
            one_way_bridge_in_active, post_states,
        };
        use anyhow::Result;

        const CHAIN: &str = vesting::TEST_CHAIN;
        const KEY_D: &str = "5a5edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3";
        /// Rewards of 25,000 sessions: the first quarter is 101 ANET.
        const MINED: u64 = 404 * ANET;
        /// Harness blocks (10 s) past the six-month cliff; unlock times
        /// round up to 00:00 UTC, so two days more.
        const CLIFF_BLOCKS: u64 = (VESTING_CLIFF_MS as u64 / 1_000 + 2 * 86_400) / 10;

        fn producer() -> Producer {
            let mut producer = Producer::new(CHAIN);
            producer.follower = LedgerVerifier::new(CHAIN).with_aip4_height(Some(0));
            producer.height = vesting::TEST_HEIGHT;
            producer
        }

        fn pay(key: &str, to: &str, ants: u64, nonce: u64) -> Transaction {
            sign_transfer_for_test(key, to, ants, FEE, nonce, CHAIN)
        }

        /// What a follower says of the block a producer would seal from its
        /// queue and records as they are, skipping its own checks.
        fn verdict(producer: &Producer) -> Result<()> {
            let at = producer.at();
            let mut block = Block::new(
                producer.height,
                at,
                at + chrono::Duration::seconds(2),
                "linked-by-caller".to_owned(),
                producer.mempool.clone(),
                producer.activated,
                Vec::new(),
                None,
                producer.events.clone(),
                HashMap::new(),
                HashMap::new(),
                producer.tokens.clone(),
                Vec::new(),
                Vec::new(),
                String::new(),
                String::new(),
            )?;
            let mut next = producer.accounts.clone();
            apply_block(&mut next, &block, &producer.fees)?;
            block.account_state_changes =
                post_states(&producer.sealed, &next, &block, &producer.fees);
            producer
                .follower
                .clone_for_test()
                .apply(producer.position, &block)
                .map(|_| ())
        }

        fn refused(producer: &Producer, expected: &str) {
            let error = format!("{:#}", verdict(producer).expect_err(expected));
            assert!(error.contains(expected), "{expected}: {error}");
        }

        fn locked(producer: &Producer, address: &str) -> u64 {
            producer
                .follower
                .unlocks(address, 0, u64::MAX)
                .map_or(0, |unlocks| vesting::sum(&unlocks))
        }

        /// A miner whose first quarter (101 ANET) has unlocked.
        fn unlocked_miner() -> (Producer, String) {
            let miner = wallet(KEY_A);
            let mut producer = producer();
            producer.activate(&miner, 25_000, MINED);
            producer.seal(&[]);
            producer.height += CLIFF_BLOCKS;
            (producer, miner)
        }

        #[test]
        fn a_an_outside_investor_receives_holds_and_sends_circulating_anet() {
            let (mut producer, _) = unlocked_miner();
            // X: an ANET Core wallet, no mining account, no sessions.
            let (x, y) = (wallet(KEY_B), wallet(KEY_C));
            producer.mempool = vec![pay(KEY_A, &x, 100 * ANET, 1)];
            producer.seal(&[]);
            producer.mempool = vec![pay(KEY_B, &y, 40 * ANET, 1)];
            producer.seal(&[]);
            let investor = &producer.accounts[&x];
            assert_eq!((investor.sessions, investor.total_activated_ants), (0, 0));
            assert_eq!(
                investor.ants_balance,
                60 * ANET - FEE,
                "the network fee applies"
            );
            assert_eq!(producer.accounts[&y].ants_balance, 40 * ANET);
            let total: u64 = producer.accounts.values().map(|a| a.ants_balance).sum();
            assert_eq!(total, MINED, "transfers and fees mint nothing");
            let validators = compute_validators_from_accounts(&producer.accounts);
            assert!(!validators.contains(&x) && !validators.contains(&y));
        }

        #[test]
        fn b_a_miner_with_500_sessions_cannot_activate_its_rewards() {
            // Its rewards stay in the Web2 ledger: a block that activates
            // them is refused, whichever wallet or software holds the key.
            // Vesting depends only on sealed activation times, so importing
            // the wallet into ANET Core changes nothing.
            let h = wallet(KEY_D);
            let mut early = producer();
            early.activate(&h, 500, 500 * LAUNCH_REWARD_ANTS);
            refused(&early, "credits activation to a wallet below 1000 sessions");

            // Circulating ANET it receives is spendable; it stays at 500.
            let (mut producer, miner) = unlocked_miner();
            producer
                .accounts
                .entry(h.clone())
                .or_insert_with(|| empty_account_state(h.clone()))
                .sessions = 500;
            producer.mempool = vec![pay(KEY_A, &h, 10 * ANET, 1)];
            producer.seal(&[]);
            producer.mempool = vec![pay(KEY_D, &miner, 5 * ANET, 1)];
            producer.seal(&[]);
            let account = &producer.accounts[&h];
            assert_eq!(account.sessions, 500);
            assert_eq!(account.total_activated_ants, 0);
            assert_eq!(account.ants_balance, 5 * ANET - FEE);
        }

        #[test]
        fn c_a_miner_at_1000_sessions_vests_once() {
            let (m, x, e) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
            let mut producer = producer();
            producer.activate(&m, 1_000, CREDIT);
            producer.activate(&e, 1_000, CREDIT);
            producer.seal(&[]);
            assert_eq!(locked(&producer, &m), CREDIT);

            // Before the cliff its coins go only to a wallet with 1,000 sessions.
            producer.mempool = vec![pay(KEY_A, &x, ANET, 1)];
            refused(&producer, &format!("locked ANTS to {x}"));
            producer.mempool = vec![pay(KEY_A, &e, ANET, 1)];
            producer.seal(&[]);

            // Its 1,000 sessions are fully credited: no second activation.
            producer.activate(&m, 1_000, LAUNCH_REWARD_ANTS);
            refused(
                &producer,
                "credits more than the maximum per-session reward",
            );
            producer.events.clear();
            producer.activated = 0;
            producer.accounts = producer.sealed.clone();

            // After the cliff its first quarter goes anywhere, nothing more.
            producer.height += CLIFF_BLOCKS;
            producer.mempool = vec![pay(KEY_A, &x, 10 * ANET, 2)];
            producer.seal(&[]);
            producer.mempool = vec![pay(KEY_A, &x, 10 * ANET, 3)];
            refused(&producer, &format!("locked ANTS to {x}"));
            assert_eq!(producer.accounts[&x].ants_balance, 10 * ANET);
        }

        #[test]
        fn d_coins_at_an_existing_wallet_stay_with_its_keys() {
            // Retiring the Migration Wallet feature moves nothing: a wallet
            // that received settled coins spends them with its own key.
            let (mut producer, _) = unlocked_miner();
            let (w, y) = (wallet(KEY_D), wallet(KEY_C));
            producer.mempool = vec![pay(KEY_A, &w, 50 * ANET, 1)];
            producer.seal(&[]);
            producer.mempool = vec![pay(KEY_D, &y, 20 * ANET, 1)];
            producer.seal(&[]);
            assert_eq!(producer.accounts[&w].ants_balance, 30 * ANET - FEE);

            // No other key spends them.
            let mut forged = pay(KEY_D, &y, ANET, 2);
            forged.signature = pay(KEY_B, &y, ANET, 2).signature;
            producer.mempool = vec![forged];
            refused(
                &producer,
                "signature recovery does not match transaction sender",
            );
        }

        #[test]
        fn e_purchased_wanet_never_becomes_native_anet() {
            assert!(
                one_way_bridge_in_active(),
                "the one-way bridge has no switch"
            );
            let x = wallet(KEY_B);
            let mut producer = producer();
            producer
                .accounts
                .entry(BRIDGE_TREASURY_ADDRESS.to_owned())
                .or_insert_with(|| empty_account_state(BRIDGE_TREASURY_ADDRESS.to_owned()))
                .ants_balance = 100 * ANET + crate::transaction::MIN_FEE_ANTS;
            producer.mempool = vec![Transaction {
                tx_type: "bridge_credit".to_owned(),
                from: BRIDGE_TREASURY_ADDRESS.to_owned(),
                to: x.clone(),
                amount_ants: 100 * ANET,
                fee_ants: crate::transaction::MIN_FEE_ANTS,
                nonce: 0,
                memo: format!("{BRIDGE_CREDIT_MEMO_PREFIX}0xabc"),
                timestamp: Utc::now(),
                chain_id: CHAIN.to_owned(),
                payload: serde_json::json!({}),
                signature: String::new(),
                tx_hash: String::new(),
            }];
            refused(&producer, "one-way bridge");
        }

        #[test]
        fn f_a_mixed_balance_spends_only_its_circulating_part() {
            let (mut producer, _) = unlocked_miner();
            let (n, x) = (wallet(KEY_C), wallet(KEY_B));
            // N's own rewards activate now, locked for six months; it also
            // receives 100 circulating ANET.
            producer.activate(&n, 1_000, CREDIT);
            producer.mempool = vec![pay(KEY_A, &n, 100 * ANET, 1)];
            producer.seal(&[]);
            assert_eq!(locked(&producer, &n), CREDIT);

            // 100 ANET plus the fee is more than its circulating part.
            producer.mempool = vec![pay(KEY_C, &x, 100 * ANET, 1)];
            refused(&producer, &format!("moves {FEE} locked ANTS to {x}"));
            // The fee comes out of the circulating part first.
            producer.mempool = vec![pay(KEY_C, &x, 100 * ANET - FEE, 1)];
            producer.seal(&[]);
            assert_eq!(producer.accounts[&n].ants_balance, CREDIT);
            assert_eq!(
                locked(&producer, &n),
                CREDIT,
                "its mining rewards stay locked"
            );
            assert_eq!(producer.accounts[&x].ants_balance, 100 * ANET - FEE);
        }
    }
}
