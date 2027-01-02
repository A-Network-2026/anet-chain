//! Follower ("computer") node: an independently operated replica that
//! downloads the canonical chain from one or more peers, re-verifies every
//! block (hash chain, signatures, commitment roots and ledger invariants),
//! keeps it in a local store, and serves it read-only so other computers can
//! sync from it instead of from the operator.
//!
//! A follower never produces blocks and has no code path that credits ANET:
//! running more of them only adds independent verification and replication.

use std::{
    collections::HashMap,
    ffi::OsString,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use axum::{
    extract::{Path as UrlPath, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::{
    archive,
    authority::MAINNET_CHAIN_ID,
    block::Block,
    chain_index::{self, ChainIndex, DailyQuery},
    creator_nft::{self, CreatorNftRegistry},
    domain::{self, DomainRegistry},
    htlc,
    ledger::{LedgerReport, LedgerVerifier},
    state::{AccountState, SyncHead},
    sync::{fetch_head, fetch_range, http_client, verify_block_against_prev, VERIFY_PAGE},
    token::Anrc20TokenView,
    transaction::is_valid_anet_wallet,
    validator_set, vesting,
};

pub const MAX_PEERS: usize = 16;
/// Longest wait before checking a peer that keeps failing again.
const MAX_BACKOFF: Duration = Duration::from_secs(30 * 60);
/// A peer whose head takes longer counts as unreachable for this pass.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const META_CHAIN_ID: &str = "chain_id";
/// Public mainnet nodes: the standby follower, then the producer. Peers that
/// report the same tip are tried in this order, which spares the producer.
pub const MAINNET_PEERS: [&str; 2] = [
    "https://anet-private-mainnet.onrender.com",
    "https://explorer.a-network.net",
];

pub struct FollowerConfig {
    pub peers: Vec<String>,
    pub expect_chain_id: Option<String>,
    pub store_path: PathBuf,
    pub interval: Duration,
    pub once: bool,
    pub rpc_bind: Option<SocketAddr>,
    /// Pinned block producer address (`ANET_PRODUCER_ADDRESS`).
    pub producer: Option<String>,
    /// First sync of an empty mainnet store from this chain archive
    /// (`archive.rs`); `None` syncs from peers only.
    pub archive_url: Option<String>,
    /// Seed discovery (`/network/seeds`) stops at this many peers.
    pub max_peers: usize,
}

impl FollowerConfig {
    /// A mainnet follower with the built-in peers and the chain archive.
    pub fn mainnet(store_path: PathBuf, rpc_bind: SocketAddr) -> Self {
        Self {
            peers: MAINNET_PEERS.map(str::to_owned).to_vec(),
            expect_chain_id: Some(MAINNET_CHAIN_ID.to_owned()),
            store_path,
            interval: Duration::from_secs(60),
            once: false,
            rpc_bind: Some(rpc_bind),
            producer: None,
            archive_url: Some(archive::MAINNET_ARCHIVE_URL.to_owned()),
            max_peers: MAX_PEERS,
        }
    }
}

/// Verified chain replica keyed by contiguous chain position. The tip is
/// always the last stored block, so a crash can never leave a tip record that
/// disagrees with the stored blocks.
pub(crate) struct FollowerStore {
    db: sled::Db,
    blocks: sled::Tree,
    meta: sled::Tree,
}

impl FollowerStore {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let db = sled::open(path)
            .with_context(|| format!("failed to open follower store at {}", path.display()))?;
        let store = Self {
            blocks: db.open_tree("blocks")?,
            meta: db.open_tree("meta")?,
            db,
        };
        store.truncate_after_gap()?;
        Ok(store)
    }

    pub(crate) fn chain_id(&self) -> Result<Option<String>> {
        self.meta
            .get(META_CHAIN_ID)?
            .map(|bytes| String::from_utf8(bytes.to_vec()).context("stored chain id is not UTF-8"))
            .transpose()
    }

    fn set_chain_id(&self, chain_id: &str) -> Result<()> {
        self.meta.insert(META_CHAIN_ID, chain_id.as_bytes())?;
        Ok(())
    }

    pub(crate) fn block_count(&self) -> u64 {
        self.blocks.len() as u64
    }

    pub(crate) fn block(&self, position: u64) -> Result<Option<Block>> {
        self.blocks
            .get(position.to_be_bytes())?
            .map(|bytes| serde_json::from_slice(&bytes).context("stored block is corrupt"))
            .transpose()
    }

    fn blocks(&self, from: u64, to: u64) -> Result<Vec<Block>> {
        self.blocks
            .range(from.to_be_bytes()..=to.to_be_bytes())
            .map(|entry| Ok(serde_json::from_slice(&entry?.1)?))
            .collect()
    }

    /// Persist verified blocks starting at `start` with a single flush.
    pub(crate) fn append(&self, start: u64, blocks: &[Block]) -> Result<()> {
        for (offset, block) in blocks.iter().enumerate() {
            let position = start + offset as u64;
            self.blocks
                .insert(position.to_be_bytes(), serde_json::to_vec(block)?)?;
        }
        self.db.flush()?;
        Ok(())
    }

    fn truncate_from(&self, position: u64) -> Result<()> {
        let keys = self
            .blocks
            .range(position.to_be_bytes()..)
            .keys()
            .collect::<Result<Vec<_>, _>>()?;
        for key in keys {
            self.blocks.remove(key)?;
        }
        self.db.flush()?;
        Ok(())
    }

    /// Positions must be dense from 0; drop anything after the first gap.
    fn truncate_after_gap(&self) -> Result<()> {
        for (expected, key) in self.blocks.iter().keys().enumerate() {
            let key = key?;
            let position = u64::from_be_bytes(
                key.as_ref()
                    .try_into()
                    .map_err(|_| anyhow!("follower store has a malformed block key"))?,
            );
            if position != expected as u64 {
                tracing::warn!(position = expected, "follower store has a gap; truncating");
                return self.truncate_from(expected as u64);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
struct PeerStatus {
    url: String,
    state: &'static str,
    block_count: Option<u64>,
    tip_hash: Option<String>,
    detail: Option<String>,
    checked_at: DateTime<Utc>,
    /// Failed checks in a row.
    #[serde(skip)]
    failures: u32,
}

impl PeerStatus {
    /// After `failures` failed checks in a row, the next waits `interval`
    /// times 2^(failures - 1), at most `MAX_BACKOFF`.
    fn backing_off(&self, interval: Duration) -> bool {
        let wait = interval
            .saturating_mul(1 << self.failures.clamp(1, 16).saturating_sub(1))
            .min(MAX_BACKOFF);
        self.failures > 0
            && (Utc::now() - self.checked_at)
                .to_std()
                .is_ok_and(|elapsed| elapsed < wait)
    }
}

struct Follower {
    store: FollowerStore,
    chain_id: Option<String>,
    expect_chain_id: Option<String>,
    ledger: Option<LedgerVerifier>,
    /// Read index of the blocks the ledger verified (`chain_index`), built
    /// and dropped with it.
    index: ChainIndex,
    tip: Option<Block>,
    peers: Vec<String>,
    peer_status: Vec<PeerStatus>,
    last_sync_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    /// Set by the first successful sync pass. Until then `/health` answers 503,
    /// so a load balancer keeps traffic on a caught-up instance while this one
    /// downloads the chain.
    synced: bool,
    producer: Option<String>,
    seen_signed: bool,
    /// Block count in the chain archive's `head.json`, while it is the best
    /// known size of the network.
    archive_block_count: Option<u64>,
}

type Shared = Arc<RwLock<Follower>>;

impl Follower {
    fn tip_hash(&self) -> String {
        self.tip
            .as_ref()
            .map(|block| block.hash.clone())
            .unwrap_or_else(|| "GENESIS".to_owned())
    }

    /// Re-verify everything already stored (startup and recovery). A block
    /// that no longer verifies is treated as storage corruption: it and every
    /// later block are dropped and re-downloaded from peers.
    fn replay_local(&mut self) -> Result<()> {
        self.chain_id = self.store.chain_id()?;
        self.tip = None;
        self.seen_signed = false;
        self.ledger = self.chain_id.as_deref().map(LedgerVerifier::new);
        self.index = ChainIndex::default();
        let Some(chain_id) = self.chain_id.clone() else {
            if self.store.block_count() > 0 {
                self.store.truncate_from(0)?;
            }
            return Ok(());
        };
        // A malformed post-quantum setting fails every block: stop here rather than drop
        // the store as if it were corrupt.
        crate::pq::rule(&chain_id)?;
        for position in 0..self.store.block_count() {
            let checked = self.store.block(position).and_then(|block| {
                let block = block.ok_or_else(|| anyhow!("block missing"))?;
                self.verify_and_apply(position, &block, &chain_id)?;
                Ok(block)
            });
            match checked {
                Ok(block) => self.tip = Some(block),
                Err(error) => {
                    tracing::error!(
                        position,
                        ?error,
                        "stored block failed re-verification; truncating and re-syncing"
                    );
                    self.store.truncate_from(position)?;
                    return self.replay_local();
                }
            }
        }
        Ok(())
    }

    fn verify_and_apply(&mut self, position: u64, block: &Block, chain_id: &str) -> Result<()> {
        let previous_end = self.tip.as_ref().map(|tip| tip.epoch_end);
        verify_block_against_prev(block, &self.tip_hash(), previous_end, chain_id)?;
        check_producer_signature(
            block,
            chain_id,
            self.producer.as_deref(),
            &mut self.seen_signed,
        )?;
        let ledger = self
            .ledger
            .as_mut()
            .ok_or_else(|| anyhow!("ledger not initialised"))?;
        self.index.apply_verified(ledger, position, block)
    }

    /// Compare a peer's advertised head with the local verified chain.
    fn classify(&self, url: &str, head: &SyncHead) -> PeerStatus {
        let ours = self.store.block_count();
        let mut status = PeerStatus {
            url: url.to_owned(),
            state: "ahead",
            block_count: Some(head.block_count),
            tip_hash: Some(head.tip_hash.clone()),
            detail: None,
            checked_at: Utc::now(),
            failures: 0,
        };
        let expected = self.chain_id.as_ref().or(self.expect_chain_id.as_ref());
        if expected.is_some_and(|chain_id| *chain_id != head.chain_id) {
            status.state = "incompatible";
            status.detail = Some(format!("peer serves chain {}", head.chain_id));
            return status;
        }
        if let Ok(Some(genesis)) = self.store.block(0) {
            if head.block_count > 0 && genesis.hash != head.genesis_hash {
                status.state = "incompatible";
                status.detail = Some("peer has a different genesis block".to_owned());
                return status;
            }
        }
        if head.block_count <= ours {
            let matches = head.block_count == 0
                || matches!(self.store.block(head.block_count - 1), Ok(Some(block)) if block.hash == head.tip_hash);
            status.state = match (matches, head.block_count == ours) {
                (false, _) => "divergent",
                (true, true) => "in_sync",
                (true, false) => "behind",
            };
            if !matches {
                status.detail = Some(format!(
                    "peer tip at position {} differs from the verified chain",
                    head.block_count.saturating_sub(1)
                ));
            }
        }
        status
    }
}

/// With a pinned producer, a signed block must be signed by it, and once a
/// signed block is accepted every later block must be signed as well, so a
/// peer cannot pass off a chain of its own making.
fn check_producer_signature(
    block: &Block,
    chain_id: &str,
    producer: Option<&str>,
    seen_signed: &mut bool,
) -> Result<()> {
    let Some(expected) = producer else {
        return Ok(());
    };
    match block.signed_by(chain_id)? {
        Some(signer) if signer == expected => {
            *seen_signed = true;
            Ok(())
        }
        Some(signer) => bail!(
            "block {} is signed by {signer}, not the pinned producer {expected}",
            block.block_height
        ),
        None if *seen_signed => bail!(
            "block {} is unsigned after signed blocks",
            block.block_height
        ),
        None => Ok(()),
    }
}

/// Entry point for `--follow-peer`.
pub async fn run(config: FollowerConfig) -> Result<()> {
    if config.peers.is_empty() {
        bail!("at least one peer URL is required");
    }
    let store = FollowerStore::open(&config.store_path)?;
    let mut follower = Follower {
        store,
        chain_id: None,
        expect_chain_id: config.expect_chain_id.clone(),
        ledger: None,
        index: ChainIndex::default(),
        tip: None,
        peers: config.peers.clone(),
        peer_status: Vec::new(),
        last_sync_at: None,
        last_error: None,
        synced: false,
        producer: config.producer.clone(),
        seen_signed: false,
        archive_block_count: None,
    };
    follower.replay_local()?;
    if let (Some(expected), Some(stored)) = (&config.expect_chain_id, &follower.chain_id) {
        if expected != stored {
            bail!("follower store holds chain {stored} but {expected} was expected");
        }
    }
    tracing::info!(
        store = %config.store_path.display(),
        verified_blocks = follower.store.block_count(),
        indexed_hashes = follower.index.hash_count(),
        peers = ?follower.peers,
        "follower node starting (read-only replica; never produces blocks)"
    );

    let first_mainnet_sync = follower.store.block_count() == 0
        && config.expect_chain_id.as_deref() == Some(MAINNET_CHAIN_ID);
    let client = http_client()?;
    let shared: Shared = Arc::new(RwLock::new(follower));

    // Listening before any download, so apps and the dashboard can follow
    // the first sync from its first seconds.
    if let Some(bind) = config.rpc_bind {
        let listener = tokio::net::TcpListener::bind(bind)
            .await
            .with_context(|| format!("failed to bind follower RPC on {bind}"))?;
        tracing::info!(%bind, "follower read-only RPC listening");
        let app = rpc_router(shared.clone());
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                tracing::error!(?error, "follower RPC stopped");
            }
        });
    }
    discover_peers(&shared, &client, config.max_peers).await;

    if let Some(url) = config.archive_url.as_deref().filter(|_| first_mainnet_sync) {
        let started = std::time::Instant::now();
        match import_archive(&shared, url, &config.store_path).await {
            Ok(blocks) => tracing::info!(
                blocks,
                seconds = started.elapsed().as_secs(),
                "first sync from the chain archive: every block verified"
            ),
            Err(error) => tracing::warn!(
                error = %format!("{error:#}"),
                verified_blocks = shared.read().await.store.block_count(),
                "chain archive not used to the end; syncing from peers"
            ),
        }
    }

    loop {
        let outcome = sync_pass(&shared, &client, config.interval).await;
        {
            let mut follower = shared.write().await;
            follower.last_sync_at = Some(Utc::now());
            follower.last_error = outcome.as_ref().err().map(|error| format!("{error:#}"));
            follower.synced |= outcome.is_ok();
        }
        match outcome {
            Ok(added) if added > 0 => {
                let follower = shared.read().await;
                tracing::info!(
                    blocks_added = added,
                    block_count = follower.store.block_count(),
                    tip = %follower.tip_hash(),
                    "follower verified and stored new blocks"
                );
            }
            Ok(_) => tracing::debug!("follower up to date"),
            Err(ref error) => {
                tracing::warn!(error = %format!("{error:#}"), "follower sync incomplete; will retry");
                if config.once {
                    return outcome.map(|_| ());
                }
            }
        }
        if config.once {
            return Ok(());
        }
        tokio::time::sleep(config.interval).await;
    }
}

/// Add peers advertised by known peers (`/network/seeds`), up to `max_peers`.
async fn discover_peers(shared: &Shared, client: &reqwest::Client, max_peers: usize) {
    let configured = shared.read().await.peers.clone();
    if configured.len() >= max_peers {
        return;
    }
    for peer in configured {
        let url = format!("{}/network/seeds", peer.trim_end_matches('/'));
        let Ok(response) = client.get(&url).send().await else {
            continue;
        };
        let Ok(seeds) = response.json::<SeedList>().await else {
            continue;
        };
        let mut follower = shared.write().await;
        for seed in seeds.seeds {
            let seed = seed.trim().trim_end_matches('/').to_owned();
            let known = follower
                .peers
                .iter()
                .any(|known| known.trim_end_matches('/') == seed);
            if (seed.starts_with("https://") || seed.starts_with("http://"))
                && !known
                && follower.peers.len() < max_peers
            {
                tracing::info!(peer = %seed, "discovered peer");
                follower.peers.push(seed);
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
struct SeedList {
    #[serde(default)]
    chain_id: String,
    seeds: Vec<String>,
}

/// One pass: classify every peer, then sync from the furthest-ahead peer that
/// serves valid blocks. Returns the number of blocks added.
///
/// Heads are fetched concurrently. While another peer answers, a peer that
/// failed recently is not checked again until its back-off ends, so a dead
/// peer cannot hold up every pass.
async fn sync_pass(shared: &Shared, client: &reqwest::Client, interval: Duration) -> Result<u64> {
    let (peers, previous) = {
        let follower = shared.read().await;
        (follower.peers.clone(), follower.peer_status.clone())
    };
    let others_answer = previous.iter().any(|status| status.state != "unreachable");
    let checks: Vec<_> = peers
        .into_iter()
        .map(|url| {
            let last = previous.iter().find(|status| status.url == url).cloned();
            let skip = others_answer && last.as_ref().is_some_and(|s| s.backing_off(interval));
            let (client, peer) = (client.clone(), url.clone());
            let head = tokio::spawn(async move {
                if skip {
                    return None;
                }
                let head = tokio::time::timeout(HEAD_TIMEOUT, fetch_head(&client, &peer)).await;
                Some(head.unwrap_or_else(|_| Err(anyhow!("no answer within {HEAD_TIMEOUT:?}"))))
            });
            (url, last, head)
        })
        .collect();
    let mut statuses = Vec::new();
    let mut candidates = Vec::new();
    for (url, last, head) in checks {
        match head.await? {
            None => statuses.extend(last),
            Some(Ok(head)) => {
                let status = shared.read().await.classify(&url, &head);
                if status.state == "ahead" {
                    candidates.push((url, head));
                }
                statuses.push(status);
            }
            Some(Err(error)) => statuses.push(PeerStatus {
                url,
                state: "unreachable",
                block_count: None,
                tip_hash: None,
                detail: Some(format!("{error:#}")),
                checked_at: Utc::now(),
                failures: last.map_or(1, |last| last.failures.saturating_add(1)),
            }),
        }
    }
    // Shown while blocks download (target_block_count needs the peers' heads).
    shared.write().await.peer_status = statuses.clone();

    candidates.sort_by(|a, b| b.1.block_count.cmp(&a.1.block_count));
    let mut result = Ok(0);
    let mut synced = false;
    for (url, head) in candidates {
        if synced {
            // Compare the other peers with the tip just verified.
            let status = shared.read().await.classify(&url, &head);
            mark(&mut statuses, &url, status.state, status.detail);
            continue;
        }
        match sync_from(shared, client, &url, &head).await {
            Ok(added) => {
                mark(&mut statuses, &url, "in_sync", None);
                result = Ok(added);
                synced = true;
            }
            Err(error) => {
                tracing::warn!(peer = %url, error = %format!("{error:#}"), "rejected data from peer");
                mark(&mut statuses, &url, "rejected", Some(format!("{error:#}")));
                result = Err(error);
            }
        }
    }
    if !synced && statuses.iter().all(|s| s.state == "unreachable") {
        result = Err(anyhow!("no peer reachable"));
    }
    shared.write().await.peer_status = statuses;
    result
}

fn mark(statuses: &mut [PeerStatus], url: &str, state: &'static str, detail: Option<String>) {
    if let Some(status) = statuses.iter_mut().find(|status| status.url == url) {
        status.state = state;
        status.detail = detail;
    }
}

async fn sync_from(
    shared: &Shared,
    client: &reqwest::Client,
    url: &str,
    head: &SyncHead,
) -> Result<u64> {
    adopt_chain_id(shared, &head.chain_id).await?;
    let mut added = 0_u64;
    loop {
        let next = shared.read().await.store.block_count();
        if next >= head.block_count {
            return Ok(added);
        }
        let to = next
            .saturating_add(VERIFY_PAGE - 1)
            .min(head.block_count - 1);
        let blocks = fetch_range(client, url, next, to).await?;
        if blocks.is_empty() || blocks.len() as u64 > to - next + 1 {
            bail!(
                "peer returned {} blocks for positions {next}..={to}",
                blocks.len()
            );
        }
        added += append_page(shared, next, blocks, &head.genesis_hash).await?;
    }
}

/// An empty store takes the chain id of the peer or archive it syncs from.
async fn adopt_chain_id(shared: &Shared, chain_id: &str) -> Result<()> {
    let mut follower = shared.write().await;
    if follower.chain_id.is_none() {
        follower.store.set_chain_id(chain_id)?;
        follower.chain_id = Some(chain_id.to_owned());
        follower.ledger = Some(LedgerVerifier::new(chain_id));
        follower.index = ChainIndex::default();
    }
    Ok(())
}

/// Verify `blocks` for the positions from `next` on and store the verified
/// ones: the only way blocks enter the store, from a peer or the archive.
/// Returns the number stored, or the first rejection.
async fn append_page(
    shared: &Shared,
    next: u64,
    blocks: Vec<Block>,
    genesis_hash: &str,
) -> Result<u64> {
    let mut follower = shared.write().await;
    let chain_id = follower.chain_id.clone().unwrap_or_default();
    if next == 0 && blocks[0].hash != genesis_hash {
        bail!("peer's block 0 does not match its advertised genesis hash");
    }
    let mut verified = Vec::with_capacity(blocks.len());
    let mut failure = None;
    let clock_ms = Utc::now().timestamp_millis();
    for (offset, block) in blocks.into_iter().enumerate() {
        let position = next + offset as u64;
        let checked = follower
            .ledger
            .as_ref()
            .map_or(Ok(()), |ledger| ledger.check_block_time(&block, clock_ms))
            .and_then(|()| follower.verify_and_apply(position, &block, &chain_id));
        match checked {
            Ok(()) => {
                follower.tip = Some(block.clone());
                verified.push(block);
            }
            Err(error) => {
                failure = Some(error.context(format!("block at position {position} rejected")));
                break;
            }
        }
    }
    follower.store.append(next, &verified)?;
    if let Some(error) = failure {
        // The ledger may hold a partially applied block: rebuild it from
        // the verified store before reporting the rejection.
        follower.replay_local()?;
        return Err(error);
    }
    Ok(verified.len() as u64)
}

/// First sync of an empty store from the chain archive (`archive.rs`),
/// unpacked into a directory next to the store that is deleted afterwards.
/// Returns the number of blocks verified.
async fn import_archive(shared: &Shared, url: &str, store_path: &Path) -> Result<u64> {
    let mut dir = OsString::from(store_path.as_os_str());
    dir.push(".archive");
    let dir = PathBuf::from(dir);
    let _ = std::fs::remove_dir_all(&dir);
    tracing::info!(%url, "first sync: downloading the chain archive");
    let result = import_pages(shared, url, &dir).await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

async fn import_pages(shared: &Shared, url: &str, dir: &Path) -> Result<u64> {
    // Progress only: the size of the history, known before the download ends.
    if let Ok(head) = archive::fetch_head(url).await {
        shared.write().await.archive_block_count = Some(head.block_count);
    }
    let (head, pages) = archive::fetch(url, dir).await?;
    let expected = shared.read().await.expect_chain_id.clone();
    if expected.as_deref() != Some(head.chain_id.as_str()) {
        bail!("the archive holds chain {}", head.chain_id);
    }
    shared.write().await.archive_block_count = Some(head.block_count);
    adopt_chain_id(shared, &head.chain_id).await?;
    for (start, page) in pages {
        let next = shared.read().await.store.block_count();
        if start != next {
            bail!("the archive has no page for position {next}");
        }
        let blocks: Vec<Block> = serde_json::from_slice(&std::fs::read(&page)?)
            .with_context(|| format!("invalid {}", page.display()))?;
        if blocks.is_empty() || blocks.len() as u64 > VERIFY_PAGE {
            bail!("{} holds {} blocks", page.display(), blocks.len());
        }
        append_page(shared, next, blocks, &head.genesis_hash).await?;
    }
    let follower = shared.read().await;
    if follower.store.block_count() != head.block_count || follower.tip_hash() != head.tip_hash {
        bail!(
            "the archive's head.json reports {} blocks with tip {}, but its pages end at {} blocks with tip {}",
            head.block_count,
            head.tip_hash,
            follower.store.block_count(),
            follower.tip_hash()
        );
    }
    Ok(head.block_count)
}

// ── Read-only RPC ───────────────────────────────────────────────────────────

fn rpc_router(shared: Shared) -> Router {
    Router::new()
        .route("/", get(rpc_dashboard))
        .route("/health", get(rpc_health))
        .route("/sync/head", get(rpc_sync_head))
        .route("/blocks", get(rpc_blocks))
        .route("/node/status", get(rpc_status))
        .route("/supply", get(rpc_supply))
        .route("/burns", get(rpc_burns))
        .route("/transactions/:hash", get(rpc_transaction))
        .route("/stats/daily", get(rpc_daily_stats))
        .route("/accounts/top", get(rpc_top_accounts))
        .route("/accounts/eligible", get(rpc_eligible_accounts))
        .route("/accounts/:address", get(rpc_account))
        .route("/tokens/anrc20", get(rpc_tokens))
        .route("/tokens/anrc20/:symbol", get(rpc_token))
        .route("/domains/name/:name", get(rpc_domain))
        .route("/domains/reverse/:address", get(rpc_domain_reverse))
        .route("/domains/owner/:address", get(rpc_domains_by_owner))
        .route("/domains/market", get(rpc_domain_market))
        .route("/identity/nft/id/:identity_id", get(rpc_nft_identity_by_id))
        .route(
            "/identity/nft/owner/:wallet",
            get(rpc_nft_identity_by_owner),
        )
        .route("/creator-nft/config", get(rpc_creator_nft_config))
        .route("/creator-nft/token/:token_id", get(rpc_creator_nft_token))
        .route("/creator-nft/owner/:wallet", get(rpc_creator_nfts_by_owner))
        .route(
            "/creator-nft/creator/:wallet",
            get(rpc_creator_nfts_by_creator),
        )
        .route("/creator-nft/listings", get(rpc_creator_nft_listings))
        .route("/htlc", get(rpc_htlcs))
        .route("/htlc/:id", get(rpc_htlc))
        .route("/network/seeds", get(rpc_seeds))
        // Read-only public data, so any website may read it (no credentials).
        .layer(crate::rpc::public_cors())
        .with_state(shared)
}

/// The dashboard: one self-contained page that reads `/node/status` and asks
/// GitHub for the latest release.
async fn rpc_dashboard() -> impl IntoResponse {
    const POLICY: &str =
        "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
        img-src data:; connect-src 'self' https://api.github.com; base-uri 'none'; \
        form-action 'none'; frame-ancestors 'none'";
    (
        [
            (header::CONTENT_SECURITY_POLICY, POLICY),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(include_str!("dashboard.html")),
    )
}

fn head_of(follower: &Follower) -> SyncHead {
    SyncHead {
        chain_id: follower.chain_id.clone().unwrap_or_default(),
        genesis_hash: follower
            .store
            .block(0)
            .ok()
            .flatten()
            .map(|block| block.hash)
            .unwrap_or_default(),
        tip_height: follower.tip.as_ref().map(|tip| tip.block_height),
        tip_hash: follower
            .tip
            .as_ref()
            .map(|tip| tip.hash.clone())
            .unwrap_or_default(),
        block_count: follower.store.block_count(),
    }
}

async fn rpc_health(State(shared): State<Shared>) -> impl IntoResponse {
    let follower = shared.read().await;
    let head = head_of(&follower);
    let (code, status) = if !follower.synced {
        (StatusCode::SERVICE_UNAVAILABLE, "syncing")
    } else if follower.last_error.is_none() {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::OK, "degraded")
    };
    let body = Json(serde_json::json!({
        "status": status,
        "role": "follower",
        "produces_blocks": false,
        "chain_id": head.chain_id,
        "block_count": head.block_count,
        "tip_height": head.tip_height,
        "tip_hash": head.tip_hash,
        "last_sync_at": follower.last_sync_at,
        "last_error": follower.last_error,
    }));
    (code, body)
}

async fn rpc_sync_head(State(shared): State<Shared>) -> Json<SyncHead> {
    Json(head_of(&*shared.read().await))
}

#[derive(Deserialize)]
struct BlockRange {
    from: u64,
    to: u64,
}

/// Blocks by contiguous chain position (the producer's `position=true` mode).
async fn rpc_blocks(State(shared): State<Shared>, Query(range): Query<BlockRange>) -> Response {
    if range.to < range.from {
        return (StatusCode::BAD_REQUEST, "to must be >= from").into_response();
    }
    let to = range.to.min(range.from.saturating_add(VERIFY_PAGE - 1));
    match shared.read().await.store.blocks(range.from, to) {
        Ok(blocks) => Json(blocks).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

#[derive(Serialize)]
struct NodeStatus {
    role: &'static str,
    produces_blocks: bool,
    can_mint_native_anet: bool,
    head: SyncHead,
    peers: Vec<PeerStatus>,
    last_sync_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    ledger: Option<LedgerReport>,
    /// Best known block count of the network, for progress: the largest
    /// count of a compatible peer, else the chain archive's.
    target_block_count: Option<u64>,
    version: &'static str,
}

async fn rpc_status(State(shared): State<Shared>) -> Json<NodeStatus> {
    let follower = shared.read().await;
    let head = head_of(&follower);
    let target_block_count = follower
        .peer_status
        .iter()
        .filter(|peer| matches!(peer.state, "in_sync" | "behind" | "ahead"))
        .filter_map(|peer| peer.block_count)
        .max()
        .or(follower.archive_block_count)
        .map(|count| count.max(head.block_count));
    Json(NodeStatus {
        role: "follower",
        produces_blocks: false,
        can_mint_native_anet: false,
        head,
        peers: follower.peer_status.clone(),
        last_sync_at: follower.last_sync_at,
        last_error: follower.last_error.clone(),
        ledger: follower.ledger.as_ref().map(LedgerVerifier::report),
        target_block_count,
        version: crate::VERSION,
    })
}

async fn rpc_supply(State(shared): State<Shared>) -> Response {
    let follower = shared.read().await;
    let Some(ledger) = follower.ledger.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the ledger is not verified yet",
        )
            .into_response();
    };
    let head = head_of(&follower);
    Json(crate::ledger::supply_json(
        &head.chain_id,
        head.tip_height,
        &ledger.report(),
    ))
    .into_response()
}

/// `GET /burns?limit=&offset=`: every burn and seat-retirement record this
/// node verified, newest first, with totals equal to `/supply`'s
/// `burned_ants` (AIP-8).
async fn rpc_burns(State(shared): State<Shared>, Query(query): Query<PageQuery>) -> Response {
    let follower = shared.read().await;
    let Some(ledger) = follower.ledger.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the ledger is not verified yet",
        )
            .into_response();
    };
    let head = head_of(&follower);
    match ledger.burns().json(
        &head.chain_id,
        head.tip_height,
        query.limit.as_deref(),
        query.offset.as_deref(),
    ) {
        Ok(burns) => Json(burns).into_response(),
        Err(error) => bad_request(error),
    }
}

/// `GET /transactions/{hash}`: a transaction or signed action of the blocks
/// this node verified, found with its read index (`chain_index`).
async fn rpc_transaction(State(shared): State<Shared>, UrlPath(hash): UrlPath<String>) -> Response {
    let Some(hash) = htlc::normalize_hex32(&hash) else {
        return bad_request("hash must be 64 hex characters");
    };
    let follower = shared.read().await;
    let count = follower.index.block_count();
    let found = match follower.index.position(&hash) {
        None => None,
        Some(position) => match follower.store.block(position) {
            Ok(block) => {
                block.and_then(|block| chain_index::sealed_json(&hash, &block, position, count))
            }
            Err(error) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
            }
        },
    };
    match found {
        Some(body) => Json(body).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("transaction {hash} not found in the {count} blocks this node verified")
            })),
        )
            .into_response(),
    }
}

/// `GET /stats/daily?days=`: totals per UTC day of the verified blocks.
async fn rpc_daily_stats(
    State(shared): State<Shared>,
    Query(query): Query<DailyQuery>,
) -> Response {
    let follower = shared.read().await;
    let chain_id = follower.chain_id.as_deref().unwrap_or_default();
    let height = follower.tip.as_ref().map(|tip| tip.block_height);
    match follower
        .index
        .daily_json(chain_id, height, query.days.as_deref())
    {
        Ok(body) => Json(body).into_response(),
        Err(error) => bad_request(error),
    }
}

/// `GET /accounts/top?limit=&offset=`: the verified accounts by balance.
async fn rpc_top_accounts(
    State(shared): State<Shared>,
    Query(query): Query<PageQuery>,
) -> Response {
    let follower = shared.read().await;
    let Some(ledger) = follower.ledger.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the ledger is not verified yet",
        )
            .into_response();
    };
    match chain_index::top_accounts_json(
        ledger,
        follower.chain_id.as_deref().unwrap_or_default(),
        follower.tip.as_ref(),
        Utc::now().timestamp_millis(),
        query.limit.as_deref(),
        query.offset.as_deref(),
    ) {
        Ok(body) => Json(body).into_response(),
        Err(error) => bad_request(error),
    }
}

