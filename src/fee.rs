//! Fixed native network fee (protocol amendment v4.9, node 0.4.0).
//!
//! From the amendment height every user-signed native transfer pays exactly
//! `FIXED_NETWORK_FEE_ANTS`, and every signed action on a fee route pays the
//! same fee from the signing wallet. The signer authorizes it by including
//! `network_fee_ants` in the signed payload. Action fees are sealed as
//! `NetworkFee` events and counted in the block's `total_fees_ants`, so they
//! are split over `block.miners` exactly like transfer fees (remainder to the
//! fee reserve). Blocks below the amendment height keep the legacy rules.

use std::collections::HashSet;

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

use crate::{
    block::Block,
    burn, creator_nft, domain,
    events::ChainEvent,
    htlc,
    transaction::{is_valid_anet_wallet, SignedActionAuthorization},
};

pub const FIXED_NETWORK_FEE_ANTS: u64 = 25_000;
pub const EVENT_TYPE: &str = "NetworkFee";
pub const PAYLOAD_KEY: &str = "network_fee_ants";

/// User-initiated signed actions that pay the fixed fee once it is active.
pub const FEE_ROUTES: &[&str] = &[
    "dex_wrap",
    "dex_unwrap",
    "dex_create_pool",
    "dex_add_liquidity",
    "dex_remove_liquidity",
    "dex_swap",
    "bridge_burn",
    "portal_lock",
    "anrc20_create",
    "anrc20_mint",
    "anrc20_transfer",
    "ant_register",
    "ant_transfer",
    "ant_set_resolver",
    "ant_set_primary",
    "ant_list",
    "ant_cancel",
    "ant_buy",
    "ant_bid",
    "ant_settle",
    "cnft_mint",
    "cnft_transfer",
    "cnft_list",
    "cnft_cancel",
    "cnft_buy",
    "htlc_lock",
    "native_burn",
];

