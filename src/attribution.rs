//! AIP-4 (`docs/aips/aip-4.md`): followers attribute every balance change.
//!
//! From the activation height a block changes balances only through its own
//! records. Every node replays them from the state before the block, in the
//! producer's order and with its arithmetic: first the block's events in
//! order (activation credits and clawbacks, network fees, exports, `.ant` and
//! Creator NFT payments, ANRC-20 operations, DEX operations with the pools'
//! own math, wraps and unwraps, HTLC locks, claims and refunds, AIP-8 seat
//! retirements and burns), then its transfers in block order, then the split
//! of its fees over `miners` (from AIP-8's height a bootstrap seat's share
//! goes to the payout wallet) and the fee reserve. The block must leave
//! exactly what the replay leaves: the ANTS, activated ANTS and total
//! activated ANTS of every account it lists or its records touch, every DEX
//! pool, the WANET supply and the balances of WANET and of every pooled
//! token. While the network fee applies, each fee record pays for exactly one
//! operation of its route by its payer. Wallet migrations are retired.
//! Every DEX, wrap, unwrap and export record seals the wallet's signed
//! request, which must be valid for this chain and the record's route,
//! signed by its wallet and for exactly what the record does; the ledger
//! checks that its nonce was not used before.
//!
//! Records whose inputs followers cannot see stay bounded by what they can
//! check (`docs/aips/aip-4.md` §2.4): activation credits and clawbacks come
//! from the Web2 session data.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

use crate::{
    activation::{self, MIN_SESSIONS_FOR_ANET},
    block::Block,
    burn, creator_nft,
    dex::{self, DexPool},
    domain::{self, Payment},
    events::ChainEvent,
    fee, htlc,
    ledger::{payload_str, payload_u64},
    state::{dex_pool_escrow_account, AccountState, SYSTEM_FEE_RESERVE_ADDRESS, WANET_SYMBOL},
    token::Anrc20Token,
    transaction::{verify_signed_action_authorization, SignedActionAuthorization},
    vesting,
};

/// Sealed from the activation height when a wallet wraps ANET into WANET
/// (`wallet`, `amount_ants`).
pub const WRAP_EVENT: &str = "AnetWrapped";
/// Sealed from the activation height when a wallet unwraps WANET into ANET
/// (`wallet`, `amount_ants`).
pub const UNWRAP_EVENT: &str = "WanetUnwrapped";

/// Fee route of the `NativeBurned` export records (`bridge_burn`,
/// `portal_lock`), which both seal the same record.
const EXPORT: &str = "export";

struct Activation {
    chain_id: &'static str,
    height: u64,
}

/// Published activation heights. Changing an entry is a consensus change.
const ACTIVATIONS: &[Activation] = &[Activation {
    chain_id: activation::CHAIN_ID,
    height: 58_000,
}];

/// AIP-4 on one chain.
#[derive(Debug, Clone)]
pub struct Rule {
    chain_id: String,
    height: Option<u64>,
    /// First height of the v4.9 network fee.
    fee_height: Option<u64>,
    /// AIP-8: who receives each fee share (R1).
    aip8: burn::Rule,
}

impl Rule {
    /// Chains without a published height (devnets) may set
    /// `ANET_TEST_AIP4_HEIGHT`; mainnet and every chain with a published
    /// height or amendment ignore it.
    pub fn new(chain_id: &str) -> Self {
        let published = chain_id == activation::CHAIN_ID || fee::is_published(chain_id);
        let height = match ACTIVATIONS.iter().find(|entry| entry.chain_id == chain_id) {
            Some(entry) => Some(entry.height),
            None if published => None,
            None => std::env::var("ANET_TEST_AIP4_HEIGHT")
                .ok()
                .and_then(|value| value.trim().parse().ok()),
        };
        Self {
            chain_id: chain_id.to_owned(),
            height,
            fee_height: fee::amendment_height(chain_id),
            aip8: burn::Rule::new(chain_id),
        }
    }

    /// The same rule active from `height`, for tests and rehearsals on
    /// recorded history.
    #[cfg(test)]
    pub fn active_from(self, height: Option<u64>) -> Self {
        Self { height, ..self }
    }

    pub fn activation_height(&self) -> Option<u64> {
        self.height
    }

    pub fn is_active(&self, height: u64) -> bool {
        self.height.is_some_and(|start| height >= start)
    }

    /// Replays the records of `block` from the state before it: `accounts`
    /// and the previous block's DEX pools and token registry. Checks the
    /// pools, token balances, fee records and signed requests the block
    /// seals, and returns what the accounts must hold after it; `None` below
    /// the activation height.
    pub fn expect(
        &self,
        block: &Block,
        accounts: &HashMap<String, AccountState>,
        pools: &HashMap<String, DexPool>,
        tokens: &HashMap<String, Anrc20Token>,
    ) -> Result<Option<Expected>> {
        if !self.is_active(block.block_height) {
            return Ok(None);
        }
        let fee_active = self
            .fee_height
            .is_some_and(|start| block.block_height >= start);
        Replay::new(
            &self.chain_id,
            fee_active,
            &self.aip8,
            block,
            accounts,
            pools,
            tokens,
        )
        .run(block, tokens)
        .map(Some)
        .map_err(|error| anyhow!("block {}: {error:#}", block.block_height))
    }

    /// [`Self::expect`] and [`Expected::verify`] for a node that holds the
    /// accounts before and after the block.
    pub fn check(
        &self,
        block: &Block,
        accounts: &HashMap<String, AccountState>,
        pools: &HashMap<String, DexPool>,
        tokens: &HashMap<String, Anrc20Token>,
        after: &HashMap<String, AccountState>,
    ) -> Result<()> {
        match self.expect(block, accounts, pools, tokens)? {
            Some(expected) => expected.verify(after),
            None => Ok(()),
        }
    }
}

/// What AIP-4 attributes in an account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Funds {
    ants: u64,
    activated: u64,
    total_activated: u64,
}

impl Funds {
    fn of(account: Option<&AccountState>) -> Self {
        account.map_or_else(Self::default, |account| Self {
            ants: account.ants_balance,
            activated: account.activated_ants,
            total_activated: account.total_activated_ants,
        })
    }
}

/// What every account the block lists or its records touch must hold after
/// the block.
#[derive(Debug)]
pub struct Expected {
    height: u64,
    accounts: BTreeMap<String, Funds>,
    requests: Vec<Request>,
}

/// A signed request a DEX, wrap, unwrap or export record seals.
#[derive(Debug)]
pub struct Request {
    pub wallet: String,
    pub route: &'static str,
    pub nonce: u64,
}

impl Expected {
    /// The signed requests the block seals, in order; each nonce must be
    /// above the last one sealed for its wallet and route.
    pub fn requests(&self) -> &[Request] {
        &self.requests
    }

    /// `after` holds the accounts after the block.
    pub fn verify(&self, after: &HashMap<String, AccountState>) -> Result<()> {
        for (address, expected) in &self.accounts {
            let actual = Funds::of(after.get(address));
            for (what, actual, expected) in [
                ("ANTS", actual.ants, expected.ants),
                ("activated ANTS", actual.activated, expected.activated),
                (
                    "total activated ANTS",
                    actual.total_activated,
                    expected.total_activated,
                ),
            ] {
                if actual != expected {
                    bail!(
                        "block {}: {address} ends the block with {actual} {what}, but the block's operations leave it {expected}",
                        self.height
                    );
                }
            }
        }
        Ok(())
    }
}

/// The state the block's records leave, built from the state before it.
struct Replay<'a> {
    chain_id: &'a str,
    height: u64,
    fee_active: bool,
    fees: &'a burn::Rule,
    before: &'a HashMap<String, AccountState>,
    accounts: BTreeMap<String, Funds>,
    pools: HashMap<String, DexPool>,
    /// Holders of WANET and of every token with a DEX pool.
    holdings: BTreeMap<String, BTreeMap<String, u64>>,
    /// ANTS wrapped into WANET less ANTS unwrapped.
    wrapped: i128,
    /// Network fee records less operations, by wallet and fee route.
    unpaid: BTreeMap<(String, String), i64>,
    requests: Vec<Request>,
}

impl<'a> Replay<'a> {
    fn new(
        chain_id: &'a str,
        fee_active: bool,
        fees: &'a burn::Rule,
        block: &Block,
        before: &'a HashMap<String, AccountState>,
        pools: &HashMap<String, DexPool>,
        tokens: &HashMap<String, Anrc20Token>,
    ) -> Self {
        let created = block
            .events
            .iter()
            .filter(|event| event.event_type == "PoolCreated")
            .filter_map(|event| event.attributes.get("token_symbol"));
        let symbols: BTreeSet<&String> = pools
            .values()
            .chain(block.dex_pools.values())
            .map(|pool| &pool.token_symbol)
            .chain(created)
            .collect();
        let wanet = WANET_SYMBOL.to_owned();
        let holdings = symbols
            .into_iter()
            .chain([&wanet])
            .map(|symbol| {
                let holders = tokens.get(symbol).map_or_else(BTreeMap::new, |token| {
                    token
                        .balances
                        .iter()
                        .map(|(holder, units)| (holder.clone(), *units))
                        .collect()
                });
                (symbol.clone(), holders)
            })
            .collect();
        Self {
            chain_id,
            height: block.block_height,
            fee_active,
            fees,
            before,
            accounts: BTreeMap::new(),
            pools: pools.clone(),
            holdings,
            wrapped: 0,
            unpaid: BTreeMap::new(),
            requests: Vec::new(),
        }
    }

    fn run(mut self, block: &Block, tokens: &HashMap<String, Anrc20Token>) -> Result<Expected> {
        // The block's other operations, in the order the producer ran them.
        for event in &block.events {
            self.event(event)?;
        }
        // Then the transfers, in block order, and the fees.
        for transaction in &block.transactions {
            let what = format!("a transfer of {} ANTS", transaction.amount_ants);
            self.debit(&transaction.from, transaction.total_debit()?, &what)?;
            self.credit(&transaction.to, transaction.amount_ants)?;
        }
        if block.total_fees_ants > 0 {
            let mut shared = 0_u64;
            let fees = self.fees;
            for recipient in fees.fee_recipients(block) {
                self.credit(recipient, block.fee_per_miner)?;
                shared = shared
                    .checked_add(block.fee_per_miner)
                    .ok_or_else(|| anyhow!("fee shares overflow"))?;
            }
            let rest = block
                .total_fees_ants
                .checked_sub(shared)
                .ok_or_else(|| anyhow!("fee shares exceed the block's fees"))?;
            self.credit(SYSTEM_FEE_RESERVE_ADDRESS, rest)?;
        }
        for address in block.account_state_changes.keys() {
            self.funds(address);
        }

        self.check_pools(&block.dex_pools)?;
        self.check_tokens(tokens, &block.token_registry)?;
        if self.fee_active {
            for ((wallet, route), unpaid) in &self.unpaid {
                if *unpaid > 0 {
                    bail!("{wallet} pays a network fee for {route} without such an operation in the block");
                }
                if *unpaid < 0 {
                    bail!("{wallet} seals a {route} operation without its network fee");
                }
            }
        }
        Ok(Expected {
            height: block.block_height,
            accounts: self.accounts,
            requests: self.requests,
        })
    }