async fn rpc_account(State(shared): State<Shared>, UrlPath(address): UrlPath<String>) -> Response {
    let follower = shared.read().await;
    let address = address.trim().to_uppercase();
    let Some(ledger) = follower.ledger.as_ref() else {
        return (StatusCode::NOT_FOUND, "account not found").into_response();
    };
    match ledger.account(&address) {
        Some(account) => {
            let now_ms = Utc::now().timestamp_millis();
            match ledger.unlocks(&address, now_ms, account.ants_balance) {
                // AIP-2, once active: the locked and unlocked balances and the
                // upcoming unlocks too. Spendable ANTS need the producer's
                // mempool, so only the producer reports them.
                Some(unlocks) => {
                    let locked = crate::vesting::sum(&unlocks);
                    let mut view = serde_json::json!(account);
                    view["locked_ants"] = locked.into();
                    view["unlocked_ants"] = account.ants_balance.saturating_sub(locked).into();
                    view["unlocks"] = serde_json::json!(unlocks);
                    Json(view).into_response()
                }
                None => Json(account.clone()).into_response(),
            }
        }
        None => (StatusCode::NOT_FOUND, "account not found").into_response(),
    }
}

async fn rpc_tokens(State(shared): State<Shared>) -> Json<Vec<Anrc20TokenView>> {
    let follower = shared.read().await;
    let mut tokens: Vec<Anrc20TokenView> = follower
        .ledger
        .as_ref()
        .map(|ledger| ledger.tokens().values().map(|token| token.view()).collect())
        .unwrap_or_default();
    tokens.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    Json(tokens)
}

