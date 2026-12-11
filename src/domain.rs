//! `.ant` domain names: a fixed-function naming module (`docs/ANT_DOMAINS_SPEC.md`).
//!
//! [`DomainRegistry::prepare`] is the single rule engine. The producer runs it
//! when it accepts a signed action, and every follower runs it again on each
//! sealed `AntDomain` event ([`apply_sealed`]) and requires the identical
//! result, so nodes cannot disagree about who owns a name.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::{
    activation::MIN_SESSIONS_FOR_ANET,
    block::Block,
    events::ChainEvent,
    transaction::{
        canonical_json_string, is_valid_anet_wallet, verify_signed_action_authorization,
        SignedActionAuthorization,
    },
};

pub const EVENT_TYPE: &str = "AntDomain";
/// Keyless pseudo-account holding escrowed auction bids. It is not a valid
/// wallet address, so no transfer can reach it and nobody can sign for it.
pub const ESCROW_ADDRESS: &str = "__ant_market_escrow__";
pub const RESERVED_NAMES: [&str; 2] = ["anet.ant", "wanet.ant"];
pub const DOMAIN_AUCTION_MIN_BID_ANTS: u64 = 10_000;
pub const MAX_AUCTION_HOURS: u64 = 168;
pub const MAX_LABEL_LEN: usize = 62;
const HOUR_MS: i64 = 3_600_000;

/// `(op, signed action)` for every domain operation.
pub const OPERATIONS: [(&str, &str); 9] = [
    ("register", "ant_register"),
    ("transfer", "ant_transfer"),
    ("resolver", "ant_set_resolver"),
    ("primary", "ant_set_primary"),
    ("list", "ant_list"),
    ("cancel", "ant_cancel"),
    ("buy", "ant_buy"),
    ("bid", "ant_bid"),
    ("settle", "ant_settle"),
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

/// Canonical `<label>.ant` form: ASCII only, so look-alike Unicode names and
/// punycode (`xn--`) cannot be registered.
pub fn normalize_name(input: &str) -> Result<String> {
    let lower = input.trim().to_ascii_lowercase();
    let label = lower.strip_suffix(".ant").unwrap_or(&lower);
    if label.is_empty() || label.len() > MAX_LABEL_LEN {
        bail!("a .ant name needs 1-{MAX_LABEL_LEN} characters before .ant");
    }
    if !label
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        bail!("a .ant name may only contain a-z, 0-9 and hyphens");
    }
    if label.starts_with('-') || label.ends_with('-') || label.contains("--") {
        bail!("a .ant name cannot start or end with a hyphen or contain two in a row");
    }
    Ok(format!("{label}.ant"))
}

pub fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES.contains(&name)
}

/// Lifecycle rules 1 and 2 (spec §3), judged on sealed state.
pub fn check_eligible(wallet: &str, sessions: u64, settled: bool) -> Result<()> {
    if sessions < MIN_SESSIONS_FOR_ANET {
        bail!("{wallet} needs at least {MIN_SESSIONS_FOR_ANET} completed mining sessions");
    }
    if !settled {
        bail!(
            "{wallet} needs a sealed Layer 1 settlement first (an activation credit or a signed transfer)"
        );
    }
    Ok(())
}

/// Wallets that complete a Layer 1 settlement in `block`: activation credits
/// and senders of signed transactions.
pub fn settlement_evidence(block: &Block) -> impl Iterator<Item = String> + '_ {
    let activated = block
        .events
        .iter()
        .filter(|event| {
            event.event_type == "SessionActivation"
                && event
                    .attributes
                    .get("credited_ants")
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
                    > 0
        })
        .filter_map(|event| event.attributes.get("address"))
        .map(|address| address.trim().to_uppercase());
    let senders = block
        .transactions
        .iter()
        .filter(|tx| !tx.is_legacy_unsigned())
        .map(|tx| tx.from.clone());
    activated.chain(senders)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainRecord {
    pub name: String,
    pub owner: String,
    pub resolver: String,
    pub registered_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub listing_id: u64,
    pub name: String,
    pub seller: String,
    pub kind: String,
    /// Fixed price, or the minimum bid of an auction.
    pub price_ants: u64,
    /// 0 for fixed-price listings.
    pub ends_at_ms: i64,
    pub listed_at_ms: i64,
    pub highest_bidder: String,
    pub highest_bid_ants: u64,
}

impl Listing {
    fn is_auction(&self) -> bool {
        self.kind != "fixed"
    }
}

/// Native ANET moved by an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payment {
    pub from: String,
    pub to: String,
    pub amount_ants: u64,
}

#[derive(Debug, Clone)]
enum Change {
    Register(DomainRecord),
    Owner {
        name: String,
        owner: String,
    },
    Resolver {
        name: String,
        resolver: String,
    },
    Primary {
        wallet: String,
        name: Option<String>,
    },
    List(Listing),
    Unlist(String),
    Bid {
        name: String,
        bidder: String,
        amount: u64,
    },
}

