//! Phase 0 (decentralization): standalone chain verifier.
//!
//! This module lets *anyone* — with no database, no genesis seed, and no trust
//! in the operator — independently pull the published block history from a peer
//! node and re-verify its cryptographic integrity end to end:
//!
//!   1. the genesis block hash the peer reports matches the hash of block 0,
//!   2. every block's stored hash equals the hash recomputed from its contents,
//!   3. each block's `previous_hash` links to the prior block (an unbroken
//!      hash chain from genesis to tip — a rewrite of any historical block
//!      would break the link), and
//!   4. every transaction carries a valid secp256k1 signature bound to this
//!      chain id (the operator cannot forge transfers for keys it does not
//!      hold).
//!
//! It is deliberately read-only: it never writes to a database and never
//! mutates node state, so it is safe to run against the production node from
//! anywhere. It is the first concrete step away from "trust the server": a
//! third party can now prove the chain has not been silently rewritten.
//!
//! NOTE (honest scope): the verifier also replays the ledger (`ledger.rs`) and
//! checks supply, issuance and ANRC-20 invariants. Account activation itself is
//! still decided by the producer from the Web2 datastore; followers verify that
//! every credit is sealed, eligible and within the schedule's per-session
//! maximum, not the underlying session records.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};

use crate::{
    block::Block,
    ledger::{LedgerReport, LedgerVerifier},
    state::SyncHead,
};

/// Blocks pulled per range request while verifying. Matches the server-side
/// `BLOCK_SYNC_PAGE_MAX` cap so a single page is never truncated server-side.
pub(crate) const VERIFY_PAGE: u64 = 256;

/// Read a downloaded history in the layout of the public archive: `head.json`
/// (from `/sync/head`) and `page-*.json` pages (`/blocks?from=&to=&position=true`).
pub(crate) fn read_history(dir: &std::path::Path) -> Result<(SyncHead, Vec<Block>)> {
    let read = |name: &str| {
        std::fs::read(dir.join(name))
            .with_context(|| format!("cannot read {}", dir.join(name).display()))
    };
    let head: SyncHead =
        serde_json::from_slice(&read("head.json")?).context("invalid head.json")?;
    let mut pages: Vec<String> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("page-") && name.ends_with(".json"))
        .collect();
    pages.sort();
    let mut blocks: Vec<Block> = Vec::new();
    for page in &pages {
        blocks.extend(
            serde_json::from_slice::<Vec<Block>>(&read(page)?)
                .with_context(|| format!("invalid {page}"))?,
        );
    }
    if blocks.len() as u64 != head.block_count {
        return Err(anyhow!(
            "history holds {} blocks but head.json reports {}",
            blocks.len(),
            head.block_count
        ));
    }
    Ok((head, blocks))
}

/// Transactions counted while verifying a single block.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BlockVerifyTally {
    transactions_verified: u64,
    legacy_unsigned_transactions: u64,
}

/// Verify a single block against the prior block's hash and epoch end. This is
/// the **single source of truth** for block validity used by both the one-shot
/// verifier (`verify_against_peer`) and the persistent follower
/// (`follower::run`), so the two can never diverge on what they accept — the
/// property that keeps every node's view of the chain uniform and split-free.
///
/// Checks, in order: structural sanity; stored hash equals recomputed hash;
/// `state_root`/`proof_root` match the block contents (as the producer checks
/// on restart); unbroken `previous_hash` linkage; epochs do not move
/// backwards; and every non-legacy transaction carries a signature that
/// recovers on this chain.
pub(crate) fn verify_block_against_prev(
    block: &Block,
    previous_hash: &str,
    previous_epoch_end: Option<DateTime<Utc>>,
    chain_id: &str,
) -> Result<BlockVerifyTally> {
    block
        .validate_structure()
        .with_context(|| format!("block {} failed structural validation", block.block_height))?;

    if !block
        .validate_hash()
        .with_context(|| format!("block {} hash computation failed", block.block_height))?
    {
        return Err(anyhow!(
            "block {} failed hash validation (contents do not match stored hash)",
            block.block_height
        ));
    }

    crate::state::validate_block_commitment_roots(block)?;

    if block.previous_hash != previous_hash {
        return Err(anyhow!(
            "block {} breaks the hash chain: previous_hash does not link to the prior block",
            block.block_height
        ));
    }

    if let Some(prev_end) = previous_epoch_end {
        if block.epoch_start < prev_end {
            return Err(anyhow!(
                "block {} overlaps an earlier epoch",
                block.block_height
            ));
        }
    }

    let mut tally = BlockVerifyTally::default();
    for transaction in &block.transactions {
        if transaction.is_legacy_unsigned() {
            tally.legacy_unsigned_transactions =
                tally.legacy_unsigned_transactions.saturating_add(1);
        } else {
            transaction
                .validate_signed_for_chain(chain_id)
                .with_context(|| {
                    format!(
                        "block {} contains a transaction with an invalid signature",
                        block.block_height
                    )
                })?;
        }
        tally.transactions_verified = tally.transactions_verified.saturating_add(1);
    }

    Ok(tally)
}

