//! `--restore-from`: rebuild a producer from a downloaded history, so the chain
//! can continue on a new server when the old one is lost. Nothing is written
//! unless every block verifies and the genesis configuration belongs to the
//! chain; then the whole history is written in one transaction.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};

use crate::{
    activation::GenesisConfig,
    authority,
    block::Block,
    db,
    ledger::LedgerVerifier,
    state::{self, SyncHead},
    sync,
};

pub async fn run(dir: &Path, genesis_path: &Path) -> Result<()> {
    let (head, blocks) = sync::read_history(dir)?;
    let genesis_block = blocks
        .first()
        .ok_or_else(|| anyhow!("the history is empty"))?;

    // The producer starts from its genesis configuration, then replays the
    // blocks. Without a copy at the genesis path, use the archived one.
    let archived = dir.join("producer-genesis.json");
    let from_archive = !genesis_path.exists() && archived.exists();
    let source = if from_archive {
        archived.as_path()
    } else {
        genesis_path
    };
    let bytes = std::fs::read(source).with_context(|| {
        format!(
            "no genesis configuration at {} or in the archive",
            genesis_path.display()
        )
    })?;
    let genesis: GenesisConfig = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid genesis configuration at {}", source.display()))?;
    if genesis.chain_id != head.chain_id || genesis.genesis_time != genesis_block.epoch_start {
        return Err(anyhow!(
            "the genesis configuration at {} does not belong to chain {} (block 0 at {})",
            source.display(),
            head.chain_id,
            genesis_block.epoch_start
        ));
    }
    if head.chain_id == authority::MAINNET_CHAIN_ID
        && hex::encode(Sha256::digest(&bytes)) != authority::MAINNET_GENESIS_CONFIG_SHA256
    {
        return Err(anyhow!(
            "the genesis configuration at {} is not the mainnet producer's (SHA-256 {})",
            source.display(),
            authority::MAINNET_GENESIS_CONFIG_SHA256
        ));
    }

    verify(&head, &blocks)?;

    let client = db::connect().await?;
    db::restore_chain(client.as_ref(), &head.chain_id, &blocks).await?;
    if from_archive {
        if let Some(parent) = genesis_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(genesis_path, &bytes).with_context(|| {
            format!(
                "chain restored, but writing {} failed",
                genesis_path.display()
            )
        })?;
    }
    println!(
        "restored {} blocks of {} (tip height {}, hash {}); start the producer with --bootstrap --start-node and its ANET_BLOCK_SIGNING_KEY",
        blocks.len(),
        head.chain_id,
        head.tip_height.unwrap_or_default(),
        head.tip_hash
    );
    Ok(())
}

/// Every block, with the follower rules and the producer's startup checks, and the history
/// against its `head.json`.
fn verify(head: &SyncHead, blocks: &[Block]) -> Result<()> {
    let mut ledger = LedgerVerifier::new(&head.chain_id);
    let mut previous_hash = "GENESIS".to_owned();
    let mut previous_epoch_end = None;
    for (position, block) in blocks.iter().enumerate() {
        sync::verify_block_against_prev(block, &previous_hash, previous_epoch_end, &head.chain_id)
            .and_then(|_| ledger.apply(position as u64, block))
            .with_context(|| format!("block at position {position} failed verification"))?;
        previous_hash = block.hash.clone();
        previous_epoch_end = Some(block.epoch_end);
    }
    let genesis_hash = blocks.first().map(|block| block.hash.as_str());
    if genesis_hash != Some(head.genesis_hash.as_str()) || previous_hash != head.tip_hash {
        return Err(anyhow!("the blocks do not match head.json"));
    }
    state::validate_block_sequence(blocks, &head.chain_id)
}

#[cfg(test)]
mod tests {
    use crate::pq::testing;

    /// `--restore-from` at the AIP-9 activation position: nothing is restored
    /// from a history whose first block under the rule lacks either signature
    /// or has an invalid one.
    #[test]
    fn restore_needs_both_signatures_from_the_activation_position() {
        let chain = testing::chain();
        super::verify(&testing::head(&chain), &chain).unwrap();
        for (broken, blocks) in testing::broken_at_activation() {
            let error = super::verify(&testing::head(&blocks), &blocks).unwrap_err();
            let error = format!("{error:#}");
            let expected = format!(
                "block at position {} failed verification",
                testing::POSITION
            );
            assert!(error.contains(&expected), "{broken}: {error}");
        }
    }
}