/// A checked operation: its sealed attributes (all but `auth`), the ANET it
/// moves and the registry changes [`DomainRegistry::commit`] will make.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub op: &'static str,
    pub name: String,
    pub at_ms: i64,
    pub attributes: BTreeMap<String, String>,
    pub payments: Vec<Payment>,
    changes: Vec<Change>,
}

impl Prepared {
    fn attr(&mut self, key: &str, value: impl ToString) {
        self.attributes.insert(key.to_owned(), value.to_string());
    }
}

#[derive(Debug, Clone, Default)]
pub struct DomainRegistry {
    domains: BTreeMap<String, DomainRecord>,
    primary: BTreeMap<String, String>,
    listings: BTreeMap<String, Listing>,
    last_listing_id: u64,
}

impl DomainRegistry {
    /// Check `op` with its signed `payload` against the current registry
    /// without changing it. `eligible` applies the lifecycle rules to a wallet.
    pub fn prepare(
        &self,
        op: &str,
        payload: &Value,
        signer: &str,
        at_ms: i64,
        eligible: &dyn Fn(&str) -> Result<()>,
    ) -> Result<Prepared> {
        let (op, action) = OPERATIONS
            .iter()
            .find(|(o, _)| *o == op)
            .copied()
            .ok_or_else(|| anyhow!("unknown .ant operation {op}"))?;
        let fields: &[&str] = match op {
            "register" | "primary" => &["name"],
            "transfer" => &["name", "to"],
            "resolver" => &["name", "address"],
            "list" => &["name", "kind", "price_ants", "duration_hours"],
            "cancel" | "settle" => &["name", "listing_id"],
            "buy" => &["name", "listing_id", "price_ants"],
            _ => &["name", "listing_id", "amount_ants"],
        };
        check_payload_shape(payload, action, fields)?;

        let mut p = Prepared {
            op,
            name: String::new(),
            at_ms,
            attributes: BTreeMap::new(),
            payments: Vec::new(),
            changes: Vec::new(),
        };
        p.attr("op", op);
        p.attr("actor", signer);
        let raw_name = text(payload, "name")?;
        if op == "primary" && raw_name.is_empty() {
            if !self.primary.contains_key(signer) {
                bail!("{signer} has no primary name to clear");
            }
            p.attr("name", "");
            p.attr("address", signer);
            p.changes.push(Change::Primary {
                wallet: signer.to_owned(),
                name: None,
            });
            return Ok(p);
        }
        let name = normalize_name(raw_name)?;
        if name != raw_name {
            bail!("signed name must be in canonical form: {name}");
        }
        p.name = name.clone();
        p.attr("name", &name);

        if op == "register" {
            if is_reserved(&name) {
                bail!("{name} is reserved");
            }
            if self.domains.contains_key(&name) {
                bail!("{name} is already registered");
            }
            eligible(signer)?;
            p.attr("owner", signer);
            p.attr("resolver", signer);
            p.changes.push(Change::Register(DomainRecord {
                name,
                owner: signer.to_owned(),
                resolver: signer.to_owned(),
                registered_at_ms: at_ms,
                updated_at_ms: at_ms,
            }));
            return Ok(p);
        }

        let record = self
            .domains
            .get(&name)
            .ok_or_else(|| anyhow!("{name} is not registered"))?;
        let owner_only = || {
            let verb = match op {
                "resolver" => "change the resolver of",
                other => other,
            };
            if record.owner == signer {
                Ok(())
            } else {
                Err(anyhow!("only the owner of {name} can {verb} it"))
            }
        };
        match op {
            "transfer" => {
                owner_only()?;
                if self.listings.contains_key(&name) {
                    bail!("{name} is listed for sale; cancel the listing first");
                }
                let to = wallet(payload, "to")?;
                if to == signer {
                    bail!("the recipient already owns {name}");
                }
                eligible(&to)?;
                p.attr("from", signer);
                p.attr("to", &to);
                p.changes.push(Change::Owner { name, owner: to });
            }
            "resolver" => {
                owner_only()?;
                let address = wallet(payload, "address")?;
                if record.resolver == address {
                    bail!("{name} already resolves to {address}");
                }
                p.attr("address", &address);
                p.changes.push(Change::Resolver {
                    name,
                    resolver: address,
                });
            }
            "primary" => {
                if record.resolver != signer {
                    bail!("{name} does not resolve to {signer}");
                }
                if self.primary.get(signer) == Some(&name) {
                    bail!("{name} is already the primary name of {signer}");
                }
                p.attr("address", signer);
                p.changes.push(Change::Primary {
                    wallet: signer.to_owned(),
                    name: Some(name),
                });
            }
            "list" => {
                owner_only()?;
                if self.listings.contains_key(&name) {
                    bail!("{name} is already listed");
                }
                let kind = text(payload, "kind")?;
                let price = amount(payload, "price_ants")?;
                let hours = amount(payload, "duration_hours")?;
                let (floor, timed) = match kind {
                    "fixed" => (1, false),
                    "auction" => (1, true),
                    "domain-auction" => (DOMAIN_AUCTION_MIN_BID_ANTS, true),
                    _ => bail!("kind must be fixed, auction or domain-auction"),
                };
                if price < floor {
                    bail!("a {kind} listing needs a price of at least {floor} ANTS");
                }
                let ends_at_ms = if timed {
                    if !(1..=MAX_AUCTION_HOURS).contains(&hours) {
                        bail!("an auction lasts 1-{MAX_AUCTION_HOURS} hours");
                    }
                    at_ms + hours as i64 * HOUR_MS
                } else {
                    if hours != 0 {
                        bail!("a fixed-price listing has no duration");
                    }
                    0
                };
                let listing_id = self.last_listing_id + 1;
                p.attr("listing_id", listing_id);
                p.attr("kind", kind);
                p.attr("price_ants", price);
                p.attr("ends_at_ms", ends_at_ms);
                p.changes.push(Change::List(Listing {
                    listing_id,
                    name,
                    seller: signer.to_owned(),
                    kind: kind.to_owned(),
                    price_ants: price,
                    ends_at_ms,
                    listed_at_ms: at_ms,
                    highest_bidder: String::new(),
                    highest_bid_ants: 0,
                }));
            }
            _ => {
                let listing = self.listing(&name, payload)?;
                p.attr("listing_id", listing.listing_id);
                self.prepare_market(&mut p, listing, payload, signer, eligible)?;
            }
        }
        Ok(p)
    }