/// Outcome of a full verification pass over a peer's chain.
#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub chain_id: String,
    pub genesis_hash: String,
    pub tip_height: u64,
    pub blocks_verified: u64,
    pub transactions_verified: u64,
    pub legacy_unsigned_transactions: u64,
    pub ledger: LedgerReport,
}

pub(crate) fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        // A peer that does not accept a connection quickly is down: fail
        // fast instead of holding up a sync pass.
        .connect_timeout(Duration::from_secs(5))
        .user_agent("anet-chain-verifier/0")
        .build()
        .context("failed to build verifier HTTP client")
}

/// GET a JSON document, retrying transient failures (timeouts, connection
/// resets, 5xx) twice with backoff so one slow response does not abort a
/// long sync.
async fn get_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
) -> Result<T> {
    let mut attempt = 0_u32;
    loop {
        let result = async {
            let response = client.get(url).send().await?;
            let status = response.status();
            if !status.is_success() {
                return Err(anyhow!("HTTP {status}"));
            }
            Ok(response.json::<T>().await?)
        }
        .await;
        match result {
            Err(_) if attempt < 2 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(2_u64.pow(attempt))).await;
            }
            other => return other.with_context(|| format!("GET {url} failed")),
        }
    }
}

/// Fetch the peer's chain-tip descriptor.
pub(crate) async fn fetch_head(client: &reqwest::Client, peer: &str) -> Result<SyncHead> {
    get_json(client, &format!("{}/sync/head", peer.trim_end_matches('/'))).await
}

/// Fetch an inclusive contiguous range of blocks `[from, to]` from the peer.
pub(crate) async fn fetch_range(
    client: &reqwest::Client,
    peer: &str,
    from: u64,
    to: u64,
) -> Result<Vec<Block>> {
    let url = format!(
        "{}/blocks?from={from}&to={to}&position=true",
        peer.trim_end_matches('/')
    );
    get_json(client, &url).await
}

/// Run one full verification pass over the peer's chain from genesis to tip.
///
/// `expect_chain_id`, when provided, is asserted against the peer's reported
/// chain id before verifying — so an operator can pin the exact chain they
/// expect rather than trusting whatever the peer self-reports.
pub async fn verify_against_peer(
    peer: &str,
    expect_chain_id: Option<&str>,
) -> Result<VerifyReport> {
    let client = http_client()?;
    let head = fetch_head(&client, peer).await?;

    if let Some(expected) = expect_chain_id {
        if expected != head.chain_id {
            return Err(anyhow!(
                "peer chain_id {:?} does not match expected {:?}",
                head.chain_id,
                expected
            ));
        }
    }

    let tip_height = head
        .tip_height
        .ok_or_else(|| anyhow!("peer reports an empty chain (no tip height)"))?;
    if head.block_count == 0 {
        return Err(anyhow!("peer reports a tip but block_count is zero"));
    }
    if head.genesis_hash.is_empty() || head.tip_hash.is_empty() {
        return Err(anyhow!("peer head is missing genesis_hash or tip_hash"));
    }

    let mut previous_hash = "GENESIS".to_owned();
    let mut previous_epoch_end: Option<chrono::DateTime<chrono::Utc>> = None;
    let mut next_position = 0_u64;
    let mut blocks_verified = 0_u64;
    let mut transactions_verified = 0_u64;
    let mut legacy_unsigned_transactions = 0_u64;
    let mut genesis_hash: Option<String> = None;
    let mut final_height: Option<u64> = None;
    let mut ledger = LedgerVerifier::new(&head.chain_id);

    while next_position < head.block_count {
        let to = next_position
            .saturating_add(VERIFY_PAGE - 1)
            .min(head.block_count - 1);
        let blocks = fetch_range(&client, peer, next_position, to).await?;
        if blocks.is_empty() {
            return Err(anyhow!(
                "peer returned no blocks for positions {next_position}..={to}; chain has a gap"
            ));
        }
        let max_page_len = to.saturating_sub(next_position).saturating_add(1);
        if blocks.len() as u64 > max_page_len {
            return Err(anyhow!(
                "peer returned too many blocks for positions {next_position}..={to}"
            ));
        }

        for block in &blocks {
            let tally = verify_block_against_prev(
                block,
                &previous_hash,
                previous_epoch_end,
                &head.chain_id,
            )?;
            ledger.check_block_time(block, chrono::Utc::now().timestamp_millis())?;
            ledger.apply(next_position, block)?;
            transactions_verified =
                transactions_verified.saturating_add(tally.transactions_verified);
            legacy_unsigned_transactions =
                legacy_unsigned_transactions.saturating_add(tally.legacy_unsigned_transactions);

            if genesis_hash.is_none() {
                genesis_hash = Some(block.hash.clone());
            }

            previous_hash = block.hash.clone();
            previous_epoch_end = Some(block.epoch_end);
            final_height = Some(block.block_height);
            blocks_verified = blocks_verified.saturating_add(1);
            next_position = next_position.saturating_add(1);
        }
    }

    let genesis_hash = genesis_hash.unwrap_or_default();

    // The genesis hash the peer advertised must equal the hash of block 0 we
    // just verified — otherwise the peer's head descriptor is inconsistent with
    // the history it served.
    if head.genesis_hash != genesis_hash {
        return Err(anyhow!(
            "peer advertised genesis hash {} but block 0 hashes to {}",
            head.genesis_hash,
            genesis_hash
        ));
    }
    if previous_hash != head.tip_hash {
        return Err(anyhow!(
            "peer advertised tip hash {} but verified history ends at {}",
            head.tip_hash,
            previous_hash
        ));
    }
    if final_height != Some(tip_height) {
        return Err(anyhow!(
            "peer advertised tip height {tip_height} but verified history ends at {final_height:?}"
        ));
    }
    if blocks_verified != head.block_count {
        return Err(anyhow!(
            "peer advertised {} blocks but verifier received {}",
            head.block_count,
            blocks_verified
        ));
    }

    Ok(VerifyReport {
        chain_id: head.chain_id,
        genesis_hash,
        tip_height,
        blocks_verified,
        transactions_verified,
        legacy_unsigned_transactions,
        ledger: ledger.report(),
    })
}

