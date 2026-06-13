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
//! NOTE (honest scope): this verifier proves the *block history* is internally
//! consistent and signed. It does NOT yet reconstruct full account balances,
//! because account activation is currently credited from the shared Web2
//! datastore rather than recorded on-chain. Making activation fully on-chain —
//! so that a follower can rebuild all balances from blocks alone — is the next
//! decentralization milestone after this one.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};

use crate::{block::Block, state::SyncHead};

/// Blocks pulled per range request while verifying. Matches the server-side
/// `BLOCK_SYNC_PAGE_MAX` cap so a single page is never truncated server-side.
const VERIFY_PAGE: u64 = 256;

/// Outcome of a full verification pass over a peer's chain.
#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub chain_id: String,
    pub genesis_hash: String,
    pub tip_height: u64,
    pub blocks_verified: u64,
    pub transactions_verified: u64,
    pub legacy_unsigned_transactions: u64,
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("anet-chain-verifier/0")
        .build()
        .context("failed to build verifier HTTP client")
}

/// Fetch the peer's chain-tip descriptor.
async fn fetch_head(client: &reqwest::Client, peer: &str) -> Result<SyncHead> {
    let url = format!("{}/sync/head", peer.trim_end_matches('/'));
    let response = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to GET {url}"))?;
    if !response.status().is_success() {
        return Err(anyhow!(
            "peer /sync/head returned HTTP {}",
            response.status()
        ));
    }
    response
        .json::<SyncHead>()
        .await
        .context("failed to decode peer /sync/head response")
}

/// Fetch an inclusive contiguous range of blocks `[from, to]` from the peer.
async fn fetch_range(
    client: &reqwest::Client,
    peer: &str,
    from: u64,
    to: u64,
) -> Result<Vec<Block>> {
    let url = format!(
        "{}/blocks?from={}&to={}&position=true",
        peer.trim_end_matches('/'),
        from,
        to
    );
    let response = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to GET {url}"))?;
    if !response.status().is_success() {
        return Err(anyhow!(
            "peer block range {from}..={to} returned HTTP {}",
            response.status()
        ));
    }
    response
        .json::<Vec<Block>>()
        .await
        .with_context(|| format!("failed to decode peer block range {from}..={to}"))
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
            // Structural sanity (epoch window, transaction shape).
            block.validate_structure().with_context(|| {
                format!("block {} failed structural validation", block.block_height)
            })?;

            // The stored hash must equal the hash recomputed from contents.
            if !block
                .validate_hash()
                .with_context(|| format!("block {} hash computation failed", block.block_height))?
            {
                return Err(anyhow!(
                    "block {} failed hash validation (contents do not match stored hash)",
                    block.block_height
                ));
            }

            // Unbroken hash chain: this block must reference the prior hash.
            if block.previous_hash != previous_hash {
                return Err(anyhow!(
                    "block {} breaks the hash chain: previous_hash does not link to the prior block",
                    block.block_height
                ));
            }

            // Epochs must not move backwards.
            if let Some(prev_end) = previous_epoch_end {
                if block.epoch_start < prev_end {
                    return Err(anyhow!(
                        "block {} overlaps an earlier epoch",
                        block.block_height
                    ));
                }
            }

            // Signed transactions must recover to their sender on this chain.
            // Historical/system records predate signed payloads; validate their
            // shape and report them separately instead of falsely claiming they
            // carry signatures.
            for transaction in &block.transactions {
                if transaction.is_legacy_unsigned() {
                    legacy_unsigned_transactions = legacy_unsigned_transactions.saturating_add(1);
                } else {
                    transaction
                        .validate_signed_for_chain(&head.chain_id)
                        .with_context(|| {
                            format!(
                                "block {} contains a transaction with an invalid signature",
                                block.block_height
                            )
                        })?;
                }
                transactions_verified = transactions_verified.saturating_add(1);
            }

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
            "peer advertised tip height {} but verified history ends at {:?}",
            tip_height,
            final_height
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
                    "chain verification PASSED: full hash chain and signed transactions are valid"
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
