//! Post-quantum block authentication (AIP-9, phase 1 of `docs/QUANTUM_PLAN.md`).
//!
//! From an activation position, every block carries two producer signatures and a node accepts
//! it only if both verify: the secp256k1 ECDSA signature of amendment 5.3 and an SLH-DSA-SHA2-128s
//! signature (NIST FIPS 205, security rests only on SHA-256). There is no fallback to one of them.
//!
//! The SLH-DSA signature covers `anet-block-v2|0302|{chain_id}|{block_height}|{block_hash}` with
//! the FIPS 205 context `anet/{chain_id}/block/v2`, so it is bound to the chain, the record type
//! and the hybrid scheme id. Like the ECDSA signature it is not part of the block hash, so adding
//! it changes no block hash and no earlier block.
//!
//! Mainnet has no activation position: its rules are compiled into the node and none is set yet.
//! Devnets and the public testnet set one in `testnet.env` with `ANET_TEST_PQ_BLOCK_POSITION` and
//! `ANET_TEST_PQ_BLOCK_KEY` (the SLH-DSA public key), the same way they set the other `ANET_TEST_*`
//! activation heights.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use slh_dsa::{signature::Keypair, Sha2_128s, Signature, SigningKey, VerifyingKey};

use crate::{authority::MAINNET_CHAIN_ID, block::Block};

/// Scheme id of the hybrid block signature in the registry of `docs/PQC_ARCHITECTURE.md`.
pub const BLOCK_SCHEME_ID: &str = "0302";
pub const BLOCK_SCHEME: &str = "secp256k1 ECDSA + SLH-DSA-SHA2-128s (FIPS 205)";
/// SLH-DSA-SHA2-128s sizes (FIPS 205, table 2): n, public key and signature bytes.
const N: usize = 16;
const PUBLIC_KEY_BYTES: usize = 32;
const SECRET_KEY_BYTES: usize = 64;
const SIGNATURE_BYTES: usize = 7_856;
/// `SIGNATURE_BYTES` as unpadded base64url.
const SIGNATURE_CHARS: usize = (SIGNATURE_BYTES * 4).div_ceil(3);

/// From chain position `from_position` on, blocks must carry an SLH-DSA signature by `public_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub from_position: u64,
    pub public_key: Vec<u8>,
}

/// The chain's post-quantum block rule. Mainnet has none; other chains read it from the
/// environment (`ANET_TEST_PQ_BLOCK_POSITION`, `ANET_TEST_PQ_BLOCK_KEY`).
pub fn rule(chain_id: &str) -> Option<Rule> {
    if chain_id == MAINNET_CHAIN_ID {
        return None;
    }
    rule_from(
        std::env::var("ANET_TEST_PQ_BLOCK_POSITION").ok().as_deref(),
        std::env::var("ANET_TEST_PQ_BLOCK_KEY").ok().as_deref(),
    )
}

fn rule_from(position: Option<&str>, key: Option<&str>) -> Option<Rule> {
    let from_position = position?.trim().parse().ok()?;
    let public_key = hex::decode(key?.trim()).ok()?;
    (public_key.len() == PUBLIC_KEY_BYTES).then_some(Rule {
        from_position,
        public_key,
    })
}

/// What the SLH-DSA signature covers.
pub fn signing_message(chain_id: &str, block: &Block) -> Vec<u8> {
    format!(
        "anet-block-v2|{BLOCK_SCHEME_ID}|{chain_id}|{}|{}",
        block.block_height, block.hash
    )
    .into_bytes()
}

/// FIPS 205 context string: binds the signature to the chain and the record type.
pub fn context(chain_id: &str) -> Vec<u8> {
    format!("anet/{chain_id}/block/v2").into_bytes()
}

/// The producer's SLH-DSA key: 128 hex characters (the FIPS 205 secret key) in
/// `ANET_BLOCK_PQ_SIGNING_KEY`, or in the file named by `ANET_BLOCK_PQ_SIGNING_KEY_FILE`.
pub fn signing_key() -> Option<&'static SigningKey<Sha2_128s>> {
    static KEY: std::sync::OnceLock<Option<SigningKey<Sha2_128s>>> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let raw = match std::env::var("ANET_BLOCK_PQ_SIGNING_KEY") {
            Ok(raw) if !raw.trim().is_empty() => raw,
            _ => {
                let path = std::env::var("ANET_BLOCK_PQ_SIGNING_KEY_FILE").ok()?;
                std::fs::read_to_string(path.trim())
                    .map_err(|error| {
                        tracing::warn!("ANET_BLOCK_PQ_SIGNING_KEY_FILE {path}: {error}");
                    })
                    .ok()?
            }
        };
        let key = parse_secret_key(&raw);
        if key.is_none() {
            tracing::error!("the post-quantum block key is not 128 hex characters; blocks get no SLH-DSA signature");
        }
        key
    })
    .as_ref()
}

