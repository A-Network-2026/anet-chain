//! Independent check of ANET's post-quantum block signatures (AIP-9) with `fips205`, a second
//! FIPS 205 implementation (integritychain), separate from the RustCrypto `slh-dsa` crate that
//! ANET Core uses. It shares no code with the node.
//!
//!   cargo run --release                                  cross-implementation known answers only
//!   cargo run --release -- https://testnet.a-network.net  also verify a chain's block signatures
//!
//! 1. Known answers: the seeds and randomizer pinned in ANET Core's tests (`src/pq.rs`) must give
//!    the same public key and the same signature here.
//! 2. Chain: reads the rule from `GET /network/consensus` (`post_quantum.block_authentication`),
//!    then every block from the activation position to the tip (`GET /blocks?position=true`), and
//!    verifies each block's SLH-DSA signature over `anet-block-v2|0302|chain|height|hash` with the
//!    context `anet/{chain}/block/v2`.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use fips205::slh_dsa_sha2_128s as slh;
use fips205::traits::{KeyGen, SerDes, Signer, Verifier};
use rand_core::{CryptoRng, Error, RngCore};
use sha2::{Digest, Sha256};

const PINNED_PUBLIC_KEY: &str = "03030303030303030303030303030303d627c8bad26269965d3ad40ca4457a26";
const PINNED_SIGNATURE_SHA256: &str = "3cd88bed4dab33d2d7e6a26cc767aa926652e56e9cd4e40620e052c82b88d6a2";

/// Returns the same 16 bytes on every call: the fixed randomizer of the known answer.
struct Fixed([u8; 16]);
impl RngCore for Fixed {
    fn next_u32(&mut self) -> u32 { unimplemented!() }
    fn next_u64(&mut self) -> u64 { unimplemented!() }
    fn fill_bytes(&mut self, out: &mut [u8]) { out.copy_from_slice(&self.0[..out.len()]) }
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), Error> {
        self.fill_bytes(out);
        Ok(())
    }
}
impl CryptoRng for Fixed {}

fn known_answers() -> Result<(), String> {
    let (pk, sk) = slh::KG::keygen_with_seeds(&[1u8; 16], &[2u8; 16], &[3u8; 16]);
    let public = hex::encode(pk.clone().into_bytes());
    if public != PINNED_PUBLIC_KEY {
        return Err(format!("public key {public} differs from ANET Core's {PINNED_PUBLIC_KEY}"));
    }
    let sig = sk
        .try_sign_with_rng(&mut Fixed([4; 16]), b"anet-pq-kat", b"anet/kat/block/v2", true)
        .map_err(|e| e.to_string())?;
    let digest = hex::encode(Sha256::digest(sig));
    if digest != PINNED_SIGNATURE_SHA256 {
        return Err(format!("signature SHA-256 {digest} differs from ANET Core's {PINNED_SIGNATURE_SHA256}"));
    }
    if !pk.verify(b"anet-pq-kat", &sig, b"anet/kat/block/v2") || pk.verify(b"anet-pq-kat", &sig, b"other") {
        return Err("verification of the known answer is wrong".into());
    }
    Ok(())
}

fn get(url: &str) -> Result<serde_json::Value, String> {
    ureq::get(url).timeout(std::time::Duration::from_secs(60)).call().map_err(|e| format!("{url}: {e}"))?
        .into_json().map_err(|e| format!("{url}: {e}"))
}

fn verify_chain(node: &str) -> Result<(), String> {
    let consensus = get(&format!("{node}/network/consensus"))?;
    let chain = consensus["chain_id"].as_str().ok_or("no chain_id")?.to_owned();
    let rule = &consensus["post_quantum"]["block_authentication"];
    if rule.is_null() {
        return Err(format!("{chain} has no post-quantum block rule"));
    }
    let from = rule["required_from_position"].as_u64().ok_or("no activation position")?;
    let key_hex = rule["slh_dsa_public_key"].as_str().ok_or("no public key")?;
    let key_bytes: [u8; 32] = hex::decode(key_hex).map_err(|e| e.to_string())?.try_into().map_err(|_| "key length")?;
    let pk = slh::PublicKey::try_from_bytes(&key_bytes)?;
    let context = format!("anet/{chain}/block/v2");
    let head = get(&format!("{node}/sync/head"))?;
    let tip = head["block_count"].as_u64().ok_or("no block_count")?.saturating_sub(1);
    println!("{chain}: rule from position {from}, key {key_hex}, tip position {tip}");

    let (mut checked, mut signed_before) = (0u64, 0u64);
    let mut position = from.saturating_sub(10);
    while position <= tip {
        let to = (position + 199).min(tip);
        let page = get(&format!("{node}/blocks?from={position}&to={to}&position=true"))?;
        let blocks = page.as_array().ok_or("blocks is not a list")?;
        if blocks.is_empty() {
            return Err(format!("no blocks at {position}..{to}"));
        }
        for (i, block) in blocks.iter().enumerate() {
            let at = position + i as u64;
            let encoded = block["producer_pq_signature"].as_str();
            if at < from {
                signed_before += encoded.is_some() as u64;
                continue;
            }
            let encoded = encoded.ok_or(format!("position {at}: no SLH-DSA signature"))?;
            if block["producer_signature"].as_str().is_none() {
                return Err(format!("position {at}: no ECDSA signature"));
            }
            let sig: [u8; slh::SIG_LEN] = URL_SAFE_NO_PAD.decode(encoded).map_err(|e| e.to_string())?
                .try_into().map_err(|_| format!("position {at}: signature length"))?;
            let message = format!("anet-block-v2|0302|{chain}|{}|{}", block["block_height"], block["hash"].as_str().unwrap_or(""));
            if !pk.verify(message.as_bytes(), &sig, context.as_bytes()) {
                return Err(format!("position {at}: SLH-DSA signature does NOT verify"));
            }
            // The check must be able to fail: a flipped bit or another height is rejected.
            let mut flipped = sig;
            flipped[at as usize % slh::SIG_LEN] ^= 1;
            let other_height = format!("anet-block-v2|0302|{chain}|{}|{}", block["block_height"].as_u64().unwrap_or(0) + 1, block["hash"].as_str().unwrap_or(""));
            if pk.verify(message.as_bytes(), &flipped, context.as_bytes()) || pk.verify(other_height.as_bytes(), &sig, context.as_bytes()) {
                return Err(format!("position {at}: a tampered signature or message verified"));
            }
            checked += 1;
        }
        position += blocks.len() as u64;
    }
    println!("{chain}: {checked} blocks from position {from} to {tip}: every SLH-DSA signature verifies with fips205, and each one fails with one bit flipped or another height; {signed_before} of the blocks just before the activation were already signed");
    Ok(())
}

fn main() {
    if let Err(e) = known_answers() {
        eprintln!("known answers FAILED: {e}");
        std::process::exit(1);
    }
    println!("known answers: fips205 gives ANET Core's pinned SLH-DSA-SHA2-128s public key and signature");
    if let Some(node) = std::env::args().nth(1) {
        if let Err(e) = verify_chain(node.trim_end_matches('/')) {
            eprintln!("chain check FAILED: {e}");
            std::process::exit(1);
        }
    }
}