    fn prepare_market(
        &self,
        p: &mut Prepared,
        listing: &Listing,
        payload: &Value,
        signer: &str,
        eligible: &dyn Fn(&str) -> Result<()>,
    ) -> Result<()> {
        let name = listing.name.clone();
        match p.op {
            "cancel" => {
                if listing.seller != signer {
                    bail!("only the seller can cancel this listing");
                }
                if listing.highest_bid_ants > 0 {
                    bail!("this auction has a bid; it can only be settled after it ends");
                }
                p.changes.push(Change::Unlist(name));
            }
            "buy" => {
                if listing.is_auction() {
                    bail!("{name} is being auctioned; place a bid instead");
                }
                let price = amount(payload, "price_ants")?;
                if price != listing.price_ants {
                    bail!("the listing price is {} ANTS", listing.price_ants);
                }
                if signer == listing.seller {
                    bail!("the seller cannot buy their own listing");
                }
                eligible(signer)?;
                p.attr("from", &listing.seller);
                p.attr("to", signer);
                p.attr("price_ants", price);
                p.payments.push(Payment {
                    from: signer.to_owned(),
                    to: listing.seller.clone(),
                    amount_ants: price,
                });
                p.changes.push(Change::Unlist(name.clone()));
                p.changes.push(Change::Owner {
                    name,
                    owner: signer.to_owned(),
                });
            }
            "bid" => {
                if !listing.is_auction() {
                    bail!("{name} has a fixed price; buy it instead");
                }
                if p.at_ms >= listing.ends_at_ms {
                    bail!("this auction has ended");
                }
                if signer == listing.seller {
                    bail!("the seller cannot bid on their own auction");
                }
                eligible(signer)?;
                let bid = amount(payload, "amount_ants")?;
                let minimum = listing
                    .price_ants
                    .max(listing.highest_bid_ants.saturating_add(1));
                if bid < minimum {
                    bail!("the minimum bid is {minimum} ANTS");
                }
                p.attr("amount_ants", bid);
                p.attr("refund_to", &listing.highest_bidder);
                p.attr("refund_ants", listing.highest_bid_ants);
                if listing.highest_bid_ants > 0 {
                    p.payments.push(Payment {
                        from: ESCROW_ADDRESS.to_owned(),
                        to: listing.highest_bidder.clone(),
                        amount_ants: listing.highest_bid_ants,
                    });
                }
                p.payments.push(Payment {
                    from: signer.to_owned(),
                    to: ESCROW_ADDRESS.to_owned(),
                    amount_ants: bid,
                });
                p.changes.push(Change::Bid {
                    name,
                    bidder: signer.to_owned(),
                    amount: bid,
                });
            }
            _ => {
                if !listing.is_auction() {
                    bail!("a fixed-price listing is cancelled, not settled");
                }
                if p.at_ms < listing.ends_at_ms {
                    bail!("this auction ends at {}", iso(listing.ends_at_ms));
                }
                if signer != listing.seller && signer != listing.highest_bidder {
                    bail!("only the seller or the highest bidder can settle this auction");
                }
                let winner = listing.highest_bidder.clone();
                p.attr("from", &listing.seller);
                p.attr("to", &winner);
                p.attr("price_ants", listing.highest_bid_ants);
                p.changes.push(Change::Unlist(name.clone()));
                if listing.highest_bid_ants > 0 {
                    p.payments.push(Payment {
                        from: ESCROW_ADDRESS.to_owned(),
                        to: listing.seller.clone(),
                        amount_ants: listing.highest_bid_ants,
                    });
                    p.changes.push(Change::Owner {
                        name,
                        owner: winner,
                    });
                }
            }
        }
        Ok(())
    }

