mod desktop;

use std::{net::SocketAddr, path::Path, path::PathBuf, sync::Arc};

use anet_private_mainnet::{
    activation, archive, authority, block, consensus, consensus_enabled, db, follower, restore,
    rpc, state, sync, validator_set, wallet_cli,
};

use anyhow::{Context, Result};
use chrono::Utc;
use clap::{CommandFactory, Parser};
use tokio::sync::RwLock;
use tokio::time::{self, Duration};

#[derive(Debug, Parser)]
#[command(
    author,
    version,
    about = "ANTS Mainnet node with Genesis Activation",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[arg(long)]
    init_genesis: bool,

    #[arg(long)]
    start_node: bool,

    #[arg(long)]
    bootstrap: bool,

    #[arg(long)]
    genesis_path: Option<PathBuf>,

    #[arg(long)]
    chain_path: Option<PathBuf>,

    #[arg(long)]
    bind: Option<String>,

    #[arg(long)]
    epoch_seconds: Option<u64>,

    /// Print the address of the key in `ANET_BLOCK_SIGNING_KEY` and exit, to
    /// check a producer or successor key before using it.
    #[arg(long)]
    print_producer_address: bool,

    /// Create a post-quantum (SLH-DSA-SHA2-128s) block key in a new file readable only by its
    /// owner, print its public key and exit. Point `ANET_BLOCK_PQ_SIGNING_KEY_FILE` at the file.
    #[arg(long)]
    new_pq_block_key: Option<PathBuf>,

    /// Print the public key of the post-quantum block key and exit.
    #[arg(long)]
    print_pq_block_key: bool,

    /// Rebuild a producer's chain database from a downloaded history (the
    /// public `chain-archive` release): every block is verified with the
    /// follower rules, then all are written in one transaction into an empty
    /// database. The producer's genesis configuration comes from the genesis
    /// path or, when that is empty, from the archive.
    #[arg(long)]
    restore_from: Option<PathBuf>,

    /// Phase 0 (decentralization): run as a standalone read-only chain
    /// verifier against the given peer node base URL (e.g.
    /// `https://explorer.a-network.net`). Independently re-verifies the full
    /// hash chain and every transaction signature; never touches a database.
    #[arg(long)]
    verify_peer: Option<String>,

    /// With `--verify-peer`, assert the peer reports exactly this chain id.
    #[arg(long)]
    expect_chain_id: Option<String>,

    /// With `--verify-peer`, run a single pass and exit instead of polling.
    #[arg(long)]
    verify_once: bool,

    /// Decentralization: run as a persistent FOLLOWER node against one or more
    /// comma-separated peer base URLs (the producer or other followers, e.g.
    /// `https://explorer.a-network.net`). Performs Bitcoin-style Initial Block
    /// Download, re-verifies every block (hash chain, signatures, ledger and
    /// ANRC-20 invariants), and persists the verified chain to a local
    /// embedded store. Needs no PostgreSQL and no genesis seed. A follower only
    /// verifies and follows — it never produces blocks and cannot mint.
    #[arg(long)]
    follow_peer: Option<String>,

    /// With `--follow-peer`, serve the verified replica read-only on this
    /// address (e.g. `127.0.0.1:9090`) so other computers can sync from it.
    /// Defaults to `ANET_FOLLOWER_RPC_BIND`; disabled when unset.
    #[arg(long)]
    rpc_bind: Option<String>,

    /// Local directory for the follower's verified chain replica. Defaults to
    /// `ANET_FOLLOWER_STORE`, else `./anet-follower-store`.
    #[arg(long)]
    follower_store: Option<String>,

    /// With `--follow-peer`, run a single sync pass and exit instead of
    /// continuously following the tip.
    #[arg(long)]
    follow_once: bool,

    // Command-line wallet (docs/CLI_WALLET.md); it starts no node.
    #[command(subcommand)]
    wallet: Option<wallet_cli::Command>,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Wallet commands skip the node's .env, logging and safety checks. The
    // binary named `anet-cli` offers only them.
    if wallet_cli::invoked_as_anet_cli() {
        return wallet_cli::run(wallet_cli::AnetCli::parse().command).await;
    }
    let cli = Cli::parse();
    if let Some(command) = cli.wallet {
        return wallet_cli::run(command).await;
    }
    // Like bitcoind: with no arguments the binary runs a mainnet node.
    let desktop = std::env::args_os().len() == 1;

    dotenvy::dotenv().ok();
    init_tracing(if desktop {
        desktop::LOG_FILTER
    } else {
        "info,anet_private_mainnet=info"
    });
    validate_production_safety_flags()?;
    if desktop {
        return desktop::run(Duration::from_secs(verify_interval_seconds())).await;
    }

    if cli.print_producer_address {
        let address = block::producer_address()
            .ok_or_else(|| anyhow::anyhow!("ANET_BLOCK_SIGNING_KEY is unset or not a valid key"))?;
        println!("{address}");
        return Ok(());
    }
    if let Some(path) = &cli.new_pq_block_key {
        println!("{}", anet_private_mainnet::pq::write_new_key(path)?);
        return Ok(());
    }
    if cli.print_pq_block_key {
        let key = anet_private_mainnet::pq::signing_key().ok_or_else(|| {
            anyhow::anyhow!("no post-quantum block key (ANET_BLOCK_PQ_SIGNING_KEY or ANET_BLOCK_PQ_SIGNING_KEY_FILE)")
        })?;
        println!("{}", anet_private_mainnet::pq::public_key_hex(key));
        return Ok(());
    }

    // A node follows another chain only when told to.
    let expect_chain_id = Some(
        cli.expect_chain_id
            .clone()
            .unwrap_or_else(|| authority::MAINNET_CHAIN_ID.to_owned()),
    );

    // Phase 0: standalone chain verifier. Handled before the node-mode check so
    // it needs none of init_genesis/start_node/bootstrap and no database.
    if let Some(peer) = cli.verify_peer.clone() {
        let interval = Duration::from_secs(verify_interval_seconds());
        return sync::run_verifier(peer, expect_chain_id, interval, cli.verify_once).await;
    }

    // Decentralization: persistent follower node. Like the verifier, handled
    // before node-mode so it needs no genesis/database — the same binary runs
    // as a read-only replica on a server, laptop, or phone (Termux).
    if let Some(peers) = cli.follow_peer.clone() {
        let store_path = cli
            .follower_store
            .clone()
            .or_else(|| std::env::var("ANET_FOLLOWER_STORE").ok())
            .unwrap_or_else(|| "anet-follower-store".to_owned());
        let rpc_bind = cli
            .rpc_bind
            .clone()
            .or_else(|| std::env::var("ANET_FOLLOWER_RPC_BIND").ok())
            .filter(|value| !value.trim().is_empty())
            .map(|value| value.trim().parse())
            .transpose()
            .context("invalid --rpc-bind address")?;
        return follower::run(follower::FollowerConfig {
            peers: peers
                .split(',')
                .map(|peer| peer.trim().trim_end_matches('/').to_owned())
                .filter(|peer| !peer.is_empty())
                .collect(),
            expect_chain_id,
            store_path: PathBuf::from(store_path),
            interval: Duration::from_secs(verify_interval_seconds()),
            once: cli.follow_once,
            rpc_bind,
            producer: std::env::var("ANET_PRODUCER_ADDRESS")
                .ok()
                .map(|value| value.trim().to_uppercase())
                .filter(|value| !value.is_empty()),
            archive_url: archive::url_from_env(),
            max_peers: follower::MAX_PEERS,
        })
        .await;
    }

    if !cli.init_genesis && !cli.start_node && !cli.bootstrap && cli.restore_from.is_none() {
        Cli::command().print_help()?;
        println!();
        return Ok(());
    }

    let genesis_path = resolve_path(cli.genesis_path, "ANET_GENESIS_PATH", "config/genesis.json");
    let chain_path = resolve_path(cli.chain_path, "ANET_CHAIN_PATH", "data/chain.json");

    if let Some(dir) = cli.restore_from.as_deref() {
        return restore::run(dir, &genesis_path).await;
    }

    let mut genesis = None;

    if cli.init_genesis {
        let generated = activate_new_genesis(&genesis_path).await?;
        tracing::info!(path = %genesis_path.display(), accounts = generated.accounts.len(), "completed Genesis Activation from the Ant Ledger");
        genesis = Some(generated);
    }

    if cli.bootstrap {
        let loaded = match genesis.clone() {
            Some(genesis) => genesis,
            None if genesis_path.exists() => load_genesis_config(&genesis_path)?,
            None => activate_new_genesis(&genesis_path).await?,
        };
        let loaded = migrate_genesis_chain_id_if_needed(loaded, &genesis_path)?;
        state::bootstrap_chain_store(&loaded, &chain_path).await?;
        tracing::info!("loaded PostgreSQL chain storage");
        genesis = Some(loaded);
    }

    if cli.start_node {
        let loaded = match genesis {
            Some(genesis) => genesis,
            None if genesis_path.exists() => load_genesis_config(&genesis_path)?,
            None => activate_new_genesis(&genesis_path).await?,
        };
        let loaded = migrate_genesis_chain_id_if_needed(loaded, &genesis_path)?;

        let epoch_seconds = resolve_epoch_seconds(cli.epoch_seconds)?;

        let mut node_state = state::NodeState::from_genesis(
            loaded,
            genesis_path.clone(),
            chain_path.clone(),
            epoch_seconds,
        )
        .await?;
        match load_postgres_sync_data().await {
            Ok((activated_accounts, validators)) => {
                let sync = node_state.sync_activated_accounts(activated_accounts)?;
                node_state.mark_web2_sync_success();
                if sync.accounts_updated > 0 {
                    tracing::info!(
                        accounts_updated = sync.accounts_updated,
                        credited_ants = sync.credited_ants,
                        "applied startup Web2 activation sync"
                    );
                }
                if !validators.is_empty() {
                    node_state.replace_validators(validators);
                } else {
                    tracing::warn!("no eligible validators were returned by PostgreSQL");
                }
            }
            Err(error) => {
                node_state.mark_web2_sync_failure(error.to_string());
                tracing::warn!(
                    ?error,
                    "postgres sync unavailable; starting from local activated snapshot"
                );
            }
        }

        // Bootstrap validators (Satoshi-mode).
        //
        // Before any organic account crosses MIN_SESSIONS_FOR_ANET, the
        // deterministic on-chain validator-selection rule would return an
        // empty set and block production would halt. To mirror Bitcoin's
        // earliest era — where Satoshi mined the first ~14k blocks largely
        // alone, with no governance vote to enable him — we admit a small
        // set of bootstrap seats into the on-chain accounts map at exactly
        // MIN_SESSIONS_FOR_ANET sessions. They then qualify under the same
        // rule everyone else does. The seats sunset automatically: as soon
        // as 21 organic validators reach the quorum threshold, bootstrap
        // seats fall out of the top-N and stop signing. The seats are
        // compiled for a published chain (AIP-3 §2.1); a devnet reads
        // ANET_BOOTSTRAP_VALIDATORS.
        let bootstrap_validators = validator_set::bootstrap_seats(&node_state.chain_id);
        if !bootstrap_validators.is_empty() {
            let seeded = node_state.seed_bootstrap_validators(&bootstrap_validators);
            tracing::info!(
                configured = bootstrap_validators.len(),
                seeded,
                "bootstrap validators seeded (Satoshi-mode); will sunset automatically when organic validators surpass them"
            );
        }

        let shared_state = Arc::new(RwLock::new(node_state));
        tokio::spawn(state::keep_chain_db_connected(shared_state.clone()));
        if consensus_enabled() {
            let consensus_state = shared_state.clone();
            tokio::spawn(async move {
                if let Err(error) = consensus::run_consensus(consensus_state, epoch_seconds).await {
                    tracing::error!(?error, "consensus loop exited");
                }
            });
            tracing::info!("consensus loop enabled");
        } else {
            tracing::warn!("consensus loop disabled by ANET_ENABLE_CONSENSUS=false");
        }

        // The Web2 activation sync + on-chain session-progress commitment only
        // produce *pending* state that the consensus loop seals into blocks.
        // A node that is not the active producer (consensus disabled) can never
        // seal them, so running this loop there is pure wasted work — and on a
        // shared PostgreSQL it doubles the load of the heavy activation/metrics
        // queries, starving the producer's own reads (the dashboard soft-
        // timeouts). Gate the loop on consensus so only the sole producer
        // queries Web2; a standby node should run as a read-only follower
        // (`--follow-peer`) instead.
        if consensus_enabled() {
            if let Some(sync_interval_seconds) = sync_interval_seconds()? {
                let sync_state = shared_state.clone();
                let session_commit_interval = session_commit_interval_seconds();
                let bootstrap = bootstrap_validators;
                tokio::spawn(async move {
                    let mut interval = time::interval(Duration::from_secs(sync_interval_seconds));
                    interval.tick().await;
                    let mut last_session_commit: Option<std::time::Instant> = None;
                    // Pages through the NFT Identity queue so rows the backend has not
                    // yet marked done can never starve later claims.
                    let mut nft_claim_cursor: i64 = 0;
                    loop {
                        interval.tick().await;
                        match load_postgres_sync_data().await {
                            Ok((activated_accounts, validators)) => {
                                let mut state = sync_state.write().await;
                                match state.sync_activated_accounts(activated_accounts) {
                                    Ok(sync) => {
                                        state.mark_web2_sync_success();
                                        if !validators.is_empty() {
                                            state.replace_validators(validators);
                                        }
                                        if !bootstrap.is_empty() {
                                            state.seed_bootstrap_validators(&bootstrap);
                                        }
                                        if sync.accounts_updated > 0 {
                                            tracing::info!(
                                                accounts_updated = sync.accounts_updated,
                                                credited_ants = sync.credited_ants,
                                                "applied periodic Web2 activation sync"
                                            );
                                        }
                                    }
                                    Err(error) => {
                                        state.mark_web2_sync_failure(error.to_string());
                                        tracing::warn!(
                                            ?error,
                                            "failed to apply periodic Web2 activation sync"
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                let mut state = sync_state.write().await;
                                state.mark_web2_sync_failure(error.to_string());
                                if !bootstrap.is_empty() {
                                    state.seed_bootstrap_validators(&bootstrap);
                                }
                                tracing::warn!(?error, "failed to load PostgreSQL sync data");
                            }
                        }

                        // NFT Identity claims queued by the backend after a
                        // verified payment (v4.9). Non-fatal: a failure only
                        // delays issuance to the next sync.
                        if sync_state.read().await.amendment_active() {
                            match load_nft_identity_claims(nft_claim_cursor).await {
                                Ok(rows) => {
                                    nft_claim_cursor = match rows.last() {
                                        Some(last) if rows.len() >= 200 => last.id,
                                        _ => 0,
                                    };
                                    let claims: Vec<_> = rows
                                        .into_iter()
                                        .map(|row| (row.identity_id, row.claim))
                                        .collect();
                                    if !claims.is_empty() {
                                        let queued = sync_state
                                            .write()
                                            .await
                                            .queue_nft_identity_claims(claims);
                                        if queued > 0 {
                                            tracing::info!(
                                                queued,
                                                "queued NFT Identity records for sealing"
                                            );
                                        }
                                    }
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        ?error,
                                        "failed to load queued NFT Identity claims"
                                    );
                                }
                            }
                        }

                        // On-chain session-progress commitment ("both" model):
                        // seal a Merkle root over EVERY miner's completed-session
                        // count — including sub-threshold miners — so the full
                        // mining ledger is committed on-chain and independently
                        // provable. Throttled to its own (slower) cadence so it
                        // does not force a new block every sync tick: 6-hour
                        // sessions make a few minutes of commitment latency
                        // irrelevant, and this keeps block production lean
                        // (important for lightweight/mobile followers). Loaded
                        // outside the state lock; mint-neutral; non-fatal on
                        // error so it can never disrupt activation sync.
                        let due = last_session_commit
                            .map(|at| at.elapsed() >= Duration::from_secs(session_commit_interval))
                            .unwrap_or(true);
                        if due {
                            last_session_commit = Some(std::time::Instant::now());
                            match load_session_progress_data().await {
                                Ok(session_entries) => {
                                    let mut state = sync_state.write().await;
                                    if let Some(root) =
                                        state.commit_session_progress(session_entries, Utc::now())
                                    {
                                        tracing::info!(
                                            root = %root,
                                            "sealed on-chain session-progress commitment"
                                        );
                                    }
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        ?error,
                                        "failed to load session progress for on-chain commitment"
                                    );
                                }
                            }
                        }
                    }
                });
            }
        } else {
            tracing::warn!(
                "Web2 activation sync disabled (consensus off); this node will not query PostgreSQL. Run a standby as --follow-peer instead."
            );
        }

        let bind_addr = resolve_bind_addr(cli.bind)?;
        rpc::run_server(shared_state, bind_addr).await?;
    }

    Ok(())
}

