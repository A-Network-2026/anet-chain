//! Native NFT Identity records (protocol amendment v4.9, node 0.4.0).
//!
//! An NFT Identity is a non-transferable, one-per-wallet record sealed as an
//! `NftIdentity` event. The owner's wallet signs an `nft_identity_claim` that
//! binds the identity id to the metadata and artwork hashes. The A Network
//! backend queues a claim only after the one-time 20 PI service fee is
//! verified, and the producer seals queued claims (the same trust boundary as
//! session activation). Records move no ANET and pay no network fee. Follower
//! nodes re-verify the signature, the id derivation and uniqueness.

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    events::ChainEvent,
    transaction::{
        canonical_json_string, verify_signed_action_authorization, SignedActionAuthorization,
    },
};

pub const EVENT_TYPE: &str = "NftIdentity";
pub const CLAIM_ACTION: &str = "nft_identity_claim";
pub const STANDARD: &str = "anet-nft-identity-v1";

/// `ANID-` + first 20 uppercase hex chars of SHA-256(`anet-nft-identity-v1|OWNER`).
pub fn identity_id_for(owner: &str) -> String {
    let digest = Sha256::digest(format!("{STANDARD}|{}", owner.trim().to_uppercase()));
    format!("ANID-{}", hex::encode_upper(&digest[..10]))
}

#[derive(Debug, Clone, Serialize)]
pub struct IdentityRecord {
    pub identity_id: String,
    pub owner: String,
    pub metadata_hash: String,
    pub artwork_hash: String,
    pub standard: &'static str,
    pub sealed_at: DateTime<Utc>,
    pub block_height: Option<u64>,
    pub block_hash: Option<String>,
}