    fn event(&mut self, event: &ChainEvent) -> Result<()> {
        let attr = |key: &str| {
            event
                .attributes
                .get(key)
                .map(String::as_str)
                .ok_or_else(|| anyhow!("{} event has no {key}", event.event_type))
        };
        let number = |key: &str| -> Result<u64> {
            attr(key)?
                .parse()
                .map_err(|_| anyhow!("{} event has no valid {key}", event.event_type))
        };
        // ANRC-20, `.ant` and Creator NFT operations seal their signer.
        let signed = fee::sealed_authorization(event)?;
        if let Some((route, auth)) = &signed {
            self.operation(&auth.wallet.trim().to_uppercase(), route);
        }
        match event.event_type.as_str() {
            "SessionActivation" => {
                let address = attr("address")?;
                let credited = number("credited_ants")?;
                let funds = self.funds(address);
                let overflow = || anyhow!("the activation of {address} overflows");
                funds.ants = funds.ants.checked_add(credited).ok_or_else(overflow)?;
                funds.activated = funds.activated.checked_add(credited).ok_or_else(overflow)?;
                funds.total_activated = funds
                    .total_activated
                    .checked_add(credited)
                    .ok_or_else(overflow)?;
                let stated = number("total_activated_ants")?;
                if stated != funds.total_activated {
                    bail!(
                        "the activation receipt of {address} states {stated} ANTS activated in total, but its credits add up to {}",
                        funds.total_activated
                    );
                }
            }
            // The producer claws back only a wallet below 1,000 sessions, all
            // of its activated ANTS (`NodeState::sync_activated_accounts`).
            "SessionActivationClawback" => {
                let address = attr("address")?;
                let removed = number("removed_ants")?;
                let sessions = self.before.get(address).map_or(0, |account| account.sessions);
                if activation::is_session_eligible(sessions) {
                    bail!(
                        "a clawback from {address}, which holds {sessions} sessions; only a wallet below {MIN_SESSIONS_FOR_ANET} sessions loses its activation"
                    );
                }
                let funds = self.funds(address);
                if removed != funds.activated {
                    bail!(
                        "the clawback of {address} removes {removed} ANTS, but it holds {} activated ANTS",
                        funds.activated
                    );
                }
                funds.ants = funds
                    .ants
                    .checked_sub(removed)
                    .ok_or_else(|| anyhow!("{address} cannot lose {removed} ANTS"))?;
                funds.activated = 0;
                funds.total_activated = 0;
            }
            fee::EVENT_TYPE => {
                let payer = attr("payer")?;
                self.debit(payer, number("fee_ants")?, "a network fee")?;
                let route = match attr("route")? {
                    "bridge_burn" | "portal_lock" => EXPORT,
                    route => route,
                };
                *self
                    .unpaid
                    .entry((payer.to_owned(), route.to_owned()))
                    .or_default() += 1;
            }
            "NativeBurned" => {
                let (address, amount) = (attr("address")?, number("amount_ants")?);
                let (route, payload) = self.request(event, "sender", address)?;
                // A bridge burn also seals where its release goes.
                let sealed = |key: &str| {
                    payload_str(&payload, key) == event.attributes.get(key).map(String::as_str)
                };
                if payload_u64(&payload, "amount_ants") != Some(amount)
                    || (route == "bridge_burn"
                        && !(sealed("bsc_recipient") && sealed("token_symbol")))
                {
                    bail!("the export of {amount} ANTS from {address} does not match the request it signed");
                }
                self.debit(address, amount, "an export")?;
                self.operation(address, EXPORT);
            }
            domain::EVENT_TYPE => {
                for payment in domain::sealed_payments(event)? {
                    self.pay(&payment, "a .ant operation")?;
                }
            }
            creator_nft::EVENT_TYPE => {
                for payment in creator_nft::sealed_payments(event)? {
                    self.pay(&payment, "a Creator NFT")?;
                }
            }
            // Every ANRC-20 operation is signed. Pooled tokens move here; the
            // ledger's token rule attributes the others, and WANET moves only
            // by wraps, unwraps and the DEX. ANET records mirror transfers.
            "TokenTransferred" => {
                let symbol = event.attributes.get("symbol").map_or("", String::as_str);
                if symbol == "ANET" {
                    return Ok(());
                }
                if signed.is_none() || symbol == WANET_SYMBOL {
                    bail!("a {symbol} token record without a signed ANRC-20 authorization");
                }
                if self.holdings.contains_key(symbol) {
                    let from = attr("from")?;
                    let from = (from != "MINT").then_some(from);
                    self.move_units(symbol, from, Some(attr("to")?), number("amount")?)?;
                }
            }
            "PoolCreated" => {
                let (pair_id, provider, symbol) =
                    (attr("pair_id")?, attr("provider")?, attr("token_symbol")?);
                let (anet, units) = (number("anet_amount_ants")?, number("token_amount_units")?);
                let fee_bps = attr("fee_bps")?
                    .parse()
                    .ok()
                    .and_then(|fee_bps| dex::validate_fee_bps(fee_bps).ok())
                    .ok_or_else(|| anyhow!("PoolCreated event has no valid fee_bps"))?;
                if dex::normalize_token_symbol(symbol)? != symbol || dex::pool_key(symbol)? != pair_id
                {
                    bail!("DEX pool {pair_id} cannot hold {symbol}");
                }
                if self.pools.contains_key(pair_id) {
                    bail!("DEX pool {pair_id} already exists");
                }
                let (_, payload) = self.request(event, "provider", provider)?;
                let signed_fee = optional(&payload, "fee_bps")
                    .map_or(Some(dex::DEFAULT_FEE_BPS.into()), Value::as_u64);
                if payload_str(&payload, "token_symbol") != Some(symbol)
                    || payload_u64(&payload, "anet_amount_ants") != Some(anet)
                    || payload_u64(&payload, "token_amount_units") != Some(units)
                    || signed_fee != Some(fee_bps.into())
                {
                    bail!("the creation of DEX pool {pair_id} does not match the request {provider} signed");
                }
                let lp_units = dex::initial_lp_units(anet.into(), units.into())?;
                self.debit(provider, anet, "DEX liquidity")?;
                let escrow = dex_pool_escrow_account(pair_id);
                self.move_units(symbol, Some(provider), Some(&escrow), units)?;
                self.pools.insert(
                    pair_id.to_owned(),
                    DexPool {
                        pair_id: pair_id.to_owned(),
                        token_symbol: symbol.to_owned(),
                        anet_reserve_ants: anet.into(),
                        token_reserve_units: units.into(),
                        total_lp_units: lp_units,
                        fee_bps,
                        lp_positions: HashMap::from([(provider.to_owned(), lp_units)]),
                        updated_at: event.timestamp,
                    },
                );
                self.operation(provider, "dex_create_pool");
            }
            // `NodeState::dex_add_liquidity`.
            "LiquidityAdded" => {
                let (pair_id, provider) = (attr("pair_id")?, attr("provider")?);
                let (anet, units) = (number("anet_amount_ants")?, number("token_amount_units")?);
                let minted: u128 = attr("lp_minted")?
                    .parse()
                    .map_err(|_| anyhow!("LiquidityAdded event has no valid lp_minted"))?;
                let (_, payload) = self.request(event, "provider", provider)?;
                let pool = self.pool(pair_id)?;
                if payload_str(&payload, "token_symbol") != Some(&pool.token_symbol)
                    || payload_u64(&payload, "anet_amount_ants") != Some(anet)
                    || payload_u64(&payload, "token_amount_units") != Some(units)
                {
                    bail!("the liquidity added to DEX pool {pair_id} does not match the request {provider} signed");
                }
                let share = |reserve: u128| {
                    u128::from(anet)
                        .checked_mul(reserve)
                        .and_then(|product| product.checked_div(pool.anet_reserve_ants))
                        .ok_or_else(|| anyhow!("DEX pool {pair_id} cannot take liquidity"))
                };
                let required = share(pool.token_reserve_units)?;
                if anet == 0 || units == 0 || required.abs_diff(units.into()) > 1 {
                    bail!(
                        "DEX pool {pair_id} takes {anet} ANTS with {required} {}, not {units}",
                        pool.token_symbol
                    );
                }
                // The smaller of the two shares, as the producer mints.
                let units_share = u128::from(units)
                    .checked_mul(pool.total_lp_units)
                    .and_then(|product| product.checked_div(pool.token_reserve_units))
                    .ok_or_else(|| anyhow!("DEX pool {pair_id} cannot take liquidity"))?;
                let lp_units = share(pool.total_lp_units)?.min(units_share);
                if lp_units == 0 || lp_units != minted {
                    bail!("{anet} ANTS of liquidity in DEX pool {pair_id} mint {lp_units} LP units, not {minted}");
                }
                let pool = self.pool_mut(pair_id)?;
                pool.anet_reserve_ants = add(pool.anet_reserve_ants, anet.into())?;
                pool.token_reserve_units = add(pool.token_reserve_units, units.into())?;
                pool.total_lp_units = add(pool.total_lp_units, lp_units)?;
                let position = pool.lp_positions.entry(provider.to_owned()).or_insert(0);
                *position = add(*position, lp_units)?;
                let symbol = pool.token_symbol.clone();
                self.debit(provider, anet, "DEX liquidity")?;
                let escrow = dex_pool_escrow_account(pair_id);
                self.move_units(&symbol, Some(provider), Some(&escrow), units)?;
                self.operation(provider, "dex_add_liquidity");
            }
            // `NodeState::dex_remove_liquidity`.
            "LiquidityRemoved" => {
                let (pair_id, provider) = (attr("pair_id")?, attr("provider")?);
                let burned: u128 = attr("lp_burned")?
                    .parse()
                    .map_err(|_| anyhow!("LiquidityRemoved event has no valid lp_burned"))?;
                let (_, payload) = self.request(event, "provider", provider)?;
                let pool = self.pool(pair_id)?;
                if payload_str(&payload, "token_symbol") != Some(&pool.token_symbol)
                    || payload_str(&payload, "lp_units") != Some(&burned.to_string())
                {
                    bail!("the liquidity removed from DEX pool {pair_id} does not match the request {provider} signed");
                }
                let held = pool.lp_positions.get(provider).copied().unwrap_or(0);
                if burned == 0 || held < burned {
                    bail!("{provider} cannot burn {burned} of its {held} LP units in DEX pool {pair_id}");
                }
                let part = |reserve: u128| {
                    burned
                        .checked_mul(reserve)
                        .and_then(|product| product.checked_div(pool.total_lp_units))
                        .and_then(|part| u64::try_from(part).ok())
                        .ok_or_else(|| anyhow!("DEX pool {pair_id} cannot pay out {burned} LP units"))
                };
                let (anet, units) = (part(pool.anet_reserve_ants)?, part(pool.token_reserve_units)?);
                if anet == 0
                    || units == 0
                    || number("anet_amount_ants")? != anet
                    || number("token_amount_units")? != units
                {
                    bail!(
                        "{burned} LP units of DEX pool {pair_id} pay {anet} ANTS and {units} {}",
                        pool.token_symbol
                    );
                }
                let pool = self.pool_mut(pair_id)?;
                let short = || anyhow!("DEX pool {pair_id} cannot pay out {burned} LP units");
                pool.anet_reserve_ants = (pool.anet_reserve_ants)
                    .checked_sub(anet.into())
                    .ok_or_else(short)?;
                pool.token_reserve_units = (pool.token_reserve_units)
                    .checked_sub(units.into())
                    .ok_or_else(short)?;
                pool.total_lp_units = pool.total_lp_units.checked_sub(burned).ok_or_else(short)?;
                if held == burned {
                    pool.lp_positions.remove(provider);
                } else {
                    pool.lp_positions.insert(provider.to_owned(), held - burned);
                }
                let symbol = pool.token_symbol.clone();
                if pool.total_lp_units == 0 {
                    self.pools.remove(pair_id);
                }
                self.credit(provider, anet)?;
                let escrow = dex_pool_escrow_account(pair_id);
                self.move_units(&symbol, Some(&escrow), Some(provider), units)?;
                self.operation(provider, "dex_remove_liquidity");
            }
            // `NodeState::dex_swap`, at the pool's price and fee.
            "SwapExecuted" => {
                let (pair_id, trader, direction) =
                    (attr("pair_id")?, attr("trader")?, attr("direction")?);
                let amount_in = number("amount_in")?;
                let (_, payload) = self.request(event, "trader", trader)?;
                let height = self.height;
                let pool = self.pool_mut(pair_id)?;
                let symbol = pool.token_symbol.clone();
                let anet_in = if direction == format!("ANET->{symbol}") {
                    true
                } else if direction == format!("{symbol}->ANET") {
                    false
                } else {
                    bail!("DEX pool {pair_id} has no direction {direction}");
                };
                let (reserve_in, reserve_out) = if anet_in {
                    (&mut pool.anet_reserve_ants, &mut pool.token_reserve_units)
                } else {
                    (&mut pool.token_reserve_units, &mut pool.anet_reserve_ants)
                };
                let (out, _, _) = dex::quote_amount_out(
                    *reserve_in,
                    *reserve_out,
                    amount_in.into(),
                    pool.fee_bps,
                )?;
                if attr("amount_out")? != out.to_string() {
                    bail!(
                        "a swap of {amount_in} in DEX pool {pair_id} pays {out}, not {}",
                        attr("amount_out")?
                    );
                }
                // The trader's limits: at least the signed minimum, sealed by
                // the signed deadline block.
                let min_out = optional(&payload, "min_amount_out")
                    .map_or(Some(0), |_| payload_u64(&payload, "min_amount_out"));
                let deadline =
                    optional(&payload, "deadline_block").map_or(Some(u64::MAX), Value::as_u64);
                let within_limits = min_out.is_some_and(|min_out| out >= u128::from(min_out))
                    && deadline.is_some_and(|deadline| height <= deadline);
                if payload_str(&payload, "token_symbol") != Some(&symbol)
                    || payload_u64(&payload, "amount_in") != Some(amount_in)
                    || payload.get("anet_to_token").and_then(Value::as_bool) != Some(anet_in)
                    || !within_limits
                {
                    bail!("the swap of {amount_in} in DEX pool {pair_id} does not match the request {trader} signed");
                }
                *reserve_in = add(*reserve_in, amount_in.into())?;
                *reserve_out -= out;
                let out = u64::try_from(out).map_err(|_| anyhow!("swap output overflows"))?;
                let escrow = dex_pool_escrow_account(pair_id);
                if anet_in {
                    self.debit(trader, amount_in, "a swap")?;
                    self.move_units(&symbol, Some(&escrow), Some(trader), out)?;
                } else {
                    self.move_units(&symbol, Some(trader), Some(&escrow), amount_in)?;
                    self.credit(trader, out)?;
                }
                self.operation(trader, "dex_swap");
            }
            WRAP_EVENT => {
                let (wallet, anet) = (attr("wallet")?, number("amount_ants")?);
                let (_, payload) = self.request(event, "wallet", wallet)?;
                if payload_u64(&payload, "amount_ants") != Some(anet) {
                    bail!("the wrap of {anet} ANTS does not match the request {wallet} signed");
                }
                self.debit(wallet, anet, "a wrap")?;
                self.move_units(WANET_SYMBOL, None, Some(wallet), anet)?;
                self.wrapped += i128::from(anet);
                self.operation(wallet, "dex_wrap");
            }
            UNWRAP_EVENT => {
                let (wallet, anet) = (attr("wallet")?, number("amount_ants")?);
                let (_, payload) = self.request(event, "wallet", wallet)?;
                if payload_u64(&payload, "amount_units") != Some(anet) {
                    bail!("the unwrap of {anet} WANET does not match the request {wallet} signed");
                }
                self.move_units(WANET_SYMBOL, Some(wallet), None, anet)?;
                self.credit(wallet, anet)?;
                self.wrapped -= i128::from(anet);
                self.operation(wallet, "dex_unwrap");
            }
            // Its authorization, a reveal of the legacy key, is never sealed.
            vesting::WALLET_MIGRATION_EVENT => bail!(
                "wallet migrations are retired from the AIP-4 height: no follower can check that {} and {} belong to the same person",
                attr("legacy")?,
                attr("secp")?
            ),
            // AIP-5: `htlc::Registry::apply_sealed` checks the record; a lock
            // pays into the escrow, a claim or refund out of it.
            htlc::LOCK_EVENT | htlc::CLAIM_EVENT | htlc::REFUND_EVENT => {
                self.pay(&htlc::sealed_payment(event)?, "an HTLC")?;
            }
            // AIP-8: `burn::Ledger::check_retirement` and `burn::check_burn`
            // check the records; the ANTS leave the wallet and native supply.
            burn::SEAT_RETIRED_EVENT => {
                let (seat, amount) = (attr("address")?, number("amount_ants")?);
                match attr("disposition")? {
                    "burn" => self.debit(seat, amount, "a seat retirement")?,
                    "move" => self.pay(
                        &Payment {
                            from: seat.to_owned(),
                            to: attr("to")?.to_owned(),
                            amount_ants: amount,
                        },
                        "a seat retirement",
                    )?,
                    other => bail!("a seat retirement with the disposition {other:?}"),
                }
            }
            burn::BURN_EVENT => {
                self.debit(attr("address")?, number("amount_ants")?, "a burn")?;
            }
            _ => {}
        }
        Ok(())
    }