    fn listing(&self, name: &str, payload: &Value) -> Result<&Listing> {
        let id = amount(payload, "listing_id")?;
        self.listings
            .get(name)
            .filter(|listing| listing.listing_id == id)
            .ok_or_else(|| anyhow!("listing {id} is not open for {name}"))
    }

    /// Apply a prepared operation. Infallible: every rule was checked by
    /// [`Self::prepare`] against this same registry.
    pub fn commit(&mut self, prepared: Prepared) {
        let at = prepared.at_ms;
        for change in prepared.changes {
            match change {
                Change::Register(record) => {
                    self.domains.insert(record.name.clone(), record);
                }
                Change::Owner { name, owner } => {
                    // A new owner starts with the name resolving to itself.
                    self.set_resolver(&name, &owner, at);
                    if let Some(record) = self.domains.get_mut(&name) {
                        record.owner = owner;
                    }
                }
                Change::Resolver { name, resolver } => self.set_resolver(&name, &resolver, at),
                Change::Primary { wallet, name } => match name {
                    Some(name) => {
                        self.primary.insert(wallet, name);
                    }
                    None => {
                        self.primary.remove(&wallet);
                    }
                },
                Change::List(listing) => {
                    self.last_listing_id = listing.listing_id;
                    self.listings.insert(listing.name.clone(), listing);
                }
                Change::Unlist(name) => {
                    self.listings.remove(&name);
                }
                Change::Bid {
                    name,
                    bidder,
                    amount,
                } => {
                    if let Some(listing) = self.listings.get_mut(&name) {
                        listing.highest_bidder = bidder;
                        listing.highest_bid_ants = amount;
                    }
                }
            }
        }
    }

    fn set_resolver(&mut self, name: &str, resolver: &str, at_ms: i64) {
        if let Some(record) = self.domains.get_mut(name) {
            record.resolver = resolver.to_owned();
            record.updated_at_ms = at_ms;
        }
        // Reverse records stay forward-confirmed.
        self.primary
            .retain(|wallet, primary| primary != name || wallet == resolver);
    }

    pub fn count(&self) -> usize {
        self.domains.len()
    }

    pub fn get(&self, name: &str) -> Option<&DomainRecord> {
        self.domains.get(name)
    }

    /// Forward-confirmed primary name of `wallet`.
    pub fn reverse(&self, wallet: &str) -> Option<&str> {
        self.primary
            .get(wallet)
            .filter(|name| {
                self.domains
                    .get(name.as_str())
                    .is_some_and(|record| record.resolver == wallet)
            })
            .map(String::as_str)
    }

    /// ANTS that open auctions hold in escrow.
    pub fn escrow_total(&self) -> u128 {
        self.listings
            .values()
            .map(|listing| u128::from(listing.highest_bid_ants))
            .sum()
    }

    pub fn view(&self, name: &str, now_ms: i64) -> DomainView {
        let record = self.domains.get(name);
        DomainView {
            name: name.to_owned(),
            reserved: is_reserved(name),
            registered: record.is_some(),
            available: record.is_none() && !is_reserved(name),
            owner: record.map(|r| r.owner.clone()),
            resolver: record.map(|r| r.resolver.clone()),
            is_primary: record.is_some_and(|r| self.reverse(&r.resolver) == Some(name)),
            registered_at: record.map(|r| iso(r.registered_at_ms)),
            updated_at: record.map(|r| iso(r.updated_at_ms)),
            listing: self.listings.get(name).map(|l| listing_view(l, now_ms)),
            pending: false,
        }
    }

    pub fn owned_by(&self, wallet: &str, now_ms: i64) -> Vec<DomainView> {
        self.domains
            .values()
            .filter(|record| record.owner == wallet)
            .map(|record| self.view(&record.name, now_ms))
            .collect()
    }