async fn rpc_token(State(shared): State<Shared>, UrlPath(symbol): UrlPath<String>) -> Response {
    let follower = shared.read().await;
    match follower
        .ledger
        .as_ref()
        .and_then(|ledger| ledger.tokens().get(&symbol.trim().to_uppercase()))
    {
        Some(token) => Json(token.view()).into_response(),
        None => (StatusCode::NOT_FOUND, "token not found").into_response(),
    }
}

async fn rpc_seeds(State(shared): State<Shared>) -> Json<SeedList> {
    let follower = shared.read().await;
    Json(SeedList {
        chain_id: follower.chain_id.clone().unwrap_or_default(),
        seeds: follower.peers.clone(),
    })
}

// NFT Identity authenticity, answered from this node's own verified records.
fn nft_identity_reply(record: Option<&crate::nft_identity::IdentityRecord>) -> Response {
    match record {
        Some(record) => Json(record.view()).into_response(),
        None => (StatusCode::NOT_FOUND, "NFT Identity not found").into_response(),
    }
}

async fn rpc_nft_identity_by_id(
    State(shared): State<Shared>,
    UrlPath(identity_id): UrlPath<String>,
) -> Response {
    let follower = shared.read().await;
    let identity_id = identity_id.trim().to_uppercase();
    nft_identity_reply(
        follower
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.identities().by_id(&identity_id)),
    )
}