    fn funds(&mut self, address: &str) -> &mut Funds {
        let before = self.before;
        self.accounts
            .entry(address.to_owned())
            .or_insert_with(|| Funds::of(before.get(address)))
    }

    /// `state::credit_anet`.
    fn credit(&mut self, address: &str, ants: u64) -> Result<()> {
        let funds = self.funds(address);
        funds.ants = funds
            .ants
            .checked_add(ants)
            .ok_or_else(|| anyhow!("the balance of {address} overflows"))?;
        Ok(())
    }

    /// `state::debit_anet`: a debit takes activated ANTS first.
    fn debit(&mut self, address: &str, ants: u64, what: &str) -> Result<()> {
        let funds = self.funds(address);
        funds.ants = funds
            .ants
            .checked_sub(ants)
            .ok_or_else(|| anyhow!("{address} cannot pay {ants} ANTS for {what}"))?;
        funds.activated = funds.activated.saturating_sub(ants);
        Ok(())
    }

    fn pay(&mut self, payment: &Payment, what: &str) -> Result<()> {
        self.debit(&payment.from, payment.amount_ants, what)?;
        self.credit(&payment.to, payment.amount_ants)
    }

    /// Moves `units` of a tracked token; `None` mints or burns.
    fn move_units(
        &mut self,
        symbol: &str,
        from: Option<&str>,
        to: Option<&str>,
        units: u64,
    ) -> Result<()> {
        let holders = self
            .holdings
            .get_mut(symbol)
            .ok_or_else(|| anyhow!("{symbol} is not a pooled token"))?;
        if let Some(from) = from {
            let held = holders.entry(from.to_owned()).or_insert(0);
            *held = held
                .checked_sub(units)
                .ok_or_else(|| anyhow!("{from} cannot pay {units} {symbol}"))?;
        }
        if let Some(to) = to {
            let held = holders.entry(to.to_owned()).or_insert(0);
            *held = held
                .checked_add(units)
                .ok_or_else(|| anyhow!("the {symbol} balance of {to} overflows"))?;
        }
        Ok(())
    }

    fn operation(&mut self, wallet: &str, route: &str) {
        *self
            .unpaid
            .entry((wallet.to_owned(), route.to_owned()))
            .or_default() -= 1;
    }

    /// The signed request a DEX, wrap, unwrap or export record seals: valid
    /// on this chain for the record's route, signed by `wallet`, which its
    /// `field` names too, with the network fee while it applies. Returns the
    /// route and the signed payload, whose other fields the record must match.
    fn request(
        &mut self,
        event: &ChainEvent,
        field: &str,
        wallet: &str,
    ) -> Result<(&'static str, Value)> {
        let what = &event.event_type;
        let auth: SignedActionAuthorization = event
            .attributes
            .get("auth")
            .ok_or_else(|| {
                anyhow!("a {what} record of {wallet} without the wallet's signed request")
            })
            .and_then(|auth| {
                serde_json::from_str(auth)
                    .map_err(|_| anyhow!("the signed request of a {what} record is not valid JSON"))
            })?;
        let route = request_route(event, &auth)
            .ok_or_else(|| anyhow!("a {what} record seals a request for another operation"))?;
        let signer = verify_signed_action_authorization(route, &auth, self.chain_id)
            .map_err(|error| anyhow!("the signed request of a {route} record: {error}"))?;
        if signer != wallet {
            bail!("a {route} record of {wallet} seals a request signed by {signer}");
        }
        if payload_str(&auth.payload, "route") != Some(route)
            || payload_str(&auth.payload, field) != Some(wallet)
        {
            bail!("a {route} record of {wallet} seals a request for another route or {field}");
        }
        fee::check_payload(route, &auth.payload, self.fee_active)?;
        self.requests.push(Request {
            wallet: signer,
            route,
            nonce: auth.nonce,
        });
        Ok((route, auth.payload))
    }

    fn pool(&self, pair_id: &str) -> Result<&DexPool> {
        self.pools
            .get(pair_id)
            .ok_or_else(|| anyhow!("DEX pool {pair_id} does not exist"))
    }

    fn pool_mut(&mut self, pair_id: &str) -> Result<&mut DexPool> {
        self.pools
            .get_mut(pair_id)
            .ok_or_else(|| anyhow!("DEX pool {pair_id} does not exist"))
    }

    /// Every pool the block seals is the one its operations leave; the time
    /// of the last change is the producer's.
    fn check_pools(&self, sealed: &HashMap<String, DexPool>) -> Result<()> {
        let pair_ids: BTreeSet<&String> = self.pools.keys().chain(sealed.keys()).collect();
        for pair_id in pair_ids {
            let (expected, actual) = (self.pools.get(pair_id), sealed.get(pair_id));
            if expected.map(pool_fields) != actual.map(pool_fields) {
                let show = |pool: &DexPool| {
                    format!(
                        "{} ANTS and {} {} for {} LP units in {} positions, fee {} bps",
                        pool.anet_reserve_ants,
                        pool.token_reserve_units,
                        pool.token_symbol,
                        pool.total_lp_units,
                        pool.lp_positions.len(),
                        pool.fee_bps
                    )
                };
                match (expected, actual) {
                    (None, Some(actual)) => bail!(
                        "DEX pool {pair_id} appears with {}, but no operation creates it",
                        show(actual)
                    ),
                    (Some(expected), None) => bail!(
                        "DEX pool {pair_id} is gone after the block, but its operations leave it {}",
                        show(expected)
                    ),
                    (Some(expected), Some(actual)) => bail!(
                        "DEX pool {pair_id} holds {} after the block, but its operations leave it {}",
                        show(actual),
                        show(expected)
                    ),
                    (None, None) => {}
                }
            }
        }
        Ok(())
    }

    /// WANET and every pooled token are held as the records leave them, and
    /// the WANET supply moves by the ANTS wrapped less the ANTS unwrapped.
    fn check_tokens(
        &self,
        before: &HashMap<String, Anrc20Token>,
        sealed: &HashMap<String, Anrc20Token>,
    ) -> Result<()> {
        for (symbol, expected) in &self.holdings {
            let actual = sealed.get(symbol).map(|token| &token.balances);
            let holders: BTreeSet<&String> = expected
                .keys()
                .chain(actual.into_iter().flat_map(|balances| balances.keys()))
                .collect();
            for holder in holders {
                let expected = expected.get(holder).copied().unwrap_or(0);
                let actual = actual
                    .and_then(|balances| balances.get(holder))
                    .copied()
                    .unwrap_or(0);
                if actual != expected {
                    bail!("{holder} holds {actual} {symbol} after the block, but its operations leave it {expected}");
                }
            }
        }
        let supply = |tokens: &HashMap<String, Anrc20Token>| {
            tokens
                .get(WANET_SYMBOL)
                .map_or(0, |token| i128::from(token.total_supply))
        };
        let (expected, actual) = (supply(before) + self.wrapped, supply(sealed));
        if actual != expected {
            bail!("the WANET supply is {actual} after the block, but its wraps and unwraps leave it {expected}");
        }
        Ok(())
    }
}

fn add(left: u128, right: u128) -> Result<u128> {
    left.checked_add(right)
        .ok_or_else(|| anyhow!("DEX pool reserve overflows"))
}

/// The route of a DEX, wrap, unwrap or export record that seals the signed
/// request `auth`; an export's is the one its request names.
pub fn request_route(event: &ChainEvent, auth: &SignedActionAuthorization) -> Option<&'static str> {
    Some(match event.event_type.as_str() {
        "PoolCreated" => "dex_create_pool",
        "LiquidityAdded" => "dex_add_liquidity",
        "LiquidityRemoved" => "dex_remove_liquidity",
        "SwapExecuted" => "dex_swap",
        WRAP_EVENT => "dex_wrap",
        UNWRAP_EVENT => "dex_unwrap",
        "NativeBurned" => match payload_str(&auth.payload, "route")? {
            "bridge_burn" => "bridge_burn",
            "portal_lock" => "portal_lock",
            _ => return None,
        },
        _ => return None,
    })
}

/// A signed field the route leaves out when it is null (no limit, the
/// default fee).
fn optional<'p>(payload: &'p Value, key: &str) -> Option<&'p Value> {
    payload.get(key).filter(|value| !value.is_null())
}

/// What a pool's operations decide; `updated_at` is the producer's clock.
type PoolFields<'p> = (&'p str, u128, u128, u128, u16, &'p HashMap<String, u128>);