fn desired_chain_id() -> String {
    std::env::var("ANET_CHAIN_ID")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| activation::CHAIN_ID.to_owned())
}

/// A new genesis from the Web2 ledger. Never for mainnet, whose genesis was
/// activated in April 2026: a regenerated one would hold different accounts.
async fn activate_new_genesis(genesis_path: &Path) -> Result<activation::GenesisConfig> {
    if desired_chain_id() == authority::MAINNET_CHAIN_ID {
        anyhow::bail!(
            "no genesis configuration at {}: restore the mainnet producer's genesis configuration (SHA-256 {}) there instead of generating a new one",
            genesis_path.display(),
            authority::MAINNET_GENESIS_CONFIG_SHA256
        );
    }
    activation::activate_genesis(genesis_path).await
}

/// The genesis configuration a producer replays every sealed block from. On
/// mainnet only the pinned file is accepted: anything else would rebuild other
/// balances.
fn load_genesis_config(genesis_path: &Path) -> Result<activation::GenesisConfig> {
    if desired_chain_id() == authority::MAINNET_CHAIN_ID {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(genesis_path).with_context(|| {
            format!("failed to read genesis file at {}", genesis_path.display())
        })?;
        let digest = hex::encode(Sha256::digest(&bytes));
        if digest != authority::MAINNET_GENESIS_CONFIG_SHA256 {
            anyhow::bail!(
                "{} is not the mainnet producer's genesis configuration (SHA-256 {digest}, expected {}): restore the pinned file (docs/DEPLOY.md, Recovery)",
                genesis_path.display(),
                authority::MAINNET_GENESIS_CONFIG_SHA256
            );
        }
    }
    activation::load_genesis(genesis_path)
}