fn parse_secret_key(raw: &str) -> Option<SigningKey<Sha2_128s>> {
    let bytes = hex::decode(raw.trim()).ok()?;
    if bytes.len() != SECRET_KEY_BYTES {
        return None;
    }
    SigningKey::<Sha2_128s>::try_from(bytes.as_slice()).ok()
}

/// Hex public key of a signing key.
pub fn public_key_hex(key: &SigningKey<Sha2_128s>) -> String {
    hex::encode(key.verifying_key().to_bytes())
}

/// A new key pair from the operating system's randomness (FIPS 205 `slh_keygen`): the three
/// n-byte seeds go to `slh_keygen_internal`. Returns (secret key hex, public key hex).
pub fn generate() -> Result<(String, String)> {
    let mut seeds = [0_u8; 3 * N];
    getrandom::getrandom(&mut seeds).map_err(|error| anyhow!("no randomness: {error}"))?;
    let key = SigningKey::<Sha2_128s>::slh_keygen_internal(
        &seeds[..N],
        &seeds[N..2 * N],
        &seeds[2 * N..],
    );
    seeds.fill(0);
    Ok((hex::encode(key.to_bytes()), public_key_hex(&key)))
}

/// Writes a new secret key to `path` (owner read/write only; never overwrites) and returns the
/// public key, for `--new-pq-block-key`.
pub fn write_new_key(path: &Path) -> Result<String> {
    let (secret, public) = generate()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    let mut file = options.open(path).with_context(|| {
        format!(
            "creating {} (an existing key is never overwritten)",
            path.display()
        )
    })?;
    file.write_all(secret.as_bytes())?;
    file.sync_all()?;
    Ok(public)
}

/// Adds the producer's SLH-DSA signature to a sealed block (hedged: n fresh random bytes).
pub fn sign(block: &mut Block, chain_id: &str, key: &SigningKey<Sha2_128s>) -> Result<()> {
    let mut opt_rand = [0_u8; N];
    getrandom::getrandom(&mut opt_rand).map_err(|error| anyhow!("no randomness: {error}"))?;
    let signature = key
        .try_sign_with_context(
            &signing_message(chain_id, block),
            &context(chain_id),
            Some(&opt_rand),
        )
        .map_err(|_| anyhow!("SLH-DSA signing failed"))?;
    block.producer_pq_signature = Some(URL_SAFE_NO_PAD.encode(signature.to_bytes()));
    Ok(())
}

/// Verifies the block's SLH-DSA signature against `public_key`.
pub fn verify(block: &Block, chain_id: &str, public_key: &[u8]) -> Result<()> {
    let encoded = block
        .producer_pq_signature
        .as_deref()
        .ok_or_else(|| anyhow!("the block has no SLH-DSA signature"))?;
    // Sizes are checked before any decoding or hashing.
    if encoded.len() != SIGNATURE_CHARS {
        bail!(
            "the SLH-DSA signature has {} characters, not {SIGNATURE_CHARS}",
            encoded.len()
        );
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| anyhow!("the SLH-DSA signature is not base64url"))?;
    let signature = Signature::<Sha2_128s>::try_from(bytes.as_slice())
        .map_err(|_| anyhow!("the SLH-DSA signature is malformed"))?;
    let key = VerifyingKey::<Sha2_128s>::try_from(public_key)
        .map_err(|_| anyhow!("the SLH-DSA public key is malformed"))?;
    key.try_verify_with_context(
        &signing_message(chain_id, block),
        &context(chain_id),
        &signature,
    )
    .map_err(|_| anyhow!("the SLH-DSA signature does not verify"))
}

/// The rule for the block at chain `position`: from the activation position both producer
/// signatures must be present and valid.
pub fn check(chain_id: &str, position: u64, block: &Block) -> Result<()> {
    match rule(chain_id) {
        Some(rule) => {
            let pinned = std::env::var("ANET_PRODUCER_ADDRESS").ok();
            let pinned = pinned.as_deref().map(str::trim).filter(|a| !a.is_empty());
            check_with(&rule, pinned, chain_id, position, block)
        }
        None => Ok(()),
    }
}

/// `pinned`: the chain's ECDSA producer address (`ANET_PRODUCER_ADDRESS` on the testnet).
fn check_with(
    rule: &Rule,
    pinned: Option<&str>,
    chain_id: &str,
    position: u64,
    block: &Block,
) -> Result<()> {
    if position < rule.from_position {
        return Ok(());
    }
    let Some(signer) = block.signed_by(chain_id)? else {
        bail!(
            "block at position {position} has no ECDSA producer signature; from position {} both block signatures are required",
            rule.from_position
        );
    };
    if let Some(expected) = pinned {
        if signer != expected {
            bail!(
                "block at position {position} is signed by {signer}, not the producer {expected}"
            );
        }
    }
    verify(block, chain_id, &rule.public_key).with_context(|| {
        format!(
            "block at position {position} fails post-quantum block authentication (required from position {})",
            rule.from_position
        )
    })
}