struct Amendment {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change.
const AMENDMENTS: &[Amendment] = &[Amendment {
    chain_id: "anet-private-mainnet-1",
    height: 44_650,
}];

/// First block height governed by the v4.9 amendment (fixed fee and native
/// NFT Identity records). Chains without a published entry (devnets, tests)
/// may set `ANET_TEST_AMENDMENT_HEIGHT`; it is ignored for published chains.
pub fn amendment_height(chain_id: &str) -> Option<u64> {
    #[cfg(test)]
    if chain_id == TEST_CHAIN || chain_id == crate::burn::TEST_CHAIN {
        return Some(TEST_HEIGHT);
    }
    if let Some(amendment) = AMENDMENTS.iter().find(|a| a.chain_id == chain_id) {
        return Some(amendment.height);
    }
    std::env::var("ANET_TEST_AMENDMENT_HEIGHT")
        .ok()
        .and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
pub const TEST_CHAIN: &str = "anet-amendment-test";
#[cfg(test)]
pub const TEST_HEIGHT: u64 = 10;

pub fn is_active(chain_id: &str, height: u64) -> bool {
    amendment_height(chain_id).is_some_and(|start| height >= start)
}

/// Whether the chain has a published amendment height (devnet settings never
/// apply to it).
pub fn is_published(chain_id: &str) -> bool {
    AMENDMENTS
        .iter()
        .any(|amendment| amendment.chain_id == chain_id)
}

pub fn is_fee_route(route: &str) -> bool {
    FEE_ROUTES.contains(&route)
}

/// The signed payload must carry exactly the fixed fee when the fee applies to
/// the block that will seal it, and must not carry it otherwise.
pub fn check_payload(route: &str, payload: &Value, active: bool) -> Result<()> {
    let declared = payload.get(PAYLOAD_KEY);
    if active && is_fee_route(route) {
        if declared.and_then(Value::as_u64) != Some(FIXED_NETWORK_FEE_ANTS) {
            bail!(
                "{route} must include \"{PAYLOAD_KEY}\": {FIXED_NETWORK_FEE_ANTS} in the signed payload (network fee 0.00025 ANET)"
            );
        }
    } else if declared.is_some() {
        bail!("{PAYLOAD_KEY} is not accepted for {route} at this block height");
    }
    Ok(())
}

pub fn event(payer: &str, route: &str, auth: &SignedActionAuthorization) -> ChainEvent {
    ChainEvent::new(EVENT_TYPE)
        .attr("payer", payer)
        .attr("route", route)
        .attr("nonce", auth.nonce)
        .attr("action_hash", auth.action_hash.trim().to_ascii_lowercase())
        .attr("fee_ants", FIXED_NETWORK_FEE_ANTS)
}

/// Sum of the action fees a block seals; part of `total_fees_ants`.
pub fn sealed_total(events: &[ChainEvent]) -> Result<u64> {
    events
        .iter()
        .filter(|event| event.event_type == EVENT_TYPE)
        .try_fold(0_u64, |total, event| {
            total
                .checked_add(attr_u64(event, "fee_ants")?)
                .ok_or_else(|| anyhow!("network fees overflowed"))
        })
}

/// Consensus fee rules for one block. Run by the producer before sealing, on
/// its startup replay, and by every follower.
pub fn check_block(chain_id: &str, block: &Block) -> Result<()> {
    let height = block.block_height;
    let active = is_active(chain_id, height);
    let mut charged: HashSet<(String, String, u64)> = HashSet::new();
    for event in block.events.iter().filter(|e| e.event_type == EVENT_TYPE) {
        if !active {
            bail!("block {height} charges a network fee before the amendment height");
        }
        let payer = attr(event, "payer")?;
        let route = attr(event, "route")?;
        if !is_valid_anet_wallet(payer) || !is_fee_route(route) {
            bail!("block {height} has a malformed network fee record");
        }
        if attr_u64(event, "fee_ants")? != FIXED_NETWORK_FEE_ANTS {
            bail!("block {height} charges a network fee other than {FIXED_NETWORK_FEE_ANTS} ANTS");
        }
        let nonce = attr_u64(event, "nonce")?;
        if !charged.insert((payer.to_owned(), route.to_owned(), nonce)) {
            bail!("block {height} charges the same action twice");
        }
    }
    if !active {
        return Ok(());
    }

    for transaction in &block.transactions {
        if !transaction.is_legacy_unsigned() && transaction.fee_ants != FIXED_NETWORK_FEE_ANTS {
            bail!(
                "block {height} contains a transfer whose fee is not exactly {FIXED_NETWORK_FEE_ANTS} ANTS"
            );
        }
    }
    // ANRC-20, `.ant`, Creator NFT, HTLC lock and native burn operations seal
    // their signed authorization, so the payment of their fee is checked
    // against the signer's own payload.
    for event in &block.events {
        let Some((route, auth)) = sealed_authorization(event)? else {
            continue;
        };
        check_payload(&route, &auth.payload, true)
            .map_err(|error| anyhow!("block {height}: {error}"))?;
        let key = (auth.wallet.trim().to_uppercase(), route.clone(), auth.nonce);
        if !charged.contains(&key) {
            bail!("block {height} seals {route} without its network fee");
        }
    }
    Ok(())
}

/// The route and signed authorization an ANRC-20, `.ant`, Creator NFT, HTLC
/// lock or native burn (AIP-8) operation seals.
pub(crate) fn sealed_authorization(
    event: &ChainEvent,
) -> Result<Option<(String, SignedActionAuthorization)>> {
    let route = match event.event_type.as_str() {
        "TokenTransferred" => match event.attributes.get("op").map(String::as_str) {
            Some(op @ ("create" | "mint" | "transfer")) => format!("anrc20_{op}"),
            _ => return Ok(None),
        },
        domain::EVENT_TYPE => {
            let op = event.attributes.get("op").map(String::as_str).unwrap_or("");
            domain::action_for_op(op)
                .ok_or_else(|| anyhow!("unknown .ant operation {op:?}"))?
                .to_owned()
        }
        creator_nft::EVENT_TYPE => {
            let op = event.attributes.get("op").map(String::as_str).unwrap_or("");
            creator_nft::action_for_op(op)
                .ok_or_else(|| anyhow!("unknown Creator NFT operation {op:?}"))?
                .to_owned()
        }
        htlc::LOCK_EVENT => htlc::ROUTE.to_owned(),
        burn::BURN_EVENT => burn::ROUTE.to_owned(),
        _ => return Ok(None),
    };
    let Some(auth) = event.attributes.get("auth") else {
        return Ok(None);
    };
    let auth = serde_json::from_str(auth)
        .map_err(|_| anyhow!("sealed authorization is not valid JSON"))?;
    Ok(Some((route, auth)))
}

fn attr<'a>(event: &'a ChainEvent, key: &str) -> Result<&'a str> {
    event
        .attributes
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| anyhow!("{} event has no {key}", event.event_type))
}