/// Verifier entry point used by the `--verify-peer` CLI mode. Runs one pass
/// (or repeats every `interval` when `once` is false), logging the result.
pub async fn run_verifier(
    peer: String,
    expect_chain_id: Option<String>,
    interval: Duration,
    once: bool,
) -> Result<()> {
    loop {
        match verify_against_peer(&peer, expect_chain_id.as_deref()).await {
            Ok(report) => {
                tracing::info!(
                    peer = %peer,
                    chain_id = %report.chain_id,
                    genesis_hash = %report.genesis_hash,
                    tip_height = report.tip_height,
                    blocks_verified = report.blocks_verified,
                    transactions_verified = report.transactions_verified,
                    legacy_unsigned_transactions = report.legacy_unsigned_transactions,
                    native_supply_ants = report.ledger.native_supply_ants,
                    legacy_issuance_ants = report.ledger.legacy_issuance_ants,
                    activation_credited_ants = report.ledger.activation_credited_ants,
                    tokens = report.ledger.tokens,
                    "chain verification PASSED: hash chain, signatures and ledger invariants are valid"
                );
            }
            Err(error) => {
                tracing::error!(
                    peer = %peer,
                    ?error,
                    "chain verification FAILED"
                );
                if once {
                    return Err(error);
                }
            }
        }

        if once {
            return Ok(());
        }

        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::verify_block_against_prev;
    use crate::block::Block;
    use chrono::{Duration as ChronoDuration, TimeZone, Utc};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// A peer that serves `blocks` of `chain_id` as they stand at each request (`/sync/head`,
    /// `/blocks`), valid or not, on a local port. Returns its URL.
    pub(crate) async fn serve_blocks(
        chain_id: &'static str,
        blocks: Arc<Mutex<Vec<Block>>>,
    ) -> String {
        use axum::{extract::Query, routing::get, Json, Router};

        #[derive(serde::Deserialize)]
        struct Range {
            from: u64,
            to: u64,
        }
        let heads = blocks.clone();
        let app = Router::new()
            .route(
                "/sync/head",
                get(move || {
                    let blocks = heads.lock().unwrap();
                    let head = crate::state::SyncHead {
                        chain_id: chain_id.to_owned(),
                        genesis_hash: blocks.first().map(|b| b.hash.clone()).unwrap_or_default(),
                        tip_height: blocks.last().map(|b| b.block_height),
                        tip_hash: blocks.last().map(|b| b.hash.clone()).unwrap_or_default(),
                        block_count: blocks.len() as u64,
                    };
                    async move { Json(head) }
                }),
            )
            .route(
                "/blocks",
                get(move |Query(range): Query<Range>| {
                    let page: Vec<Block> = blocks
                        .lock()
                        .unwrap()
                        .iter()
                        .skip(range.from as usize)
                        .take(range.to.saturating_sub(range.from) as usize + 1)
                        .cloned()
                        .collect();
                    async move { Json(page) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }

    /// `--verify-peer` at the AIP-9 activation position: the last block before it passes without
    /// an SLH-DSA signature, and a history whose first block under the rule lacks either
    /// signature, or has an invalid one, fails there.
    #[tokio::test]
    async fn verify_peer_needs_both_signatures_from_the_activation_position() {
        use crate::pq::testing::{self, LENGTH, POSITION};

        let served = Arc::new(Mutex::new(testing::chain()));
        let url = serve_blocks(testing::CHAIN, served.clone()).await;
        let report = super::verify_against_peer(&url, Some(testing::CHAIN))
            .await
            .unwrap();
        assert_eq!(report.blocks_verified, LENGTH as u64);
        for (broken, blocks) in testing::broken_at_activation() {
            *served.lock().unwrap() = blocks;
            let error = super::verify_against_peer(&url, Some(testing::CHAIN))
                .await
                .unwrap_err();
            let error = format!("{error:#}");
            assert!(
                error.contains(&format!("position {POSITION}")),
                "{broken}: {error}"
            );
        }
    }

    /// Offline replay of a downloaded history through the follower checks and
    /// the producer's startup validation, to prove a consensus change keeps
    /// every historical block valid. `ANET_VERIFY_DIR` holds `head.json` (from
    /// `/sync/head`) and `page-*.json` pages (`/blocks?from=&to=&position=true`):
    /// `ANET_VERIFY_DIR=dir cargo test --release -- --ignored verify_downloaded_history`
    /// `ANET_REHEARSE_AIP3_HEIGHT=<height>` rehearses AIP-3 from that height
    /// (`docs/aips/aip-3.md` §6); test builds only, so no node reads it.
    #[test]
    #[ignore]
    fn verify_downloaded_history() {
        let dir = std::env::var("ANET_VERIFY_DIR").expect("set ANET_VERIFY_DIR");
        if let Ok(height) = std::env::var("ANET_REHEARSE_AIP3_HEIGHT") {
            crate::validator_set::rehearse_from(
                height
                    .trim()
                    .parse()
                    .expect("ANET_REHEARSE_AIP3_HEIGHT is a block height"),
            );
        }
        let (head, blocks) =
            super::read_history(std::path::Path::new(&dir)).expect("downloaded history");

        let mut ledger = crate::ledger::LedgerVerifier::new(&head.chain_id);
        let mut previous_hash = "GENESIS".to_owned();
        let mut previous_epoch_end = None;
        for (position, block) in blocks.iter().enumerate() {
            verify_block_against_prev(block, &previous_hash, previous_epoch_end, &head.chain_id)
                .and_then(|_| ledger.apply(position as u64, block))
                .unwrap_or_else(|error| panic!("position {position}: {error:#}"));
            previous_hash = block.hash.clone();
            previous_epoch_end = Some(block.epoch_end);
        }
        assert_eq!(previous_hash, head.tip_hash);
        assert_eq!(blocks[0].hash, head.genesis_hash);
        crate::state::validate_block_sequence(&blocks, &head.chain_id)
            .expect("producer startup validation");
        crate::validator_set::Ledger::replay(&head.chain_id, &blocks)
            .expect("producer startup replay (AIP-3)");
        println!("verified {} blocks: {:?}", blocks.len(), ledger.report());
    }

    const TEST_CHAIN_ID: &str = "anet-private-mainnet-1";

    fn test_block(height: u64, previous_hash: &str, epoch_index: i64) -> Block {
        let base = Utc
            .timestamp_opt(1_700_000_000, 0)
            .single()
            .expect("base time");
        let epoch_start = base + ChronoDuration::seconds(epoch_index * 10);
        let epoch_end = epoch_start + ChronoDuration::seconds(2);
        Block::new(
            height,
            epoch_start,
            epoch_end,
            previous_hash.to_owned(),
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
        .expect("valid test block")
    }

    #[test]
    fn verify_block_links_accepts_chain_and_rejects_breaks() {
        let b0 = test_block(0, "GENESIS", 0);
        verify_block_against_prev(&b0, "GENESIS", None, TEST_CHAIN_ID)
            .expect("genesis block verifies");

        let b1 = test_block(1, &b0.hash, 1);
        verify_block_against_prev(&b1, &b0.hash, Some(b0.epoch_end), TEST_CHAIN_ID)
            .expect("linked block verifies");

        // A wrong previous_hash breaks the chain and must be rejected — the
        // property that keeps every follower on the one canonical chain.
        let err = verify_block_against_prev(&b1, "deadbeef", Some(b0.epoch_end), TEST_CHAIN_ID)
            .expect_err("broken link must be rejected");
        assert!(err.to_string().contains("breaks the hash chain"));

        // A backwards epoch must be rejected.
        let future_end = b1.epoch_end + ChronoDuration::seconds(3600);
        let err = verify_block_against_prev(&b1, &b0.hash, Some(future_end), TEST_CHAIN_ID)
            .expect_err("backwards epoch must be rejected");
        assert!(err.to_string().contains("overlaps an earlier epoch"));
    }
}