fn migrate_genesis_chain_id_if_needed(
    mut genesis: activation::GenesisConfig,
    genesis_path: &Path,
) -> Result<activation::GenesisConfig> {
    let desired_chain_id = desired_chain_id();

    if genesis.chain_id == desired_chain_id {
        return Ok(genesis);
    }

    let previous_chain_id = genesis.chain_id.clone();
    genesis.chain_id = desired_chain_id.clone();
    activation::write_genesis(genesis_path, &genesis)?;
    tracing::warn!(
        previous_chain_id = %previous_chain_id,
        new_chain_id = %desired_chain_id,
        path = %genesis_path.display(),
        "updated persisted genesis chain_id to match private-mainnet configuration"
    );

    Ok(genesis)
}

fn resolve_bind_addr(bind: Option<String>) -> Result<SocketAddr> {
    let default_port = std::env::var("PORT").unwrap_or_else(|_| "8080".to_owned());
    let bind = bind.unwrap_or_else(|| format!("0.0.0.0:{default_port}"));
    bind.parse()
        .with_context(|| format!("failed to parse bind address {bind}"))
}

fn verify_interval_seconds() -> u64 {
    std::env::var("ANET_VERIFY_INTERVAL_SECONDS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .unwrap_or(60)
}

fn resolve_epoch_seconds(epoch_seconds: Option<u64>) -> Result<u64> {
    if let Some(epoch_seconds) = epoch_seconds {
        return validate_epoch_seconds(epoch_seconds);
    }

    let value = std::env::var("ANET_BLOCK_TIME_SECONDS")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("ANET_EPOCH_SECONDS")
                .ok()
                .filter(|value| !value.trim().is_empty())
        });

    match value {
        Some(value) => {
            let parsed = value.parse::<u64>().with_context(|| {
                format!(
                    "failed to parse ANET_BLOCK_TIME_SECONDS or ANET_EPOCH_SECONDS value {value}"
                )
            })?;
            validate_epoch_seconds(parsed)
        }
        None => Ok(consensus::DEFAULT_EPOCH_SECONDS),
    }
}