fn attr_u64(event: &ChainEvent, key: &str) -> Result<u64> {
    attr(event, key)?
        .parse()
        .map_err(|_| anyhow!("{} event has no valid {key}", event.event_type))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::{Duration, TimeZone, Utc};
    use serde_json::json;

    use super::*;
    use crate::{
        state::sealed_token_event,
        transaction::{sign_action_for_test, sign_transfer_for_test, Transaction},
    };

    const KEY: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const TO: &str = "ANET1234567890ABCDEF1234567890ABCDEF1234";

    fn block_at(height: u64, transactions: Vec<Transaction>, events: Vec<ChainEvent>) -> Block {
        let start = Utc
            .timestamp_opt(1_700_000_000 + height as i64 * 10, 0)
            .unwrap();
        Block::new(
            height,
            start,
            start + Duration::seconds(2),
            "prev".to_owned(),
            transactions,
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
        )
        .unwrap()
    }

    fn token_transfer(nonce: u64, with_fee: bool) -> (ChainEvent, SignedActionAuthorization) {
        let mut payload =
            json!({"route": "anrc20_transfer", "to": TO, "symbol": "TKN", "amount": 5});
        if with_fee {
            payload[PAYLOAD_KEY] = json!(FIXED_NETWORK_FEE_ANTS);
        }
        let auth = sign_action_for_test(
            KEY,
            "anrc20_transfer",
            nonce,
            Utc::now(),
            TEST_CHAIN,
            payload,
        );
        let op = sealed_token_event("transfer", "TKN", &auth.wallet, TO, 5, &auth).unwrap();
        (op, auth)
    }

    #[test]
    fn payload_must_sign_exactly_the_fee_once_active() {
        let bare = json!({"route": "dex_swap"});
        let fee = |ants: u64| json!({"route": "dex_swap", "network_fee_ants": ants});
        assert!(check_payload("dex_swap", &bare, false).is_ok());
        assert!(check_payload("dex_swap", &fee(25_000), false).is_err());
        assert!(check_payload("dex_swap", &bare, true).is_err());
        assert!(check_payload("dex_swap", &fee(1_000), true).is_err());
        assert!(check_payload("dex_swap", &fee(25_000), true).is_ok());
        // Exempt actions never carry a fee.
        assert!(check_payload("app_activity", &bare, true).is_ok());
        assert!(check_payload("nft_identity_claim", &fee(25_000), true).is_err());
    }

    #[test]
    fn transfers_pay_exactly_the_fixed_fee_from_the_amendment_height() {
        let legacy = sign_transfer_for_test(KEY, TO, 100, 1_000, 1, TEST_CHAIN);
        let fixed = sign_transfer_for_test(KEY, TO, 100, FIXED_NETWORK_FEE_ANTS, 2, TEST_CHAIN);
        let over = sign_transfer_for_test(KEY, TO, 100, 50_000, 3, TEST_CHAIN);
        // Historical blocks keep the legacy minimum, so they stay valid.
        check_block(
            TEST_CHAIN,
            &block_at(TEST_HEIGHT - 1, vec![legacy.clone(), over.clone()], vec![]),
        )
        .unwrap();
        assert!(check_block(TEST_CHAIN, &block_at(TEST_HEIGHT, vec![legacy], vec![])).is_err());
        assert!(check_block(TEST_CHAIN, &block_at(TEST_HEIGHT, vec![over], vec![])).is_err());
        let sealed = block_at(TEST_HEIGHT, vec![fixed], vec![]);
        assert_eq!(sealed.total_fees_ants, FIXED_NETWORK_FEE_ANTS);
        check_block(TEST_CHAIN, &sealed).unwrap();
    }

    #[test]
    fn action_fees_are_authorized_counted_once_and_only_after_activation() {
        let (op, auth) = token_transfer(7, true);
        let fee = event(&auth.wallet, "anrc20_transfer", &auth);
        let sealed = block_at(TEST_HEIGHT, vec![], vec![op.clone(), fee.clone()]);
        assert_eq!(sealed.total_fees_ants, FIXED_NETWORK_FEE_ANTS);
        check_block(TEST_CHAIN, &sealed).unwrap();

        let early = block_at(TEST_HEIGHT - 1, vec![], vec![fee.clone()]);
        assert!(
            check_block(TEST_CHAIN, &early).is_err(),
            "no fee before activation"
        );
        let twice = block_at(
            TEST_HEIGHT,
            vec![],
            vec![op.clone(), fee.clone(), fee.clone()],
        );
        assert!(
            check_block(TEST_CHAIN, &twice).is_err(),
            "never charged twice"
        );
        let unpaid = block_at(TEST_HEIGHT, vec![], vec![op]);
        assert!(
            check_block(TEST_CHAIN, &unpaid).is_err(),
            "cannot be bypassed"
        );
        let (unsigned_op, unsigned) = token_transfer(8, false);
        let unauthorized = block_at(
            TEST_HEIGHT,
            vec![],
            vec![
                unsigned_op,
                event(&unsigned.wallet, "anrc20_transfer", &unsigned),
            ],
        );
        assert!(
            check_block(TEST_CHAIN, &unauthorized).is_err(),
            "signer must authorize the fee"
        );
        let wrong = block_at(TEST_HEIGHT, vec![], vec![fee.attr("fee_ants", 1_000)]);
        assert!(check_block(TEST_CHAIN, &wrong).is_err(), "fee is fixed");
    }

    #[test]
    fn stored_blocks_must_count_network_fees_in_total_fees() {
        let (op, auth) = token_transfer(9, true);
        let mut block = block_at(
            TEST_HEIGHT,
            vec![],
            vec![op, event(&auth.wallet, "anrc20_transfer", &auth)],
        );
        block.total_fees_ants = 0;
        assert!(block.validate_structure().is_err());
    }
}