    pub fn market(&self, kind: Option<&str>, now_ms: i64) -> Vec<ListingView> {
        let mut listings: Vec<ListingView> = self
            .listings
            .values()
            .filter(|listing| kind.is_none_or(|kind| listing.kind == kind))
            .map(|listing| listing_view(listing, now_ms))
            .collect();
        listings.sort_by(|a, b| b.listing_id.cmp(&a.listing_id));
        listings
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DomainView {
    pub name: String,
    pub reserved: bool,
    pub registered: bool,
    pub available: bool,
    pub owner: Option<String>,
    pub resolver: Option<String>,
    /// The name is the forward-confirmed primary name of its resolver.
    pub is_primary: bool,
    pub registered_at: Option<String>,
    pub updated_at: Option<String>,
    pub listing: Option<ListingView>,
    /// Producer only: an accepted operation on this name awaits sealing.
    pub pending: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListingView {
    pub listing_id: u64,
    pub name: String,
    pub kind: String,
    pub seller: String,
    pub price_ants: u64,
    pub listed_at: String,
    pub ends_at: Option<String>,
    pub ended: bool,
    pub highest_bidder: Option<String>,
    pub highest_bid_ants: u64,
    /// Smallest valid next bid while an auction is open.
    pub min_next_bid_ants: Option<u64>,
}

fn listing_view(listing: &Listing, now_ms: i64) -> ListingView {
    let open_auction = listing.is_auction() && now_ms < listing.ends_at_ms;
    ListingView {
        listing_id: listing.listing_id,
        name: listing.name.clone(),
        kind: listing.kind.clone(),
        seller: listing.seller.clone(),
        price_ants: listing.price_ants,
        listed_at: iso(listing.listed_at_ms),
        ends_at: listing.is_auction().then(|| iso(listing.ends_at_ms)),
        ended: listing.is_auction() && !open_auction,
        highest_bidder: (!listing.highest_bidder.is_empty())
            .then(|| listing.highest_bidder.clone()),
        highest_bid_ants: listing.highest_bid_ants,
        min_next_bid_ants: open_auction.then(|| {
            listing
                .price_ants
                .max(listing.highest_bid_ants.saturating_add(1))
        }),
    }
}

/// The `AntDomain` event the producer seals for a prepared operation.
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

/// The ANET a sealed `AntDomain` event moves, in order, read from the
/// attributes that [`apply_sealed`] requires to be exactly the rule
/// engine's: the payments [`DomainRegistry::prepare`] made for it.
pub fn sealed_payments(event: &ChainEvent) -> Result<Vec<Payment>> {
    let attr = |key: &str| {
        event
            .attributes
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| anyhow!(".ant event has no {key}"))
    };
    let ants = |key: &str| -> Result<u64> {
        attr(key)?
            .parse()
            .map_err(|_| anyhow!(".ant event has no valid {key}"))
    };
    let payment = |from: &str, to: &str, amount_ants: u64| Payment {
        from: from.to_owned(),
        to: to.to_owned(),
        amount_ants,
    };
    let mut payments = Vec::new();
    match attr("op")? {
        "buy" => payments.push(payment(attr("to")?, attr("from")?, ants("price_ants")?)),
        "bid" => {
            let refund = ants("refund_ants")?;
            if refund > 0 {
                payments.push(payment(ESCROW_ADDRESS, attr("refund_to")?, refund));
            }
            payments.push(payment(
                attr("actor")?,
                ESCROW_ADDRESS,
                ants("amount_ants")?,
            ));
        }
        "settle" => {
            let price = ants("price_ants")?;
            if price > 0 {
                payments.push(payment(ESCROW_ADDRESS, attr("from")?, price));
            }
        }
        _ => {}
    }
    Ok(payments)
}

/// A sealed operation that verified, for nonce bookkeeping.
pub struct SealedOp {
    pub wallet: String,
    pub action: &'static str,
    pub nonce: u64,
    pub name: String,
}

/// Re-check a sealed `AntDomain` event: verify its signature, replay its
/// payload against `registry` at the sealed time and require exactly the
/// sealed attributes, then apply it.
pub fn apply_sealed(
    registry: &mut DomainRegistry,
    event: &ChainEvent,
    chain_id: &str,
    eligible: &dyn Fn(&str) -> Result<()>,
) -> Result<SealedOp> {
    let op = event.attributes.get("op").map(String::as_str).unwrap_or("");
    let action = action_for_op(op).ok_or_else(|| anyhow!("unknown .ant operation {op:?}"))?;
    let auth_json = event
        .attributes
        .get("auth")
        .ok_or_else(|| anyhow!(".ant {op} carries no signed authorization"))?;
    let auth: SignedActionAuthorization =
        serde_json::from_str(auth_json).context("authorization is not valid JSON")?;
    let wallet = verify_signed_action_authorization(action, &auth, chain_id)?;
    let prepared = registry.prepare(
        op,
        &auth.payload,
        &wallet,
        event.timestamp.timestamp_millis(),
        eligible,
    )?;
    let expected = sealed_event(&prepared, &auth)?;
    if expected.attributes != event.attributes || expected.timestamp != event.timestamp {
        bail!(
            "sealed .ant {op} of {} does not match the rules",
            prepared.name
        );
    }
    let sealed = SealedOp {
        wallet,
        action,
        nonce: auth.nonce,
        name: prepared.name.clone(),
    };
    registry.commit(prepared);
    Ok(sealed)
}

/// Millisecond precision, so the sealed event time round-trips exactly.
pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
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

fn check_payload_shape(payload: &Value, action: &str, fields: &[&str]) -> Result<()> {
    let object = payload
        .as_object()
        .ok_or_else(|| anyhow!("signed payload must be an object"))?;
    if object.get("route").and_then(Value::as_str) != Some(action) {
        bail!("signed payload route must be {action}");
    }
    // The network fee (v4.9 amendment) is the only optional key; whether it is
    // required at a given height is checked by `fee::check_payload`.
    let fee_key = usize::from(object.contains_key(crate::fee::PAYLOAD_KEY));
    if object.len() != fields.len() + 1 + fee_key
        || !fields.iter().all(|key| object.contains_key(*key))
    {
        bail!(
            "signed payload for {action} must contain exactly route, {}",
            fields.join(", ")
        );
    }
    Ok(())
}

fn text<'a>(payload: &'a Value, key: &str) -> Result<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{key} must be a string"))
}