/// The producer's check before sealing the block at `position`.
pub fn ensure_can_sign(chain_id: &str, position: u64) -> Result<()> {
    let Some(rule) = rule(chain_id) else {
        return Ok(());
    };
    if position < rule.from_position {
        return Ok(());
    }
    match signing_key() {
        Some(key) if key.verifying_key().to_bytes().as_slice() == rule.public_key.as_slice() => Ok(()),
        Some(key) => bail!(
            "the post-quantum block key ({}) is not ANET_TEST_PQ_BLOCK_KEY; refusing to seal the block at position {position}",
            public_key_hex(key)
        ),
        None => bail!(
            "no post-quantum block key (ANET_BLOCK_PQ_SIGNING_KEY or ANET_BLOCK_PQ_SIGNING_KEY_FILE); refusing to seal the block at position {position}"
        ),
    }
}

/// The `post_quantum` part of `GET /network/consensus`.
pub fn consensus_json(chain_id: &str) -> serde_json::Value {
    let block_authentication = rule(chain_id).map(|rule| {
        serde_json::json!({
            "scheme": BLOCK_SCHEME,
            "scheme_id": format!("0x{BLOCK_SCHEME_ID}"),
            "required_from_position": rule.from_position,
            "slh_dsa_public_key": hex::encode(&rule.public_key),
            "signed_message": format!("anet-block-v2|{BLOCK_SCHEME_ID}|{chain_id}|{{block_height}}|{{block_hash}}"),
            "context": String::from_utf8_lossy(&context(chain_id)),
            "block_field": "producer_pq_signature (base64url, 7,856 bytes)",
            "policy": "both_ecdsa_and_slh_dsa_must_verify_no_fallback",
            "producer_signs": signing_key().is_some(),
            "spec": "docs/aips/aip-9.md",
        })
    });
    serde_json::json!({
        "block_authentication": block_authentication,
        "account_authorization": null,
        "plan": "docs/QUANTUM_PLAN.md",
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{TimeZone, Utc};
    use secp256k1::SecretKey;
    use sha2::{Digest, Sha256};

    use super::*;

    const CHAIN: &str = "anet-pq-test";

    fn keys() -> (SigningKey<Sha2_128s>, Vec<u8>) {
        let key = SigningKey::<Sha2_128s>::slh_keygen_internal(&[1; N], &[2; N], &[3; N]);
        let public = key.verifying_key().to_bytes().to_vec();
        (key, public)
    }

    fn block(height: u64) -> Block {
        Block::new(
            height,
            Utc.with_ymd_and_hms(2026, 12, 27, 0, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 27, 0, 0, 2).unwrap(),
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
        .unwrap()
    }

    fn signed(height: u64, key: &SigningKey<Sha2_128s>) -> Block {
        let mut block = block(height);
        block
            .sign_as_producer(CHAIN, &SecretKey::from_slice(&[7; 32]).unwrap())
            .unwrap();
        sign(&mut block, CHAIN, key).unwrap();
        block
    }

    #[test]
    fn a_signed_block_verifies_and_nothing_else_does() {
        let (key, public) = keys();
        let block = signed(5, &key);
        assert_eq!(
            block.producer_pq_signature.as_deref().unwrap().len(),
            SIGNATURE_CHARS
        );
        verify(&block, CHAIN, &public).unwrap();

        let mut other_hash = block.clone();
        other_hash.hash = "1".repeat(64);
        assert!(verify(&other_hash, CHAIN, &public).is_err(), "block hash");
        let mut other_height = block.clone();
        other_height.block_height = 6;
        assert!(verify(&other_height, CHAIN, &public).is_err(), "height");
        assert!(
            verify(&block, "anet-testnet-2", &public).is_err(),
            "chain id"
        );
        let (_, stranger) = {
            let k = SigningKey::<Sha2_128s>::slh_keygen_internal(&[9; N], &[8; N], &[7; N]);
            let p = k.verifying_key().to_bytes().to_vec();
            (k, p)
        };
        assert!(verify(&block, CHAIN, &stranger).is_err(), "other key");

        let mut flipped = block.clone();
        let mut bytes = URL_SAFE_NO_PAD
            .decode(flipped.producer_pq_signature.as_deref().unwrap())
            .unwrap();
        bytes[1000] ^= 1;
        flipped.producer_pq_signature = Some(URL_SAFE_NO_PAD.encode(&bytes));
        assert!(verify(&flipped, CHAIN, &public).is_err(), "one flipped bit");
        for garbage in [
            "",
            "!!!",
            &"A".repeat(SIGNATURE_CHARS + 4),
            &"*".repeat(SIGNATURE_CHARS),
        ] {
            let mut bad = block.clone();
            bad.producer_pq_signature = Some(garbage.to_owned());
            assert!(
                verify(&bad, CHAIN, &public).is_err(),
                "garbage {}",
                garbage.len()
            );
        }
    }

    #[test]
    fn the_signature_changes_no_block_hash_and_survives_json() {
        let (key, public) = keys();
        let block = signed(3, &key);
        assert_eq!(block.compute_hash().unwrap(), block.hash);
        let json = serde_json::to_string(&block).unwrap();
        let back: Block = serde_json::from_str(&json).unwrap();
        assert_eq!(back.producer_pq_signature, block.producer_pq_signature);
        verify(&back, CHAIN, &public).unwrap();
        let unsigned = serde_json::to_value(self::block(3)).unwrap();
        assert!(
            unsigned.get("producer_pq_signature").is_none(),
            "absent field is not written"
        );
    }

    #[test]
    fn both_signatures_are_required_from_the_activation_position() {
        let (key, public) = keys();
        let rule = Rule {
            from_position: 10,
            public_key: public,
        };
        let producer = signed(10, &key).signed_by(CHAIN).unwrap().unwrap();
        let pinned = Some(producer.as_str());
        check_with(&rule, pinned, CHAIN, 9, &block(9)).unwrap();
        check_with(&rule, pinned, CHAIN, 10, &signed(10, &key)).unwrap();
        check_with(&rule, None, CHAIN, 10, &signed(10, &key)).unwrap();
        let refused =
            |block: &Block, position| check_with(&rule, pinned, CHAIN, position, block).is_err();
        assert!(refused(&block(10), 10), "unsigned");
        let mut ecdsa_only = signed(11, &key);
        ecdsa_only.producer_pq_signature = None;
        assert!(refused(&ecdsa_only, 11), "no SLH-DSA");
        let mut slh_only = signed(12, &key);
        slh_only.producer_signature = None;
        assert!(refused(&slh_only, 12), "no ECDSA");
        let mut stranger = signed(13, &key);
        stranger
            .sign_as_producer(CHAIN, &SecretKey::from_slice(&[8; 32]).unwrap())
            .unwrap();
        assert!(refused(&stranger, 13), "another ECDSA signer");
    }

    #[test]
    fn rules_parse_strictly_and_mainnet_has_none() {
        let (_, public) = keys();
        let hex_key = hex::encode(&public);
        assert_eq!(
            rule_from(Some(" 42 "), Some(&hex_key)),
            Some(Rule {
                from_position: 42,
                public_key: public
            })
        );
        assert_eq!(rule_from(Some("x"), Some(&hex_key)), None);
        assert_eq!(rule_from(Some("42"), Some("abcd")), None);
        assert_eq!(rule_from(None, Some(&hex_key)), None);
        assert_eq!(rule(MAINNET_CHAIN_ID), None);
        assert!(consensus_json(MAINNET_CHAIN_ID)["block_authentication"].is_null());
    }

    #[test]
    fn keys_round_trip_and_generated_keys_differ() {
        let (secret, public) = generate().unwrap();
        let key = parse_secret_key(&secret).unwrap();
        assert_eq!(public_key_hex(&key), public);
        assert_eq!(secret.len(), 2 * SECRET_KEY_BYTES);
        assert_ne!(generate().unwrap().1, public);
        assert!(parse_secret_key(&secret[2..]).is_none());
    }

    /// Fixed seeds and a fixed randomizer give the same signature on every platform: a change in
    /// the implementation would change these digests (cross-platform determinism).
    #[test]
    fn deterministic_output_is_pinned() {
        let (key, public) = keys();
        assert_eq!(
            hex::encode(&public),
            PINNED_PUBLIC_KEY,
            "public key from seeds 01.., 02.., 03.."
        );
        let signature = key
            .try_sign_with_context(b"anet-pq-kat", b"anet/kat/block/v2", Some(&[4; N]))
            .unwrap();
        assert_eq!(
            hex::encode(Sha256::digest(signature.to_bytes())),
            PINNED_SIGNATURE_SHA256
        );
    }

    const PINNED_PUBLIC_KEY: &str =
        "03030303030303030303030303030303d627c8bad26269965d3ad40ca4457a26";
    const PINNED_SIGNATURE_SHA256: &str =
        "3cd88bed4dab33d2d7e6a26cc767aa926652e56e9cd4e40620e052c82b88d6a2";
}