async fn rpc_nft_identity_by_owner(
    State(shared): State<Shared>,
    UrlPath(wallet): UrlPath<String>,
) -> Response {
    let wallet = wallet.trim().to_uppercase();
    if !is_valid_anet_wallet(&wallet) {
        return bad_request("invalid ANET wallet address");
    }
    let follower = shared.read().await;
    nft_identity_reply(
        follower
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.identities().by_owner(&wallet)),
    )
}

// `.ant` reads answered from this node's own verified registry, in the same
// shape as the producer (`docs/ANT_DOMAINS_SPEC.md` §6).

fn with_domains<T>(follower: &Follower, read: impl FnOnce(&DomainRegistry) -> T) -> T {
    match follower.ledger.as_ref() {
        Some(ledger) => read(ledger.domains()),
        None => read(&DomainRegistry::default()),
    }
}

fn bad_request(message: impl ToString) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": message.to_string() })),
    )
        .into_response()
}

async fn rpc_domain(State(shared): State<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    let name = match domain::normalize_name(&name) {
        Ok(name) => name,
        Err(error) => return bad_request(error),
    };
    let follower = shared.read().await;
    Json(with_domains(&follower, |domains| {
        domains.view(&name, domain::now_ms())
    }))
    .into_response()
}

async fn rpc_domain_reverse(
    State(shared): State<Shared>,
    UrlPath(address): UrlPath<String>,
) -> Response {
    let address = address.trim().to_uppercase();
    if !is_valid_anet_wallet(&address) {
        return bad_request("invalid ANET wallet address");
    }
    let follower = shared.read().await;
    let name = with_domains(&follower, |domains| {
        domains.reverse(&address).map(str::to_owned)
    });
    Json(serde_json::json!({ "address": address, "name": name })).into_response()
}