fn wallet(payload: &Value, key: &str) -> Result<String> {
    let address = text(payload, key)?;
    if !is_valid_anet_wallet(address) {
        bail!("{key} must be a valid ANET wallet address");
    }
    Ok(address.to_owned())
}

/// Exact u64 from a JSON integer or decimal string (as the RPC accepts).
fn amount(payload: &Value, key: &str) -> Result<u64> {
    match payload.get(key) {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| anyhow!("{key} must be a whole number"))
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use serde_json::{json, Value};

    use super::*;
    use crate::transaction::sign_action_for_test;

    const CHAIN: &str = "anet-domain-test";
    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const A: &str = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";
    const B: &str = "ANET55F4D76633104076B891E2DD56F391EC84BF";
    const C: &str = "ANETC97F3D380594DB96CB67FF4202BC4E49CA98";
    const T0: i64 = 1_800_000_000_000;

    fn anyone(_: &str) -> Result<()> {
        Ok(())
    }

    fn run(
        reg: &mut DomainRegistry,
        op: &str,
        payload: Value,
        signer: &str,
        at: i64,
    ) -> Result<Prepared> {
        let mut payload = payload;
        payload["route"] = json!(action_for_op(op).unwrap());
        let prepared = reg.prepare(op, &payload, signer, at, &anyone)?;
        reg.commit(prepared.clone());
        Ok(prepared)
    }

    /// The payments a follower reads back from the sealed attributes (AIP-4).
    fn read_back(prepared: &Prepared) -> Vec<Payment> {
        let mut event = ChainEvent::new(EVENT_TYPE);
        event.attributes = prepared.attributes.clone();
        sealed_payments(&event).unwrap()
    }

    fn registered(name: &str, owner: &str) -> DomainRegistry {
        let mut reg = DomainRegistry::default();
        run(&mut reg, "register", json!({"name": name}), owner, T0).unwrap();
        reg
    }

    #[test]
    fn names_are_ascii_canonical_and_reject_look_alikes() {
        assert_eq!(normalize_name(" DigitalGold ").unwrap(), "digitalgold.ant");
        assert_eq!(normalize_name("a-1.ANT").unwrap(), "a-1.ant");
        assert_eq!(normalize_name(&"x".repeat(62)).unwrap().len(), 66);
        for bad in [
            "",
            ".ant",
            "a.b.ant",
            "-a",
            "a-",
            "xn--80ak6aa92e",
            "a b",
            "dіgitalgold", // Cyrillic і
            "ａnet",       // full-width a
            "a_b",
            &"x".repeat(63),
        ] {
            assert!(normalize_name(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn registration_is_unique_unreserved_and_gated() {
        let mut reg = registered("digitalgold.ant", A);
        let record = reg.get("digitalgold.ant").unwrap();
        assert_eq!((record.owner.as_str(), record.resolver.as_str()), (A, A));
        assert!(run(
            &mut reg,
            "register",
            json!({"name": "digitalgold.ant"}),
            B,
            T0
        )
        .is_err());
        assert!(run(&mut reg, "register", json!({"name": "anet.ant"}), B, T0).is_err());
        assert!(run(&mut reg, "register", json!({"name": "Upper.ant"}), B, T0).is_err());
        let mut extra = json!({"route": "ant_register", "name": "x.ant", "owner": B});
        assert!(reg.prepare("register", &extra, B, T0, &anyone).is_err());
        extra = json!({"route": "ant_register", "name": "x.ant"});
        let ineligible = |w: &str| check_eligible(w, 999, true);
        assert!(reg.prepare("register", &extra, B, T0, &ineligible).is_err());
        let unsettled = |w: &str| check_eligible(w, 1_000, false);
        assert!(reg.prepare("register", &extra, B, T0, &unsettled).is_err());
    }

    #[test]
    fn transfer_and_resolver_changes_keep_reverse_records_forward_confirmed() {
        let mut reg = registered("gold.ant", A);
        run(&mut reg, "primary", json!({"name": "gold.ant"}), A, T0).unwrap();
        assert_eq!(reg.reverse(A), Some("gold.ant"));
        assert!(run(&mut reg, "primary", json!({"name": "gold.ant"}), B, T0).is_err());
        assert!(run(
            &mut reg,
            "transfer",
            json!({"name": "gold.ant", "to": B}),
            B,
            T0
        )
        .is_err());

        run(
            &mut reg,
            "resolver",
            json!({"name": "gold.ant", "address": C}),
            A,
            T0,
        )
        .unwrap();
        assert_eq!(reg.reverse(A), None);
        let same_resolver = json!({"name": "gold.ant", "address": C});
        assert!(
            run(&mut reg, "resolver", same_resolver, A, T0).is_err(),
            "a no-op resolver change is rejected"
        );
        run(&mut reg, "primary", json!({"name": "gold.ant"}), C, T0).unwrap();
        assert_eq!(reg.reverse(C), Some("gold.ant"));
        assert!(run(&mut reg, "primary", json!({"name": "gold.ant"}), C, T0).is_err());
        run(&mut reg, "primary", json!({"name": ""}), C, T0).unwrap();
        assert_eq!(reg.reverse(C), None);
        assert!(
            run(&mut reg, "primary", json!({"name": ""}), C, T0).is_err(),
            "clearing a primary name that does not exist is rejected"
        );
        run(&mut reg, "primary", json!({"name": "gold.ant"}), C, T0).unwrap();

        run(
            &mut reg,
            "transfer",
            json!({"name": "gold.ant", "to": B}),
            A,
            T0 + 1,
        )
        .unwrap();
        let record = reg.get("gold.ant").unwrap();
        assert_eq!((record.owner.as_str(), record.resolver.as_str()), (B, B));
        assert_eq!(
            reg.reverse(C),
            None,
            "a transfer must not leave a stale reverse record"
        );
        assert!(run(
            &mut reg,
            "resolver",
            json!({"name": "gold.ant", "address": C}),
            A,
            T0
        )
        .is_err());
        assert!(run(&mut reg, "primary", json!({"name": ""}), C, T0).is_err());
    }

    #[test]
    fn fixed_sale_pays_the_seller_and_binds_to_one_listing() {
        let mut reg = registered("shop.ant", A);
        let list =
            json!({"name": "shop.ant", "kind": "fixed", "price_ants": "500", "duration_hours": 0});
        run(&mut reg, "list", list.clone(), A, T0).unwrap();
        assert!(
            run(&mut reg, "list", list.clone(), A, T0).is_err(),
            "one open listing per name"
        );
        assert!(run(
            &mut reg,
            "transfer",
            json!({"name": "shop.ant", "to": B}),
            A,
            T0
        )
        .is_err());
        assert!(run(
            &mut reg,
            "buy",
            json!({"name": "shop.ant", "listing_id": 1, "price_ants": "499"}),
            B,
            T0
        )
        .is_err());
        assert!(run(
            &mut reg,
            "buy",
            json!({"name": "shop.ant", "listing_id": 1, "price_ants": "500"}),
            A,
            T0
        )
        .is_err());

        // A signature for the old listing cannot buy the re-listed name.
        run(
            &mut reg,
            "cancel",
            json!({"name": "shop.ant", "listing_id": 1}),
            A,
            T0,
        )
        .unwrap();
        run(&mut reg, "list", list, A, T0).unwrap();
        assert!(run(
            &mut reg,
            "buy",
            json!({"name": "shop.ant", "listing_id": 1, "price_ants": "500"}),
            B,
            T0
        )
        .is_err());

        let sale = run(
            &mut reg,
            "buy",
            json!({"name": "shop.ant", "listing_id": 2, "price_ants": "500"}),
            B,
            T0,
        )
        .unwrap();
        assert_eq!(
            sale.payments,
            vec![Payment {
                from: B.into(),
                to: A.into(),
                amount_ants: 500
            }]
        );
        assert_eq!(read_back(&sale), sale.payments);
        assert_eq!(reg.get("shop.ant").unwrap().owner, B);
        assert_eq!(reg.get("shop.ant").unwrap().resolver, B);
        assert!(reg.market(None, T0).is_empty());
    }

    #[test]
    fn auctions_escrow_the_highest_bid_refund_the_outbid_and_settle_after_the_end() {
        let mut reg = registered("bid.ant", A);
        let floor = json!({"name": "bid.ant", "kind": "domain-auction", "price_ants": 9_999, "duration_hours": 1});
        assert!(run(&mut reg, "list", floor, A, T0).is_err());
        assert!(run(
            &mut reg,
            "list",
            json!({"name": "bid.ant", "kind": "auction", "price_ants": 1, "duration_hours": 169}),
            A,
            T0
        )
        .is_err());
        run(&mut reg, "list", json!({"name": "bid.ant", "kind": "domain-auction", "price_ants": 10_000, "duration_hours": 1}), A, T0).unwrap();
        let end = T0 + HOUR_MS;
        let bid = |amount: u64| json!({"name": "bid.ant", "listing_id": 1, "amount_ants": amount.to_string()});

        assert!(run(&mut reg, "bid", bid(9_999), B, T0).is_err());
        assert!(
            run(&mut reg, "bid", bid(10_000), A, T0).is_err(),
            "seller cannot bid"
        );
        let first = run(&mut reg, "bid", bid(10_000), B, T0 + 1).unwrap();
        assert_eq!(
            first.payments,
            vec![Payment {
                from: B.into(),
                to: ESCROW_ADDRESS.into(),
                amount_ants: 10_000
            }]
        );
        assert_eq!(read_back(&first), first.payments);
        assert!(
            run(&mut reg, "bid", bid(10_000), C, T0 + 2).is_err(),
            "bids must increase"
        );
        let second = run(&mut reg, "bid", bid(12_000), C, T0 + 3).unwrap();
        assert_eq!(
            second.payments,
            vec![
                Payment {
                    from: ESCROW_ADDRESS.into(),
                    to: B.into(),
                    amount_ants: 10_000
                },
                Payment {
                    from: C.into(),
                    to: ESCROW_ADDRESS.into(),
                    amount_ants: 12_000
                },
            ]
        );
        assert_eq!(read_back(&second), second.payments);
        assert_eq!(reg.escrow_total(), 12_000);
        assert!(run(
            &mut reg,
            "cancel",
            json!({"name": "bid.ant", "listing_id": 1}),
            A,
            T0 + 4
        )
        .is_err());
        assert!(
            run(&mut reg, "bid", bid(13_000), B, end).is_err(),
            "no bids at or after the end"
        );
        let settle = json!({"name": "bid.ant", "listing_id": 1});
        assert!(run(&mut reg, "settle", settle.clone(), A, end - 1).is_err());
        assert!(
            run(&mut reg, "settle", settle.clone(), B, end).is_err(),
            "outbid wallet cannot settle"
        );

        let done = run(&mut reg, "settle", settle, C, end).unwrap();
        assert_eq!(
            done.payments,
            vec![Payment {
                from: ESCROW_ADDRESS.into(),
                to: A.into(),
                amount_ants: 12_000
            }]
        );
        assert_eq!(read_back(&done), done.payments);
        assert_eq!(reg.get("bid.ant").unwrap().owner, C);
        assert_eq!(reg.escrow_total(), 0);
    }

    #[test]
    fn an_auction_without_bids_closes_and_keeps_the_owner() {
        let mut reg = registered("quiet.ant", A);
        run(
            &mut reg,
            "list",
            json!({"name": "quiet.ant", "kind": "auction", "price_ants": 5, "duration_hours": 2}),
            A,
            T0,
        )
        .unwrap();
        let settle = json!({"name": "quiet.ant", "listing_id": 1});
        let closed = run(&mut reg, "settle", settle, A, T0 + 2 * HOUR_MS).unwrap();
        assert!(closed.payments.is_empty());
        assert!(read_back(&closed).is_empty());
        assert_eq!(closed.attributes["to"], "");
        assert_eq!(reg.get("quiet.ant").unwrap().owner, A);
        assert!(reg.market(None, T0).is_empty());
    }

    fn sealed(
        reg: &DomainRegistry,
        key: &str,
        nonce: u64,
        op: &str,
        payload: Value,
        at: i64,
    ) -> ChainEvent {
        let mut payload = payload;
        payload["route"] = json!(action_for_op(op).unwrap());
        let time = Utc.timestamp_millis_opt(at).unwrap();
        let auth = sign_action_for_test(
            key,
            action_for_op(op).unwrap(),
            nonce,
            time,
            CHAIN,
            payload.clone(),
        );
        let wallet = auth.wallet.clone();
        let prepared = reg.prepare(op, &payload, &wallet, at, &anyone).unwrap();
        sealed_event(&prepared, &auth).unwrap()
    }

    #[test]
    fn sealed_events_replay_only_when_signed_and_unaltered() {
        let mut producer = DomainRegistry::default();
        let mut follower = DomainRegistry::default();
        let register = sealed(
            &producer,
            KEY_A,
            1,
            "register",
            json!({"name": "seal.ant"}),
            T0,
        );
        apply_sealed(&mut producer, &register, CHAIN, &anyone).unwrap();

        let mut forged = register.clone();
        forged.attributes.insert("owner".into(), B.into());
        assert!(apply_sealed(&mut follower.clone(), &forged, CHAIN, &anyone).is_err());
        let mut imprecise = register.clone();
        imprecise.timestamp += chrono::Duration::microseconds(1);
        assert!(apply_sealed(&mut follower.clone(), &imprecise, CHAIN, &anyone).is_err());
        assert!(apply_sealed(&mut follower.clone(), &register, "other-chain", &anyone).is_err());

        let op = apply_sealed(&mut follower, &register, CHAIN, &anyone).unwrap();
        assert_eq!(
            (op.wallet.as_str(), op.action, op.nonce),
            (A, "ant_register", 1)
        );
        assert_eq!(follower.get("seal.ant"), producer.get("seal.ant"));

        // B signs a transfer of A's name: valid signature, but not the owner.
        let mut stolen = sealed(
            &producer,
            KEY_A,
            2,
            "transfer",
            json!({"name": "seal.ant", "to": B}),
            T0 + 1,
        );
        let auth = sign_action_for_test(
            KEY_B,
            "ant_transfer",
            2,
            Utc.timestamp_millis_opt(T0 + 1).unwrap(),
            CHAIN,
            json!({"route": "ant_transfer", "name": "seal.ant", "to": B}),
        );
        stolen.attributes.insert(
            "auth".into(),
            canonical_json_string(&serde_json::to_value(&auth).unwrap()).unwrap(),
        );
        stolen.attributes.insert("actor".into(), B.into());
        stolen.attributes.insert("from".into(), B.into());
        assert!(apply_sealed(&mut follower, &stolen, CHAIN, &anyone).is_err());
    }
}
