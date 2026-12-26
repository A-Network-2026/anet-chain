//! Who may sign blocks (protocol amendment 5.3). The mainnet rule is built into
//! the node, so the producer, every follower and the standalone verifier
//! enforce it without configuration. A block signature is not part of the
//! block hash, so it is required by chain position: from the first signed
//! block on, a peer cannot strip signatures or extend the chain with blocks
//! of its own.

use anyhow::{bail, Result};

use crate::block::Block;

pub const MAINNET_CHAIN_ID: &str = "anet-private-mainnet-1";
pub const MAINNET_GENESIS_HASH: &str =
    "24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b";
/// SHA-256 of the producer's genesis configuration (`ANET_GENESIS_PATH`): the
/// accounts the producer starts from before it replays the blocks.
pub const MAINNET_GENESIS_CONFIG_SHA256: &str =
    "9ca1f3412c684aaacc5f130cac0377be6ba59e01de02613a53e19e08668531d8";
/// Published successor key. It has no authority until a recovery release adds
/// it to `MAINNET_SIGNERS` from the position after the last valid producer block.
pub const MAINNET_DESIGNATED_SUCCESSOR: &str = "ANET6B2ADC37F70C51AB3943CBDEF2BB85E31D8E";

/// From chain position `from_position` on, every block must be signed by `address`.
#[derive(Debug, Clone, Copy)]
pub struct Signer<'a> {
    pub from_position: u64,
    pub address: &'a str,
}

/// Position 44,684 holds block height 44,677, the first signed block; every
/// block since is signed by this producer.
const MAINNET_SIGNERS: &[Signer<'static>] = &[Signer {
    from_position: 44_684,
    address: "ANET42B8FE58FF57D3F095B5C26294DCD785C2B0",
}];

pub fn signers(chain_id: &str) -> &'static [Signer<'static>] {
    if chain_id == MAINNET_CHAIN_ID {
        MAINNET_SIGNERS
    } else {
        &[]
    }
}

/// The address that must sign the block at `position`, if the chain has a rule.
pub fn required_signer(chain_id: &str, position: u64) -> Option<&'static str> {
    active(signers(chain_id), position).map(|signer| signer.address)
}

fn active<'a>(signers: &[Signer<'a>], position: u64) -> Option<Signer<'a>> {
    signers
        .iter()
        .rev()
        .find(|signer| signer.from_position <= position)
        .copied()
}

/// Check the block at chain `position` (0 = genesis) against the built-in rule.
pub fn check(chain_id: &str, position: u64, block: &Block) -> Result<()> {
    if chain_id == MAINNET_CHAIN_ID && position == 0 && block.hash != MAINNET_GENESIS_HASH {
        bail!("block 0 is not the A Network mainnet genesis block");
    }
    check_with(signers(chain_id), chain_id, position, block)?;
    crate::pq::check(chain_id, position, block)
}