async fn rpc_domains_by_owner(
    State(shared): State<Shared>,
    UrlPath(address): UrlPath<String>,
) -> Response {
    let address = address.trim().to_uppercase();
    if !is_valid_anet_wallet(&address) {
        return bad_request("invalid ANET wallet address");
    }
    let follower = shared.read().await;
    let owned = with_domains(&follower, |domains| {
        domains.owned_by(&address, domain::now_ms())
    });
    Json(serde_json::json!({ "address": address, "domains": owned })).into_response()
}

#[derive(Deserialize)]
struct MarketQuery {
    kind: Option<String>,
}

async fn rpc_domain_market(
    State(shared): State<Shared>,
    Query(query): Query<MarketQuery>,
) -> Response {
    let kind = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty());
    let follower = shared.read().await;
    let listings = with_domains(&follower, |domains| domains.market(kind, domain::now_ms()));
    let open_bids = with_domains(&follower, |domains| domains.escrow_total().to_string());
    let escrow = follower
        .ledger
        .as_ref()
        .and_then(|ledger| ledger.account(domain::ESCROW_ADDRESS))
        .map_or(0, |account| account.ants_balance);
    Json(serde_json::json!({
        "listings": listings,
        "escrow_ants": escrow,
        "open_bids_ants": open_bids,
    }))
    .into_response()
}

// Creator NFT reads answered from this node's own verified registry, in the
// same shape as the producer (`docs/CREATOR_NFT_SPEC.md` §6).

fn with_creator_nfts<T>(follower: &Follower, read: impl FnOnce(&CreatorNftRegistry) -> T) -> T {
    match follower.ledger.as_ref() {
        Some(ledger) => read(ledger.creator_nfts()),
        None => read(&CreatorNftRegistry::default()),
    }
}

#[derive(Deserialize)]
struct PageQuery {
    limit: Option<String>,
    offset: Option<String>,
}

impl PageQuery {
    // The error is the HTTP response itself, built once per request.
    #[allow(clippy::result_large_err)]
    fn page(&self) -> Result<creator_nft::Page, Response> {
        creator_nft::Page::parse(self.limit.as_deref(), self.offset.as_deref()).map_err(bad_request)
    }
}

async fn rpc_creator_nft_config(State(shared): State<Shared>) -> Response {
    let follower = shared.read().await;
    let next_block_height = follower
        .tip
        .as_ref()
        .map_or(0, |tip| tip.block_height.saturating_add(1));
    let chain_id = follower.chain_id.clone().unwrap_or_default();
    Json(creator_nft::config_json(&chain_id, next_block_height)).into_response()
}

async fn rpc_creator_nft_token(
    State(shared): State<Shared>,
    UrlPath(token_id): UrlPath<String>,
) -> Response {
    let token_id = token_id.trim().to_uppercase();
    if !creator_nft::is_token_id(&token_id) {
        return bad_request("token_id must be ACN- followed by 20 hex characters");
    }
    let follower = shared.read().await;
    match with_creator_nfts(&follower, |nfts| nfts.view(&token_id)) {
        Some(view) => Json(view).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("Creator NFT {token_id} not found") })),
        )
            .into_response(),
    }
}

async fn rpc_creator_nfts_by_owner(
    State(shared): State<Shared>,
    UrlPath(wallet): UrlPath<String>,
    Query(query): Query<PageQuery>,
) -> Response {
    creator_nft_wallet_page(&shared, &wallet, &query, false).await
}

async fn rpc_creator_nfts_by_creator(
    State(shared): State<Shared>,
    UrlPath(wallet): UrlPath<String>,
    Query(query): Query<PageQuery>,
) -> Response {
    creator_nft_wallet_page(&shared, &wallet, &query, true).await
}

async fn creator_nft_wallet_page(
    shared: &Shared,
    wallet: &str,
    query: &PageQuery,
    created: bool,
) -> Response {
    let wallet = wallet.trim().to_uppercase();
    if !is_valid_anet_wallet(&wallet) {
        return bad_request("invalid ANET wallet address");
    }
    let page = match query.page() {
        Ok(page) => page,
        Err(response) => return response,
    };
    let follower = shared.read().await;
    let (total, tokens) = with_creator_nfts(&follower, |nfts| {
        if created {
            nfts.created_by(&wallet, page)
        } else {
            nfts.owned_by(&wallet, page)
        }
    });
    Json(creator_nft::page_json(
        Some(&wallet),
        "tokens",
        total,
        page,
        tokens,
    ))
    .into_response()
}

async fn rpc_creator_nft_listings(
    State(shared): State<Shared>,
    Query(query): Query<PageQuery>,
) -> Response {
    let page = match query.page() {
        Ok(page) => page,
        Err(response) => return response,
    };
    let follower = shared.read().await;
    let (total, listings) = with_creator_nfts(&follower, |nfts| nfts.listings(page));
    Json(creator_nft::page_json(
        None, "listings", total, page, listings,
    ))
    .into_response()
}

// AIP-5 reads answered from this node's own verified ledger, in the same
// shape as the producer (`docs/aips/aip-5.md` §2.5).

