//! Creator NFTs: native 1/1 artworks published by NFT Identity holders
//! (`docs/CREATOR_NFT_SPEC.md`, standard `anet-creator-nft-v1`).
//!
//! Built exactly like the `.ant` module (`domain.rs`):
//! [`CreatorNftRegistry::prepare`] is the single rule engine. The producer runs
//! it when it accepts a signed action, and every follower runs it again on each
//! sealed `CreatorNft` event ([`apply_sealed`]) and requires the identical
//! result. Every action is a network-fee route (`fee.rs`). A sale moves native
//! ANET from the buyer to the seller and the creator's royalty with the same
//! ledger mechanics as `ant_buy`; nothing here creates or destroys ANET.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Context as _, Result};
use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{
    activation,
    domain::Payment,
    events::ChainEvent,
    fee,
    nft_identity::IdentityRegistry,
    transaction::{
        canonical_json_string, is_valid_anet_wallet, verify_signed_action_authorization,
        SignedActionAuthorization,
    },
};

pub const STANDARD: &str = "anet-creator-nft-v1";
pub const EVENT_TYPE: &str = "CreatorNft";
/// First block of `anet-private-mainnet-1` that may seal a Creator NFT action
/// (protocol amendment 5.1, node 0.5.0). Changing it is a consensus change.
pub const CREATOR_NFT_ACTIVATION_HEIGHT: u64 = 45_000;
/// Devnets may move the activation height with this variable. It is ignored on
/// the published chain (and in unit tests).
pub const DEVNET_ACTIVATION_ENV: &str = "ANET_TEST_CREATOR_NFT_HEIGHT";
pub const MAX_ROYALTY_BPS: u16 = 1_000;
pub const BPS_DENOMINATOR: u64 = 10_000;
pub const MIN_PRICE_ANTS: u64 = 10_000;
/// 2^53 - 1, so every price is exact in JavaScript clients.
pub const MAX_PRICE_ANTS: u64 = (1 << 53) - 1;
pub const TOKEN_ID_PREFIX: &str = "ACN-";
const TOKEN_ID_HEX_LEN: usize = 20;
pub const DEFAULT_PAGE_LIMIT: usize = 100;
pub const MAX_PAGE_LIMIT: usize = 100;

/// `(op, signed action)` for every Creator NFT operation.
pub const OPERATIONS: [(&str, &str); 5] = [
    ("mint", "cnft_mint"),
    ("transfer", "cnft_transfer"),
    ("list", "cnft_list"),
    ("cancel", "cnft_cancel"),
    ("buy", "cnft_buy"),
];

pub fn action_for_op(op: &str) -> Option<&'static str> {
    OPERATIONS.iter().find(|(o, _)| *o == op).map(|(_, a)| *a)
}

pub fn op_for_action(action: &str) -> Option<&'static str> {
    OPERATIONS
        .iter()
        .find(|(_, a)| *a == action)
        .map(|(o, _)| *o)
}

/// Payload keys an operation signs besides `route` and the network fee.
pub fn signed_fields(op: &str) -> &'static [&'static str] {
    match op {
        "mint" => &["content_hash", "metadata_hash", "royalty_bps"],
        "transfer" => &["token_id", "to"],
        "list" | "buy" => &["token_id", "price_ants"],
        _ => &["token_id"],
    }
}

pub fn activation_height(chain_id: &str) -> u64 {
    if chain_id == activation::CHAIN_ID || cfg!(test) {
        return CREATOR_NFT_ACTIVATION_HEIGHT;
    }
    std::env::var(DEVNET_ACTIVATION_ENV)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(CREATOR_NFT_ACTIVATION_HEIGHT)
}

/// Whether the block at `height` may seal Creator NFT actions.
pub fn is_active(chain_id: &str, height: u64) -> bool {
    height >= activation_height(chain_id)
}

pub fn check_active(chain_id: &str, height: u64) -> Result<()> {
    let start = activation_height(chain_id);
    if height < start {
        bail!("Creator NFTs activate at block {start}");
    }
    Ok(())
}

/// `ACN-` + the first 20 uppercase hex characters of
/// SHA-256(`anet-creator-nft-v1|CREATOR|content_hash`).
pub fn token_id_for(creator: &str, content_hash: &str) -> String {
    let digest = Sha256::digest(format!(
        "{STANDARD}|{}|{}",
        creator.trim().to_uppercase(),
        content_hash.trim().to_ascii_lowercase()
    ));
    format!(
        "{TOKEN_ID_PREFIX}{}",
        hex::encode_upper(&digest[..TOKEN_ID_HEX_LEN / 2])
    )
}