fn validate_epoch_seconds(epoch_seconds: u64) -> Result<u64> {
    if epoch_seconds == 0 {
        anyhow::bail!("epoch seconds must be greater than zero")
    }
    // Defensive upper bound: prevents i64 cast overflow inside the consensus
    // loop and guarantees the validator never schedules epochs longer than a
    // day (any operator who wants longer should be forced to justify it via a
    // code change, not an env var typo).
    const MAX_EPOCH_SECONDS: u64 = 86_400; // 1 day
    if epoch_seconds > MAX_EPOCH_SECONDS {
        anyhow::bail!("epoch seconds {epoch_seconds} exceeds maximum {MAX_EPOCH_SECONDS} (1 day)")
    }

    Ok(epoch_seconds)
}

fn init_tracing(default_filter: &str) {
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| default_filter.to_owned());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .compact()
        .init();
}

async fn load_postgres_sync_data() -> Result<(Vec<activation::GenesisAccount>, Vec<String>)> {
    // Its own connection: these ledger aggregations scan every mining session
    // and would otherwise hold up the shared connection (block storage,
    // signed-action nonces, account lookups) for most of each sync interval.
    let client = db::connect_fresh().await?;
    let activated_accounts = db::load_genesis_accounts(&client)
        .await?
        .into_iter()
        .map(|row| activation::GenesisAccount {
            address: row.wallet_address,
            ants_balance: row.ants_balance,
            sessions: row.sessions,
            total_activated_ants: row.ants_balance,
        })
        .collect();
    let validators = db::load_eligible_validators(&client).await?;
    Ok((activated_accounts, validators))
}