fn lock_view(ledger: &LedgerVerifier, lock: &htlc::Lock) -> htlc::LockView {
    htlc::LockView {
        lock: lock.clone(),
        unlocks: ledger.htlc_unlocks(&lock.id, Utc::now().timestamp_millis()),
        pending: false,
    }
}

async fn rpc_htlc(State(shared): State<Shared>, UrlPath(id): UrlPath<String>) -> Response {
    let Some(id) = htlc::normalize_hex32(&id) else {
        return bad_request("id must be the lock id: 64 hex characters");
    };
    let follower = shared.read().await;
    let view = follower
        .ledger
        .as_ref()
        .and_then(|ledger| Some(lock_view(ledger, ledger.htlcs().get(&id)?)));
    match view {
        Some(view) => Json(view).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("HTLC {id} not found") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct HtlcQuery {
    wallet: Option<String>,
    status: Option<String>,
}

async fn rpc_htlcs(State(shared): State<Shared>, Query(query): Query<HtlcQuery>) -> Response {
    let (wallet, status) =
        match htlc::list_filters(query.wallet.as_deref(), query.status.as_deref()) {
            Ok(filters) => filters,
            Err(error) => return bad_request(error),
        };
    let follower = shared.read().await;
    let locks = follower.ledger.as_ref().map_or_else(Vec::new, |ledger| {
        ledger
            .htlcs()
            .list(wallet.as_deref(), status)
            .into_iter()
            .map(|lock| lock_view(ledger, lock))
            .collect()
    });
    Json(htlc::list_json(wallet.as_deref(), status, locks)).into_response()
}

async fn rpc_eligible_accounts(
    State(shared): State<Shared>,
    Query(query): Query<PageQuery>,
) -> Response {
    let follower = shared.read().await;
    let ledger = follower.ledger.as_ref();
    let none = HashMap::new();
    let now_ms = Utc::now().timestamp_millis();
    let unlocked = |account: &AccountState| {
        ledger
            .and_then(|ledger| ledger.unlocks(&account.address, now_ms, account.ants_balance))
            .map(|unlocks| account.ants_balance.saturating_sub(vesting::sum(&unlocks)))
    };
    let seats = validator_set::bootstrap_seats(follower.chain_id.as_deref().unwrap_or(""));
    match htlc::eligible_json(
        ledger.map_or(&none, LedgerVerifier::accounts),
        &seats,
        &unlocked,
        query.offset.as_deref(),
        query.limit.as_deref(),
    ) {
        Ok(body) => Json(body).into_response(),
        Err(error) => bad_request(error),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use axum::{
        extract::State,
        http::StatusCode,
        response::{IntoResponse, Response},
    };
    use chrono::{Duration, TimeZone, Utc};
    use tokio::sync::RwLock;

    use axum::{routing::get, Router};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};

    use super::{import_archive, rpc_health, Follower, FollowerStore, PeerStatus, Shared};
    use crate::{
        archive::tests::tar_gz, block::Block, events::ChainEvent, ledger::LedgerVerifier,
        state::SyncHead,
    };

    const CHAIN: &str = "anet-follower-test";

    fn chain(len: u64) -> Vec<Block> {
        let mut blocks: Vec<Block> = Vec::new();
        for height in 0..len {
            let start = Utc
                .timestamp_opt(1_700_000_000 + height as i64 * 10, 0)
                .unwrap();
            let previous = blocks
                .last()
                .map(|b| b.hash.clone())
                .unwrap_or_else(|| "GENESIS".to_owned());
            blocks.push(
                Block::new(
                    height,
                    start,
                    start + Duration::seconds(2),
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
                .unwrap(),
            );
        }
        blocks
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "anet-follower-{tag}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ))
    }

    /// Opens `path`, waiting briefly while sled releases the lock of a handle
    /// just dropped (macOS runners are slow to), so reopening tests never race.
    fn open(path: &std::path::Path) -> FollowerStore {
        for _ in 0..50 {
            match FollowerStore::open(path) {
                Ok(store) => return store,
                Err(err) if format!("{err:#}").contains("could not acquire lock") => {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Err(err) => panic!("{err:#}"),
            }
        }
        FollowerStore::open(path).unwrap()
    }

    fn follower(path: &std::path::Path) -> Follower {
        let mut follower = unreplayed(open(path));
        follower.replay_local().unwrap();
        follower
    }

    /// A follower on `store` before its startup replay. Tests that fill a
    /// store and replay it use one handle: sled may still hold the lock of a
    /// handle just dropped.
    fn unreplayed(store: FollowerStore) -> Follower {
        Follower {
            store,
            chain_id: None,
            expect_chain_id: None,
            ledger: None,
            index: super::ChainIndex::default(),
            tip: None,
            peers: Vec::new(),
            peer_status: Vec::new(),
            last_sync_at: None,
            last_error: None,
            synced: false,
            producer: None,
            seen_signed: false,
            archive_block_count: None,
        }
    }

    #[tokio::test]
    async fn health_is_unavailable_until_the_first_sync_completes() {
        let path = temp_path("health");
        let shared: Shared = Arc::new(RwLock::new(follower(&path)));
        let status = |response: Response| response.status();
        assert_eq!(
            status(rpc_health(State(shared.clone())).await.into_response()),
            StatusCode::SERVICE_UNAVAILABLE
        );
        shared.write().await.synced = true;
        assert_eq!(
            status(rpc_health(State(shared.clone())).await.into_response()),
            StatusCode::OK
        );
        // A peer outage after catching up must not mark the replica unhealthy:
        // it keeps serving its verified chain.
        shared.write().await.last_error = Some("peer unreachable".to_owned());
        assert_eq!(
            status(rpc_health(State(shared)).await.into_response()),
            StatusCode::OK
        );
        let _ = std::fs::remove_dir_all(path);
    }

    #[tokio::test]
    async fn any_website_may_read_the_verified_supply_and_burns() {
        let path = temp_path("cors");
        {
            let store = FollowerStore::open(&path).unwrap();
            store.set_chain_id(CHAIN).unwrap();
            store.append(0, &chain(3)).unwrap();
        }
        let shared: Shared = Arc::new(RwLock::new(follower(&path)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, super::rpc_router(shared)).await });
        let client = reqwest::Client::new();
        let mut answers = Vec::new();
        for path in ["/supply", "/burns?limit=1&offset=0"] {
            let url = format!("{base}{path}");
            let response = client
                .get(&url)
                .header("Origin", "https://a-network.net")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK, "{url}");
            assert_eq!(
                response.headers()["access-control-allow-origin"],
                "*",
                "{url}"
            );
            answers.push(response.json::<serde_json::Value>().await.unwrap());
        }
        let (supply, burns) = (&answers[0], &answers[1]);
        assert_eq!(burns["burned_ants_total"], supply["burned_ants"]);
        assert_eq!(burns["count"], supply["burn_records"]);
        assert_eq!(
            (&burns["limit"], &burns["records"]),
            (&serde_json::json!(1), &serde_json::json!([]))
        );
        let refused = client
            .get(format!("{base}/burns?limit=ten"))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
        let _ = std::fs::remove_dir_all(path);
    }

    /// `GET` from another website: the status and JSON, once the answer is
    /// checked to allow that website, without credentials.
    async fn read_from_any_website(url: String) -> (reqwest::StatusCode, Value) {
        let response = reqwest::Client::new()
            .get(url)
            .header("Origin", "https://example.com")
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["access-control-allow-origin"], "*");
        assert!(!response
            .headers()
            .contains_key("access-control-allow-credentials"));
        (response.status(), response.json().await.unwrap())
    }

    /// The 0.11.1 reads as a website calls them: from another origin, with
    /// `HEAD` and a preflight too.
    #[tokio::test]
    async fn any_website_reads_transactions_days_and_top_accounts() {
        let path = temp_path("reads");
        let hash = "ab".repeat(32);
        // Blocks 0 and 1 on 14 Nov 2023 (UTC), block 2 on the 15th; block 1
        // records the hash.
        let mut blocks = chain(1);
        let recorded = ChainEvent::new("AppActivity").with_tx_hash(&hash);
        for (at, events) in [(1_700_006_380, vec![recorded]), (1_700_006_420, vec![])] {
            let start = Utc.timestamp_opt(at, 0).unwrap();
            let previous = blocks.last().unwrap().hash.clone();
            let block = Block::new(
                blocks.len() as u64,
                start,
                start + Duration::seconds(2),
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
            );
            blocks.push(block.unwrap());
        }
        {
            let store = FollowerStore::open(&path).unwrap();
            store.set_chain_id(CHAIN).unwrap();
            store.append(0, &blocks).unwrap();
        }
        let node = follower(&path);
        assert_eq!(node.index.hash_count(), 1);
        let shared: Shared = Arc::new(RwLock::new(node));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, super::rpc_router(shared)).await });
        let read = |path: &str| read_from_any_website(format!("{base}{path}"));

        let lookup = format!("/transactions/0x{}", hash.to_uppercase());
        let (status, found) = read(&lookup).await;
        assert_eq!(status, reqwest::StatusCode::OK);
        assert_eq!(
            (&found["hash"], &found["kind"]),
            (&json!(hash), &json!("action"))
        );
        assert_eq!(found["events"][0]["event_type"], "AppActivity");
        assert_eq!(
            (
                &found["block_height"],
                &found["index"],
                &found["confirmations"]
            ),
            (&json!(1), &json!(0), &json!(2))
        );
        let (status, missing) = read(&format!("/transactions/{}", "cd".repeat(32))).await;
        assert_eq!(status, reqwest::StatusCode::NOT_FOUND);
        assert!(missing["error"].as_str().unwrap().contains("not found"));
        let (status, _) = read("/transactions/abc").await;
        assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);

        let (_, daily) = read("/stats/daily?days=7").await;
        assert_eq!(
            (&daily["height"], &daily["complete_days"]),
            (&json!(2), &json!(1))
        );
        assert_eq!(
            daily["days"],
            json!([
                {"date": "2023-11-14", "complete": true, "blocks": 2, "transactions": 0,
                 "events": 1, "fees_ants": 0, "new_accounts": 0},
                {"date": "2023-11-15", "complete": false, "blocks": 1, "transactions": 0,
                 "events": 0, "fees_ants": 0, "new_accounts": 0},
            ])
        );
        let (status, _) = read("/stats/daily?days=week").await;
        assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
        let (_, top) = read("/accounts/top?limit=500").await;
        assert_eq!((&top["total"], &top["limit"]), (&json!(0), &json!(100)));

        let client = reqwest::Client::new();
        let head = client
            .head(format!("{base}/stats/daily"))
            .header("Origin", "https://example.com")
            .send()
            .await
            .unwrap();
        assert_eq!(head.status(), reqwest::StatusCode::OK);
        assert_eq!(head.headers()["access-control-allow-origin"], "*");
        let preflight = client
            .request(reqwest::Method::OPTIONS, format!("{base}{lookup}"))
            .header("Origin", "https://example.com")
            .header("Access-Control-Request-Method", "GET")
            .header("Access-Control-Request-Headers", "content-type")
            .send()
            .await
            .unwrap();
        let allowed = |name: &str| preflight.headers()[name].to_str().unwrap().to_lowercase();
        assert_eq!(allowed("access-control-allow-origin"), "*");
        assert!(allowed("access-control-allow-methods").contains("head"));
        assert!(allowed("access-control-allow-headers").contains("content-type"));
        let _ = std::fs::remove_dir_all(path);
    }

    /// Serves `blocks` of `chain_id` as a chain archive (`SHA256SUMS` and an
    /// unsorted `history.tar.gz`) on a local port; returns the archive's URL.
    async fn serve_archive(
        chain_id: &str,
        blocks: &[Block],
        listed_sha256: Option<String>,
    ) -> String {
        let tip = blocks.last().unwrap();
        let head = serde_json::to_vec(&SyncHead {
            chain_id: chain_id.to_owned(),
            genesis_hash: blocks[0].hash.clone(),
            tip_height: Some(tip.block_height),
            tip_hash: tip.hash.clone(),
            block_count: blocks.len() as u64,
        })
        .unwrap();
        let pages: Vec<(String, Vec<u8>)> = blocks
            .chunks(256)
            .enumerate()
            .map(|(n, page)| {
                (
                    format!("./page-{:06}.json", n * 256),
                    serde_json::to_vec(page).unwrap(),
                )
            })
            .collect();
        let mut entries = vec![("./head.json", b'0', head.as_slice())];
        entries.extend(
            pages
                .iter()
                .rev()
                .map(|(name, page)| (name.as_str(), b'0', page.as_slice())),
        );
        let tarball = tar_gz(&entries, None);
        let sha256 = listed_sha256.unwrap_or_else(|| hex::encode(Sha256::digest(&tarball)));
        let sums = format!("{sha256}  history.tar.gz\n");
        let app = Router::new()
            .route("/a/SHA256SUMS", get(move || async move { sums }))
            .route("/a/history.tar.gz", get(move || async move { tarball }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/a/history.tar.gz", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }

    #[tokio::test]
    async fn archive_pages_are_verified_like_pages_from_peers() {
        let blocks = chain(300);
        let import = |blocks: Vec<Block>, sha256: Option<String>| async move {
            let path = temp_path("archive");
            let mut node = follower(&path);
            node.expect_chain_id = Some(CHAIN.to_owned());
            let shared: Shared = Arc::new(RwLock::new(node));
            let url = serve_archive(CHAIN, &blocks, sha256).await;
            let result = import_archive(&shared, &url, &path).await;
            assert!(!std::path::PathBuf::from(format!("{}.archive", path.display())).exists());
            let stored = shared.read().await.store.block_count();
            let _ = std::fs::remove_dir_all(&path);
            (result.map_err(|error| format!("{error:#}")), stored)
        };

        assert_eq!(import(blocks.clone(), None).await, (Ok(300), 300));

        // A block that fails verification ends the import; the blocks verified
        // before it stay and the node continues from peers.
        let mut tampered = blocks.clone();
        tampered[260].block_event = Some("tampered".to_owned());
        let (result, stored) = import(tampered, None).await;
        assert!(result.unwrap_err().contains("position 260 rejected"));
        assert_eq!(stored, 260);

        // A download that does not match SHA256SUMS is not unpacked.
        let (result, stored) = import(blocks, Some("0".repeat(64))).await;
        assert!(result.unwrap_err().contains("SHA256SUMS lists"));
        assert_eq!(stored, 0);
    }

    #[test]
    fn a_failing_peer_is_checked_less_often() {
        let interval = std::time::Duration::from_secs(60);
        let peer = |failures, seconds_ago| PeerStatus {
            url: "p".to_owned(),
            state: "unreachable",
            block_count: None,
            tip_hash: None,
            detail: None,
            checked_at: Utc::now() - Duration::seconds(seconds_ago),
            failures,
        };
        assert!(!peer(0, 0).backing_off(interval));
        // One failure: checked again on the next pass.
        assert!(!peer(1, 61).backing_off(interval));
        assert!(peer(2, 61).backing_off(interval));
        assert!(!peer(2, 121).backing_off(interval));
        // At most 30 minutes between checks.
        assert!(peer(40, 1_790).backing_off(interval));
        assert!(!peer(40, 1_810).backing_off(interval));
    }

    #[test]
    fn pinned_producer_rejects_foreign_and_downgraded_blocks() {
        let producer = secp256k1::SecretKey::from_slice(&[7_u8; 32]).unwrap();
        let stranger = secp256k1::SecretKey::from_slice(&[9_u8; 32]).unwrap();
        let mut blocks = chain(3);
        blocks[1].sign_as_producer(CHAIN, &producer).unwrap();
        let pinned = blocks[1].signed_by(CHAIN).unwrap().unwrap();
        let mut forged = blocks[2].clone();
        forged.sign_as_producer(CHAIN, &stranger).unwrap();

        let mut seen_signed = false;
        let check = |block: &Block, seen: &mut bool| {
            super::check_producer_signature(block, CHAIN, Some(pinned.as_str()), seen)
        };
        // Unsigned history before the first signed block is accepted.
        check(&blocks[0], &mut seen_signed).unwrap();
        assert!(!seen_signed);
        check(&blocks[1], &mut seen_signed).unwrap();
        assert!(seen_signed);
        assert!(check(&forged, &mut seen_signed).is_err());
        assert!(check(&blocks[2], &mut seen_signed).is_err());
        // Without a pinned producer nothing changes.
        assert!(super::check_producer_signature(&forged, CHAIN, None, &mut false).is_ok());
        // Signing never changes the block hash.
        assert!(blocks[1].validate_hash().unwrap());
    }

    #[test]
    fn store_restarts_at_verified_tip_and_drops_gaps_and_corruption() {
        let path = temp_path("restart");
        let blocks = chain(4);
        {
            let store = FollowerStore::open(&path).unwrap();
            store.set_chain_id(CHAIN).unwrap();
            store.append(0, &blocks[..3]).unwrap();
            // Simulate a torn write: a block persisted past a gap.
            store.append(5, &blocks[3..]).unwrap();
        }
        let restarted = follower(&path);
        assert_eq!(restarted.store.block_count(), 3);
        assert_eq!(restarted.tip_hash(), blocks[2].hash);
        drop(restarted);

        // A corrupted stored block fails re-verification on restart and is
        // dropped with everything after it, to be re-downloaded.
        {
            let store = FollowerStore::open(&path).unwrap();
            let mut tampered = blocks[1].clone();
            tampered.block_event = Some("tampered".to_owned());
            store.append(1, &[tampered]).unwrap();
        }
        let recovered = follower(&path);
        assert_eq!(recovered.store.block_count(), 1);
        assert_eq!(recovered.tip_hash(), blocks[0].hash);
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn peers_are_classified_against_the_verified_chain() {
        let path = temp_path("classify");
        let blocks = chain(3);
        {
            let store = FollowerStore::open(&path).unwrap();
            store.set_chain_id(CHAIN).unwrap();
            store.append(0, &blocks).unwrap();
        }
        let node = follower(&path);
        assert!(node.ledger.as_ref().map(LedgerVerifier::report).is_some());
        let head = |count: u64, tip: &str, genesis: &str| SyncHead {
            chain_id: CHAIN.to_owned(),
            genesis_hash: genesis.to_owned(),
            tip_height: Some(count.saturating_sub(1)),
            tip_hash: tip.to_owned(),
            block_count: count,
        };
        let g = blocks[0].hash.as_str();
        assert_eq!(
            node.classify("p", &head(3, &blocks[2].hash, g)).state,
            "in_sync"
        );
        assert_eq!(
            node.classify("p", &head(2, &blocks[1].hash, g)).state,
            "behind"
        );
        assert_eq!(
            node.classify("p", &head(2, "rewritten", g)).state,
            "divergent"
        );
        assert_eq!(node.classify("p", &head(9, "x", g)).state, "ahead");
        assert_eq!(
            node.classify("p", &head(9, "x", "other-genesis")).state,
            "incompatible"
        );
        let mut other_chain = head(9, "x", g);
        other_chain.chain_id = "other".to_owned();
        assert_eq!(node.classify("p", &other_chain).state, "incompatible");
        let _ = std::fs::remove_dir_all(&path);
    }

    /// A follower of `peer` on `chain_id`, pinned to the producer of
    /// `pq::testing`, as `scripts/testnet/follow.sh` runs one.
    fn following(path: &std::path::Path, chain_id: &str, peer: &str) -> Shared {
        let mut node = follower(path);
        node.expect_chain_id = Some(chain_id.to_owned());
        node.peers = vec![peer.to_owned()];
        node.producer = Some(crate::pq::testing::producer_address());
        Arc::new(RwLock::new(node))
    }

    /// What a follower has verified: head, ledger report and stored blocks.
    async fn verified(node: &Shared) -> (Value, Value, Value) {
        let node = node.read().await;
        let count = node.store.block_count();
        (
            serde_json::to_value(super::head_of(&node)).unwrap(),
            serde_json::to_value(node.ledger.as_ref().map(LedgerVerifier::report)).unwrap(),
            serde_json::to_value(node.store.blocks(0, count.saturating_sub(1)).unwrap()).unwrap(),
        )
    }

    /// AIP-9 on a live follower, which verifies each block as it is sealed,
    /// and on one catching up, which verifies the same history in one pass:
    /// both accept the last block before the activation position without an
    /// SLH-DSA signature and the hybrid blocks from it, end with the same
    /// chain and ledger, and refuse the same bad next block.
    #[tokio::test]
    async fn live_and_catching_up_followers_agree_across_the_pq_activation() {
        use crate::pq::testing::{self, LENGTH};

        let chain = testing::chain();
        let served = Arc::new(std::sync::Mutex::new(Vec::new()));
        let url = crate::sync::tests::serve_blocks(testing::CHAIN, served.clone()).await;
        let client = crate::sync::http_client().unwrap();
        let interval = std::time::Duration::from_secs(60);
        let (live_path, late_path) = (temp_path("pq-live"), temp_path("pq-late"));

        let live = following(&live_path, testing::CHAIN, &url);
        for block in &chain {
            served.lock().unwrap().push(block.clone());
            assert_eq!(super::sync_pass(&live, &client, interval).await.unwrap(), 1);
        }
        let late = following(&late_path, testing::CHAIN, &url);
        assert_eq!(
            super::sync_pass(&late, &client, interval).await.unwrap(),
            LENGTH as u64
        );
        let agreed = verified(&live).await;
        assert_eq!(verified(&late).await, agreed);
        assert_eq!(agreed.2, serde_json::to_value(&chain).unwrap());

        let tip = &chain[LENGTH - 1];
        let unsigned = testing::ecdsa_block(LENGTH as u64, &tip.hash);
        let mut replayed = unsigned.clone();
        replayed.producer_pq_signature = tip.producer_pq_signature.clone();
        for (name, next) in [
            ("no SLH-DSA signature", unsigned),
            ("the previous block's SLH-DSA signature", replayed),
        ] {
            served.lock().unwrap().push(next);
            for node in [&live, &late] {
                let error = super::sync_pass(node, &client, interval).await.unwrap_err();
                let error = format!("{error:#}");
                assert!(
                    error.contains(&format!("position {LENGTH} rejected")),
                    "{name}: {error}"
                );
                assert_eq!(verified(node).await, agreed, "{name}");
            }
            served.lock().unwrap().pop();
        }
        drop((live, late));
        let _ = std::fs::remove_dir_all(&live_path);
        let _ = std::fs::remove_dir_all(&late_path);
    }

    /// AIP-9 at the activation position on every way blocks enter a
    /// follower's store: from a peer, from the chain archive, and from its own
    /// store when it restarts (a store filled by a node that did not enforce
    /// the rule). A valid history is stored whole; a history whose first block
    /// under the rule lacks either signature, or has an invalid one, is stored
    /// up to the block before it.
    #[tokio::test]
    async fn every_follower_path_refuses_the_first_activated_block_without_both_signatures() {
        use crate::pq::testing::{self, LENGTH, POSITION};

        let client = crate::sync::http_client().unwrap();
        let interval = std::time::Duration::from_secs(60);
        let mut cases = vec![("valid", testing::chain(), LENGTH as u64)];
        cases.extend(
            testing::broken_at_activation()
                .into_iter()
                .map(|(name, blocks)| (name, blocks, POSITION)),
        );
        for (name, blocks, expected) in cases {
            let served = Arc::new(std::sync::Mutex::new(blocks.clone()));
            let url = crate::sync::tests::serve_blocks(testing::CHAIN, served).await;
            let path = temp_path("pq-peer");
            let node = following(&path, testing::CHAIN, &url);
            let synced = super::sync_pass(&node, &client, interval).await;
            assert_eq!(
                synced.is_ok(),
                expected == LENGTH as u64,
                "{name}: {synced:?}"
            );
            assert_eq!(
                node.read().await.store.block_count(),
                expected,
                "{name}, peer"
            );
            drop(node);
            let _ = std::fs::remove_dir_all(&path);

            let path = temp_path("pq-archive");
            let mut node = follower(&path);
            node.expect_chain_id = Some(testing::CHAIN.to_owned());
            let shared: Shared = Arc::new(RwLock::new(node));
            let url = serve_archive(testing::CHAIN, &blocks, None).await;
            let imported = import_archive(&shared, &url, &path).await;
            assert_eq!(
                imported.is_ok(),
                expected == LENGTH as u64,
                "{name}: {imported:?}"
            );
            assert_eq!(
                shared.read().await.store.block_count(),
                expected,
                "{name}, archive"
            );
            drop(shared);
            let _ = std::fs::remove_dir_all(&path);

            let path = temp_path("pq-restart");
            let store = FollowerStore::open(&path).unwrap();
            store.set_chain_id(testing::CHAIN).unwrap();
            store.append(0, &blocks).unwrap();
            let mut restarted = unreplayed(store);
            restarted.replay_local().unwrap();
            assert_eq!(restarted.store.block_count(), expected, "{name}, restart");
            drop(restarted);
            let _ = std::fs::remove_dir_all(&path);
        }
    }

    /// A malformed post-quantum setting is not storage corruption: the
    /// follower refuses to start and keeps its verified blocks.
    #[test]
    fn a_misconfigured_pq_rule_stops_the_follower_and_keeps_its_store() {
        use crate::pq::testing::MISCONFIGURED_CHAIN;

        let path = temp_path("pq-misconfigured");
        let store = FollowerStore::open(&path).unwrap();
        store.set_chain_id(MISCONFIGURED_CHAIN).unwrap();
        store.append(0, &chain(3)).unwrap();
        let mut node = unreplayed(store);
        let error = format!("{:#}", node.replay_local().unwrap_err());
        assert!(error.contains("ANET_TEST_PQ_BLOCK_KEY"), "{error}");
        assert_eq!(node.store.block_count(), 3);
        drop(node);
        let _ = std::fs::remove_dir_all(&path);
    }
}
