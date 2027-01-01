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
//! activation heights. Unlike those, a malformed value, or only one of the two, is an error: a typo
//! must not switch block authentication off.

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

/// The chain's post-quantum block rule. Mainnet has none, whatever the environment holds; other
/// chains read it from `ANET_TEST_PQ_BLOCK_POSITION` and `ANET_TEST_PQ_BLOCK_KEY`: neither set
/// means no rule, and a malformed value or only one of them is an error.
pub fn rule(chain_id: &str) -> Result<Option<Rule>> {
    #[cfg(test)]
    if chain_id == testing::CHAIN {
        return Ok(Some(testing::rule()));
    }
    #[cfg(test)]
    if chain_id == testing::MISCONFIGURED_CHAIN {
        return rule_for(chain_id, Some("110"), None);
    }
    rule_for(
        chain_id,
        setting("ANET_TEST_PQ_BLOCK_POSITION").as_deref(),
        setting("ANET_TEST_PQ_BLOCK_KEY").as_deref(),
    )
}

/// A non-blank environment value.
fn setting(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn rule_for(chain_id: &str, position: Option<&str>, key: Option<&str>) -> Result<Option<Rule>> {
    if chain_id == MAINNET_CHAIN_ID {
        return Ok(None);
    }
    let (position, key) = match (position, key) {
        (None, None) => return Ok(None),
        (Some(position), Some(key)) => (position, key),
        _ => bail!(
            "ANET_TEST_PQ_BLOCK_POSITION and ANET_TEST_PQ_BLOCK_KEY must be set together, or neither"
        ),
    };
    let from_position = position
        .trim()
        .parse()
        .map_err(|_| anyhow!("ANET_TEST_PQ_BLOCK_POSITION is not a chain position"))?;
    let public_key = hex::decode(key.trim())
        .ok()
        .filter(|key| key.len() == PUBLIC_KEY_BYTES)
        .ok_or_else(|| {
            anyhow!(
                "ANET_TEST_PQ_BLOCK_KEY is not an SLH-DSA-SHA2-128s public key ({} hex characters)",
                2 * PUBLIC_KEY_BYTES
            )
        })?;
    Ok(Some(Rule {
        from_position,
        public_key,
    }))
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

/// The producer's SLH-DSA signature on a block it seals: added on a chain with a rule once the
/// key is configured (also before the activation position), never on a chain without one, such
/// as mainnet.
pub fn sign_sealed(block: &mut Block, chain_id: &str) -> Result<()> {
    sign_if_ruled(block, chain_id, rule(chain_id)?.as_ref(), signing_key())
}

fn sign_if_ruled(
    block: &mut Block,
    chain_id: &str,
    rule: Option<&Rule>,
    key: Option<&SigningKey<Sha2_128s>>,
) -> Result<()> {
    match (rule, key) {
        (Some(_), Some(key)) => sign(block, chain_id, key),
        _ => Ok(()),
    }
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
    match rule(chain_id)? {
        Some(rule) => check_with(
            &rule,
            pinned_producer().as_deref(),
            chain_id,
            position,
            block,
        ),
        None => Ok(()),
    }
}

/// `ANET_PRODUCER_ADDRESS`, normalized as the follower's pin is (`main.rs`), so the two checks
/// never disagree on the address.
fn pinned_producer() -> Option<String> {
    setting("ANET_PRODUCER_ADDRESS").map(|address| address.trim().to_uppercase())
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
    match rule(chain_id)? {
        Some(rule) => ensure_key_for(&rule, signing_key(), position),
        None => Ok(()),
    }
}

fn ensure_key_for(rule: &Rule, key: Option<&SigningKey<Sha2_128s>>, position: u64) -> Result<()> {
    if position < rule.from_position {
        return Ok(());
    }
    match key {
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
    let block_authentication = match rule(chain_id) {
        Ok(Some(rule)) => serde_json::json!({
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
        }),
        Ok(None) => serde_json::Value::Null,
        Err(error) => serde_json::json!({ "error": format!("{error:#}") }),
    };
    serde_json::json!({
        "block_authentication": block_authentication,
        "account_authorization": null,
        "plan": "docs/QUANTUM_PLAN.md",
    })
}

/// A chain whose post-quantum rule is compiled into test builds (`rule` returns it), sealed as a
/// producer that holds the key from the activation position seals it: blocks before `POSITION`
/// carry the ECDSA signature only, blocks from it both signatures.
#[cfg(test)]
pub(crate) mod testing {
    use std::{collections::HashMap, sync::OnceLock};

    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use chrono::{Duration, TimeZone, Utc};
    use secp256k1::{PublicKey, Secp256k1, SecretKey};
    use slh_dsa::{signature::Keypair, Sha2_128s, SigningKey};

    use super::{sign_if_ruled, Rule, N};
    use crate::{block::Block, state::SyncHead, transaction::derive_address_from_public_key};

    pub const CHAIN: &str = "anet-pq-activation-test";
    /// A chain whose settings name a position but no key.
    pub const MISCONFIGURED_CHAIN: &str = "anet-pq-misconfigured-test";
    /// The first chain position that needs both signatures.
    pub const POSITION: u64 = 2;
    /// Blocks in `chain()`: two before the activation position, two from it.
    pub const LENGTH: usize = 4;

    pub fn key() -> &'static SigningKey<Sha2_128s> {
        static KEY: OnceLock<SigningKey<Sha2_128s>> = OnceLock::new();
        KEY.get_or_init(|| SigningKey::slh_keygen_internal(&[1; N], &[2; N], &[3; N]))
    }

    pub fn rule() -> Rule {
        Rule {
            from_position: POSITION,
            public_key: key().verifying_key().to_bytes().to_vec(),
        }
    }

    fn producer() -> SecretKey {
        SecretKey::from_slice(&[7; 32]).unwrap()
    }

    pub fn producer_address() -> String {
        derive_address_from_public_key(&PublicKey::from_secret_key(
            &Secp256k1::signing_only(),
            &producer(),
        ))
    }

    /// The block at `position` after the block hashed `previous`, with the ECDSA signature only.
    pub fn ecdsa_block(position: u64, previous: &str) -> Block {
        let start =
            Utc.timestamp_opt(1_767_000_000, 0).unwrap() + Duration::seconds(10 * position as i64);
        let mut block = Block::new(
            position,
            start,
            start + Duration::seconds(2),
            previous.to_owned(),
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
        block.sign_as_producer(CHAIN, &producer()).unwrap();
        block
    }

    /// The `LENGTH` blocks of the chain, built once: SLH-DSA signing takes seconds in a debug
    /// build.
    pub fn chain() -> Vec<Block> {
        static BLOCKS: OnceLock<Vec<Block>> = OnceLock::new();
        BLOCKS
            .get_or_init(|| {
                let mut blocks: Vec<Block> = Vec::with_capacity(LENGTH);
                for position in 0..LENGTH as u64 {
                    let previous = blocks
                        .last()
                        .map_or_else(|| "GENESIS".to_owned(), |block| block.hash.clone());
                    let mut block = ecdsa_block(position, &previous);
                    let pq_key = (position >= POSITION).then(key);
                    sign_if_ruled(&mut block, CHAIN, Some(&rule()), pq_key).unwrap();
                    blocks.push(block);
                }
                blocks
            })
            .clone()
    }

    /// The chain with its first block under the rule (`POSITION`) broken in each way every node
    /// must refuse, by name.
    pub fn broken_at_activation() -> Vec<(&'static str, Vec<Block>)> {
        let chain = chain();
        let at = POSITION as usize;
        let broken = |edit: &dyn Fn(&mut Block)| {
            let mut blocks = chain.clone();
            edit(&mut blocks[at]);
            blocks
        };
        vec![
            (
                "no SLH-DSA signature",
                broken(&|block| block.producer_pq_signature = None),
            ),
            (
                "an SLH-DSA signature with one bit flipped",
                broken(&|block| *block = flipped(block)),
            ),
            (
                "the next block's SLH-DSA signature",
                broken(&|block| {
                    block.producer_pq_signature = chain[at + 1].producer_pq_signature.clone()
                }),
            ),
            (
                "no ECDSA signature",
                broken(&|block| block.producer_signature = None),
            ),
        ]
    }

    /// `block` with one bit of its SLH-DSA signature flipped.
    fn flipped(block: &Block) -> Block {
        let mut bytes = URL_SAFE_NO_PAD
            .decode(block.producer_pq_signature.as_deref().unwrap())
            .unwrap();
        bytes[100] ^= 1;
        let mut block = block.clone();
        block.producer_pq_signature = Some(URL_SAFE_NO_PAD.encode(bytes));
        block
    }

    /// The `head.json` of `blocks` of `CHAIN`.
    pub fn head(blocks: &[Block]) -> SyncHead {
        SyncHead {
            chain_id: CHAIN.to_owned(),
            genesis_hash: blocks[0].hash.clone(),
            tip_height: blocks.last().map(|block| block.block_height),
            tip_hash: blocks.last().unwrap().hash.clone(),
            block_count: blocks.len() as u64,
        }
    }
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
        let testnet = |position, key| {
            rule_for("anet-testnet-1", position, key).map_err(|error| error.to_string())
        };
        assert_eq!(
            testnet(Some(" 42 "), Some(&hex_key)),
            Ok(Some(Rule {
                from_position: 42,
                public_key: public
            }))
        );
        assert_eq!(testnet(None, None), Ok(None));
        // A typo or a missing half is an error, never a chain without the rule.
        for (position, key) in [
            (Some("x"), Some(hex_key.as_str())),
            (Some("-1"), Some(hex_key.as_str())),
            (Some("42"), Some("abcd")),
            (Some("42"), Some(&hex_key[2..])),
            (Some("42"), Some("zz")),
            (None, Some(hex_key.as_str())),
            (Some("42"), None),
        ] {
            assert!(testnet(position, key).is_err(), "{position:?} {key:?}");
        }
        assert_eq!(rule(MAINNET_CHAIN_ID).unwrap(), None);
        assert!(consensus_json(MAINNET_CHAIN_ID)["block_authentication"].is_null());
    }

    /// Until a release compiles a mainnet position in, mainnet neither needs nor takes the rule:
    /// no setting switches it on, a block without an SLH-DSA signature passes at every position,
    /// the producer needs no post-quantum key and adds no signature even when it holds one, and
    /// blocks serialize and hash as before AIP-9.
    #[test]
    fn mainnet_neither_needs_nor_takes_the_rule() {
        let (key, public) = keys();
        let settings = rule_for(MAINNET_CHAIN_ID, Some("0"), Some(&hex::encode(&public))).unwrap();
        assert_eq!(settings, None);
        assert_eq!(rule_for(MAINNET_CHAIN_ID, Some("x"), None).unwrap(), None);
        let mut block = block(60_000);
        let sealed = serde_json::to_string(&block).unwrap();
        for position in [0, 44_684, 60_000, u64::MAX] {
            check(MAINNET_CHAIN_ID, position, &block).unwrap();
            ensure_can_sign(MAINNET_CHAIN_ID, position).unwrap();
        }
        sign_if_ruled(&mut block, MAINNET_CHAIN_ID, settings.as_ref(), Some(&key)).unwrap();
        sign_sealed(&mut block, MAINNET_CHAIN_ID).unwrap();
        assert_eq!(block.producer_pq_signature, None);
        assert_eq!(serde_json::to_string(&block).unwrap(), sealed);
        assert!(!sealed.contains("producer_pq_signature"));
        assert_eq!(block.compute_hash().unwrap(), block.hash);
        assert!(consensus_json(MAINNET_CHAIN_ID)["block_authentication"].is_null());
    }

    /// Both signatures cover the same block data, the chain id, the height and the block hash
    /// (which commits to every consensus field), each under its own domain tag; the SLH-DSA one
    /// also names the hybrid scheme. Neither is part of the hash.
    #[test]
    fn the_slh_dsa_signature_covers_the_block_data_the_ecdsa_signature_covers() {
        let block = testing::chain()[testing::POSITION as usize].clone();
        let data = format!("{}|{}|{}", testing::CHAIN, block.block_height, block.hash);
        assert_eq!(
            signing_message(testing::CHAIN, &block),
            format!("anet-block-v2|0302|{data}").into_bytes()
        );
        assert_eq!(
            block.producer_signing_digest(testing::CHAIN),
            hex::encode(Sha256::digest(format!("anet-block-v1|{data}")))
        );
        assert_eq!(block.compute_hash().unwrap(), block.hash);
        let public = testing::rule().public_key;
        verify(&block, testing::CHAIN, &public).unwrap();
        let producer = Some(testing::producer_address());
        assert_eq!(block.signed_by(testing::CHAIN).unwrap(), producer);

        // A change to the block data changes its hash and voids both signatures together.
        let mut changed = block.clone();
        changed.block_event = Some("changed".to_owned());
        changed.hash = changed.compute_hash().unwrap();
        assert_ne!(changed.hash, block.hash);
        assert_ne!(changed.signed_by(testing::CHAIN).ok().flatten(), producer);
        assert!(verify(&changed, testing::CHAIN, &public).is_err());
    }

    #[test]
    fn the_producer_needs_the_pinned_key_from_the_activation_position() {
        let rule = testing::rule();
        let stranger = SigningKey::<Sha2_128s>::slh_keygen_internal(&[9; N], &[8; N], &[7; N]);
        let before = rule.from_position - 1;
        ensure_key_for(&rule, None, before).unwrap();
        ensure_key_for(&rule, Some(&stranger), before).unwrap();
        ensure_key_for(&rule, Some(testing::key()), rule.from_position).unwrap();
        assert!(ensure_key_for(&rule, None, rule.from_position).is_err());
        assert!(ensure_key_for(&rule, Some(&stranger), rule.from_position + 1).is_err());
        ensure_can_sign(testing::CHAIN, before).unwrap();
        assert!(ensure_can_sign(testing::CHAIN, rule.from_position).is_err());
        // The producer signs only on a chain with a rule (`chain()` covers signing with one).
        let mut block = testing::ecdsa_block(0, "GENESIS");
        sign_if_ruled(&mut block, testing::CHAIN, None, Some(testing::key())).unwrap();
        sign_if_ruled(&mut block, testing::CHAIN, Some(&rule), None).unwrap();
        assert_eq!(block.producer_pq_signature, None);
    }

    /// The rule at the activation position on the checks behind every path: the follower ledger
    /// (live and catching-up followers, the archive, `--verify-peer`, `--restore-from` and the
    /// producer's own ledger) and the producer's startup check of its stored chain (also run by
    /// `--restore-from`). The last block before the position needs no SLH-DSA signature.
    #[test]
    fn the_activation_position_on_the_ledger_and_the_startup_check() {
        use crate::{ledger::LedgerVerifier, state::validate_block_sequence};

        let chain = testing::chain();
        let at = testing::POSITION as usize;
        assert!(chain[at - 1].producer_pq_signature.is_none());
        assert!(chain[at..]
            .iter()
            .all(|block| block.producer_pq_signature.is_some()));
        let mut ledger = LedgerVerifier::new(testing::CHAIN);
        for (position, block) in chain.iter().enumerate() {
            ledger.apply(position as u64, block).unwrap();
        }
        validate_block_sequence(&chain, testing::CHAIN).unwrap();

        for (broken, blocks) in testing::broken_at_activation() {
            let mut ledger = LedgerVerifier::new(testing::CHAIN);
            for (position, block) in blocks[..at].iter().enumerate() {
                ledger.apply(position as u64, block).unwrap();
            }
            let error = format!("{:#}", ledger.apply(at as u64, &blocks[at]).unwrap_err());
            assert!(
                error.contains(&format!("position {at}")),
                "{broken}: {error}"
            );
            validate_block_sequence(&blocks[..at], testing::CHAIN).unwrap();
            let error = format!(
                "{:#}",
                validate_block_sequence(&blocks, testing::CHAIN).unwrap_err()
            );
            assert!(
                error.contains(&format!("position {at}")),
                "{broken}: {error}"
            );
        }
    }

    /// A node with the rule replays a history from before the activation position to the same
    /// hashes and ledger as a node on a chain without it.
    #[test]
    fn history_before_the_activation_position_replays_unchanged() {
        use crate::{ledger::LedgerVerifier, state::validate_block_sequence};

        let history = &testing::chain()[..testing::POSITION as usize];
        let replay = |chain_id: &str| {
            let mut ledger = LedgerVerifier::new(chain_id);
            for (position, block) in history.iter().enumerate() {
                assert_eq!(block.compute_hash().unwrap(), block.hash);
                ledger.apply(position as u64, block).unwrap();
            }
            validate_block_sequence(history, chain_id).unwrap();
            serde_json::to_value(ledger.report()).unwrap()
        };
        assert_eq!(replay(testing::CHAIN), replay("anet-pq-free-test"));
    }

    /// The producer's and a follower's cost of the rule through ANET Core's own code, and the
    /// bytes it adds to a block:
    /// `cargo test --release --locked --lib -- --ignored measure_block_authentication --nocapture`
    #[test]
    #[ignore]
    fn measure_block_authentication() {
        use std::time::{Duration, Instant};

        fn median(mut runs: Vec<Duration>) -> Duration {
            runs.sort();
            runs[runs.len() / 2]
        }
        fn time(runs: usize, mut work: impl FnMut()) -> Vec<Duration> {
            (0..runs)
                .map(|_| {
                    let start = Instant::now();
                    work();
                    start.elapsed()
                })
                .collect()
        }

        let started = Instant::now();
        let key = SigningKey::<Sha2_128s>::slh_keygen_internal(&[1; N], &[2; N], &[3; N]);
        let keygen = started.elapsed();
        let public = key.verifying_key().to_bytes().to_vec();
        let rule = Rule {
            from_position: 0,
            public_key: public.clone(),
        };
        let ecdsa = SecretKey::from_slice(&[7; 32]).unwrap();
        let mut block = block(1);
        block.sign_as_producer(CHAIN, &ecdsa).unwrap();
        let unsigned = serde_json::to_vec(&block).unwrap().len();

        let mut signed = block.clone();
        let sign_runs = time(30, || sign(&mut signed, CHAIN, &key).unwrap());
        let with_pq = serde_json::to_vec(&signed).unwrap().len();
        let verify_runs = time(1_000, || verify(&signed, CHAIN, &public).unwrap());
        let check_runs = time(1_000, || {
            check_with(&rule, None, CHAIN, 1, &signed).unwrap();
        });
        let ecdsa_sign_runs = time(1_000, || {
            block.sign_as_producer(CHAIN, &ecdsa).unwrap();
        });
        let ecdsa_check_runs = time(1_000, || {
            block.signed_by(CHAIN).unwrap().unwrap();
        });

        println!("SLH-DSA-SHA2-128s key generation: {keygen:?}");
        println!(
            "SLH-DSA sign (pq::sign, {} runs): median {:?}, min {:?}, max {:?}",
            sign_runs.len(),
            median(sign_runs.clone()),
            sign_runs.iter().min().unwrap(),
            sign_runs.iter().max().unwrap()
        );
        println!(
            "SLH-DSA verify from the block field (pq::verify, 1,000 runs): median {:?}",
            median(verify_runs)
        );
        println!(
            "Both signatures from the block (ECDSA recovery + SLH-DSA, 1,000 runs): median {:?}",
            median(check_runs)
        );
        println!(
            "ECDSA alone: sign median {:?}, recover signer median {:?}",
            median(ecdsa_sign_runs),
            median(ecdsa_check_runs)
        );
        println!(
            "block JSON: {unsigned} bytes with ECDSA only, {with_pq} with both (+{} bytes)",
            with_pq - unsigned
        );
        assert_eq!(with_pq - unsigned, 10_502);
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