fn check_with(signers: &[Signer<'_>], chain_id: &str, position: u64, block: &Block) -> Result<()> {
    let Some(first) = signers.first() else {
        return Ok(());
    };
    let signer = block.signed_by(chain_id)?;
    match (active(signers, position), signer) {
        (Some(required), Some(address)) if address == required.address => Ok(()),
        (Some(required), Some(address)) => bail!(
            "block at position {position} is signed by {address}, not the authorized producer {}",
            required.address
        ),
        (Some(required), None) => bail!(
            "block at position {position} is unsigned; it must be signed by {}",
            required.address
        ),
        (None, Some(address)) if address != first.address => bail!(
            "block at position {position} is signed by {address}, not the producer {}",
            first.address
        ),
        (None, _) => Ok(()),
    }
}

/// The producer's check before sealing the block at `position`, so it never
/// seals a block that every node would reject.
pub fn ensure_can_sign(chain_id: &str, position: u64, signer: Option<&str>) -> Result<()> {
    match required_signer(chain_id, position) {
        Some(required) if signer != Some(required) => bail!(
            "ANET_BLOCK_SIGNING_KEY ({}) is not the authorized block producer {required}; refusing to seal the block at position {position}",
            signer.unwrap_or("unset")
        ),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone, Utc};
    use secp256k1::{PublicKey, Secp256k1, SecretKey};

    use super::{check, check_with, ensure_can_sign, required_signer, Signer, MAINNET_CHAIN_ID};
    use crate::{block::Block, transaction::derive_address_from_public_key};

    const CHAIN: &str = "anet-authority-test";

    fn key(byte: u8) -> (SecretKey, String) {
        let secret = SecretKey::from_slice(&[byte; 32]).unwrap();
        let address = derive_address_from_public_key(&PublicKey::from_secret_key(
            &Secp256k1::signing_only(),
            &secret,
        ));
        (secret, address)
    }

    fn block(height: u64, signer: Option<&SecretKey>) -> Block {
        let start =
            Utc.timestamp_opt(1_700_000_000, 0).unwrap() + Duration::seconds(height as i64 * 10);
        let mut block = Block::new(
            height,
            start,
            start + Duration::seconds(2),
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
            String::new(),
            String::new(),
        )
        .unwrap();
        if let Some(secret) = signer {
            block.sign_as_producer(CHAIN, secret).unwrap();
        }
        block
    }

    #[test]
    fn signatures_are_mandatory_from_the_first_signed_position() {
        let (producer, producer_address) = key(7);
        let (stranger, _) = key(9);
        let schedule = [Signer {
            from_position: 5,
            address: &producer_address,
        }];

        // Before the boundary: unsigned, or signed by the producer only.
        check_with(&schedule, CHAIN, 4, &block(4, None)).unwrap();
        check_with(&schedule, CHAIN, 4, &block(4, Some(&producer))).unwrap();
        assert!(check_with(&schedule, CHAIN, 4, &block(4, Some(&stranger))).is_err());

        // From the boundary: signed by the producer, never unsigned or by anyone else.
        check_with(&schedule, CHAIN, 5, &block(5, Some(&producer))).unwrap();
        assert!(check_with(&schedule, CHAIN, 5, &block(5, Some(&stranger))).is_err());
        let mut stripped = block(6, Some(&producer));
        stripped.producer_signature = None;
        let error = check_with(&schedule, CHAIN, 6, &stripped).unwrap_err();
        assert!(error.to_string().contains("unsigned"), "{error}");

        // A signature is bound to its chain: the same block signed for another chain fails.
        let mut foreign = block(7, None);
        foreign
            .sign_as_producer("another-chain", &producer)
            .unwrap();
        assert!(check_with(&schedule, CHAIN, 7, &foreign).is_err());
    }

    #[test]
    fn a_recovery_release_hands_authority_to_the_successor_at_a_pinned_position() {
        let (producer, producer_address) = key(7);
        let (successor, successor_address) = key(8);
        let schedule = [
            Signer {
                from_position: 5,
                address: &producer_address,
            },
            Signer {
                from_position: 10,
                address: &successor_address,
            },
        ];
        check_with(&schedule, CHAIN, 9, &block(9, Some(&producer))).unwrap();
        assert!(check_with(&schedule, CHAIN, 9, &block(9, Some(&successor))).is_err());
        check_with(&schedule, CHAIN, 10, &block(10, Some(&successor))).unwrap();
        assert!(check_with(&schedule, CHAIN, 10, &block(10, Some(&producer))).is_err());
    }

    #[test]
    fn mainnet_rules_are_built_in() {
        assert_eq!(required_signer(MAINNET_CHAIN_ID, 44_683), None);
        assert_eq!(
            required_signer(MAINNET_CHAIN_ID, 44_684),
            Some("ANET42B8FE58FF57D3F095B5C26294DCD785C2B0")
        );
        assert_eq!(required_signer("anet-devnet-1", 44_684), None);
        let error = check(MAINNET_CHAIN_ID, 0, &block(0, None)).unwrap_err();
        assert!(error.to_string().contains("genesis"), "{error}");
        assert!(check(MAINNET_CHAIN_ID, 44_684, &block(44_677, None)).is_err());

        ensure_can_sign(MAINNET_CHAIN_ID, 44_683, None).unwrap();
        ensure_can_sign(
            MAINNET_CHAIN_ID,
            50_000,
            Some("ANET42B8FE58FF57D3F095B5C26294DCD785C2B0"),
        )
        .unwrap();
        assert!(ensure_can_sign(MAINNET_CHAIN_ID, 50_000, None).is_err());
        assert!(ensure_can_sign(
            MAINNET_CHAIN_ID,
            50_000,
            Some(super::MAINNET_DESIGNATED_SUCCESSOR)
        )
        .is_err());
        ensure_can_sign("anet-devnet-1", 50_000, None).unwrap();
    }
}