pub fn is_token_id(value: &str) -> bool {
    value.strip_prefix(TOKEN_ID_PREFIX).is_some_and(|hex| {
        hex.len() == TOKEN_ID_HEX_LEN
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    })
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `(royalty, seller proceeds)` of a sale at `price_ants`:
/// royalty = floor(price × royalty_bps / 10,000).
pub fn royalty_split(price_ants: u64, royalty_bps: u16) -> Result<(u64, u64)> {
    let royalty = u128::from(price_ants)
        .checked_mul(u128::from(royalty_bps))
        .map(|product| product / u128::from(BPS_DENOMINATOR))
        .and_then(|royalty| u64::try_from(royalty).ok())
        .ok_or_else(|| anyhow!("royalty overflowed"))?;
    let proceeds = price_ants
        .checked_sub(royalty)
        .ok_or_else(|| anyhow!("royalty exceeds the price"))?;
    Ok((royalty, proceeds))
}

/// Mint rule: `wallet` owns an NFT Identity sealed in a block below `height`.
/// The producer's registry also holds queued claims (no block yet); those do
/// not count, so producer and followers judge the same sealed records.
pub fn check_identity(identities: &IdentityRegistry, wallet: &str, height: u64) -> Result<()> {
    match identities.by_owner(wallet) {
        Some(record) if record.block_height.is_some_and(|sealed| sealed < height) => Ok(()),
        Some(_) => bail!(
            "the NFT Identity of {wallet} is not sealed yet; publish after its block is confirmed"
        ),
        None => bail!("{wallet} must own a sealed NFT Identity to publish Creator NFTs"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub price_ants: u64,
    pub listed_height: u64,
    pub listed_at_ms: i64,
    /// Registry-wide listing order (newest first in reads).
    seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatorNft {
    pub token_id: String,
    pub creator: String,
    pub owner: String,
    pub content_hash: String,
    pub metadata_hash: String,
    pub royalty_bps: u16,
    pub minted_height: u64,
    pub minted_at_ms: i64,
    pub listing: Option<Listing>,
    pub last_sale_ants: Option<u64>,
    pub sales_count: u64,
    /// Mint order (newest first in reads).
    serial: u64,
}

/// Where and when an action is sealed, and the wallet rules that depend on
/// state outside this registry.
pub struct Context<'a> {
    pub chain_id: &'a str,
    /// Height of the block that seals the action.
    pub height: u64,
    /// Sealed event time in milliseconds.
    pub at_ms: i64,
    /// The creator owns an NFT Identity sealed in an earlier block
    /// ([`check_identity`]).
    pub identity: &'a dyn Fn(&str) -> Result<()>,
    /// Lifecycle eligibility of a buyer, the same rule as for `ant_buy`.
    pub eligible: &'a dyn Fn(&str) -> Result<()>,
}

#[derive(Debug, Clone)]
enum Change {
    Mint(Box<CreatorNft>),
    Transfer {
        to: String,
    },
    List(Listing),
    Cancel,
    Sale {
        buyer: String,
        price_ants: u64,
        sales_count: u64,
    },
}

/// A checked operation: its sealed attributes (all but `auth`), the ANET it
/// moves and the change [`CreatorNftRegistry::commit`] will make.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub op: &'static str,
    pub token_id: String,
    pub actor: String,
    pub at_ms: i64,
    pub attributes: BTreeMap<String, String>,
    pub payments: Vec<Payment>,
    /// ANTS the actor must be able to spend besides the network fee: the
    /// price of a purchase, otherwise 0.
    pub spend_ants: u64,
    change: Change,
}

enum Request {
    Mint {
        content_hash: String,
        metadata_hash: String,
        royalty_bps: u16,
    },
    Transfer {
        token_id: String,
        to: String,
    },
    List {
        token_id: String,
        price_ants: u64,
    },
    Cancel {
        token_id: String,
    },
    Buy {
        token_id: String,
        price_ants: u64,
    },
}

/// What one operation does, before the common attributes are added.
struct Outcome {
    token_id: String,
    attributes: Vec<(&'static str, String)>,
    payments: Vec<Payment>,
    spend_ants: u64,
    change: Change,
}

impl Outcome {
    fn new(token_id: &str, change: Change) -> Self {
        Self {
            token_id: token_id.to_owned(),
            attributes: Vec::new(),
            payments: Vec::new(),
            spend_ants: 0,
            change,
        }
    }

    fn attr(mut self, key: &'static str, value: impl ToString) -> Self {
        self.attributes.push((key, value.to_string()));
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreatorNftRegistry {
    tokens: BTreeMap<String, CreatorNft>,
    by_content: BTreeMap<String, String>,
    /// owner → (serial → token id)
    by_owner: BTreeMap<String, BTreeMap<u64, String>>,
    /// creator → (serial → token id)
    by_creator: BTreeMap<String, BTreeMap<u64, String>>,
    /// listing seq → token id
    listings: BTreeMap<u64, String>,
    last_serial: u64,
    last_listing_seq: u64,
}

impl CreatorNftRegistry {
    /// Check `op` with its signed `payload` against the current registry
    /// without changing it.
    pub fn prepare(
        &self,
        op: &str,
        payload: &Value,
        signer: &str,
        cx: &Context,
    ) -> Result<Prepared> {
        let (op, action) = OPERATIONS
            .iter()
            .find(|(o, _)| *o == op)
            .copied()
            .ok_or_else(|| anyhow!("unknown Creator NFT operation {op}"))?;
        check_active(cx.chain_id, cx.height)?;
        check_payload_shape(
            payload,
            action,
            signed_fields(op),
            fee::is_active(cx.chain_id, cx.height),
        )?;
        let outcome = match parse_request(op, payload)? {
            Request::Mint {
                content_hash,
                metadata_hash,
                royalty_bps,
            } => self.prepare_mint(signer, content_hash, metadata_hash, royalty_bps, cx)?,
            Request::Transfer { token_id, to } => self.prepare_transfer(signer, &token_id, to)?,
            Request::List {
                token_id,
                price_ants,
            } => self.prepare_list(signer, &token_id, price_ants, cx)?,
            Request::Cancel { token_id } => self.prepare_cancel(signer, &token_id)?,
            Request::Buy {
                token_id,
                price_ants,
            } => self.prepare_buy(signer, &token_id, price_ants, cx)?,
        };

        let mut attributes = BTreeMap::new();
        attributes.insert("op".to_owned(), op.to_owned());
        attributes.insert("actor".to_owned(), signer.to_owned());
        attributes.insert("token_id".to_owned(), outcome.token_id.clone());
        for (key, value) in outcome.attributes {
            attributes.insert(key.to_owned(), value);
        }
        Ok(Prepared {
            op,
            token_id: outcome.token_id,
            actor: signer.to_owned(),
            at_ms: cx.at_ms,
            attributes,
            payments: outcome.payments,
            spend_ants: outcome.spend_ants,
            change: outcome.change,
        })
    }

    fn prepare_mint(
        &self,
        creator: &str,
        content_hash: String,
        metadata_hash: String,
        royalty_bps: u16,
        cx: &Context,
    ) -> Result<Outcome> {
        (cx.identity)(creator)?;
        if let Some(existing) = self.by_content.get(&content_hash) {
            bail!("this artwork is already published as Creator NFT {existing}");
        }
        let token_id = token_id_for(creator, &content_hash);
        if self.tokens.contains_key(&token_id) {
            bail!("Creator NFT id {token_id} is already taken");
        }
        let serial = self
            .last_serial
            .checked_add(1)
            .ok_or_else(|| anyhow!("Creator NFT serial overflowed"))?;
        let token = CreatorNft {
            token_id: token_id.clone(),
            creator: creator.to_owned(),
            owner: creator.to_owned(),
            content_hash: content_hash.clone(),
            metadata_hash: metadata_hash.clone(),
            royalty_bps,
            minted_height: cx.height,
            minted_at_ms: cx.at_ms,
            listing: None,
            last_sale_ants: None,
            sales_count: 0,
            serial,
        };
        Ok(Outcome::new(&token_id, Change::Mint(Box::new(token)))
            .attr("standard", STANDARD)
            .attr("creator", creator)
            .attr("owner", creator)
            .attr("content_hash", content_hash)
            .attr("metadata_hash", metadata_hash)
            .attr("royalty_bps", royalty_bps))
    }

    fn prepare_transfer(&self, signer: &str, token_id: &str, to: String) -> Result<Outcome> {
        let token = self.owned(token_id, signer, "transfer it")?;
        if to == token.owner {
            bail!("the recipient already owns {token_id}");
        }
        Ok(Outcome::new(token_id, Change::Transfer { to: to.clone() })
            .attr("from", &token.owner)
            .attr("to", to))
    }

    fn prepare_list(
        &self,
        signer: &str,
        token_id: &str,
        price_ants: u64,
        cx: &Context,
    ) -> Result<Outcome> {
        self.owned(token_id, signer, "list it")?;
        let seq = self
            .last_listing_seq
            .checked_add(1)
            .ok_or_else(|| anyhow!("Creator NFT listing sequence overflowed"))?;
        let listing = Listing {
            price_ants,
            listed_height: cx.height,
            listed_at_ms: cx.at_ms,
            seq,
        };
        Ok(Outcome::new(token_id, Change::List(listing)).attr("price_ants", price_ants))
    }

    fn prepare_cancel(&self, signer: &str, token_id: &str) -> Result<Outcome> {
        let token = self.owned(token_id, signer, "cancel its listing")?;
        let listing = token
            .listing
            .as_ref()
            .ok_or_else(|| anyhow!("{token_id} is not listed"))?;
        Ok(Outcome::new(token_id, Change::Cancel).attr("price_ants", listing.price_ants))
    }

    fn prepare_buy(
        &self,
        buyer: &str,
        token_id: &str,
        price_ants: u64,
        cx: &Context,
    ) -> Result<Outcome> {
        let token = self.token(token_id)?;
        let listing = token
            .listing
            .as_ref()
            .ok_or_else(|| anyhow!("{token_id} is not listed for sale"))?;
        if buyer == token.owner {
            bail!("the owner cannot buy their own Creator NFT");
        }
        if price_ants != listing.price_ants {
            bail!(
                "the listing price of {token_id} is {} ANTS",
                listing.price_ants
            );
        }
        (cx.eligible)(buyer)?;
        let (royalty_ants, seller_ants) = royalty_split(price_ants, token.royalty_bps)?;
        let sales_count = token
            .sales_count
            .checked_add(1)
            .ok_or_else(|| anyhow!("sales count overflowed"))?;
        let mut outcome = Outcome::new(
            token_id,
            Change::Sale {
                buyer: buyer.to_owned(),
                price_ants,
                sales_count,
            },
        )
        .attr("from", &token.owner)
        .attr("to", buyer)
        .attr("creator", &token.creator)
        .attr("price_ants", price_ants)
        .attr("royalty_bps", token.royalty_bps)
        .attr("royalty_ants", royalty_ants)
        .attr("seller_ants", seller_ants);
        outcome.spend_ants = price_ants;
        if seller_ants > 0 {
            outcome.payments.push(Payment {
                from: buyer.to_owned(),
                to: token.owner.clone(),
                amount_ants: seller_ants,
            });
        }
        // A creator buying back its own work pays the royalty to itself.
        if royalty_ants > 0 && token.creator != buyer {
            outcome.payments.push(Payment {
                from: buyer.to_owned(),
                to: token.creator.clone(),
                amount_ants: royalty_ants,
            });
        }
        Ok(outcome)
    }

    fn token(&self, token_id: &str) -> Result<&CreatorNft> {
        self.tokens
            .get(token_id)
            .ok_or_else(|| anyhow!("Creator NFT {token_id} does not exist"))
    }

    fn owned(&self, token_id: &str, signer: &str, verb: &str) -> Result<&CreatorNft> {
        let token = self.token(token_id)?;
        if token.owner != signer {
            bail!("only the owner of {token_id} can {verb}");
        }
        Ok(token)
    }

    /// Apply a prepared operation. Infallible: every rule was checked by
    /// [`Self::prepare`] against this same registry.
    pub fn commit(&mut self, prepared: Prepared) {
        let token_id = prepared.token_id;
        match prepared.change {
            Change::Mint(token) => {
                self.last_serial = token.serial;
                self.by_content
                    .insert(token.content_hash.clone(), token_id.clone());
                self.by_creator
                    .entry(token.creator.clone())
                    .or_default()
                    .insert(token.serial, token_id.clone());
                self.by_owner
                    .entry(token.owner.clone())
                    .or_default()
                    .insert(token.serial, token_id.clone());
                self.tokens.insert(token_id, *token);
            }
            Change::Transfer { to } => {
                self.unlist(&token_id);
                self.set_owner(&token_id, to);
            }
            Change::List(listing) => {
                self.unlist(&token_id);
                self.last_listing_seq = listing.seq;
                self.listings.insert(listing.seq, token_id.clone());
                if let Some(token) = self.tokens.get_mut(&token_id) {
                    token.listing = Some(listing);
                }
            }
            Change::Cancel => self.unlist(&token_id),
            Change::Sale {
                buyer,
                price_ants,
                sales_count,
            } => {
                self.unlist(&token_id);
                self.set_owner(&token_id, buyer);
                if let Some(token) = self.tokens.get_mut(&token_id) {
                    token.last_sale_ants = Some(price_ants);
                    token.sales_count = sales_count;
                }
            }
        }
    }

    fn unlist(&mut self, token_id: &str) {
        if let Some(listing) = self
            .tokens
            .get_mut(token_id)
            .and_then(|token| token.listing.take())
        {
            self.listings.remove(&listing.seq);
        }
    }

    fn set_owner(&mut self, token_id: &str, owner: String) {
        let Some(token) = self.tokens.get_mut(token_id) else {
            return;
        };
        if let Some(owned) = self.by_owner.get_mut(&token.owner) {
            owned.remove(&token.serial);
            if owned.is_empty() {
                self.by_owner.remove(&token.owner);
            }
        }
        self.by_owner
            .entry(owner.clone())
            .or_default()
            .insert(token.serial, token_id.to_owned());
        token.owner = owner;
    }

    pub fn count(&self) -> usize {
        self.tokens.len()
    }

    #[cfg(test)]
    pub fn get(&self, token_id: &str) -> Option<&CreatorNft> {
        self.tokens.get(token_id)
    }

    pub fn view(&self, token_id: &str) -> Option<CreatorNftView> {
        self.tokens.get(token_id).map(token_view)
    }

    /// Tokens `wallet` owns, newest mint first.
    pub fn owned_by(&self, wallet: &str, page: Page) -> (usize, Vec<CreatorNftView>) {
        self.index_page(self.by_owner.get(wallet), page)
    }

    /// Tokens `wallet` created, newest mint first.
    pub fn created_by(&self, wallet: &str, page: Page) -> (usize, Vec<CreatorNftView>) {
        self.index_page(self.by_creator.get(wallet), page)
    }

    /// Active listings, most recently listed first.
    pub fn listings(&self, page: Page) -> (usize, Vec<CreatorNftView>) {
        self.index_page(Some(&self.listings), page)
    }

    fn index_page(
        &self,
        index: Option<&BTreeMap<u64, String>>,
        page: Page,
    ) -> (usize, Vec<CreatorNftView>) {
        let Some(index) = index else {
            return (0, Vec::new());
        };
        let views = index
            .values()
            .rev()
            .skip(page.offset)
            .take(page.limit)
            .filter_map(|token_id| self.view(token_id))
            .collect();
        (index.len(), views)
    }
}

/// `limit` (1-100, default 100) and `offset` (default 0) of a list read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub limit: usize,
    pub offset: usize,
}

impl Page {
    pub fn parse(limit: Option<&str>, offset: Option<&str>) -> Result<Self> {
        let number = |key: &str, value: Option<&str>| -> Result<Option<usize>> {
            match value.map(str::trim).filter(|value| !value.is_empty()) {
                None => Ok(None),
                Some(value) => value
                    .parse()
                    .map(Some)
                    .map_err(|_| anyhow!("{key} must be a whole number")),
            }
        };
        Ok(Self {
            limit: number("limit", limit)?
                .unwrap_or(DEFAULT_PAGE_LIMIT)
                .clamp(1, MAX_PAGE_LIMIT),
            offset: number("offset", offset)?.unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CreatorNftView {
    pub standard: &'static str,
    pub token_id: String,
    pub creator: String,
    pub owner: String,
    pub content_hash: String,
    pub metadata_hash: String,
    pub royalty_bps: u16,
    pub minted_height: u64,
    pub minted_at: String,
    pub listing: Option<ListingView>,
    pub last_sale_ants: Option<u64>,
    pub sales_count: u64,
    /// Producer only: an accepted operation on this token awaits sealing.
    pub pending: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ListingView {
    pub price_ants: u64,
    pub listed_height: u64,
    pub listed_at: String,
    /// What a purchase at this price pays the creator and the seller.
    pub royalty_ants: u64,
    pub seller_ants: u64,
}

fn token_view(token: &CreatorNft) -> CreatorNftView {
    CreatorNftView {
        standard: STANDARD,
        token_id: token.token_id.clone(),
        creator: token.creator.clone(),
        owner: token.owner.clone(),
        content_hash: token.content_hash.clone(),
        metadata_hash: token.metadata_hash.clone(),
        royalty_bps: token.royalty_bps,
        minted_height: token.minted_height,
        minted_at: iso(token.minted_at_ms),
        listing: token.listing.as_ref().map(|listing| {
            let (royalty_ants, seller_ants) =
                royalty_split(listing.price_ants, token.royalty_bps).unwrap_or((0, 0));
            ListingView {
                price_ants: listing.price_ants,
                listed_height: listing.listed_height,
                listed_at: iso(listing.listed_at_ms),
                royalty_ants,
                seller_ants,
            }
        }),
        last_sale_ants: token.last_sale_ants,
        sales_count: token.sales_count,
        pending: false,
    }
}

/// `GET /creator-nft/config`, identical on producer and followers.
pub fn config_json(chain_id: &str, next_block_height: u64) -> Value {
    json!({
        "standard": STANDARD,
        "chain_id": chain_id,
        "activation_height": activation_height(chain_id),
        "next_block_height": next_block_height,
        "active": is_active(chain_id, next_block_height),
        "max_royalty_bps": MAX_ROYALTY_BPS,
        "min_price_ants": MIN_PRICE_ANTS,
        "max_price_ants": MAX_PRICE_ANTS,
        "event_type": EVENT_TYPE,
        "signed_actions": OPERATIONS.iter().map(|(_, action)| *action).collect::<Vec<_>>(),
    })
}

/// A page of token views under `key` (and the queried `wallet`), identical
/// on producer and followers.
pub fn page_json(
    wallet: Option<&str>,
    key: &str,
    total: usize,
    page: Page,
    items: Vec<CreatorNftView>,
) -> Value {
    let mut body = json!({ "total": total, "limit": page.limit, "offset": page.offset });
    if let Some(wallet) = wallet {
        body["wallet"] = json!(wallet);
    }
    body[key] = json!(items);
    body
}

/// The `CreatorNft` event the producer seals for a prepared operation.
pub fn sealed_event(prepared: &Prepared, auth: &SignedActionAuthorization) -> Result<ChainEvent> {
    let mut attributes = prepared.attributes.clone();
    attributes.insert(
        "auth".to_owned(),
        canonical_json_string(&serde_json::to_value(auth)?)?,
    );
    Ok(ChainEvent {
        event_type: EVENT_TYPE.to_owned(),
        timestamp: time_from_ms(prepared.at_ms)?,
        tx_hash: None,
        attributes,
    })
}

/// The ANET a sealed `CreatorNft` event moves, in order, read from the
/// attributes that [`apply_sealed`] requires to be exactly the rule
/// engine's: a purchase pays the seller its proceeds and the creator its
/// royalty, which a creator buying back its own work keeps.
pub fn sealed_payments(event: &ChainEvent) -> Result<Vec<Payment>> {
    let attr = |key: &str| {
        event
            .attributes
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| anyhow!("Creator NFT event has no {key}"))
    };
    let ants = |key: &str| -> Result<u64> {
        attr(key)?
            .parse()
            .map_err(|_| anyhow!("Creator NFT event has no valid {key}"))
    };
    let mut payments = Vec::new();
    if attr("op")? != "buy" {
        return Ok(payments);
    }
    let buyer = attr("to")?;
    let payment = |to: &str, amount_ants: u64| Payment {
        from: buyer.to_owned(),
        to: to.to_owned(),
        amount_ants,
    };
    let (seller_ants, royalty_ants) = (ants("seller_ants")?, ants("royalty_ants")?);
    if seller_ants > 0 {
        payments.push(payment(attr("from")?, seller_ants));
    }
    let creator = attr("creator")?;
    if royalty_ants > 0 && creator != buyer {
        payments.push(payment(creator, royalty_ants));
    }
    Ok(payments)
}

/// A sealed operation that verified, for nonce bookkeeping.
pub struct SealedOp {
    pub wallet: String,
    pub action: &'static str,
    pub nonce: u64,
}

/// Re-check a sealed `CreatorNft` event of the block at `height`: verify its
/// signature, replay its payload against `registry` at the sealed time and
/// require exactly the sealed event, then apply it.
pub fn apply_sealed(
    registry: &mut CreatorNftRegistry,
    event: &ChainEvent,
    chain_id: &str,
    height: u64,
    identity: &dyn Fn(&str) -> Result<()>,
    eligible: &dyn Fn(&str) -> Result<()>,
) -> Result<SealedOp> {
    if event.event_type != EVENT_TYPE {
        bail!("{} is not a Creator NFT event", event.event_type);
    }
    let op = event.attributes.get("op").map(String::as_str).unwrap_or("");
    let action =
        action_for_op(op).ok_or_else(|| anyhow!("unknown Creator NFT operation {op:?}"))?;
    let auth_json = event
        .attributes
        .get("auth")
        .ok_or_else(|| anyhow!("Creator NFT {op} carries no signed authorization"))?;
    let auth: SignedActionAuthorization =
        serde_json::from_str(auth_json).context("authorization is not valid JSON")?;
    let wallet = verify_signed_action_authorization(action, &auth, chain_id)?;
    let cx = Context {
        chain_id,
        height,
        at_ms: event.timestamp.timestamp_millis(),
        identity,
        eligible,
    };
    let prepared = registry.prepare(op, &auth.payload, &wallet, &cx)?;
    let expected = sealed_event(&prepared, &auth)?;
    if expected.attributes != event.attributes
        || expected.timestamp != event.timestamp
        || expected.tx_hash != event.tx_hash
    {
        bail!(
            "sealed Creator NFT {op} of {} does not match the rules",
            prepared.token_id
        );
    }
    let sealed = SealedOp {
        wallet,
        action,
        nonce: auth.nonce,
    };
    registry.commit(prepared);
    Ok(sealed)
}

/// Stateless format checks of a request's signed fields. The RPC runs them
/// before it records the nonce; [`CreatorNftRegistry::prepare`] runs them again.
pub fn check_request(op: &str, payload: &Value) -> Result<()> {
    parse_request(op, payload).map(|_| ())
}

fn parse_request(op: &str, payload: &Value) -> Result<Request> {
    Ok(match op {
        "mint" => Request::Mint {
            content_hash: sha256_hex(payload, "content_hash")?,
            metadata_hash: sha256_hex(payload, "metadata_hash")?,
            royalty_bps: royalty_bps(payload)?,
        },
        "transfer" => Request::Transfer {
            token_id: token_id(payload)?,
            to: wallet(payload, "to")?,
        },
        "list" => Request::List {
            token_id: token_id(payload)?,
            price_ants: list_price(payload)?,
        },
        "cancel" => Request::Cancel {
            token_id: token_id(payload)?,
        },
        "buy" => Request::Buy {
            token_id: token_id(payload)?,
            price_ants: whole_number(payload, "price_ants")?,
        },
        _ => bail!("unknown Creator NFT operation {op}"),
    })
}

/// Exactly `route`, the operation's fields and, while the network fee
/// applies, `network_fee_ants` (whose value `fee::check_payload` checks).
fn check_payload_shape(
    payload: &Value,
    action: &str,
    fields: &[&str],
    fee_active: bool,
) -> Result<()> {
    let object = payload
        .as_object()
        .ok_or_else(|| anyhow!("signed payload must be an object"))?;
    if object.get("route").and_then(Value::as_str) != Some(action) {
        bail!("signed payload route must be {action}");
    }
    let fee_key = fee_active.then_some(fee::PAYLOAD_KEY);
    if object.len() != 1 + fields.len() + usize::from(fee_active)
        || !fields
            .iter()
            .chain(fee_key.iter())
            .all(|key| object.contains_key(*key))
    {
        bail!(
            "signed payload for {action} must contain exactly route, {}{}",
            fields.join(", "),
            fee_key.map(|key| format!(", {key}")).unwrap_or_default()
        );
    }
    fee::check_payload(action, payload, fee_active)
}

fn text<'a>(payload: &'a Value, key: &str) -> Result<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{key} must be a string"))
}

fn sha256_hex(payload: &Value, key: &str) -> Result<String> {
    let value = text(payload, key)?;
    if !is_sha256_hex(value) {
        bail!("{key} must be 64 lowercase hex characters (a SHA-256 digest)");
    }
    Ok(value.to_owned())
}

fn token_id(payload: &Value) -> Result<String> {
    let value = text(payload, "token_id")?;
    if !is_token_id(value) {
        bail!("token_id must be {TOKEN_ID_PREFIX} followed by {TOKEN_ID_HEX_LEN} uppercase hex characters");
    }
    Ok(value.to_owned())
}

fn wallet(payload: &Value, key: &str) -> Result<String> {
    let address = text(payload, key)?;
    if !is_valid_anet_wallet(address) {
        bail!("{key} must be a valid ANET wallet address");
    }
    Ok(address.to_owned())
}

/// A whole number signed as a JSON integer or as a string of decimal digits
/// without sign, spaces or leading zeros.
fn whole_number(payload: &Value, key: &str) -> Result<u64> {
    match payload.get(key) {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(digits))
            if !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && (digits == "0" || !digits.starts_with('0')) =>
        {
            digits.parse().ok()
        }
        _ => None,
    }
    .ok_or_else(|| anyhow!("{key} must be a whole number"))
}

fn royalty_bps(payload: &Value) -> Result<u16> {
    whole_number(payload, "royalty_bps")
        .ok()
        .filter(|bps| *bps <= u64::from(MAX_ROYALTY_BPS))
        .and_then(|bps| u16::try_from(bps).ok())
        .ok_or_else(|| {
            anyhow!("royalty_bps must be a whole number from 0 to {MAX_ROYALTY_BPS} (0-10%)")
        })
}

fn list_price(payload: &Value) -> Result<u64> {
    let price = whole_number(payload, "price_ants")?;
    if price < MIN_PRICE_ANTS {
        bail!("price_ants must be at least {MIN_PRICE_ANTS} ANTS");
    }
    if price > MAX_PRICE_ANTS {
        bail!("price_ants must be at most {MAX_PRICE_ANTS} ANTS");
    }
    Ok(price)
}

fn time_from_ms(ms: i64) -> Result<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .ok_or_else(|| anyhow!("invalid timestamp {ms}"))
}

fn iso(ms: i64) -> String {
    time_from_ms(ms)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use serde_json::{json, Value};

    use super::*;
    use crate::{
        domain::check_eligible, fee::FIXED_NETWORK_FEE_ANTS, nft_identity,
        transaction::sign_action_for_test,
    };

    // The fee amendment is active from block 10 on this chain, so every
    // Creator NFT action signs the fixed network fee.
    const CHAIN: &str = fee::TEST_CHAIN;
    const ACT: u64 = CREATOR_NFT_ACTIVATION_HEIGHT;
    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const A: &str = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";
    const B: &str = "ANET55F4D76633104076B891E2DD56F391EC84BF";
    const C: &str = "ANETC97F3D380594DB96CB67FF4202BC4E49CA98";
    const T0: i64 = 1_800_000_000_000;

    fn anyone(_: &str) -> Result<()> {
        Ok(())
    }

    fn cx(height: u64) -> Context<'static> {
        Context {
            chain_id: CHAIN,
            height,
            at_ms: T0 + height as i64,
            identity: &anyone,
            eligible: &anyone,
        }
    }

    fn signed(op: &str, mut payload: Value) -> Value {
        payload["route"] = json!(action_for_op(op).unwrap());
        payload[fee::PAYLOAD_KEY] = json!(FIXED_NETWORK_FEE_ANTS);
        payload
    }

    fn run(
        reg: &mut CreatorNftRegistry,
        op: &str,
        payload: Value,
        signer: &str,
        height: u64,
    ) -> Result<Prepared> {
        let prepared = reg.prepare(op, &signed(op, payload), signer, &cx(height))?;
        reg.commit(prepared.clone());
        Ok(prepared)
    }

    fn hash(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    fn mint(content: u8, royalty_bps: u16) -> Value {
        json!({"content_hash": hash(content), "metadata_hash": hash(0xee), "royalty_bps": royalty_bps})
    }

    /// A registry holding one token minted by `creator`, and its id.
    fn minted(creator: &str, royalty_bps: u16) -> (CreatorNftRegistry, String) {
        let mut reg = CreatorNftRegistry::default();
        let prepared = run(&mut reg, "mint", mint(0xab, royalty_bps), creator, ACT).unwrap();
        (reg, prepared.token_id)
    }

    #[test]
    fn token_ids_derive_from_the_creator_and_the_artwork() {
        // Independent vector: sha256("anet-creator-nft-v1|A|abab..ab") computed with Python hashlib.
        let id = token_id_for(A, &hash(0xab));
        assert_eq!(id, "ACN-6C3E44EB491C5F619A2C");
        assert!(is_token_id(&id));
        assert_eq!(
            token_id_for(&A.to_lowercase(), &hash(0xab).to_uppercase()),
            id
        );
        assert_ne!(token_id_for(B, &hash(0xab)), id);
        assert_ne!(token_id_for(A, &hash(0xac)), id);
        for bad in [
            "acn-6c3e44eb491c5f619a2c",
            "ACN-6C3E44EB491C5F619A2",
            "ACN-6C3E44EB491C5F619A2CD",
            "ACN-6C3E44EB491C5F619A2G",
            "ANID-6C3E44EB491C5F619A2",
            "ACN–6C3E44EB491C5F619A2", // en dash
            "ACN-6C3E44EB491C5F619Aé",
            "",
        ] {
            assert!(!is_token_id(bad), "{bad:?} must be rejected");
        }
        let (reg, token_id) = minted(A, 0);
        assert_eq!(token_id, id);
        let token = reg.get(&id).unwrap();
        assert_eq!((token.creator.as_str(), token.owner.as_str()), (A, A));
        assert_eq!(
            (token.minted_height, token.minted_at_ms),
            (ACT, T0 + ACT as i64)
        );
    }

    #[test]
    fn actions_are_rejected_below_the_activation_height_by_producer_and_followers() {
        let reg = CreatorNftRegistry::default();
        let payload = signed("mint", mint(1, 0));
        let err = reg.prepare("mint", &payload, A, &cx(ACT - 1)).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("Creator NFTs activate at block {ACT}")
        );
        assert!(!is_active(CHAIN, ACT - 1) && is_active(CHAIN, ACT));
        assert_eq!(
            activation_height(activation::CHAIN_ID),
            CREATOR_NFT_ACTIVATION_HEIGHT
        );

        // A follower replaying an event in a block below the height rejects it.
        let event = sealed(&reg, KEY_A, 1, "mint", mint(1, 0), ACT);
        let err = apply_sealed(&mut reg.clone(), &event, CHAIN, ACT - 1, &anyone, &anyone)
            .err()
            .unwrap();
        assert!(err.to_string().contains("activate at block"), "{err}");
        apply_sealed(&mut reg.clone(), &event, CHAIN, ACT, &anyone, &anyone).unwrap();
    }

    #[test]
    fn minting_requires_an_nft_identity_sealed_in_an_earlier_block() {
        let claim = sign_action_for_test(
            KEY_A,
            nft_identity::CLAIM_ACTION,
            1,
            Utc::now(),
            CHAIN,
            json!({
                "route": nft_identity::CLAIM_ACTION,
                "identity_id": nft_identity::identity_id_for(A),
                "owner": A,
                "metadata_hash": hash(1),
                "artwork_hash": hash(2),
            }),
        );
        let mut identities = IdentityRegistry::default();
        let record = identities.prepare(&claim, CHAIN).unwrap();
        let try_mint = |identities: &IdentityRegistry| {
            let identity = |wallet: &str| check_identity(identities, wallet, ACT);
            let cx = Context {
                identity: &identity,
                ..cx(ACT)
            };
            CreatorNftRegistry::default().prepare("mint", &signed("mint", mint(1, 0)), A, &cx)
        };

        let none = try_mint(&identities).unwrap_err();
        assert!(
            none.to_string().contains("must own a sealed NFT Identity"),
            "{none}"
        );
        identities.insert(&record, None, None); // queued on the producer, not sealed
        assert!(try_mint(&identities)
            .unwrap_err()
            .to_string()
            .contains("not sealed yet"));
        identities.insert(&record, Some(ACT), Some("same-block"));
        assert!(
            try_mint(&identities).is_err(),
            "sealed in the same block is too late"
        );
        identities.insert(&record, Some(ACT - 1), Some("earlier-block"));
        let prepared = try_mint(&identities).unwrap();
        assert_eq!(prepared.attributes["creator"], A);
        assert!(
            check_identity(&identities, B, ACT).is_err(),
            "identities are per wallet"
        );
    }

    #[test]
    fn royalty_is_a_whole_number_of_basis_points_from_0_to_1000() {
        for (royalty, expected) in [(json!(0), 0), (json!(1000), 1000), (json!("250"), 250)] {
            let mut reg = CreatorNftRegistry::default();
            let payload =
                json!({"content_hash": hash(1), "metadata_hash": hash(2), "royalty_bps": royalty});
            let prepared = run(&mut reg, "mint", payload, A, ACT).unwrap();
            assert_eq!(reg.get(&prepared.token_id).unwrap().royalty_bps, expected);
            assert_eq!(prepared.attributes["royalty_bps"], expected.to_string());
        }
        for royalty in [
            json!(1001),
            json!("1001"),
            json!(-1),
            json!(2.5),
            json!(1e3),
            json!("05"),
            json!(" 5"),
            json!("+5"),
            json!(""),
            json!(null),
            json!(true),
            json!(u64::MAX),
        ] {
            let payload =
                json!({"content_hash": hash(1), "metadata_hash": hash(2), "royalty_bps": royalty});
            let err = CreatorNftRegistry::default()
                .prepare("mint", &signed("mint", payload), A, &cx(ACT))
                .unwrap_err();
            assert!(err.to_string().contains("royalty_bps"), "{royalty}: {err}");
        }
    }

    #[test]
    fn hashes_are_lowercase_sha256_hex_and_each_artwork_is_minted_once() {
        for (content, metadata) in [
            (hash(0xab).to_uppercase(), hash(2)),
            (hash(1)[..63].to_owned(), hash(2)),
            (format!("{}g", &hash(1)[..63]), hash(2)),
            (hash(1), hash(0xcd).to_uppercase()),
            (hash(1), String::new()),
        ] {
            let payload =
                json!({"content_hash": content, "metadata_hash": metadata, "royalty_bps": 0});
            assert!(CreatorNftRegistry::default()
                .prepare("mint", &signed("mint", payload), A, &cx(ACT))
                .is_err());
        }

        let (mut reg, first) = minted(A, 0);
        let err = run(&mut reg, "mint", mint(0xab, 500), B, ACT + 1).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("this artwork is already published as Creator NFT {first}")
        );
        assert!(run(&mut reg, "mint", mint(0xab, 0), A, ACT + 1).is_err());
        // The same metadata with other artwork is a different work.
        let second = run(&mut reg, "mint", mint(0xac, 0), A, ACT + 1).unwrap();
        assert_ne!(second.token_id, first);
        assert_eq!(reg.count(), 2);
    }

    #[test]
    fn only_the_owner_transfers_lists_and_cancels() {
        let (mut reg, id) = minted(A, 0);
        let transfer = |to: &str| json!({"token_id": id, "to": to});
        let list = |price: Value| json!({"token_id": id, "price_ants": price});
        let cancel = json!({"token_id": id});

        let err = run(&mut reg, "transfer", transfer(C), B, ACT).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("only the owner of {id} can transfer it")
        );
        assert!(run(&mut reg, "list", list(json!(10_000)), B, ACT).is_err());
        assert!(
            run(&mut reg, "transfer", transfer(A), A, ACT).is_err(),
            "no self-transfer"
        );
        assert!(run(&mut reg, "transfer", transfer(&A.to_lowercase()), A, ACT).is_err());
        assert!(run(&mut reg, "transfer", transfer("ANETXYZ"), A, ACT).is_err());
        let missing = json!({"token_id": "ACN-00000000000000000000", "to": B});
        let err = run(&mut reg, "transfer", missing, A, ACT).unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
        let err = run(&mut reg, "cancel", cancel.clone(), A, ACT).unwrap_err();
        assert_eq!(err.to_string(), format!("{id} is not listed"));

        run(&mut reg, "list", list(json!(10_000)), A, ACT).unwrap();
        let err = run(&mut reg, "cancel", cancel.clone(), B, ACT).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("only the owner of {id} can cancel its listing")
        );
        let cancelled = run(&mut reg, "cancel", cancel, A, ACT + 1).unwrap();
        assert_eq!(cancelled.attributes["price_ants"], "10000");
        assert!(reg.get(&id).unwrap().listing.is_none());

        run(&mut reg, "transfer", transfer(B), A, ACT + 2).unwrap();
        let token = reg.get(&id).unwrap();
        assert_eq!((token.owner.as_str(), token.creator.as_str()), (B, A));
        assert!(run(&mut reg, "list", list(json!(10_000)), A, ACT + 3).is_err());
        run(&mut reg, "list", list(json!(10_000)), B, ACT + 3).unwrap();
    }

    #[test]
    fn list_prices_are_bounded_and_a_new_listing_replaces_the_old() {
        let (mut reg, id) = minted(A, 0);
        let list = |price: Value| json!({"token_id": id, "price_ants": price});
        for price in [
            json!(9_999),
            json!(0),
            json!(MAX_PRICE_ANTS + 1),
            json!("010000"),
            json!(-10_000),
        ] {
            assert!(
                run(&mut reg, "list", list(price.clone()), A, ACT).is_err(),
                "{price}"
            );
        }
        run(&mut reg, "list", list(json!(MIN_PRICE_ANTS)), A, ACT).unwrap();
        run(
            &mut reg,
            "list",
            list(json!(MAX_PRICE_ANTS.to_string())),
            A,
            ACT + 5,
        )
        .unwrap();
        let listing = reg.get(&id).unwrap().listing.clone().unwrap();
        assert_eq!(
            (listing.price_ants, listing.listed_height),
            (MAX_PRICE_ANTS, ACT + 5)
        );
        assert_eq!(reg.listings(Page::parse(None, None).unwrap()).0, 1);
    }

    #[test]
    fn a_transfer_cancels_the_active_listing() {
        let (mut reg, id) = minted(A, 0);
        run(
            &mut reg,
            "list",
            json!({"token_id": id, "price_ants": 50_000}),
            A,
            ACT,
        )
        .unwrap();
        run(
            &mut reg,
            "transfer",
            json!({"token_id": id, "to": B}),
            A,
            ACT + 1,
        )
        .unwrap();
        assert!(reg.get(&id).unwrap().listing.is_none());
        assert_eq!(
            reg.listings(Page::parse(None, None).unwrap()),
            (0, Vec::new())
        );
        let buy = json!({"token_id": id, "price_ants": 50_000});
        assert!(
            run(&mut reg, "buy", buy, C, ACT + 2).is_err(),
            "the old listing is gone"
        );
        let page = Page::parse(None, None).unwrap();
        assert_eq!(reg.owned_by(A, page).0, 0);
        assert_eq!(reg.owned_by(B, page).1[0].token_id, id);
        assert_eq!(reg.created_by(A, page).1[0].owner, B);
    }

    #[test]
    fn a_purchase_needs_the_exact_listed_price_from_another_eligible_wallet() {
        let (mut reg, id) = minted(A, 1_000);
        let buy = |price: Value| json!({"token_id": id, "price_ants": price});
        let err = run(&mut reg, "buy", buy(json!(20_000)), B, ACT).unwrap_err();
        assert_eq!(err.to_string(), format!("{id} is not listed for sale"));
        run(
            &mut reg,
            "list",
            json!({"token_id": id, "price_ants": 20_000}),
            A,
            ACT,
        )
        .unwrap();

        for price in [json!(19_999), json!(20_001), json!("20000.0"), json!(null)] {
            assert!(
                run(&mut reg, "buy", buy(price.clone()), B, ACT).is_err(),
                "{price}"
            );
        }
        let err = run(&mut reg, "buy", buy(json!(20_000)), A, ACT).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the owner cannot buy their own Creator NFT"
        );
        let ineligible = |wallet: &str| check_eligible(wallet, 999, true);
        let cx_ineligible = Context {
            eligible: &ineligible,
            ..cx(ACT)
        };
        let err = reg
            .prepare("buy", &signed("buy", buy(json!(20_000))), B, &cx_ineligible)
            .unwrap_err();
        assert!(
            err.to_string().contains("completed mining sessions"),
            "{err}"
        );

        let sale = run(&mut reg, "buy", buy(json!("20000")), B, ACT + 1).unwrap();
        assert_eq!(sale.spend_ants, 20_000);
        let token = reg.get(&id).unwrap();
        assert_eq!(token.owner, B);
        assert!(token.listing.is_none());
        assert_eq!((token.last_sale_ants, token.sales_count), (Some(20_000), 1));
        assert!(
            run(&mut reg, "buy", buy(json!(20_000)), C, ACT + 2).is_err(),
            "sold once"
        );
    }

    #[test]
    fn royalties_round_down_and_go_to_the_creator() {
        assert_eq!(royalty_split(10_000, 1_000).unwrap(), (1_000, 9_000));
        assert_eq!(royalty_split(10_001, 333).unwrap(), (333, 9_668)); // 333.0333
        assert_eq!(royalty_split(19_999, 1).unwrap(), (1, 19_998)); // 1.9999
        assert_eq!(royalty_split(10_000, 0).unwrap(), (0, 10_000));
        assert_eq!(
            royalty_split(MAX_PRICE_ANTS, MAX_ROYALTY_BPS).unwrap(),
            (900_719_925_474_099, 8_106_479_329_266_892)
        );
        assert!(royalty_split(10_000, 10_001).is_err());

        let payment = |from: &str, to: &str, amount_ants: u64| Payment {
            from: from.into(),
            to: to.into(),
            amount_ants,
        };
        // What a follower reads back from the sealed attributes (AIP-4).
        let read_back = |prepared: &Prepared| {
            let mut event = ChainEvent::new(EVENT_TYPE);
            event.attributes = prepared.attributes.clone();
            sealed_payments(&event).unwrap()
        };
        // Primary sale: the creator is the seller and receives the whole price.
        let (mut reg, id) = minted(A, 250);
        let list = |price: u64| json!({"token_id": id, "price_ants": price});
        let buy = |price: u64| json!({"token_id": id, "price_ants": price});
        run(&mut reg, "list", list(1_000_001), A, ACT).unwrap();
        let primary = run(&mut reg, "buy", buy(1_000_001), B, ACT).unwrap();
        assert_eq!(
            primary.payments,
            vec![payment(B, A, 975_001), payment(B, A, 25_000)]
        );
        assert_eq!(read_back(&primary), primary.payments);
        assert_eq!(
            (
                &primary.attributes["royalty_ants"][..],
                &primary.attributes["seller_ants"][..]
            ),
            ("25000", "975001")
        );

        // Resale: the seller receives the price minus the creator's royalty.
        run(&mut reg, "list", list(2_000_000), B, ACT + 1).unwrap();
        let resale = run(&mut reg, "buy", buy(2_000_000), C, ACT + 1).unwrap();
        assert_eq!(
            resale.payments,
            vec![payment(C, B, 1_950_000), payment(C, A, 50_000)]
        );
        assert_eq!(read_back(&resale), resale.payments);
        assert_eq!(resale.attributes["from"], B);
        assert_eq!(resale.attributes["creator"], A);

        // The creator buying its work back pays its own royalty to itself.
        run(&mut reg, "list", list(40_000), C, ACT + 2).unwrap();
        let buyback = run(&mut reg, "buy", buy(40_000), A, ACT + 2).unwrap();
        assert_eq!(buyback.payments, vec![payment(A, C, 39_000)]);
        assert_eq!(read_back(&buyback), buyback.payments);
        assert_eq!(
            (buyback.spend_ants, &buyback.attributes["royalty_ants"][..]),
            (40_000, "1000")
        );
        assert_eq!(reg.get(&id).unwrap().sales_count, 3);
        run(&mut reg, "list", list(10_001), A, ACT + 3).unwrap();
        let view = reg.view(&id).unwrap().listing.unwrap();
        assert_eq!((view.royalty_ants, view.seller_ants), (250, 9_751));
    }

    #[test]
    fn reads_are_newest_first_and_paged() {
        let mut reg = CreatorNftRegistry::default();
        let ids: Vec<String> = (1..=4)
            .map(|n| run(&mut reg, "mint", mint(n, 0), A, ACT).unwrap().token_id)
            .collect();
        for id in [&ids[0], &ids[2], &ids[1]] {
            run(
                &mut reg,
                "list",
                json!({"token_id": id, "price_ants": 10_000}),
                A,
                ACT,
            )
            .unwrap();
        }
        run(
            &mut reg,
            "list",
            json!({"token_id": ids[0], "price_ants": 12_000}),
            A,
            ACT + 1,
        )
        .unwrap();
        let order = |(total, views): (usize, Vec<CreatorNftView>)| {
            (
                total,
                views.into_iter().map(|v| v.token_id).collect::<Vec<_>>(),
            )
        };
        let all = Page::parse(None, None).unwrap();
        assert_eq!(
            order(reg.listings(all)),
            (3, vec![ids[0].clone(), ids[1].clone(), ids[2].clone()])
        );
        let second = Page::parse(Some("1"), Some("1")).unwrap();
        assert_eq!(order(reg.listings(second)), (3, vec![ids[1].clone()]));
        assert_eq!(
            order(reg.listings(Page::parse(None, Some("9")).unwrap())),
            (3, vec![])
        );
        let minted_order: Vec<String> = ids.iter().rev().cloned().collect();
        assert_eq!(order(reg.created_by(A, all)), (4, minted_order.clone()));
        assert_eq!(order(reg.owned_by(A, all)), (4, minted_order));
        assert_eq!(reg.owned_by(B, all), (0, Vec::new()));

        assert_eq!(
            Page::parse(Some("500"), None).unwrap().limit,
            MAX_PAGE_LIMIT
        );
        assert_eq!(
            Page::parse(Some("0"), Some(" ")).unwrap(),
            Page {
                limit: 1,
                offset: 0
            }
        );
        assert!(Page::parse(Some("ten"), None).is_err());
        assert!(Page::parse(None, Some("-1")).is_err());
    }

    #[test]
    fn signed_payloads_carry_exactly_their_fields_and_the_network_fee() {
        let reg = CreatorNftRegistry::default();
        let mut extra = signed("mint", mint(1, 0));
        extra["owner"] = json!(B);
        assert!(reg.prepare("mint", &extra, A, &cx(ACT)).is_err());
        let mut unpaid = signed("mint", mint(1, 0));
        unpaid.as_object_mut().unwrap().remove(fee::PAYLOAD_KEY);
        unpaid["royalty"] = json!(0);
        let err = reg.prepare("mint", &unpaid, A, &cx(ACT)).unwrap_err();
        assert!(err.to_string().contains("network_fee_ants"), "{err}");
        let mut underpaid = signed("mint", mint(1, 0));
        underpaid[fee::PAYLOAD_KEY] = json!(1_000);
        assert!(reg.prepare("mint", &underpaid, A, &cx(ACT)).is_err());
        let mut wrong_route = signed("mint", mint(1, 0));
        wrong_route["route"] = json!("cnft_list");
        assert!(reg.prepare("mint", &wrong_route, A, &cx(ACT)).is_err());
        assert!(reg
            .prepare("burn", &signed("mint", mint(1, 0)), A, &cx(ACT))
            .is_err());
        assert!(reg
            .prepare("mint", &json!("not an object"), A, &cx(ACT))
            .is_err());
        assert!(check_request("mint", &mint(1, 0)).is_ok());
        assert!(check_request("buy", &json!({"token_id": "ACN-1", "price_ants": 1})).is_err());
    }

    fn sealed(
        reg: &CreatorNftRegistry,
        key: &str,
        nonce: u64,
        op: &str,
        payload: Value,
        height: u64,
    ) -> ChainEvent {
        let payload = signed(op, payload);
        let cx = cx(height);
        let time = Utc.timestamp_millis_opt(cx.at_ms).unwrap();
        let action = action_for_op(op).unwrap();
        let auth = sign_action_for_test(key, action, nonce, time, CHAIN, payload.clone());
        let prepared = reg.prepare(op, &payload, &auth.wallet, &cx).unwrap();
        sealed_event(&prepared, &auth).unwrap()
    }

    #[test]
    fn followers_reproduce_the_producer_and_reject_tampered_events() {
        let mut producer = CreatorNftRegistry::default();
        let mut follower = CreatorNftRegistry::default();
        let replay = |producer: &mut CreatorNftRegistry,
                      follower: &mut CreatorNftRegistry,
                      event: &ChainEvent,
                      height: u64| {
            apply_sealed(producer, event, CHAIN, height, &anyone, &anyone).unwrap();
            apply_sealed(follower, event, CHAIN, height, &anyone, &anyone).unwrap()
        };
        let rejected = |follower: &CreatorNftRegistry, event: &ChainEvent, height: u64| {
            apply_sealed(
                &mut follower.clone(),
                event,
                CHAIN,
                height,
                &anyone,
                &anyone,
            )
            .is_err()
        };
        let mint_event = sealed(&producer, KEY_A, 1, "mint", mint(7, 500), ACT);
        let op = replay(&mut producer, &mut follower, &mint_event, ACT);
        assert_eq!(
            (op.wallet.as_str(), op.action, op.nonce),
            (A, "cnft_mint", 1)
        );
        let id = mint_event.attributes["token_id"].clone();

        let list = json!({"token_id": id, "price_ants": 30_000});
        let list_event = sealed(&producer, KEY_A, 1, "list", list, ACT + 1);
        replay(&mut producer, &mut follower, &list_event, ACT + 1);
        let buy = json!({"token_id": id, "price_ants": 30_000});
        let buy_event = sealed(&producer, KEY_B, 1, "buy", buy.clone(), ACT + 2);
        assert_eq!(buy_event.attributes["royalty_ants"], "1500");

        for (key, value) in [
            ("royalty_ants", "0"),
            ("seller_ants", "30000"),
            ("creator", B),
            ("to", C),
            ("price_ants", "1"),
        ] {
            let mut tampered = buy_event.clone();
            tampered.attributes.insert(key.into(), value.into());
            assert!(rejected(&follower, &tampered, ACT + 2), "{key} tampered");
        }
        let mut imprecise = buy_event.clone();
        imprecise.timestamp += chrono::Duration::microseconds(1);
        assert!(rejected(&follower, &imprecise, ACT + 2));
        let mut hashed = buy_event.clone();
        hashed.tx_hash = Some("00".repeat(32));
        assert!(rejected(&follower, &hashed, ACT + 2));
        let mut retyped = buy_event.clone();
        retyped.event_type = crate::domain::EVENT_TYPE.into();
        assert!(rejected(&follower, &retyped, ACT + 2));
        assert!(apply_sealed(
            &mut follower.clone(),
            &buy_event,
            "other-chain",
            ACT + 2,
            &anyone,
            &anyone
        )
        .is_err());
        let ineligible = |_: &str| -> Result<()> { Err(anyhow!("not eligible")) };
        assert!(apply_sealed(
            &mut follower.clone(),
            &buy_event,
            CHAIN,
            ACT + 2,
            &anyone,
            &ineligible
        )
        .is_err());

        // B signs a transfer of A's token: valid signature, but not the owner.
        let mut stolen = sealed(
            &producer,
            KEY_A,
            2,
            "transfer",
            json!({"token_id": id, "to": B}),
            ACT + 2,
        );
        let auth = sign_action_for_test(
            KEY_B,
            "cnft_transfer",
            2,
            stolen.timestamp,
            CHAIN,
            signed("transfer", json!({"token_id": id, "to": B})),
        );
        stolen.attributes.insert(
            "auth".into(),
            canonical_json_string(&serde_json::to_value(&auth).unwrap()).unwrap(),
        );
        stolen.attributes.insert("actor".into(), B.into());
        assert!(rejected(&follower, &stolen, ACT + 2));

        replay(&mut producer, &mut follower, &buy_event, ACT + 2);
        assert_eq!(follower, producer);
        assert_eq!(follower.get(&id).unwrap().owner, B);
        assert!(
            rejected(&follower, &buy_event, ACT + 3),
            "a sale cannot be replayed"
        );
    }
}