/// Load every miner's `(wallet, completed_sessions)` for the on-chain
/// session-progress commitment. Lightweight (two columns) and independent of
/// the activation sync, so a failure here never blocks core crediting.
async fn load_session_progress_data() -> Result<Vec<(String, u64)>> {
    let client = db::connect_fresh().await?;
    db::load_all_session_progress(&client).await
}

async fn load_nft_identity_claims(after_id: i64) -> Result<Vec<db::NftIdentityClaimRow>> {
    let client = db::connect_fresh().await?;
    db::load_ready_nft_identity_claims(&client, after_id).await
}

fn sync_interval_seconds() -> Result<Option<u64>> {
    let raw = std::env::var("ANET_WEB2_SYNC_SECONDS").unwrap_or_else(|_| "60".to_owned());
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Some(60));
    }
    let seconds = trimmed
        .parse::<u64>()
        .with_context(|| format!("failed to parse ANET_WEB2_SYNC_SECONDS={trimmed}"))?;
    if seconds == 0 {
        return Ok(None);
    }
    Ok(Some(seconds))
}

/// Minimum seconds between on-chain session-progress commitments. Defaults to
/// 300 (5 minutes): completed-session counts grow continuously, so committing
/// every Web2 sync (~60s) would force a fresh block every minute. With 6-hour
/// sessions, a few minutes of commitment latency is irrelevant, and the slower
/// cadence keeps block production lean for lightweight/mobile followers. Env
/// `ANET_SESSION_COMMIT_SECONDS`; clamped to at least 60s.
fn session_commit_interval_seconds() -> u64 {
    std::env::var("ANET_SESSION_COMMIT_SECONDS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(300)
        .max(60)
}

fn resolve_path(path: Option<PathBuf>, env_key: &str, default: &str) -> PathBuf {
    path.or_else(|| {
        std::env::var_os(env_key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
    .unwrap_or_else(|| PathBuf::from(default))
}

fn validate_production_safety_flags() -> Result<()> {
    if is_truthy_env("ANET_GENERAL_CONTRACTS_ENABLED") {
        anyhow::bail!(
            "ANET_GENERAL_CONTRACTS_ENABLED cannot activate smart contracts: the current \
             protocol has no general-purpose contract runtime. Activation requires an audited, \
             versioned consensus upgrade at a published block height."
        );
    }

    let environment = std::env::var("ANET_ENV")
        .ok()
        .or_else(|| std::env::var("APP_ENV").ok())
        .or_else(|| std::env::var("ENVIRONMENT").ok())
        .unwrap_or_else(|| "development".to_owned());

    if environment.trim().eq_ignore_ascii_case("production") {
        if is_truthy_env("ANET_ALLOW_ADMIN_NATIVE_MINT") {
            anyhow::bail!(
                "unsafe production config: ANET_ALLOW_ADMIN_NATIVE_MINT must be false in production"
            );
        }
        if is_truthy_env("ANET_ALLOW_INELIGIBLE_WALLET_TEST") {
            anyhow::bail!(
                "unsafe production config: ANET_ALLOW_INELIGIBLE_WALLET_TEST must be false in production"
            );
        }
        if is_truthy_env("ANET_WALLET_MIGRATION_ENABLED") {
            anyhow::bail!(
                "unsafe production config: legacy wallet migration reveals private key material and must remain disabled"
            );
        }
        if is_truthy_env("PGSSL_ACCEPT_INVALID_CERTS") {
            anyhow::bail!(
                "unsafe production config: PGSSL_ACCEPT_INVALID_CERTS must be false in production"
            );
        }
        // Production must verify the PostgreSQL server certificate. Only
        // `verify-ca` and `verify-full` actually verify it; `disable`,
        // `require`, `prefer`, and `allow` either skip TLS or skip
        // certificate verification entirely.
        let ssl_mode = std::env::var("PGSSLMODE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !matches!(ssl_mode.as_str(), "verify-ca" | "verify-full") {
            anyhow::bail!(
                "unsafe production config: PGSSLMODE must be 'verify-ca' or 'verify-full' so the \
                 PostgreSQL server certificate is verified (got '{ssl_mode}'). Provide the CA via \
                 PGSSLROOTCERT_PEM or PGSSLROOTCERT."
            );
        }

        if is_truthy_env("ADMIN_ENDPOINTS_ENABLED") {
            tracing::warn!(
                "ADMIN_ENDPOINTS_ENABLED is true in production; disable it unless temporarily required"
            );
        }
    }

    Ok(())
}

fn is_truthy_env(key: &str) -> bool {
    std::env::var(key)
        .map(|value| {
            let normalized = value.trim().to_ascii_lowercase();
            normalized == "1" || normalized == "true" || normalized == "yes" || normalized == "on"
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::{CommandFactory, Parser};

    #[test]
    fn node_flags_parse_as_before_and_never_mix_with_wallet_commands() {
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from([
            "anet-node",
            "--follow-peer",
            "https://explorer.a-network.net",
            "--rpc-bind",
            "127.0.0.1:9090",
            "--follow-once",
        ])
        .unwrap();
        assert!(cli.wallet.is_none() && cli.follow_once && cli.follow_peer.is_some());
        assert!(Cli::try_parse_from(["anet-node", "--start-node", "wallet", "list"]).is_err());
        assert!(Cli::try_parse_from(["anet-node", "wallet", "list"])
            .unwrap()
            .wallet
            .is_some());
    }

    #[test]
    fn support_commands_parse_like_wallet_commands() {
        for line in [
            "anet-node support",
            "anet-node support donate --btc 0.0005",
            "anet-node support become --name Ana --public --api http://127.0.0.1:9",
            "anet-node support status --wallet-dir w",
            "anet-node support --wallet-dir w claim req-1 f2739c523a74",
            "anet-node support restore anet-supporter:e30",
        ] {
            let cli = Cli::try_parse_from(line.split_whitespace())
                .unwrap_or_else(|error| panic!("{line}: {error}"));
            assert!(
                matches!(cli.wallet, Some(super::wallet_cli::Command::Support(_))),
                "{line}"
            );
        }
        for bad in [
            "anet-node --start-node support",
            "anet-node support donate --sats 1 --btc 1",
            "anet-node support claim req-1",
            "anet-node support restore",
        ] {
            assert!(
                Cli::try_parse_from(bad.split_whitespace()).is_err(),
                "{bad}"
            );
        }
    }
}
