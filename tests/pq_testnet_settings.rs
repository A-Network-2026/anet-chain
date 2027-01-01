//! AIP-9's settings as a testnet node reads them from its environment (`scripts/testnet/testnet.env`).
//! The unit tests never touch the environment; this test owns its process, so it may.

use std::collections::HashMap;

use anet_private_mainnet::{authority::MAINNET_CHAIN_ID, block::Block, pq};
use chrono::{Duration, TimeZone, Utc};
use slh_dsa::{signature::Keypair, Sha2_128s, SigningKey};

const CHAIN: &str = "anet-testnet-1";
const POSITION: &str = "ANET_TEST_PQ_BLOCK_POSITION";
const KEY: &str = "ANET_TEST_PQ_BLOCK_KEY";

fn block(height: u64) -> Block {
    let start = Utc.timestamp_opt(1_767_000_000, 0).unwrap() + Duration::seconds(height as i64);
    Block::new(
        height,
        start,
        start + Duration::seconds(1),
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

fn set(position: Option<&str>, key: Option<&str>) {
    for (name, value) in [(POSITION, position), (KEY, key)] {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
}

#[test]
fn testnet_settings_apply_from_the_environment_and_fail_closed() {
    let key = SigningKey::<Sha2_128s>::slh_keygen_internal(&[4; 16], &[5; 16], &[6; 16]);
    let public = hex::encode(key.verifying_key().to_bytes());
    let mut ecdsa_only = block(110);
    ecdsa_only
        .sign_as_producer(CHAIN, &secp256k1::SecretKey::from_slice(&[7; 32]).unwrap())
        .unwrap();
    let producer = ecdsa_only.signed_by(CHAIN).unwrap().unwrap();
    let mut hybrid = ecdsa_only.clone();
    pq::sign(&mut hybrid, CHAIN, &key).unwrap();

    // As testnet.env sets them, with the producer address as an operator might type it: the
    // follower pins it in upper case (`main.rs`), and so does the post-quantum check.
    set(Some("110"), Some(&public));
    std::env::set_var(
        "ANET_PRODUCER_ADDRESS",
        format!(" {} ", producer.to_lowercase()),
    );
    pq::check(CHAIN, 109, &block(109)).unwrap();
    pq::check(CHAIN, 110, &hybrid).unwrap();
    assert!(pq::check(CHAIN, 110, &ecdsa_only).is_err());
    let rule = &pq::consensus_json(CHAIN)["block_authentication"];
    assert_eq!(rule["required_from_position"], 110);
    assert_eq!(rule["slh_dsa_public_key"], public.as_str());
    // Mainnet ignores them.
    pq::check(MAINNET_CHAIN_ID, 110, &ecdsa_only).unwrap();
    pq::ensure_can_sign(MAINNET_CHAIN_ID, 110).unwrap();
    assert!(pq::consensus_json(MAINNET_CHAIN_ID)["block_authentication"].is_null());

    // A malformed or half setting refuses every block, and the producer every seal, instead of
    // leaving the chain without the rule.
    for (position, key) in [
        (Some("110"), Some(&public[..62])),
        (Some("11O"), Some(public.as_str())),
        (Some("110"), None),
        (None, Some(public.as_str())),
    ] {
        set(position, key);
        let case = format!("{position:?} {key:?}");
        assert!(pq::check(CHAIN, 0, &block(0)).is_err(), "{case}");
        assert!(pq::check(CHAIN, 110, &hybrid).is_err(), "{case}");
        assert!(pq::ensure_can_sign(CHAIN, 0).is_err(), "{case}");
        let rule = &pq::consensus_json(CHAIN)["block_authentication"];
        assert!(rule["error"].is_string(), "{case}");
        pq::check(MAINNET_CHAIN_ID, 110, &ecdsa_only).unwrap();
    }

    // Neither set (blank counts as unset): no rule.
    set(Some(" "), None);
    pq::check(CHAIN, 110, &ecdsa_only).unwrap();
    pq::ensure_can_sign(CHAIN, 110).unwrap();
    assert!(pq::consensus_json(CHAIN)["block_authentication"].is_null());
}