fn pool_fields(pool: &DexPool) -> PoolFields<'_> {
    (
        &pool.token_symbol,
        pool.anet_reserve_ants,
        pool.token_reserve_units,
        pool.total_lp_units,
        pool.fee_bps,
        &pool.lp_positions,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use anyhow::Context;
    use chrono::{Duration, TimeZone, Utc};
    use serde_json::{json, Value};

    use super::{Rule, UNWRAP_EVENT, WRAP_EVENT};
    use crate::{
        activation::LAUNCH_REWARD_ANTS,
        block::Block,
        creator_nft::{self, CreatorNftRegistry},
        dex::{self, DexPool},
        domain::{self, DomainRegistry},
        events::ChainEvent,
        fee::{self, FIXED_NETWORK_FEE_ANTS as FEE},
        ledger::LedgerVerifier,
        nft_identity::{self, IdentityRegistry},
        state::{
            self, dex_pool_escrow_account, AccountState, BRIDGE_TREASURY_ADDRESS,
            SYSTEM_FEE_RESERVE_ADDRESS, WANET_SYMBOL,
        },
        sync::{read_history, verify_block_against_prev},
        token::Anrc20Token,
        transaction::{
            canonical_json_string, sign_action_for_test, sign_transfer_for_test,
            SignedActionAuthorization, Transaction,
        },
        vesting,
    };

    const KEY_A: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
    const KEY_B: &str = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
    const KEY_C: &str = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2";
    const KEY_D: &str = "3e3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3";
    const CREDIT: u64 = 1_000 * LAUNCH_REWARD_ANTS;
    const ANET: u64 = 100_000_000;

    fn wallet(key: &str) -> String {
        sign_action_for_test(key, "probe", 1, Utc::now(), fee::TEST_CHAIN, json!({})).wallet
    }

    fn empty(address: &str) -> AccountState {
        AccountState {
            address: address.to_owned(),
            ants_balance: 0,
            activated_ants: 0,
            total_activated_ants: 0,
            sessions: 0,
            asset_balances: HashMap::new(),
        }
    }

    /// A signed request as the producer seals it in a record.
    fn sealed(auth: &SignedActionAuthorization) -> String {
        canonical_json_string(&serde_json::to_value(auth).unwrap()).unwrap()
    }

    /// Seals blocks the way `NodeState` does: operations change `accounts`
    /// (and the pools and tokens) as they run and record their events; the
    /// block then applies its transfers and fees and lists every account
    /// that differs from the last block.
    #[derive(Clone)]
    struct Producer {
        chain: &'static str,
        height: u64,
        accounts: HashMap<String, AccountState>,
        sealed: HashMap<String, AccountState>,
        pools: HashMap<String, DexPool>,
        tokens: HashMap<String, Anrc20Token>,
        events: Vec<ChainEvent>,
        nonces: HashMap<String, u64>,
    }

    impl Producer {
        fn new(chain: &'static str) -> Self {
            Self {
                chain,
                height: 0,
                accounts: HashMap::new(),
                sealed: HashMap::new(),
                pools: HashMap::new(),
                tokens: HashMap::new(),
                events: Vec::new(),
                nonces: HashMap::new(),
            }
        }

        fn account(&mut self, address: &str) -> &mut AccountState {
            self.accounts
                .entry(address.to_owned())
                .or_insert_with(|| empty(address))
        }

        fn credit(&mut self, address: &str, ants: u64) {
            self.account(address).ants_balance += ants;
        }

        /// `state::debit_anet`.
        fn debit(&mut self, address: &str, ants: u64) {
            let account = self.account(address);
            account.ants_balance -= ants;
            account.activated_ants = account.activated_ants.saturating_sub(ants);
        }

        fn activate(&mut self, address: &str, sessions: u64, credited: u64) {
            let account = self.account(address);
            account.sessions = sessions;
            account.ants_balance += credited;
            account.activated_ants += credited;
            account.total_activated_ants += credited;
            let total = account.total_activated_ants;
            self.events.push(
                ChainEvent::new("SessionActivation")
                    .attr("address", address)
                    .attr("sessions", sessions)
                    .attr("credited_ants", credited)
                    .attr("total_activated_ants", total),
            );
        }

        /// A signed action, with the network fee in its payload while the
        /// fee applies, as wallets sign it.
        fn sign(
            &mut self,
            key: &str,
            route: &str,
            mut payload: Value,
        ) -> SignedActionAuthorization {
            payload["route"] = json!(route);
            if fee::is_active(self.chain, self.height) {
                payload[fee::PAYLOAD_KEY] = json!(FEE);
            }
            let nonce = self.nonces.entry(format!("{key}{route}")).or_insert(0);
            *nonce += 1;
            let at = Utc.timestamp_millis_opt(1_800_000_000_000).unwrap();
            sign_action_for_test(key, route, *nonce, at, self.chain, payload)
        }

        /// `NodeState::with_network_fee`: the fee is debited first and sealed
        /// after the operation's own record.
        fn paid(&mut self, auth: &SignedActionAuthorization, route: &str, record: ChainEvent) {
            self.events.push(record);
            self.debit(&auth.wallet, FEE);
            self.events.push(fee::event(&auth.wallet, route, auth));
        }

        fn transfer(&mut self, key: &str, to: &str, amount: u64) -> Transaction {
            let nonce = self.nonces.entry(key.to_owned()).or_insert(0);
            *nonce += 1;
            sign_transfer_for_test(key, to, amount, FEE, *nonce, self.chain)
        }

        /// Registry balances of `symbol`; `None` mints or burns. WANET
        /// appears with the first wrap (`state::ensure_wanet_token`).
        fn move_units(&mut self, symbol: &str, from: Option<&str>, to: Option<&str>, units: u64) {
            let token = self
                .tokens
                .entry(symbol.to_owned())
                .or_insert_with(|| Anrc20Token {
                    symbol: WANET_SYMBOL.to_owned(),
                    name: "Wrapped ANET".to_owned(),
                    decimals: 8,
                    total_supply: 0,
                    owner: BRIDGE_TREASURY_ADDRESS.to_owned(),
                    mintable: false,
                    balances: HashMap::new(),
                });
            match from {
                Some(from) => *token.balances.get_mut(from).unwrap() -= units,
                None => token.total_supply += units,
            }
            match to {
                Some(to) => *token.balances.entry(to.to_owned()).or_insert(0) += units,
                None => token.total_supply -= units,
            }
        }

        fn seal(&mut self, transactions: Vec<Transaction>, miners: Vec<String>) -> Block {
            let activated = self
                .events
                .iter()
                .filter(|event| event.event_type == "SessionActivation")
                .map(|event| event.attributes["credited_ants"].parse::<u64>().unwrap())
                .sum();
            let start = Utc
                .timestamp_opt(1_700_000_000 + self.height as i64 * 10, 0)
                .unwrap();
            let mut block = Block::new(
                self.height,
                start,
                start + Duration::seconds(2),
                "linked-by-caller".to_owned(),
                transactions,
                activated,
                miners,
                None,
                std::mem::take(&mut self.events),
                HashMap::new(),
                self.pools.clone(),
                self.tokens.clone(),
                Vec::new(),
                Vec::new(),
                String::new(),
                String::new(),
            )
            .unwrap();
            let mut next = self.accounts.clone();
            let fees = crate::burn::Rule::new(self.chain);
            state::replay_block_incremental(&mut next, &block, &fees).unwrap();
            block.account_state_changes = state::post_states(&self.sealed, &next, &block, &fees);
            (self.accounts, self.sealed) = (next.clone(), next);
            self.height += 1;
            block
        }

        /// A signed `.ant` operation at `at_ms`, staged like
        /// `NodeState::domain_action`.
        fn ant(
            &mut self,
            names: &mut DomainRegistry,
            key: &str,
            op: &str,
            payload: Value,
            at_ms: i64,
        ) {
            let route = domain::action_for_op(op).unwrap();
            let auth = self.sign(key, route, payload);
            let prepared = names
                .prepare(op, &auth.payload, &auth.wallet, at_ms, &|_| Ok(()))
                .unwrap();
            for payment in &prepared.payments {
                self.debit(&payment.from, payment.amount_ants);
                self.credit(&payment.to, payment.amount_ants);
            }
            let event = domain::sealed_event(&prepared, &auth).unwrap();
            names.commit(prepared);
            self.paid(&auth, route, event);
        }

        /// A signed Creator NFT operation, staged like
        /// `NodeState::creator_nft_action`.
        fn cnft(
            &mut self,
            registry: &mut CreatorNftRegistry,
            key: &str,
            op: &str,
            payload: Value,
        ) -> String {
            let route = creator_nft::action_for_op(op).unwrap();
            let auth = self.sign(key, route, payload);
            let anyone = |_: &str| -> anyhow::Result<()> { Ok(()) };
            let cx = creator_nft::Context {
                chain_id: self.chain,
                height: self.height,
                at_ms: 1_800_000_000_000,
                identity: &anyone,
                eligible: &anyone,
            };
            let prepared = registry
                .prepare(op, &auth.payload, &auth.wallet, &cx)
                .unwrap();
            for payment in &prepared.payments {
                self.debit(&payment.from, payment.amount_ants);
                self.credit(&payment.to, payment.amount_ants);
            }
            let event = creator_nft::sealed_event(&prepared, &auth).unwrap();
            let token_id = prepared.token_id.clone();
            registry.commit(prepared);
            self.paid(&auth, route, event);
            token_id
        }

        /// A DEX or export record from `key` on `route`, sealed and paid as
        /// `NodeState` seals and pays it: with the wallet's signed request.
        fn dex(&mut self, key: &str, route: &str, payload: Value, record: ChainEvent) {
            let auth = self.sign(key, route, payload);
            self.paid(&auth, route, record.attr("auth", sealed(&auth)));
        }

        fn wanet_pool(&mut self) -> &mut DexPool {
            self.pools.get_mut("ANET-WANET").unwrap()
        }

        /// `NodeState::dex_wrap_anet`.
        fn wrap(&mut self, key: &str, ants: u64) {
            let wallet = wallet(key);
            self.debit(&wallet, ants);
            self.move_units(WANET_SYMBOL, None, Some(&wallet), ants);
            let record = ChainEvent::new(WRAP_EVENT)
                .attr("wallet", &wallet)
                .attr("amount_ants", ants);
            let request = json!({"wallet": wallet, "amount_ants": ants});
            self.dex(key, "dex_wrap", request, record);
        }

        /// `NodeState::dex_unwrap_wanet`.
        fn unwrap(&mut self, key: &str, units: u64) {
            let wallet = wallet(key);
            self.move_units(WANET_SYMBOL, Some(&wallet), None, units);
            self.credit(&wallet, units);
            let record = ChainEvent::new(UNWRAP_EVENT)
                .attr("wallet", &wallet)
                .attr("amount_ants", units);
            let request = json!({"wallet": wallet, "amount_units": units});
            self.dex(key, "dex_unwrap", request, record);
        }

        /// `NodeState::dex_create_pool` of the ANET-WANET pool.
        fn create_pool(&mut self, key: &str, ants: u64, units: u64, fee_bps: Option<u16>) {
            let provider = wallet(key);
            let lp_units = dex::initial_lp_units(ants.into(), units.into()).unwrap();
            let fee = fee_bps.unwrap_or(dex::DEFAULT_FEE_BPS);
            self.debit(&provider, ants);
            let escrow = dex_pool_escrow_account("ANET-WANET");
            self.move_units(WANET_SYMBOL, Some(&provider), Some(&escrow), units);
            self.pools.insert(
                "ANET-WANET".to_owned(),
                DexPool {
                    pair_id: "ANET-WANET".to_owned(),
                    token_symbol: WANET_SYMBOL.to_owned(),
                    anet_reserve_ants: ants.into(),
                    token_reserve_units: units.into(),
                    total_lp_units: lp_units,
                    fee_bps: fee,
                    lp_positions: HashMap::from([(provider.clone(), lp_units)]),
                    updated_at: Utc::now(),
                },
            );
            let record = ChainEvent::new("PoolCreated")
                .attr("pair_id", "ANET-WANET")
                .attr("provider", &provider)
                .attr("token_symbol", WANET_SYMBOL)
                .attr("anet_amount_ants", ants)
                .attr("token_amount_units", units)
                .attr("fee_bps", fee);
            let request = json!({"provider": provider, "token_symbol": WANET_SYMBOL, "anet_amount_ants": ants, "token_amount_units": units, "fee_bps": fee_bps});
            self.dex(key, "dex_create_pool", request, record);
        }

        /// `NodeState::dex_add_liquidity` to the ANET-WANET pool, in
        /// proportion; returns the WANET it takes.
        fn add_liquidity(&mut self, key: &str, ants: u64) -> u64 {
            let provider = wallet(key);
            let pool = self.wanet_pool().clone();
            let units = u128::from(ants) * pool.token_reserve_units / pool.anet_reserve_ants;
            let minted = (u128::from(ants) * pool.total_lp_units / pool.anet_reserve_ants)
                .min(units * pool.total_lp_units / pool.token_reserve_units);
            let units = units as u64;
            self.debit(&provider, ants);
            let escrow = dex_pool_escrow_account("ANET-WANET");
            self.move_units(WANET_SYMBOL, Some(&provider), Some(&escrow), units);
            let next = self.wanet_pool();
            next.anet_reserve_ants += u128::from(ants);
            next.token_reserve_units += u128::from(units);
            next.total_lp_units += minted;
            *next.lp_positions.entry(provider.clone()).or_insert(0) += minted;
            let record = ChainEvent::new("LiquidityAdded")
                .attr("pair_id", "ANET-WANET")
                .attr("provider", &provider)
                .attr("lp_minted", minted)
                .attr("anet_amount_ants", ants)
                .attr("token_amount_units", units);
            let request = json!({"provider": provider, "token_symbol": WANET_SYMBOL, "anet_amount_ants": ants, "token_amount_units": units});
            self.dex(key, "dex_add_liquidity", request, record);
            units
        }

        /// `NodeState::dex_remove_liquidity` from the ANET-WANET pool, which
        /// is removed with its last LP units.
        fn remove_liquidity(&mut self, key: &str, lp_units: u128) {
            let provider = wallet(key);
            let pool = self.wanet_pool().clone();
            let ants = (lp_units * pool.anet_reserve_ants / pool.total_lp_units) as u64;
            let units = (lp_units * pool.token_reserve_units / pool.total_lp_units) as u64;
            self.credit(&provider, ants);
            let escrow = dex_pool_escrow_account("ANET-WANET");
            self.move_units(WANET_SYMBOL, Some(&escrow), Some(&provider), units);
            let next = self.wanet_pool();
            next.anet_reserve_ants -= u128::from(ants);
            next.token_reserve_units -= u128::from(units);
            next.total_lp_units -= lp_units;
            *next.lp_positions.get_mut(&provider).unwrap() -= lp_units;
            next.lp_positions.retain(|_, held| *held > 0);
            if next.total_lp_units == 0 {
                self.pools.remove("ANET-WANET");
            }
            let record = ChainEvent::new("LiquidityRemoved")
                .attr("pair_id", "ANET-WANET")
                .attr("provider", &provider)
                .attr("lp_burned", lp_units)
                .attr("anet_amount_ants", ants)
                .attr("token_amount_units", units);
            let request = json!({"provider": provider, "token_symbol": WANET_SYMBOL, "lp_units": lp_units.to_string()});
            self.dex(key, "dex_remove_liquidity", request, record);
        }

        /// `NodeState::dex_swap` in the ANET-WANET pool with the trader's
        /// limits; returns what it pays.
        fn swap(&mut self, key: &str, amount_in: u64, anet_in: bool, limits: [Value; 2]) -> u64 {
            let trader = wallet(key);
            let pool = self.wanet_pool();
            let (reserve_in, reserve_out) = if anet_in {
                (&mut pool.anet_reserve_ants, &mut pool.token_reserve_units)
            } else {
                (&mut pool.token_reserve_units, &mut pool.anet_reserve_ants)
            };
            let (out, _, _) =
                dex::quote_amount_out(*reserve_in, *reserve_out, amount_in.into(), pool.fee_bps)
                    .unwrap();
            *reserve_in += u128::from(amount_in);
            *reserve_out -= out;
            let out = out as u64;
            let escrow = dex_pool_escrow_account("ANET-WANET");
            let direction = if anet_in {
                self.debit(&trader, amount_in);
                self.move_units(WANET_SYMBOL, Some(&escrow), Some(&trader), out);
                "ANET->WANET"
            } else {
                self.move_units(WANET_SYMBOL, Some(&trader), Some(&escrow), amount_in);
                self.credit(&trader, out);
                "WANET->ANET"
            };
            let record = ChainEvent::new("SwapExecuted")
                .attr("pair_id", "ANET-WANET")
                .attr("trader", &trader)
                .attr("direction", direction)
                .attr("amount_in", amount_in)
                .attr("amount_out", out);
            let [min_amount_out, deadline_block] = limits;
            let request = json!({"trader": trader, "token_symbol": WANET_SYMBOL, "amount_in": amount_in, "anet_to_token": anet_in, "min_amount_out": min_amount_out, "deadline_block": deadline_block});
            self.dex(key, "dex_swap", request, record);
            out
        }

        /// `NodeState::bridge_burn_anet` for a bridge burn or a portal lock.
        fn export(&mut self, key: &str, route: &str, ants: u64) {
            let sender = wallet(key);
            let recipient = format!("0x{}", "ab".repeat(20));
            self.debit(&sender, ants);
            let record = ChainEvent::new("NativeBurned")
                .attr("address", &sender)
                .attr("amount_ants", ants)
                .attr("reason", "export");
            let (record, request) = if route == "bridge_burn" {
                (
                    record
                        .attr("bsc_recipient", &recipient)
                        .attr("token_symbol", "ANET"),
                    json!({"sender": sender, "bsc_recipient": recipient, "amount_ants": ants, "token_symbol": "ANET"}),
                )
            } else {
                let request = json!({"sender": sender, "dst_chain_id": 56, "dst_recipient": recipient, "amount_ants": ants});
                (record, request)
            };
            self.dex(key, route, request, record);
        }
    }

    fn rejected(ledger: &LedgerVerifier, position: u64, block: &Block) -> String {
        let error = ledger
            .clone_for_test()
            .apply(position, block)
            .expect_err("the block must be rejected");
        format!("{error:#}")
    }

    /// `block` with 1 ANTS moved from `from` to `to` in its post-states;
    /// `before` gives the accounts the block does not list.
    fn shifted(
        block: &Block,
        before: &dyn Fn(&str) -> Option<AccountState>,
        from: &str,
        to: &str,
    ) -> Block {
        let mut block = block.clone();
        for (address, delta) in [(from, -1_i64), (to, 1)] {
            let account = block
                .account_state_changes
                .entry(address.to_owned())
                .or_insert_with(|| before(address).unwrap_or_else(|| empty(address)));
            account.ants_balance = account.ants_balance.checked_add_signed(delta).unwrap();
        }
        block
    }

    #[test]
    fn a_balance_moved_without_an_operation_is_rejected_from_the_activation_height() {
        let (a, b) = (wallet(KEY_A), wallet(KEY_B));
        let mut producer = Producer::new("anet-aip4-test");
        producer.activate(&a, 1_000, CREDIT);
        producer.activate(&b, 1_000, CREDIT);
        let genesis = producer.seal(Vec::new(), Vec::new());
        // Supply is conserved: only attribution tells this block apart.
        let mut moved = |height: u64| {
            let mut block = producer.seal(Vec::new(), Vec::new());
            block.block_height = height;
            shifted(
                &block,
                &|address| producer.sealed.get(address).cloned(),
                &a,
                &b,
            )
        };
        let (below, at) = (moved(19), moved(20));

        let ledger = |aip4: Option<u64>| {
            let mut ledger = LedgerVerifier::new("anet-aip4-test").with_aip4_height(aip4);
            ledger.apply(0, &genesis).unwrap();
            ledger
        };
        ledger(Some(20))
            .apply(1, &below)
            .expect("below the activation height the follower trusts the post-state");
        ledger(None)
            .apply(1, &at)
            .expect("without AIP-4 the follower trusts the post-state");
        let error = rejected(&ledger(Some(20)), 1, &at);
        assert!(
            error.contains("breaks the AIP-4 attribution rule")
                && error.contains(&format!(
                    "{b} ends the block with {} ANTS, but the block's operations leave it {CREDIT}",
                    CREDIT + 1
                )),
            "{error}"
        );
        assert_eq!(ledger(Some(20)).report().aip4_height, Some(20));
        assert_eq!(
            serde_json::to_value(LedgerVerifier::new("anet-aip4-test").report()).unwrap()
                ["aip4_height"],
            Value::Null,
            "/node/status reports null while AIP-4 has no height"
        );
    }

    /// Every operation that moves ANET, one block each, sealed as the producer
    /// seals it while the network fee applies: the follower accepts the block,
    /// and rejects it when any account it lists, a pool reserve or a token
    /// balance is 1 unit off.
    #[test]
    fn every_operation_is_attributed_and_a_post_state_one_ants_off_is_rejected() {
        let (a, b, c, d) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C), wallet(KEY_D));
        let e = "ANET1234567890ABCDEF1234567890ABCDEF1234";
        let escrow = dex_pool_escrow_account("ANET-WANET");
        let mut producer = Producer::new(fee::TEST_CHAIN);
        for wallet in [&a, &b, &c, &d] {
            producer.activate(wallet, 1_000, CREDIT);
        }
        // A legacy credit: its sealed count is below 1,000 sessions.
        producer.activate(e, 1_000, 5_000);
        producer.account(e).sessions = 999;
        let mut ledger =
            LedgerVerifier::new(fee::TEST_CHAIN).with_aip4_height(Some(fee::TEST_HEIGHT));
        ledger
            .apply(0, &producer.seal(Vec::new(), Vec::new()))
            .unwrap();
        producer.height = creator_nft::CREATOR_NFT_ACTIVATION_HEIGHT;

        let mut blocks: Vec<(&str, Block)> = Vec::new();
        let mut seal = |producer: &mut Producer, name, transactions, miners: &[&String]| {
            let miners = miners.iter().map(|miner| (*miner).clone()).collect();
            blocks.push((name, producer.seal(transactions, miners)));
        };

        let transfers = vec![
            producer.transfer(KEY_A, &b, 1_000_000),
            producer.transfer(KEY_C, &d, 2_000_000),
        ];
        seal(
            &mut producer,
            "transfers; 50,000 ANTS of fees over 3 miners",
            transfers,
            &[&b, &c, &d],
        );
        producer.activate(&d, 1_200, 200 * LAUNCH_REWARD_ANTS);
        seal(&mut producer, "activation credit", Vec::new(), &[]);
        let account = producer.account(e);
        (
            account.ants_balance,
            account.activated_ants,
            account.total_activated_ants,
        ) = (0, 0, 0);
        producer.events.push(
            ChainEvent::new("SessionActivationClawback")
                .attr("address", e)
                .attr("sessions", 999)
                .attr("removed_ants", 5_000)
                .attr("eligible", false),
        );
        seal(&mut producer, "activation clawback", Vec::new(), &[]);
        producer.debit(&b, 500_000);
        let recipient = format!("0x{}", "ab".repeat(20));
        let burned = ChainEvent::new("NativeBurned")
            .attr("address", &b)
            .attr("amount_ants", 500_000)
            .attr("reason", "export")
            .attr("bsc_recipient", &recipient)
            .attr("token_symbol", "ANET");
        let request = json!({"sender": b, "bsc_recipient": recipient, "amount_ants": 500_000, "token_symbol": "ANET"});
        producer.dex(KEY_B, "bridge_burn", request, burned);
        seal(
            &mut producer,
            "export and its network fee",
            Vec::new(),
            &[&b, &c],
        );

        let mut names = DomainRegistry::default();
        let t = 1_800_000_000_000;
        producer.ant(
            &mut names,
            KEY_A,
            "register",
            json!({"name": "shop.ant"}),
            t,
        );
        let fixed = json!({"name": "shop.ant", "kind": "fixed", "price_ants": "70000", "duration_hours": 0});
        producer.ant(&mut names, KEY_A, "list", fixed, t);
        producer.ant(&mut names, KEY_A, "register", json!({"name": "bid.ant"}), t);
        let auction = json!({"name": "bid.ant", "kind": "domain-auction", "price_ants": "10000", "duration_hours": 1});
        producer.ant(&mut names, KEY_A, "list", auction, t);
        seal(
            &mut producer,
            ".ant registrations and listings",
            Vec::new(),
            &[&b],
        );
        producer.ant(
            &mut names,
            KEY_B,
            "buy",
            json!({"name": "shop.ant", "listing_id": "1", "price_ants": "70000"}),
            t + 1,
        );
        seal(&mut producer, ".ant purchase", Vec::new(), &[&b]);
        let bid = |amount: u64| json!({"name": "bid.ant", "listing_id": "2", "amount_ants": amount.to_string()});
        producer.ant(&mut names, KEY_C, "bid", bid(20_000), t + 2);
        seal(&mut producer, ".ant bid into escrow", Vec::new(), &[&b]);
        producer.ant(&mut names, KEY_D, "bid", bid(30_000), t + 3);
        seal(
            &mut producer,
            ".ant higher bid, the first refunded",
            Vec::new(),
            &[&b],
        );
        producer.ant(
            &mut names,
            KEY_A,
            "settle",
            json!({"name": "bid.ant", "listing_id": "2"}),
            t + 7_200_000,
        );
        seal(
            &mut producer,
            ".ant auction settled from escrow",
            Vec::new(),
            &[&b],
        );

        let claim = sign_action_for_test(
            KEY_A,
            nft_identity::CLAIM_ACTION,
            1,
            Utc::now(),
            fee::TEST_CHAIN,
            json!({
                "route": nft_identity::CLAIM_ACTION,
                "identity_id": nft_identity::identity_id_for(&a),
                "owner": a,
                "metadata_hash": "ab".repeat(32),
                "artwork_hash": "cd".repeat(32),
            }),
        );
        let identity = IdentityRegistry::default()
            .prepare(&claim, fee::TEST_CHAIN)
            .unwrap();
        producer.events.push(identity);
        seal(
            &mut producer,
            "NFT Identity (no ANET moves)",
            Vec::new(),
            &[],
        );
        let mut art = CreatorNftRegistry::default();
        let mint = json!({"content_hash": "01".repeat(32), "metadata_hash": "ee".repeat(32), "royalty_bps": 250});
        let token_id = producer.cnft(&mut art, KEY_A, "mint", mint);
        producer.cnft(
            &mut art,
            KEY_A,
            "list",
            json!({"token_id": token_id, "price_ants": 1_000_001}),
        );
        seal(
            &mut producer,
            "Creator NFT mint and listing",
            Vec::new(),
            &[&b, &c, &d],
        );
        producer.cnft(
            &mut art,
            KEY_C,
            "buy",
            json!({"token_id": token_id, "price_ants": 1_000_001}),
        );
        seal(
            &mut producer,
            "Creator NFT primary sale",
            Vec::new(),
            &[&b, &c, &d],
        );
        producer.cnft(
            &mut art,
            KEY_C,
            "list",
            json!({"token_id": token_id, "price_ants": 2_000_000}),
        );
        producer.cnft(
            &mut art,
            KEY_D,
            "buy",
            json!({"token_id": token_id, "price_ants": 2_000_000}),
        );
        seal(
            &mut producer,
            "Creator NFT resale: proceeds and royalty",
            Vec::new(),
            &[&b, &c, &d],
        );

        producer.debit(&a, ANET);
        producer.move_units(WANET_SYMBOL, None, Some(&a), ANET);
        let wrapped = ChainEvent::new(WRAP_EVENT)
            .attr("wallet", &a)
            .attr("amount_ants", ANET);
        let request = json!({"wallet": a, "amount_ants": ANET});
        producer.dex(KEY_A, "dex_wrap", request, wrapped);
        seal(&mut producer, "wrap", Vec::new(), &[&b]);
        let (anet, units) = (ANET / 2, ANET / 2);
        let lp_units = dex::initial_lp_units(anet.into(), units.into()).unwrap();
        producer.debit(&a, anet);
        producer.move_units(WANET_SYMBOL, Some(&a), Some(&escrow), units);
        producer.pools.insert(
            "ANET-WANET".to_owned(),
            DexPool {
                pair_id: "ANET-WANET".to_owned(),
                token_symbol: WANET_SYMBOL.to_owned(),
                anet_reserve_ants: anet.into(),
                token_reserve_units: units.into(),
                total_lp_units: lp_units,
                fee_bps: 30,
                lp_positions: HashMap::from([(a.clone(), lp_units)]),
                updated_at: Utc::now(),
            },
        );
        let created = ChainEvent::new("PoolCreated")
            .attr("pair_id", "ANET-WANET")
            .attr("provider", &a)
            .attr("token_symbol", WANET_SYMBOL)
            .attr("anet_amount_ants", anet)
            .attr("token_amount_units", units)
            .attr("fee_bps", 30);
        // No fee in the request: the default.
        let request = json!({"provider": a, "token_symbol": WANET_SYMBOL, "anet_amount_ants": anet, "token_amount_units": units, "fee_bps": null});
        producer.dex(KEY_A, "dex_create_pool", request, created);
        seal(&mut producer, "DEX pool creation", Vec::new(), &[&b]);
        let swap_in = ANET / 10;
        let pool = producer.wanet_pool().clone();
        let (out, _, _) = dex::quote_amount_out(
            pool.anet_reserve_ants,
            pool.token_reserve_units,
            swap_in.into(),
            30,
        )
        .unwrap();
        producer.debit(&b, swap_in);
        producer.move_units(WANET_SYMBOL, Some(&escrow), Some(&b), out as u64);
        (
            producer.wanet_pool().anet_reserve_ants,
            producer.wanet_pool().token_reserve_units,
        ) = (
            pool.anet_reserve_ants + u128::from(swap_in),
            pool.token_reserve_units - out,
        );
        let swapped = ChainEvent::new("SwapExecuted")
            .attr("pair_id", "ANET-WANET")
            .attr("trader", &b)
            .attr("direction", "ANET->WANET")
            .attr("amount_in", swap_in)
            .attr("amount_out", out);
        let request = json!({"trader": b, "token_symbol": WANET_SYMBOL, "amount_in": swap_in, "anet_to_token": true, "min_amount_out": null, "deadline_block": null});
        producer.dex(KEY_B, "dex_swap", request, swapped);
        seal(&mut producer, "DEX swap of ANET", Vec::new(), &[&b]);
        let pool = producer.wanet_pool().clone();
        let added = ANET / 10;
        let required =
            (u128::from(added) * pool.token_reserve_units / pool.anet_reserve_ants) as u64;
        let minted = (u128::from(added) * pool.total_lp_units / pool.anet_reserve_ants)
            .min(u128::from(required) * pool.total_lp_units / pool.token_reserve_units);
        producer.debit(&a, added);
        producer.move_units(WANET_SYMBOL, Some(&a), Some(&escrow), required);
        let next = producer.wanet_pool();
        next.anet_reserve_ants += u128::from(added);
        next.token_reserve_units += u128::from(required);
        next.total_lp_units += minted;
        *next.lp_positions.get_mut(&a).unwrap() += minted;
        let liquidity = ChainEvent::new("LiquidityAdded")
            .attr("pair_id", "ANET-WANET")
            .attr("provider", &a)
            .attr("lp_minted", minted)
            .attr("anet_amount_ants", added)
            .attr("token_amount_units", required);
        let request = json!({"provider": a, "token_symbol": WANET_SYMBOL, "anet_amount_ants": added, "token_amount_units": required});
        producer.dex(KEY_A, "dex_add_liquidity", request, liquidity);
        seal(&mut producer, "DEX liquidity added", Vec::new(), &[&b]);
        let pool = producer.wanet_pool().clone();
        let back = out as u64 / 2;
        let (anet_out, _, _) = dex::quote_amount_out(
            pool.token_reserve_units,
            pool.anet_reserve_ants,
            back.into(),
            30,
        )
        .unwrap();
        producer.move_units(WANET_SYMBOL, Some(&b), Some(&escrow), back);
        producer.credit(&b, anet_out as u64);
        (
            producer.wanet_pool().anet_reserve_ants,
            producer.wanet_pool().token_reserve_units,
        ) = (
            pool.anet_reserve_ants - anet_out,
            pool.token_reserve_units + u128::from(back),
        );
        let swapped = ChainEvent::new("SwapExecuted")
            .attr("pair_id", "ANET-WANET")
            .attr("trader", &b)
            .attr("direction", "WANET->ANET")
            .attr("amount_in", back)
            .attr("amount_out", anet_out);
        // Amounts signed as decimal strings, with the trader's limits.
        let request = json!({"trader": b, "token_symbol": WANET_SYMBOL, "amount_in": back.to_string(), "anet_to_token": false, "min_amount_out": anet_out.to_string(), "deadline_block": producer.height});
        producer.dex(KEY_B, "dex_swap", request, swapped);
        seal(&mut producer, "DEX swap into ANET", Vec::new(), &[&b]);
        let pool = producer.wanet_pool().clone();
        let burned = pool.lp_positions[&a] / 2;
        let anet_out = (burned * pool.anet_reserve_ants / pool.total_lp_units) as u64;
        let units_out = (burned * pool.token_reserve_units / pool.total_lp_units) as u64;
        producer.credit(&a, anet_out);
        producer.move_units(WANET_SYMBOL, Some(&escrow), Some(&a), units_out);
        let next = producer.wanet_pool();
        next.anet_reserve_ants -= u128::from(anet_out);
        next.token_reserve_units -= u128::from(units_out);
        next.total_lp_units -= burned;
        *next.lp_positions.get_mut(&a).unwrap() -= burned;
        let removed = ChainEvent::new("LiquidityRemoved")
            .attr("pair_id", "ANET-WANET")
            .attr("provider", &a)
            .attr("lp_burned", burned)
            .attr("anet_amount_ants", anet_out)
            .attr("token_amount_units", units_out);
        let request =
            json!({"provider": a, "token_symbol": WANET_SYMBOL, "lp_units": burned.to_string()});
        producer.dex(KEY_A, "dex_remove_liquidity", request, removed);
        seal(&mut producer, "DEX liquidity removed", Vec::new(), &[&b]);
        let held = producer.tokens[WANET_SYMBOL].balances[&b];
        producer.move_units(WANET_SYMBOL, Some(&b), None, held);
        producer.credit(&b, held);
        let unwrapped = ChainEvent::new(UNWRAP_EVENT)
            .attr("wallet", &b)
            .attr("amount_ants", held);
        let request = json!({"wallet": b, "amount_units": held});
        producer.dex(KEY_B, "dex_unwrap", request, unwrapped);
        seal(&mut producer, "unwrap", Vec::new(), &[&b]);

        // A signed ANRC-20 token in a pool: its balances are attributed too.
        let create = json!({"symbol": "TKN", "name": "TKN token", "decimals": 8, "initial_supply": "1000", "mintable": false});
        let auth = producer.sign(KEY_C, "anrc20_create", create);
        let created = state::sealed_token_event("create", "TKN", "MINT", &c, 1_000, &auth).unwrap();
        producer.tokens.insert(
            "TKN".to_owned(),
            Anrc20Token {
                symbol: "TKN".to_owned(),
                name: "TKN token".to_owned(),
                decimals: 8,
                total_supply: 1_000,
                owner: c.clone(),
                mintable: false,
                balances: HashMap::from([(c.clone(), 1_000)]),
            },
        );
        producer.paid(&auth, "anrc20_create", created);
        seal(&mut producer, "ANRC-20 token creation", Vec::new(), &[&b]);
        let tkn_escrow = dex_pool_escrow_account("ANET-TKN");
        let lp_units = dex::initial_lp_units(1_000_000, 500).unwrap();
        producer.debit(&c, 1_000_000);
        producer.move_units("TKN", Some(&c), Some(&tkn_escrow), 500);
        producer.pools.insert(
            "ANET-TKN".to_owned(),
            DexPool {
                pair_id: "ANET-TKN".to_owned(),
                token_symbol: "TKN".to_owned(),
                anet_reserve_ants: 1_000_000,
                token_reserve_units: 500,
                total_lp_units: lp_units,
                fee_bps: 100,
                lp_positions: HashMap::from([(c.clone(), lp_units)]),
                updated_at: Utc::now(),
            },
        );
        let pooled = ChainEvent::new("PoolCreated")
            .attr("pair_id", "ANET-TKN")
            .attr("provider", &c)
            .attr("token_symbol", "TKN")
            .attr("anet_amount_ants", 1_000_000)
            .attr("token_amount_units", 500)
            .attr("fee_bps", 100);
        let request = json!({"provider": c, "token_symbol": "TKN", "anet_amount_ants": "1000000", "token_amount_units": 500, "fee_bps": 100});
        producer.dex(KEY_C, "dex_create_pool", request, pooled);
        seal(
            &mut producer,
            "DEX pool of an ANRC-20 token",
            Vec::new(),
            &[&b],
        );
        let send = json!({"to": d, "symbol": "TKN", "amount": 100});
        let auth = producer.sign(KEY_C, "anrc20_transfer", send);
        let sent = state::sealed_token_event("transfer", "TKN", &c, &d, 100, &auth).unwrap();
        producer.move_units("TKN", Some(&c), Some(&d), 100);
        producer.paid(&auth, "anrc20_transfer", sent);
        seal(
            &mut producer,
            "signed transfer of a pooled token",
            Vec::new(),
            &[&b],
        );

        for (position, (name, block)) in (1_u64..).zip(&blocks) {
            let before = |address: &str| ledger.account(address).cloned();
            let mut variants = vec![(
                "1 ANTS from A to B".to_owned(),
                shifted(block, &before, &a, &b),
            )];
            for (address, account) in &block.account_state_changes {
                for delta in [1, -1] {
                    let Some(ants) = account.ants_balance.checked_add_signed(delta) else {
                        continue;
                    };
                    let mut tampered = block.clone();
                    tampered
                        .account_state_changes
                        .get_mut(address)
                        .unwrap()
                        .ants_balance = ants;
                    variants.push((format!("{address} {delta:+} ANTS"), tampered));
                }
            }
            for (pair_id, pool) in &block.dex_pools {
                let mut tampered = block.clone();
                tampered
                    .dex_pools
                    .get_mut(pair_id)
                    .unwrap()
                    .anet_reserve_ants = pool.anet_reserve_ants + 1;
                variants.push((format!("{pair_id} +1 ANTS"), tampered));
            }
            let pooled = block
                .dex_pools
                .values()
                .map(|pool| pool.token_symbol.as_str());
            for symbol in pooled.chain([WANET_SYMBOL]) {
                let Some(token) = block.token_registry.get(symbol) else {
                    continue;
                };
                let mut holders = token.balances.iter().filter(|(_, units)| **units > 0);
                if let (Some((from, _)), Some((to, _))) = (holders.next(), holders.next()) {
                    let mut tampered = block.clone();
                    let balances = &mut tampered.token_registry.get_mut(symbol).unwrap().balances;
                    *balances.get_mut(from).unwrap() -= 1;
                    *balances.get_mut(to).unwrap() += 1;
                    variants.push((format!("1 {symbol} from {from} to {to}"), tampered));
                }
            }
            for (what, tampered) in variants {
                let error = rejected(&ledger, position, &tampered);
                assert!(
                    error.contains("breaks the AIP-4 attribution rule"),
                    "{name}, {what}: {error}"
                );
            }
            ledger
                .apply(position, block)
                .unwrap_or_else(|error| panic!("{name}: {error:#}"));
        }

        let reserve = &blocks[0].1.account_state_changes[SYSTEM_FEE_RESERVE_ADDRESS];
        assert_eq!(
            (blocks[0].1.fee_per_miner, reserve.ants_balance),
            (16_666, 2),
            "the rounding goes to the fee reserve"
        );
        assert_eq!(
            ledger.account(&b).map(|b| b.ants_balance),
            producer.sealed.get(&b).map(|b| b.ants_balance)
        );
        assert_eq!(ledger.report().creator_nft_ops_verified, 5);
        assert_eq!(ledger.report().domain_ops_verified, 8);
    }

    /// AIP-2: locked coins that pay a fee keep their unlock times in the
    /// miners' shares, and the rounding goes to the fee reserve. Both rules
    /// hold together, and a share moved by 1 ANTS breaks AIP-4.
    #[test]
    fn locked_fee_shares_are_attributed_with_aip2() {
        let chain = vesting::TEST_CHAIN;
        let (a, c, v1, v2) = (wallet(KEY_A), wallet(KEY_C), wallet(KEY_B), wallet(KEY_D));
        let mut producer = Producer::new(chain);
        producer.activate(&a, 1_000, CREDIT);
        for (validator, sessions) in [(&c, 1_200), (&v1, 1_000), (&v2, 1_000)] {
            producer.account(validator).sessions = sessions;
        }
        let mut ledger = LedgerVerifier::new(chain).with_aip4_height(Some(vesting::TEST_HEIGHT));
        ledger
            .apply(0, &producer.seal(Vec::new(), Vec::new()))
            .unwrap();
        // All of A's coins are still vesting; the 25,001 ANTS fee is split
        // 12,500 + 12,500 + 1 for the reserve.
        producer.height = vesting::TEST_HEIGHT;
        let pay = sign_transfer_for_test(KEY_A, &c, 1_000_000, 25_001, 1, chain);
        let block = producer.seal(vec![pay], vec![v1.clone(), v2.clone()]);

        let before = |address: &str| ledger.account(address).cloned();
        for (from, to) in [(&*v1, &*v2), (&v2, SYSTEM_FEE_RESERVE_ADDRESS), (&c, &v1)] {
            let error = rejected(&ledger, 1, &shifted(&block, &before, from, to));
            assert!(
                error.contains("breaks the AIP-4 attribution rule"),
                "{error}"
            );
        }
        ledger
            .apply(1, &block)
            .expect("honest under AIP-2 and AIP-4");
        let locked = |address: &str| {
            ledger
                .unlocks(address, 0, u64::MAX)
                .map(|unlocks| vesting::sum(&unlocks))
        };
        assert_eq!(
            (locked(&v1), locked(&v2), locked(SYSTEM_FEE_RESERVE_ADDRESS)),
            (Some(12_500), Some(12_500), Some(1)),
            "the fee keeps A's lock, the rounding included"
        );
        assert_eq!(
            ledger
                .account(SYSTEM_FEE_RESERVE_ADDRESS)
                .map(|reserve| reserve.ants_balance),
            Some(1)
        );
    }

    /// Random honest histories (transfers, fee splits with rounding,
    /// activation credits and exports in one block) always pass; 1 ANTS
    /// moved between two accounts, which conserves supply, passes the other
    /// rules and is caught only by AIP-4.
    #[test]
    fn random_honest_histories_pass_and_one_ants_moved_without_an_operation_is_caught() {
        let chain = "anet-aip4-test";
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound.max(1)
        };
        let keys = [KEY_A, KEY_B, KEY_C, KEY_D];
        let wallets: Vec<String> = keys.iter().map(|key| wallet(key)).collect();
        let mut sessions = [1_000_u64; 4];
        let mut nonces = [0_u64; 4];
        let mut producer = Producer::new(chain);
        let mut ledger = LedgerVerifier::new(chain).with_aip4_height(Some(0));
        let mut before_aip4 = LedgerVerifier::new(chain);
        let mut checked = 0;
        for position in 0..300_u64 {
            for (index, wallet) in wallets.iter().enumerate() {
                if position == 0 || random(4) == 0 {
                    sessions[index] += 40;
                    producer.activate(wallet, sessions[index], random(40) * LAUNCH_REWARD_ANTS);
                }
            }
            // Followers replay transfers from the sealed balances, the producer
            // after the block's other operations: fund them from both.
            let balance = |producer: &Producer, index: usize| {
                let ants = |accounts: &HashMap<String, AccountState>| {
                    accounts
                        .get(&wallets[index])
                        .map_or(0, |account| account.ants_balance)
                };
                ants(&producer.accounts).min(ants(&producer.sealed))
            };
            if random(5) == 0 {
                let index = random(4) as usize;
                let amount = random(balance(&producer, index) / 2);
                if amount > 0 {
                    producer.debit(&wallets[index], amount);
                    let request = json!({"sender": wallets[index], "dst_chain_id": 56, "dst_recipient": format!("0x{}", "cd".repeat(20)), "amount_ants": amount});
                    let auth = producer.sign(keys[index], "portal_lock", request);
                    producer.events.push(
                        ChainEvent::new("NativeBurned")
                            .attr("address", &wallets[index])
                            .attr("amount_ants", amount)
                            .attr("reason", "export")
                            .attr("auth", sealed(&auth)),
                    );
                }
            }
            let mut balances: Vec<u64> = (0..4).map(|index| balance(&producer, index)).collect();
            let mut transactions = Vec::new();
            for _ in 0..random(6) {
                let (from, to) = (random(4) as usize, random(4) as usize);
                let fee = 1_000 + random(4_000);
                let amount = 1 + random(balances[from] / 3);
                if from == to || balances[from] < amount + fee {
                    continue;
                }
                nonces[from] += 1;
                transactions.push(sign_transfer_for_test(
                    keys[from],
                    &wallets[to],
                    amount,
                    fee,
                    nonces[from],
                    chain,
                ));
                balances[from] -= amount + fee;
                balances[to] += amount;
            }
            let miners = wallets.iter().filter(|_| random(2) == 0).cloned().collect();
            let block = producer.seal(transactions, miners);

            let mut listed: Vec<&String> =
                block.account_state_changes.keys().chain(&wallets).collect();
            listed.sort();
            listed.dedup();
            let (from, to) = (
                listed[random(listed.len() as u64) as usize],
                &wallets[random(4) as usize],
            );
            let after = block
                .account_state_changes
                .get(from)
                .or_else(|| ledger.account(from))
                .map_or(0, |account| account.ants_balance);
            if from != to && after > 0 {
                let tampered = shifted(
                    &block,
                    &|address| ledger.account(address).cloned(),
                    from,
                    to,
                );
                let error = rejected(&ledger, position, &tampered);
                assert!(
                    error.contains("breaks the AIP-4 attribution rule"),
                    "{error}"
                );
                before_aip4
                    .clone_for_test()
                    .apply(position, &tampered)
                    .expect("without AIP-4 only the supply is checked");
                checked += 1;
            }
            ledger
                .apply(position, &block)
                .unwrap_or_else(|error| panic!("honest block {position}: {error:#}"));
            before_aip4.apply(position, &block).unwrap();
        }
        assert!(checked > 100, "{checked}");
        assert_eq!(
            ledger.report().native_supply_ants,
            before_aip4.report().native_supply_ants
        );
    }

    /// A DEX record whose balances and reserves agree is still rejected when
    /// it does not follow the pool's own math. Mainnet block 19,584: a swap
    /// of 10,000,000 ANTS into the ANET/WANET pool paid 9,066,108 WANET.
    #[test]
    fn dex_records_follow_the_pools_own_math() {
        let chain = "anet-aip4-test";
        let (t, other) = (wallet(KEY_A), wallet(KEY_B));
        let escrow = dex_pool_escrow_account("ANET-WANET");
        let mut producer = Producer::new(chain);
        producer.activate(&t, 1_000, CREDIT);
        producer.activate(&other, 1_000, CREDIT);
        let mut ledger = LedgerVerifier::new(chain).with_aip4_height(Some(2));
        ledger
            .apply(0, &producer.seal(Vec::new(), Vec::new()))
            .unwrap();
        // Below the activation height, without records: T wraps 1 ANET and
        // pools it with 1 ANET; another wallet wraps 5 ANTS.
        producer.debit(&t, 2 * ANET);
        producer.move_units(WANET_SYMBOL, None, Some(&escrow), ANET);
        producer.debit(&other, 5);
        producer.move_units(WANET_SYMBOL, None, Some(&other), 5);
        let pool = DexPool {
            pair_id: "ANET-WANET".to_owned(),
            token_symbol: WANET_SYMBOL.to_owned(),
            anet_reserve_ants: ANET.into(),
            token_reserve_units: ANET.into(),
            total_lp_units: ANET.into(),
            fee_bps: 30,
            lp_positions: HashMap::from([(t.clone(), u128::from(ANET))]),
            updated_at: Utc::now(),
        };
        producer.pools.insert(pool.pair_id.clone(), pool);
        ledger
            .apply(1, &producer.seal(Vec::new(), Vec::new()))
            .unwrap();

        let swap = |producer: &mut Producer, paid: u64| {
            let mut producer = std::mem::replace(producer, Producer::new(chain));
            producer.debit(&t, 10_000_000);
            producer.move_units(WANET_SYMBOL, Some(&escrow), Some(&t), paid);
            let pool = producer.wanet_pool();
            pool.anet_reserve_ants += 10_000_000;
            pool.token_reserve_units -= u128::from(paid);
            let request = json!({"trader": t, "token_symbol": WANET_SYMBOL, "amount_in": 10_000_000, "anet_to_token": true, "min_amount_out": null, "deadline_block": null});
            let auth = producer.sign(KEY_A, "dex_swap", request);
            producer.events.push(
                ChainEvent::new("SwapExecuted")
                    .attr("pair_id", "ANET-WANET")
                    .attr("trader", &t)
                    .attr("direction", "ANET->WANET")
                    .attr("amount_in", 10_000_000)
                    .attr("amount_out", paid)
                    .attr("auth", sealed(&auth)),
            );
            producer.seal(Vec::new(), Vec::new())
        };
        let honest = swap(&mut producer.clone(), 9_066_108);
        assert_eq!(
            honest.dex_pools["ANET-WANET"].token_reserve_units,
            90_933_892
        );
        let error = rejected(&ledger, 2, &swap(&mut producer.clone(), 9_066_109));
        assert!(error.contains("pays 9066108, not 9066109"), "{error}");

        // Phantom tokens: the pool's reserve and the trader's WANET agree,
        // but another holder pays.
        let mut phantom = honest.clone();
        let balances = &mut phantom
            .token_registry
            .get_mut(WANET_SYMBOL)
            .unwrap()
            .balances;
        *balances.get_mut(&escrow).unwrap() += 5;
        *balances.get_mut(&other).unwrap() -= 5;
        let error = rejected(&ledger, 2, &phantom);
        assert!(error.contains("WANET after the block"), "{error}");
        ledger.apply(2, &honest).expect("the producer's swap");
    }

    #[test]
    fn records_that_cannot_be_attributed_are_rejected() {
        let chain = fee::TEST_CHAIN;
        let (a, b, legacy) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
        let mut producer = Producer::new(chain);
        producer.activate(&a, 1_000, CREDIT);
        producer.activate(&b, 1_000, CREDIT);
        producer.activate(&legacy, 1_000, CREDIT);
        let mut ledger = LedgerVerifier::new(chain).with_aip4_height(Some(fee::TEST_HEIGHT));
        ledger
            .apply(0, &producer.seal(Vec::new(), Vec::new()))
            .unwrap();
        producer.height = fee::TEST_HEIGHT;
        let fails = |build: &dyn Fn(&mut Producer), expected: &str| {
            let mut producer = producer.clone();
            build(&mut producer);
            let block = producer.seal(Vec::new(), vec![b.clone()]);
            let error = rejected(&ledger, 1, &block);
            assert!(error.contains(expected), "{expected}: {error}");
        };

        // A network fee with no operation of its route, and an operation
        // without its fee.
        fails(
            &|producer| {
                let auth = producer.sign(KEY_A, "dex_swap", json!({}));
                producer.debit(&a, FEE);
                producer.events.push(fee::event(&a, "dex_swap", &auth));
            },
            &format!("{a} pays a network fee for dex_swap without such an operation"),
        );
        fails(
            &|producer| {
                producer.debit(&a, ANET);
                producer.move_units(WANET_SYMBOL, None, Some(&a), ANET);
                let auth =
                    producer.sign(KEY_A, "dex_wrap", json!({"wallet": a, "amount_ants": ANET}));
                producer.events.push(
                    ChainEvent::new(WRAP_EVENT)
                        .attr("wallet", &a)
                        .attr("amount_ants", ANET)
                        .attr("auth", sealed(&auth)),
                );
            },
            &format!("{a} seals a dex_wrap operation without its network fee"),
        );
        // A clawback from a wallet with 1,000 sessions.
        fails(
            &|producer| {
                let account = producer.account(&a);
                (
                    account.ants_balance,
                    account.activated_ants,
                    account.total_activated_ants,
                ) = (0, 0, 0);
                producer.events.push(
                    ChainEvent::new("SessionActivationClawback")
                        .attr("address", &a)
                        .attr("sessions", 1_000)
                        .attr("removed_ants", CREDIT)
                        .attr("eligible", false),
                );
            },
            "which holds 1000 sessions",
        );
        // An activation receipt that does not state the wallet's real total.
        fails(
            &|producer| {
                producer.activate(&a, 1_100, 100);
                let receipt = producer.events.last_mut().unwrap();
                receipt
                    .attributes
                    .insert("total_activated_ants".into(), "100".into());
            },
            &format!("the activation receipt of {a} states 100 ANTS activated in total"),
        );
        // A token record without its signed authorization.
        fails(
            &|producer| {
                producer.events.push(
                    ChainEvent::new("TokenTransferred")
                        .attr("symbol", "TKN")
                        .attr("from", &a)
                        .attr("to", &b)
                        .attr("amount", 1),
                );
            },
            "a TKN token record without a signed ANRC-20 authorization",
        );
        // A wallet migration, whose reveal no follower can check.
        fails(
            &|producer| {
                let moved = producer.accounts.remove(&legacy).unwrap();
                producer.accounts.insert(
                    legacy.clone(),
                    AccountState {
                        ants_balance: 0,
                        activated_ants: 0,
                        ..moved.clone()
                    },
                );
                producer.account(&b).ants_balance += moved.ants_balance;
                producer.events.push(
                    ChainEvent::new(vesting::WALLET_MIGRATION_EVENT)
                        .attr("legacy", &legacy)
                        .attr("secp", &b),
                );
            },
            "wallet migrations are retired from the AIP-4 height",
        );
    }

    /// `block` seals one DEX or export record with the signed request of
    /// `key`. The follower rejects it without the request, signed by another
    /// wallet, on another chain, with each of `mismatches` in the signed
    /// payload, and, once the wallet has sealed a request of that route, with
    /// the previous nonce; then it accepts the block.
    fn requested(
        ledger: &mut LedgerVerifier,
        position: u64,
        block: &Block,
        key: &str,
        mismatches: &[(&str, Value)],
    ) {
        let auth: SignedActionAuthorization =
            serde_json::from_str(&block.events[0].attributes["auth"]).unwrap();
        let route = super::request_route(&block.events[0], &auth).unwrap();
        let resign = |key: &str, nonce: u64, chain: &str, payload: &Value| {
            let signed =
                sign_action_for_test(key, route, nonce, auth.timestamp, chain, payload.clone());
            Some(signed)
        };
        let with = |auth: Option<SignedActionAuthorization>| {
            let mut block = block.clone();
            let attributes = &mut block.events[0].attributes;
            match auth {
                Some(auth) => attributes.insert("auth".to_owned(), sealed(&auth)),
                None => attributes.remove("auth"),
            };
            block
        };
        let (nonce, chain, payload) = (auth.nonce, auth.chain_id.as_str(), &auth.payload);
        let mut variants = vec![
            (
                "without its request",
                with(None),
                "without the wallet's signed request".to_owned(),
            ),
            (
                "signed by another wallet",
                with(resign(KEY_D, nonce, chain, payload)),
                format!("seals a request signed by {}", wallet(KEY_D)),
            ),
            (
                "on another chain",
                with(resign(key, nonce, "anet-other-chain", payload)),
                "action chain_id does not match this node".to_owned(),
            ),
        ];
        for (field, value) in mismatches {
            let mut other = payload.clone();
            other[*field] = value.clone();
            variants.push((
                *field,
                with(resign(key, nonce, chain, &other)),
                "does not match the request".to_owned(),
            ));
        }
        if nonce > 1 {
            variants.push((
                "with the nonce of its previous request",
                with(resign(key, nonce - 1, chain, payload)),
                format!(
                    "{route} authorization nonce {} of {} was already used",
                    nonce - 1,
                    auth.wallet
                ),
            ));
        }
        for (what, tampered, expected) in variants {
            let error = rejected(ledger, position, &tampered);
            assert!(
                error.contains("breaks the AIP-4 attribution rule") && error.contains(&expected),
                "{route} {what}: {error}"
            );
        }
        ledger
            .apply(position, block)
            .unwrap_or_else(|error| panic!("{route}: {error:#}"));
    }

    /// From the activation height every DEX, wrap, unwrap and export record
    /// carries the wallet's signed request (`docs/aips/aip-4.md` R6): each
    /// kind passes, twice, and is rejected when its request is missing,
    /// signed by another wallet or for another chain, does not match what the
    /// record does or reuses a nonce. Below the height none is needed.
    #[test]
    fn dex_and_export_records_carry_the_wallets_signed_request() {
        let chain = fee::TEST_CHAIN;
        let (a, b, c) = (wallet(KEY_A), wallet(KEY_B), wallet(KEY_C));
        let mut producer = Producer::new(chain);
        for wallet in [&a, &b, &c] {
            producer.activate(wallet, 1_000, CREDIT);
        }
        let height = fee::TEST_HEIGHT + 1;
        let mut ledger = LedgerVerifier::new(chain).with_aip4_height(Some(height));
        ledger
            .apply(0, &producer.seal(Vec::new(), Vec::new()))
            .unwrap();
        producer.height = height - 1;
        producer.wrap(KEY_C, ANET);
        let mut below = producer.seal(Vec::new(), vec![b.clone()]);
        below.events[0].attributes.remove("auth");
        ledger
            .apply(1, &below)
            .expect("below the activation height a record needs no signed request");

        let mut position = 1;
        let mut seal = |producer: &mut Producer| {
            position += 1;
            (position, producer.seal(Vec::new(), vec![b.clone()]))
        };
        let other = |value: u64| json!(value + 1);
        producer.wrap(KEY_A, 3 * ANET);
        let (at, block) = seal(&mut producer);
        requested(
            &mut ledger,
            at,
            &block,
            KEY_A,
            &[("amount_ants", other(3 * ANET))],
        );
        producer.wrap(KEY_A, ANET);
        let (at, block) = seal(&mut producer);
        requested(
            &mut ledger,
            at,
            &block,
            KEY_A,
            &[("amount_ants", other(ANET))],
        );

        producer.create_pool(KEY_A, ANET, ANET, None);
        let (at, block) = seal(&mut producer);
        let mismatches = [
            ("anet_amount_ants", other(ANET)),
            ("token_amount_units", other(ANET)),
            ("fee_bps", json!(dex::DEFAULT_FEE_BPS + 1)),
        ];
        requested(&mut ledger, at, &block, KEY_A, &mismatches);
        for _ in 0..2 {
            let units = producer.add_liquidity(KEY_A, ANET / 10);
            let (at, block) = seal(&mut producer);
            let mismatches = [
                ("token_symbol", json!("TKN")),
                ("token_amount_units", other(units)),
            ];
            requested(&mut ledger, at, &block, KEY_A, &mismatches);
        }

        let out = producer.swap(KEY_B, ANET / 10, true, [Value::Null, Value::Null]);
        let (at, block) = seal(&mut producer);
        let mismatches = [
            ("amount_in", other(ANET / 10)),
            ("anet_to_token", json!(false)),
        ];
        requested(&mut ledger, at, &block, KEY_B, &mismatches);
        // The trader's limits, the minimum signed as a decimal string.
        let deadline = producer.height;
        let back = producer.swap(KEY_B, out / 2, false, [json!("1"), json!(deadline)]);
        let (at, block) = seal(&mut producer);
        let mismatches = [
            ("min_amount_out", json!((back + 1).to_string())),
            ("deadline_block", json!(deadline - 1)),
        ];
        requested(&mut ledger, at, &block, KEY_B, &mismatches);

        // All of the pool's LP units in two parts; then the pool again.
        let held = producer.wanet_pool().lp_positions[&a];
        for part in [held / 3, held - held / 3] {
            producer.remove_liquidity(KEY_A, part);
            let (at, block) = seal(&mut producer);
            requested(
                &mut ledger,
                at,
                &block,
                KEY_A,
                &[("lp_units", json!((part + 1).to_string()))],
            );
        }
        assert!(producer.pools.is_empty());
        producer.create_pool(KEY_A, ANET, ANET, Some(100));
        let (at, block) = seal(&mut producer);
        requested(&mut ledger, at, &block, KEY_A, &[("fee_bps", Value::Null)]);

        let held = producer.tokens[WANET_SYMBOL].balances[&b];
        for units in [held / 2, held - held / 2] {
            producer.unwrap(KEY_B, units);
            let (at, block) = seal(&mut producer);
            requested(
                &mut ledger,
                at,
                &block,
                KEY_B,
                &[("amount_units", other(units))],
            );
        }
        for route in ["bridge_burn", "bridge_burn", "portal_lock", "portal_lock"] {
            producer.export(KEY_C, route, ANET);
            let (at, block) = seal(&mut producer);
            let mut mismatches = vec![("amount_ants", other(ANET))];
            if route == "bridge_burn" {
                mismatches.push(("bsc_recipient", json!(format!("0x{}", "cd".repeat(20)))));
            }
            requested(&mut ledger, at, &block, KEY_C, &mismatches);
        }
        assert_eq!(
            ledger.account(&c).map(|account| account.ants_balance),
            producer.sealed.get(&c).map(|account| account.ants_balance)
        );
    }

    /// The only miner pays a network fee and earns it back as its share: its
    /// balance does not change, but followers replay the share, so the
    /// producer lists the account (otherwise even 0.7.2 followers reject the
    /// block: its replay credits 25,000 ANTS no record debits).
    #[test]
    fn a_fee_share_that_offsets_a_network_fee_is_listed() {
        let (a, m) = (wallet(KEY_B), wallet(KEY_A));
        let mut producer = Producer::new(fee::TEST_CHAIN);
        producer.activate(&a, 1_000, CREDIT);
        let genesis = producer.seal(Vec::new(), Vec::new());
        producer.height = fee::TEST_HEIGHT;
        let pay = producer.transfer(KEY_B, &m, ANET);
        let funded = producer.seal(vec![pay], vec![a.clone()]);
        let create = json!({"symbol": "ZRO", "name": "ZRO token", "decimals": 8, "initial_supply": "5", "mintable": false});
        let auth = producer.sign(KEY_A, "anrc20_create", create);
        let created = state::sealed_token_event("create", "ZRO", "MINT", &m, 5, &auth).unwrap();
        producer.tokens.insert(
            "ZRO".to_owned(),
            Anrc20Token {
                symbol: "ZRO".to_owned(),
                name: "ZRO token".to_owned(),
                decimals: 8,
                total_supply: 5,
                owner: m.clone(),
                mintable: false,
                balances: HashMap::from([(m.clone(), 5)]),
            },
        );
        producer.paid(&auth, "anrc20_create", created);
        let block = producer.seal(Vec::new(), vec![m.clone()]);
        assert_eq!(
            block.account_state_changes[&m], producer.sealed[&m],
            "listed, unchanged"
        );
        let mut unlisted = block.clone();
        unlisted.account_state_changes.remove(&m);

        for aip4 in [None, Some(fee::TEST_HEIGHT)] {
            let mut ledger = LedgerVerifier::new(fee::TEST_CHAIN).with_aip4_height(aip4);
            ledger.apply(0, &genesis).unwrap();
            ledger.apply(1, &funded).unwrap();
            let error = rejected(&ledger, 2, &unlisted);
            assert!(
                error.contains(if aip4.is_some() {
                    "breaks the AIP-4 attribution rule"
                } else {
                    "creates 25000 ANTS of native ANET outside sealed mining activation"
                }),
                "{error}"
            );
            ledger.apply(2, &block).unwrap();
        }
    }

    /// AIP-4 rehearsal on a downloaded history (`docs/aips/aip-4.md` §6): the
    /// blocks that break the rule, the lowest activation height every later
    /// block passes, and the full follower rules from that height:
    /// `ANET_VERIFY_DIR=dir cargo test --release -- --ignored rehearse_aip4_on_downloaded_history`
    #[test]
    #[ignore]
    fn rehearse_aip4_on_downloaded_history() {
        let dir = std::env::var("ANET_VERIFY_DIR").expect("set ANET_VERIFY_DIR");
        let (head, blocks) = read_history(std::path::Path::new(&dir)).expect("downloaded history");

        // Whatever the activation height, a block passes or fails alike: the
        // rule reads only the block and the state before it.
        let rule = Rule::new(&head.chain_id).active_from(Some(0));
        let fees = crate::burn::Rule::new(&head.chain_id);
        let (mut accounts, mut pools, mut tokens) =
            (HashMap::new(), HashMap::new(), HashMap::new());
        let mut failing = Vec::new();
        for (position, block) in blocks.iter().enumerate() {
            let expected = rule.expect(block, &accounts, &pools, &tokens);
            state::replay_block_incremental(&mut accounts, block, &fees).expect("ledger replay");
            let attributed = expected.and_then(|expected| {
                expected.map_or(Ok(()), |expected| expected.verify(&accounts))
            });
            if let Err(error) = attributed {
                println!(
                    "position {position}, height {} ({}): {error:#}",
                    block.block_height,
                    block.block_event.as_deref().unwrap_or("no label")
                );
                failing.push(block.block_height);
            }
            pools = block.dex_pools.clone();
            tokens = block.token_registry.clone();
        }
        let lowest = failing.iter().max().map_or(0, |height| height + 1);
        println!(
            "{} of {} blocks break AIP-4; the lowest activation height every later block passes is {lowest}",
            failing.len(),
            blocks.len()
        );

        let verify = |height: u64| -> anyhow::Result<crate::ledger::LedgerReport> {
            let mut ledger = LedgerVerifier::new(&head.chain_id).with_aip4_height(Some(height));
            let (mut previous_hash, mut previous_end) = ("GENESIS".to_owned(), None);
            for (position, block) in blocks.iter().enumerate() {
                verify_block_against_prev(block, &previous_hash, previous_end, &head.chain_id)
                    .and_then(|_| ledger.apply(position as u64, block))
                    .with_context(|| format!("position {position}"))?;
                previous_hash = block.hash.clone();
                previous_end = Some(block.epoch_end);
            }
            Ok(ledger.report())
        };
        let report = verify(lowest).expect("every block from the lowest height passes");
        println!("with AIP-4 from height {lowest} every block verifies: {report:?}");
        if lowest > 0 {
            let error = verify(lowest - 1).expect_err("the last failing block is rejected");
            println!("with AIP-4 from height {}: {error:#}", lowest - 1);
        }
    }
}