impl IdentityRecord {
    /// Public JSON shape served by producer and follower nodes alike.
    pub fn view(&self) -> Value {
        serde_json::json!({
            "identity_id": self.identity_id,
            "owner": self.owner,
            "metadata_hash": self.metadata_hash,
            "artwork_hash": self.artwork_hash,
            "standard": self.standard,
            "status": if self.block_height.is_some() { "sealed" } else { "pending" },
            "block_height": self.block_height,
            "block_hash": self.block_hash,
            "sealed_at": self.sealed_at,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct IdentityRegistry {
    by_owner: HashMap<String, IdentityRecord>,
    owner_by_id: HashMap<String, String>,
}

impl IdentityRegistry {
    /// Check a queued claim and build the event that seals it.
    pub fn prepare(&self, claim: &SignedActionAuthorization, chain_id: &str) -> Result<ChainEvent> {
        let attributes = claim_attributes(claim, chain_id)?;
        let owner = &attributes["owner"];
        let id = &attributes["identity_id"];
        if self.by_owner.contains_key(owner) || self.owner_by_id.contains_key(id) {
            bail!("wallet {owner} already holds NFT Identity {id}");
        }
        Ok(ChainEvent {
            event_type: EVENT_TYPE.to_owned(),
            timestamp: Utc::now(),
            tx_hash: None,
            attributes,
        })
    }

    /// Re-verify a sealed record exactly and add it to the registry.
    pub fn apply_sealed(
        &mut self,
        event: &ChainEvent,
        chain_id: &str,
        block_height: Option<u64>,
        block_hash: Option<&str>,
    ) -> Result<()> {
        let auth_json = event
            .attributes
            .get("auth")
            .ok_or_else(|| anyhow!("NFT Identity record carries no owner claim"))?;
        let claim: SignedActionAuthorization = serde_json::from_str(auth_json)
            .map_err(|_| anyhow!("NFT Identity claim is not valid JSON"))?;
        let mut expected = self.prepare(&claim, chain_id)?;
        expected.timestamp = event.timestamp;
        if expected.attributes != event.attributes {
            bail!("sealed NFT Identity record does not match its signed claim");
        }
        self.insert(&expected, block_height, block_hash);
        Ok(())
    }

    pub fn insert(
        &mut self,
        event: &ChainEvent,
        block_height: Option<u64>,
        block_hash: Option<&str>,
    ) {
        let attr = |key: &str| event.attributes.get(key).cloned().unwrap_or_default();
        let record = IdentityRecord {
            identity_id: attr("identity_id"),
            owner: attr("owner"),
            metadata_hash: attr("metadata_hash"),
            artwork_hash: attr("artwork_hash"),
            standard: STANDARD,
            sealed_at: event.timestamp,
            block_height,
            block_hash: block_hash.map(str::to_owned),
        };
        self.owner_by_id
            .insert(record.identity_id.clone(), record.owner.clone());
        self.by_owner.insert(record.owner.clone(), record);
    }

    pub fn by_owner(&self, owner: &str) -> Option<&IdentityRecord> {
        self.by_owner.get(&owner.trim().to_uppercase())
    }

    pub fn by_id(&self, identity_id: &str) -> Option<&IdentityRecord> {
        self.owner_by_id
            .get(identity_id.trim())
            .and_then(|owner| self.by_owner.get(owner))
    }

    pub fn count(&self) -> usize {
        self.by_owner.len()
    }
}

fn claim_attributes(
    claim: &SignedActionAuthorization,
    chain_id: &str,
) -> Result<BTreeMap<String, String>> {
    let wallet = verify_signed_action_authorization(CLAIM_ACTION, claim, chain_id)?;
    let payload = claim
        .payload
        .as_object()
        .ok_or_else(|| anyhow!("NFT Identity claim payload must be an object"))?;
    let text = |key: &str| -> Result<String> {
        payload
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("NFT Identity claim needs {key}"))
    };
    if payload.len() != 5 || text("route")? != CLAIM_ACTION {
        bail!("NFT Identity claim must contain exactly route, identity_id, owner, metadata_hash, artwork_hash");
    }
    let owner = text("owner")?;
    if owner != wallet {
        bail!("NFT Identity claim must be signed by its owner");
    }
    let identity_id = text("identity_id")?;
    if identity_id != identity_id_for(&owner) {
        bail!("NFT Identity id does not belong to {owner}");
    }
    let metadata_hash = text("metadata_hash")?;
    let artwork_hash = text("artwork_hash")?;
    for hash in [&metadata_hash, &artwork_hash] {
        if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            bail!("NFT Identity hashes must be 64 lowercase hex characters");
        }
    }
    let mut attributes = BTreeMap::new();
    attributes.insert("identity_id".to_owned(), identity_id);
    attributes.insert("owner".to_owned(), owner);
    attributes.insert("metadata_hash".to_owned(), metadata_hash);
    attributes.insert("artwork_hash".to_owned(), artwork_hash);
    attributes.insert("standard".to_owned(), STANDARD.to_owned());
    attributes.insert(
        "auth".to_owned(),
        canonical_json_string(&serde_json::to_value(claim)?)?,
    );
    Ok(attributes)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use serde_json::json;

    use super::*;
    use crate::transaction::sign_action_for_test;

    const CHAIN: &str = "anet-nft-identity-test";
    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";

    fn wallet(key: &str) -> String {
        sign_action_for_test(key, "probe", 1, Utc::now(), CHAIN, json!({})).wallet
    }

    fn claim_payload(owner: &str, identity_id: &str) -> serde_json::Value {
        json!({
            "route": CLAIM_ACTION,
            "identity_id": identity_id,
            "owner": owner,
            "metadata_hash": "ab".repeat(32),
            "artwork_hash": "cd".repeat(32),
        })
    }

    fn claim(key: &str, owner: &str, identity_id: &str, nonce: u64) -> SignedActionAuthorization {
        sign_action_for_test(
            key,
            CLAIM_ACTION,
            nonce,
            Utc::now(),
            CHAIN,
            claim_payload(owner, identity_id),
        )
    }

    #[test]
    fn identity_ids_are_derived_from_the_owner_wallet() {
        let a = wallet(KEY_A);
        let id = identity_id_for(&a);
        assert!(id.starts_with("ANID-") && id.len() == 25);
        assert_eq!(id, identity_id_for(&a.to_lowercase()));
        assert_ne!(id, identity_id_for(&wallet(KEY_B)));
    }

    #[test]
    fn claims_must_be_signed_by_their_owner_for_their_own_id() {
        let registry = IdentityRegistry::default();
        let (a, b) = (wallet(KEY_A), wallet(KEY_B));
        let good = claim(KEY_A, &a, &identity_id_for(&a), 1);
        let event = registry.prepare(&good, CHAIN).unwrap();
        assert_eq!(event.attributes["owner"], a);
        assert_eq!(event.attributes["standard"], STANDARD);

        assert!(
            registry
                .prepare(&claim(KEY_B, &a, &identity_id_for(&a), 1), CHAIN)
                .is_err(),
            "signed by someone else"
        );
        assert!(
            registry
                .prepare(&claim(KEY_A, &a, &identity_id_for(&b), 1), CHAIN)
                .is_err(),
            "someone else's id"
        );
        assert!(
            registry.prepare(&good, "another-chain").is_err(),
            "other chain"
        );
        let mut extra = claim_payload(&a, &identity_id_for(&a));
        extra["network_fee_ants"] = json!(25_000);
        let extra = sign_action_for_test(KEY_A, CLAIM_ACTION, 2, Utc::now(), CHAIN, extra);
        assert!(
            registry.prepare(&extra, CHAIN).is_err(),
            "issuance pays no network fee"
        );
    }

    #[test]
    fn sealed_records_are_unique_and_tamper_evident() {
        let mut registry = IdentityRegistry::default();
        let a = wallet(KEY_A);
        let event = registry
            .prepare(&claim(KEY_A, &a, &identity_id_for(&a), 1), CHAIN)
            .unwrap();

        let mut tampered = event.clone();
        tampered
            .attributes
            .insert("artwork_hash".to_owned(), "ef".repeat(32));
        assert!(registry
            .clone()
            .apply_sealed(&tampered, CHAIN, Some(1), Some("h1"))
            .is_err());

        registry
            .apply_sealed(&event, CHAIN, Some(1), Some("h1"))
            .unwrap();
        assert_eq!(registry.by_owner(&a).unwrap().block_height, Some(1));
        assert_eq!(registry.by_id(&identity_id_for(&a)).unwrap().owner, a);
        assert!(
            registry
                .clone()
                .apply_sealed(&event, CHAIN, Some(2), Some("h2"))
                .is_err(),
            "one per wallet"
        );
        assert!(registry
            .prepare(&claim(KEY_A, &a, &identity_id_for(&a), 3), CHAIN)
            .is_err());
        assert_eq!(registry.count(), 1);
    }
}
