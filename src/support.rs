//! Support A Network (docs/support/SPEC.md): `anet-node support`. ANET Core is
//! free and every feature works without paying. A $1 lifetime supporter
//! credential or a Bitcoin donation gives recognition only. Only `become`,
//! `status` and `claim` use the payment service; nothing else in the node or
//! the wallet depends on it, and credentials are verified offline.

use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use qrcode::{render::unicode::Dense1x2, QrCode};
use secp256k1::{ecdsa::Signature, Message, PublicKey, Secp256k1};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::{wallet::group_digits, wallet_cli};

/// The official donation address (SPEC §1), Bitcoin mainnet. It is never
/// taken from configuration or from the payment service.
pub const OFFICIAL_BTC_ADDRESS: &str = "bc1qyzdee7vhlcu87calyc4e00ez8l5gh2778tjvn7";

/// Signing keys of the payment service whose credentials this build accepts
/// (compressed, 66 lowercase hex): the production key published at
/// `GET https://api.a-network.net/support/config` (`credential_keys`).
#[cfg(not(test))]
const TRUSTED_CREDENTIAL_KEYS: &[&str] =
    &["030b2e14fa72c4eb2655d24a8b8c8463f6857150c504e811867523a635b1797a3b"];
/// Tests trust only the TEST key of test-fixtures/support/credentials.json.
#[cfg(test)]
const TRUSTED_CREDENTIAL_KEYS: &[&str] =
    &["032d049b28183a868f3b52be997b8b7f39848eb6d4dd842c5641b3026ed2a0d3ad"];

const DEFAULT_API: &str = "https://api.a-network.net";
const TRANSPARENCY_URL: &str = "https://a-network.net/transparency/";
const FUND_URL: &str = "https://a-network.net/fund/";
const SATS_PER_BTC: u64 = 100_000_000;
const MAX_SATS: u64 = 21_000_000 * SATS_PER_BTC;
/// A $1 license never costs 0.01 BTC: a larger quote comes from a broken or
/// compromised service.
const MAX_SUPPORTER_SATS: u64 = 1_000_000;
const SUPPORTER: &str = "anet-supporter";
const RECEIPT: &str = "anet-donation-receipt";
const CODE_PREFIX: &str = "anet-supporter:";
const TOKEN_HEADER: &str = "x-support-token";
const TIMEOUT: Duration = Duration::from_secs(15);
const WELCOME: &str = concat!(
    "ANET Core is free. Optional ways to support development:\n",
    "  Continue for free      nothing to do\n",
    "  Become a supporter ($1)  anet-node support become\n",
    "  Donate Bitcoin         anet-node support donate\n",
    "  Maybe later            anet-node support",
);

#[derive(Debug, Args)]
pub struct Support {
    #[command(subcommand)]
    action: Option<Action>,
    /// Wallet directory; support data is kept in its support/ folder [env: ANET_WALLET_DIR] [default: ~/.anet/wallets, on Windows %APPDATA%\ANET\wallets]
    #[arg(long, global = true, value_name = "DIR")]
    wallet_dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Show the official Bitcoin donation address, a payment URI and its QR code (offline)
    Donate {
        /// Amount in satoshis
        #[arg(long, conflicts_with = "btc")]
        sats: Option<u64>,
        /// Amount in BTC, up to 8 decimals
        #[arg(long, value_name = "BTC")]
        btc: Option<String>,
    },
    /// Become a lifetime supporter for $1 in Bitcoin (recognition only)
    Become {
        /// Name for the supporter list: 1-32 letters, digits, spaces, '.', '_' or '-'
        #[arg(long)]
        name: Option<String>,
        /// Show the name and the month on the public supporter list
        #[arg(long)]
        public: bool,
        /// Payment service [env: ANET_SUPPORT_API] [default: https://api.a-network.net]
        #[arg(long, value_name = "URL")]
        api: Option<String>,
    },
    /// Payment history of this device; saves the supporter credential once issued
    Status {
        /// A saved request id [default: every request saved on this device]
        id: Option<String>,
        /// Payment service [default: the one that created the request]
        #[arg(long, value_name = "URL")]
        api: Option<String>,
    },
    /// Claim a payment of a different amount for a saved request
    Claim {
        /// The saved request id
        id: String,
        /// Bitcoin transaction id of the payment (64 hex characters)
        txid: String,
        /// Payment service [default: the one that created the request]
        #[arg(long, value_name = "URL")]
        api: Option<String>,
    },
    /// Verify a supporter credential offline and save it on this device
    Restore {
        /// Credential file, or its code that starts with anet-supporter:
        #[arg(value_name = "FILE|CODE")]
        credential: String,
    },
}

pub async fn run(support: Support) -> Result<()> {
    let Support { action, wallet_dir } = support;
    let dir = || -> Result<PathBuf> {
        Ok(wallet_cli::wallet_dir(wallet_dir.as_deref())?
            .path()
            .join("support"))
    };
    match action {
        None => overview(dir().ok().as_deref()),
        Some(Action::Donate { sats, btc }) => donate(donation(sats, btc.as_deref())?)?,
        Some(Action::Become { name, public, api }) => {
            let api = api
                .or_else(|| env::var("ANET_SUPPORT_API").ok())
                .filter(|api| !api.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_API.to_owned());
            become_supporter(&dir()?, &api, name.as_deref(), public).await?;
        }
        Some(Action::Status { id, api }) => status(&dir()?, id.as_deref(), api.as_deref()).await?,
        Some(Action::Claim { id, txid, api }) => claim(&dir()?, &id, &txid, api.as_deref()).await?,
        Some(Action::Restore { credential }) => restore(&dir()?, &credential)?,
    }
    Ok(())
}

/// After `wallet new` or `wallet restore`: the support options, once per
/// wallet directory and only on a terminal. It never asks anything, and
/// nothing here can fail the wallet command.
pub fn welcome(wallet_dir: &Path) {
    if first_welcome(&wallet_dir.join("support"), io::stdout().is_terminal()) {
        let _ = writeln!(io::stdout(), "\n{WELCOME}");
    }
}

/// True on a terminal the first time only: it leaves a marker behind.
fn first_welcome(dir: &Path, terminal: bool) -> bool {
    terminal
        && create_private_dir(dir).is_ok()
        && fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(".welcome-shown"))
            .is_ok()
}

fn overview(dir: Option<&Path>) {
    let program = wallet_cli::program();
    println!("ANET Core is free and open-source software: every feature works without paying.");
    println!();
    println!("Optional ways to support development:");
    println!("  Continue for free           nothing to do");
    println!("  Become a supporter ($1)     {program} support become [--name NAME] [--public]");
    println!(
        "                              once, for life; recognition only: no mining, validator,"
    );
    println!("                              governance or economic advantage");
    println!("  Donate Bitcoin              {program} support donate [--sats N | --btc X]");
    println!("  Restore supporter status    {program} support restore FILE|CODE");
    println!("  Payments from this device   {program} support status");
    println!();
    println!("Transparency: {TRANSPARENCY_URL}");
    println!("Support page: {FUND_URL}");
    let saved = dir.map(|dir| dir.join("supporter.json"));
    if let Some(path) = saved.filter(|path| path.exists()) {
        println!();
        match credential_from_file(&path).and_then(verify_supporter) {
            Ok(credential) => println!(
                "This device: lifetime supporter {} (verified)",
                field(&credential, "ref")
            ),
            Err(error) => println!(
                "This device: the credential in {} is not verified ({error})",
                path.display()
            ),
        }
    }
}

fn donate(sats: Option<u64>) -> Result<()> {
    let uri = bip21(sats, "A%20Network");
    println!("Official A Network donation address (Bitcoin mainnet):");
    println!("  {OFFICIAL_BTC_ADDRESS}");
    if let Some(sats) = sats {
        println!(
            "Amount: {} BTC ({} sats)",
            btc_amount(sats),
            group_digits(sats)
        );
    }
    println!("Payment URI:");
    println!("  {uri}");
    println!();
    println!("{}", qr(&uri)?);
    println!();
    println!("Bitcoin mainnet only. The sender pays the network fee.");
    println!("Donations are voluntary and not refundable. They buy no ANET and no privileges.");
    println!("Check the address against the release notes and {FUND_URL} before you pay.");
    Ok(())
}

/// The donation amount in satoshis, when one was given.
fn donation(sats: Option<u64>, btc: Option<&str>) -> Result<Option<u64>> {
    let sats = match (sats, btc) {
        (Some(sats), _) => sats,
        (None, Some(btc)) => parse_btc(btc)?,
        (None, None) => return Ok(None),
    };
    if sats == 0 {
        bail!("the amount must be greater than zero");
    }
    if sats > MAX_SATS {
        bail!("the amount is more than 21,000,000 BTC, all the bitcoin there will ever be");
    }
    Ok(Some(sats))
}

/// Satoshis from BTC with at most 8 decimals, in integer math only.
fn parse_btc(text: &str) -> Result<u64> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !is_digits(whole) || !is_digits(fraction) || fraction.len() > 8 {
        bail!("invalid BTC amount {text:?}: use digits with at most 8 decimals, like 0.0005");
    }
    let fraction: u64 = format!("{fraction:0<8}").parse()?;
    // Too large to count is more than all the bitcoin there will ever be.
    Ok(whole
        .parse::<u64>()
        .ok()
        .and_then(|whole| whole.checked_mul(SATS_PER_BTC))
        .and_then(|sats| sats.checked_add(fraction))
        .unwrap_or(u64::MAX))
}

/// BTC with up to 8 decimals and no trailing zeros: 1523 sats is 0.00001523.
fn btc_amount(sats: u64) -> String {
    let (whole, fraction) = (sats / SATS_PER_BTC, sats % SATS_PER_BTC);
    if fraction == 0 {
        return whole.to_string();
    }
    format!("{whole}.{fraction:08}")
        .trim_end_matches('0')
        .to_owned()
}

/// A BIP 21 URI that pays the official address; `label` is URI-encoded.
fn bip21(sats: Option<u64>, label: &str) -> String {
    let amount = sats
        .map(|sats| format!("amount={}&", btc_amount(sats)))
        .unwrap_or_default();
    format!("bitcoin:{OFFICIAL_BTC_ADDRESS}?{amount}label={label}")
}

/// `uri` as a terminal QR code, two rows of modules per line, drawn light on
/// dark as most terminals show text.
fn qr(uri: &str) -> Result<String> {
    let code = QrCode::new(uri).map_err(|error| anyhow!("cannot draw the QR code: {error}"))?;
    Ok(code
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .build())
}

/// The service's answer to a new supporter request (SPEC §5).
#[derive(Deserialize)]
struct Quote {
    id: String,
    token: String,
    address: String,
    amount_sats: u64,
    btc_usd: f64,
    expires_at: String,
}

/// A supporter request saved on this device; its token reads its status.
#[derive(Debug, Serialize, Deserialize)]
struct Request {
    id: String,
    token: String,
    amount_sats: u64,
    btc_usd: f64,
    expires_at: String,
    api: String,
    created_at: DateTime<Utc>,
}

/// Creates a supporter request, saves it and shows how to pay it. Nothing is
/// saved unless the service answered in full, with the official address.
async fn become_supporter(
    dir: &Path,
    api: &str,
    name: Option<&str>,
    public: bool,
) -> Result<String> {
    let mut body = json!({ "public": public });
    if let Some(name) = name {
        check_name(name)?;
        body["name"] = json!(name);
    }
    let service = Service::new(api)?;
    let answer = service
        .call(
            reqwest::Method::POST,
            "/support/supporter",
            None,
            Some(&body),
        )
        .await?;
    let quote = check_quote(answer, &service.api)?;
    let uri = bip21(Some(quote.amount_sats), "A%20Network%20supporter");
    let code = qr(&uri)?;
    let request = Request {
        id: quote.id,
        token: quote.token,
        amount_sats: quote.amount_sats,
        btc_usd: quote.btc_usd,
        expires_at: quote.expires_at,
        api: service.api,
        created_at: Utc::now(),
    };
    let path = request_path(dir, &request.id);
    write_private(
        &path,
        &format!("{}\n", serde_json::to_string_pretty(&request)?),
    )?;

    let sats = request.amount_sats;
    let usd = sats as f64 * request.btc_usd / SATS_PER_BTC as f64;
    println!(
        "Supporter request {} saved to {}",
        request.id,
        path.display()
    );
    println!(
        "Amount:      {} sats = {} BTC (about ${usd:.2} at ${} per BTC)",
        group_digits(sats),
        btc_amount(sats),
        group_digits(request.btc_usd.round() as u64)
    );
    println!("Address:     {OFFICIAL_BTC_ADDRESS} (official, Bitcoin mainnet)");
    println!("Payment URI: {uri}");
    println!();
    println!("{code}");
    println!();
    println!(
        "Pay exactly this amount before {}: the amount links the payment to this request.",
        expiry(&request.expires_at)
    );
    println!("The sender pays the network fee. Supporter status is recognition only: no mining,");
    println!("validator, governance or economic advantage.");
    println!(
        "next: {} support status {}",
        wallet_cli::program(),
        request.id
    );
    Ok(request.id)
}

/// The supporter name rule of the service: `^[A-Za-z0-9 ._-]{1,32}$`.
fn check_name(name: &str) -> Result<()> {
    let valid = (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" ._-".contains(&byte));
    if !valid {
        bail!(
            "{name:?} is not a supporter name: use 1-32 letters, digits, spaces, '.', '_' or '-'"
        );
    }
    Ok(())
}

/// The quote in the service's answer. Any address but the official one is
/// refused (SPEC §1): a payment to it would not reach A Network.
fn check_quote(answer: Value, api: &str) -> Result<Quote> {
    let unexpected =
        || anyhow!("the payment service {api} gave an unexpected answer; nothing was saved");
    let quote: Quote = serde_json::from_value(answer).map_err(|_| unexpected())?;
    if quote.address != OFFICIAL_BTC_ADDRESS {
        bail!(
            "SECURITY WARNING: the payment service {api} asked for payment to {}, which is not the \
             official A Network address {OFFICIAL_BTC_ADDRESS}. Do not pay it. Nothing was saved; \
             please report this to info@a-network.net.",
            quote.address
        );
    }
    let valid = is_request_id(&quote.id)
        && (1..=128).contains(&quote.token.len())
        && quote.token.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && (1..=MAX_SUPPORTER_SATS).contains(&quote.amount_sats)
        && quote.btc_usd.is_finite()
        && quote.btc_usd > 0.0;
    if !valid {
        return Err(unexpected());
    }
    Ok(quote)
}

/// Request ids name files on this device: 1-64 letters, digits, '-' or '_',
/// starting with a letter or digit.
fn is_request_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.starts_with(|first: char| first.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// An RFC 3339 time as `2026-12-11 03:51 UTC`; anything else as given.
fn expiry(time: &str) -> String {
    DateTime::parse_from_rfc3339(time)
        .map(|time| {
            time.with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string()
        })
        .unwrap_or_else(|_| time.to_owned())
}

/// The payment history of this device, or of one request. A credential in
/// an answer is saved only when it verifies.
async fn status(dir: &Path, id: Option<&str>, api: Option<&str>) -> Result<()> {
    let requests = match id {
        Some(id) => vec![load_request(dir, id)?],
        None => saved_requests(dir)?,
    };
    if requests.is_empty() {
        println!(
            "No supporter requests on this device. Start one with: {} support become",
            wallet_cli::program()
        );
    }
    for (index, request) in requests.iter().enumerate() {
        if index > 0 {
            println!();
        }
        let service = Service::new(api.unwrap_or(&request.api))?;
        let path = format!("/support/supporter/{}", request.id);
        let answer = service
            .call(reqwest::Method::GET, &path, Some(&request.token), None)
            .await?;
        show_status(dir, request, &answer)?;
    }
    Ok(())
}

fn show_status(dir: &Path, request: &Request, answer: &Value) -> Result<()> {
    let state = answer["status"].as_str().unwrap_or("unknown");
    let payments = answer["payments"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let expected = answer["amount_sats"]
        .as_u64()
        .unwrap_or(request.amount_sats);
    let received = answer["received_sats"].as_u64().unwrap_or_default();
    let required = answer["confirmations_required"].as_u64().unwrap_or(3);
    let confirmations = payments
        .iter()
        .filter_map(|payment| payment["confirmations"].as_u64())
        .min();
    println!(
        "Request:       {} (created {})",
        request.id,
        request.created_at.format("%Y-%m-%d %H:%M UTC")
    );
    println!("Status:        {state}");
    println!(
        "Received:      {} of {} sats",
        group_digits(received),
        group_digits(expected)
    );
    if let Some(confirmations) = confirmations {
        println!("Confirmations: {confirmations} of {required}");
    }
    match answer
        .get("credential")
        .filter(|credential| credential.is_object())
    {
        Some(credential) => match verify_supporter(credential.clone()) {
            Ok(credential) => {
                let path = save_credential(dir, &credential)?;
                println!(
                    "Credential:    {} (lifetime supporter), saved to {}",
                    field(&credential, "ref"),
                    path.display()
                );
                println!("Restore it on another device with:");
                println!(
                    "  {} support restore {}",
                    wallet_cli::program(),
                    credential_code(&credential)?
                );
            }
            Err(error) => eprintln!(
                "The service sent a credential that does not verify, so it was not saved: {error}"
            ),
        },
        None if matches!(state, "awaiting" | "underpaid" | "expired") => println!(
            "Paid a different amount? {} support claim {} TXID",
            wallet_cli::program(),
            request.id
        ),
        None => {}
    }
    Ok(())
}

async fn claim(dir: &Path, id: &str, txid: &str, api: Option<&str>) -> Result<()> {
    let txid = parse_txid(txid)?;
    let request = load_request(dir, id)?;
    let service = Service::new(api.unwrap_or(&request.api))?;
    let path = format!("/support/supporter/{}/claim", request.id);
    let body = json!({ "txid": txid });
    let answer = service
        .call(
            reqwest::Method::POST,
            &path,
            Some(&request.token),
            Some(&body),
        )
        .await?;
    println!("Claimed:       {txid} for request {}", request.id);
    if let Some(note) = answer["note"].as_str() {
        println!("Note:          {}", one_line(note));
    }
    println!(
        "next: {} support status {}",
        wallet_cli::program(),
        request.id
    );
    Ok(())
}

/// A Bitcoin transaction id: 64 hex characters.
fn parse_txid(text: &str) -> Result<String> {
    let txid = text.trim().to_ascii_lowercase();
    if !is_lower_hex(&txid, 64) {
        bail!("{text:?} is not a Bitcoin transaction id (64 hex characters)");
    }
    Ok(txid)
}

fn request_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("requests").join(format!("{id}.json"))
}

fn load_request(dir: &Path, id: &str) -> Result<Request> {
    let id = id.trim();
    if !is_request_id(id) {
        bail!("{id:?} is not a supporter request id");
    }
    let path = request_path(dir, id);
    let text = fs::read_to_string(&path).map_err(|_| {
        anyhow!(
            "no supporter request {id} on this device (`{} support status` lists them)",
            wallet_cli::program()
        )
    })?;
    serde_json::from_str(&text)
        .with_context(|| format!("{} is not a supporter request", path.display()))
}

/// Every request saved on this device, oldest first.
fn saved_requests(dir: &Path) -> Result<Vec<Request>> {
    let dir = dir.join("requests");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", dir.display())),
    };
    let mut requests = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let text = fs::read_to_string(&path)?;
            let request: Request = serde_json::from_str(&text)
                .with_context(|| format!("{} is not a supporter request", path.display()))?;
            requests.push(request);
        }
    }
    requests.sort_by_key(|request| request.created_at);
    Ok(requests)
}

/// Verifies a supporter credential offline and saves it on this device.
fn restore(dir: &Path, input: &str) -> Result<()> {
    let credential = credential_from_input(input)
        .and_then(verify_supporter)
        .map_err(|error| anyhow!("not restored: {error}"))?;
    let path = save_credential(dir, &credential)?;
    println!("Verified:  lifetime supporter");
    println!("Ref:       {}", field(&credential, "ref"));
    println!("Issued:    {}", field(&credential, "issued"));
    if let Some(name) = credential.get("name").and_then(Value::as_str) {
        println!("Name:      {name}");
    }
    println!("Saved:     {}", path.display());
    Ok(())
}

fn save_credential(dir: &Path, credential: &Map<String, Value>) -> Result<PathBuf> {
    let path = dir.join("supporter.json");
    write_private(
        &path,
        &format!("{}\n", serde_json::to_string_pretty(credential)?),
    )?;
    Ok(path)
}

/// A credential, not yet verified, from its code form or from a file.
fn credential_from_input(input: &str) -> Result<Value> {
    let input = input.trim();
    let Some(code) = input.strip_prefix(CODE_PREFIX) else {
        return credential_from_file(Path::new(input));
    };
    let json = URL_SAFE_NO_PAD
        .decode(code.trim_end_matches('='))
        .map_err(|_| anyhow!("bad format: the code is not base64url"))?;
    serde_json::from_slice(&json).map_err(|_| anyhow!("bad format: the code does not hold JSON"))
}

fn credential_from_file(path: &Path) -> Result<Value> {
    let json = fs::read(path).map_err(|error| {
        anyhow!(
            "bad format: {} is neither a code that starts with {CODE_PREFIX} nor a readable file ({error})",
            path.display()
        )
    })?;
    serde_json::from_slice(&json).map_err(|_| anyhow!("bad format: {} is not JSON", path.display()))
}

/// The code form (SPEC §4): `anet-supporter:` + base64url of the canonical JSON.
fn credential_code(credential: &Map<String, Value>) -> Result<String> {
    let json = canonical_json(credential, true)?;
    Ok(format!("{CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(json)))
}

/// A verified credential of type anet-supporter, not a donation receipt.
fn verify_supporter(credential: Value) -> Result<Map<String, Value>> {
    let credential = verify(credential)?;
    if field(&credential, "type") != SUPPORTER {
        bail!("bad format: a donation receipt, not a supporter credential");
    }
    Ok(credential)
}

fn verify(credential: Value) -> Result<Map<String, Value>> {
    verify_with(credential, TRUSTED_CREDENTIAL_KEYS)
}

/// Checks a credential or receipt offline (SPEC §4): its format, that its
/// `key` is one of `trusted`, and its signature over the canonical JSON of
/// every field but `sig`.
fn verify_with(credential: Value, trusted: &[&str]) -> Result<Map<String, Value>> {
    let Value::Object(credential) = credential else {
        bail!("bad format: a credential is a JSON object");
    };
    let text = |name: &str| credential.get(name).and_then(Value::as_str);
    if credential.get("v").and_then(Value::as_u64) != Some(1)
        || !matches!(text("type"), Some(SUPPORTER | RECEIPT))
        || ["ref", "issued", "network"]
            .into_iter()
            .any(|name| text(name).is_none())
    {
        bail!("bad format: not a version 1 supporter credential or donation receipt");
    }
    let key = text("key")
        .filter(|key| is_lower_hex(key, 66))
        .ok_or_else(|| anyhow!("bad format: key is not 66 lowercase hex characters"))?;
    let sig = text("sig")
        .filter(|sig| is_lower_hex(sig, 128))
        .ok_or_else(|| anyhow!("bad format: sig is not 128 lowercase hex characters"))?;
    let digest: [u8; 32] = Sha256::digest(canonical_json(&credential, false)?).into();
    if !trusted.contains(&key) {
        bail!("untrusted key: this build of ANET Core does not trust the signing key {key}");
    }
    let public_key = PublicKey::from_slice(&hex::decode(key)?)
        .map_err(|_| anyhow!("bad format: key is not a secp256k1 public key"))?;
    // libsecp256k1 accepts only low-S signatures, as SPEC §4 requires.
    let signature = Signature::from_compact(&hex::decode(sig)?)
        .map_err(|_| anyhow!("bad signature: sig is not an ECDSA signature"))?;
    Secp256k1::verification_only()
        .verify_ecdsa(&Message::from_digest(digest), &signature, &public_key)
        .map_err(|_| {
            anyhow!("bad signature: the credential was changed, or its key did not sign it")
        })?;
    Ok(credential)
}

/// Canonical JSON (SPEC §4): keys sorted by code point, no whitespace,
/// integers in decimal, `true`/`false` and JSON-escaped ASCII strings.
/// Without `sig` it is what the service signs.
fn canonical_json(credential: &Map<String, Value>, with_sig: bool) -> Result<String> {
    let mut fields: Vec<(&String, &Value)> = credential
        .iter()
        .filter(|(key, _)| with_sig || key.as_str() != "sig")
        .collect();
    fields.sort_by(|a, b| a.0.cmp(b.0));
    let mut members = Vec::with_capacity(fields.len());
    for (key, value) in fields {
        let value = match value {
            Value::String(text) if text.is_ascii() => serde_json::to_string(text)?,
            Value::Number(number) if number.is_u64() || number.is_i64() => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => bail!("bad format: {key:?} is not an ASCII string, an integer or a boolean"),
        };
        if !key.is_ascii() {
            bail!("bad format: {key:?} is not an ASCII field name");
        }
        members.push(format!("{}:{value}", serde_json::to_string(key)?));
    }
    Ok(format!("{{{}}}", members.join(",")))
}

fn is_lower_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn field<'a>(credential: &'a Map<String, Value>, name: &str) -> &'a str {
    credential
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Creates a directory, and its parents, that only this user can open.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Writes a file that only this user can read. It goes through a temporary
/// copy, so a failure never leaves a partial file.
fn write_private(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    create_private_dir(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let temporary = path.with_extension("tmp");
    let _ = fs::remove_file(&temporary);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error).with_context(|| format!("cannot write {}", path.display()));
    }
    Ok(())
}

/// The payment service (SPEC §5).
struct Service {
    api: String,
    http: reqwest::Client,
}

impl Service {
    fn new(api: &str) -> Result<Self> {
        let api = api.trim().trim_end_matches('/').to_owned();
        if !api.starts_with("https://") && !api.starts_with("http://") {
            bail!("the payment service URL must start with https:// or http:// (got {api})");
        }
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(concat!("anet-node/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { api, http })
    }

    /// The JSON answer, or a one-line error when the service cannot be
    /// reached, refuses, fails or does not answer with JSON.
    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut request = self.http.request(method, format!("{}{path}", self.api));
        if let Some(token) = token {
            request = request.header(TOKEN_HEADER, token);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .map_err(|error| self.unreachable(&error))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| self.unreachable(&error))?;
        if !status.is_success() {
            let why = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|body| body["error"].as_str().map(one_line))
                .map(|error| format!(": {error}"))
                .unwrap_or_default();
            bail!("the payment service {} answered {status}{why}", self.api);
        }
        serde_json::from_str(&text)
            .map_err(|_| anyhow!("the payment service {} did not answer with JSON", self.api))
    }

    fn unreachable(&self, error: &reqwest::Error) -> anyhow::Error {
        let why = if error.is_timeout() {
            format!("no answer within {} seconds", TIMEOUT.as_secs())
        } else {
            // The innermost cause says the most, like "Connection refused".
            let mut cause: &dyn std::error::Error = error;
            while let Some(source) = cause.source() {
                cause = source;
            }
            cause.to_string()
        };
        anyhow!(
            "cannot reach the payment service {} ({}); try again later",
            self.api,
            one_line(&why)
        )
    }
}

/// `text` on one line of at most 200 characters.
fn one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::Path as UrlPath,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use secp256k1::SecretKey;

    const TOKEN: &str = "5ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7";

    fn fixtures() -> Value {
        serde_json::from_str(include_str!("../test-fixtures/support/credentials.json")).unwrap()
    }

    /// A new directory under target/tmp, removed when dropped.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("tmp")
                .join(format!(
                    "support-{name}-{}-{}",
                    std::process::id(),
                    Utc::now().timestamp_nanos_opt().unwrap_or_default()
                ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn authorized(id: &str, headers: &HeaderMap) -> bool {
        id == "req-1"
            && headers
                .get(TOKEN_HEADER)
                .is_some_and(|token| token == TOKEN)
    }

    /// A local payment service that quotes `address` and issues the fixture
    /// supporter credential.
    async fn mock_service(address: &'static str) -> String {
        let credential = fixtures()["supporter"].clone();
        let app =
            Router::new()
                .route(
                    "/support/supporter",
                    post(move |Json(body): Json<Value>| async move {
                        if body != json!({ "name": "Test Supporter", "public": true }) {
                            let error = format!("unexpected request {body}");
                            return (StatusCode::BAD_REQUEST, Json(json!({ "error": error })));
                        }
                        let quote = json!({
                            "id": "req-1",
                            "token": TOKEN,
                            "address": address,
                            "amount_sats": 1523,
                            "btc_usd": 65_650.5,
                            "expires_at": "2026-12-11T03:51:12Z",
                            "bip21": "bitcoin:not-used",
                        });
                        (StatusCode::OK, Json(quote))
                    }),
                )
                .route(
                    "/support/supporter/:id",
                    get(move |UrlPath(id): UrlPath<String>, headers: HeaderMap| {
                        let credential = credential.clone();
                        async move {
                            if !authorized(&id, &headers) {
                                let error = json!({ "error": "unknown request or token" });
                                return (StatusCode::UNAUTHORIZED, Json(error));
                            }
                            let answer = json!({
                                "id": id,
                                "status": "confirmed",
                                "address": OFFICIAL_BTC_ADDRESS,
                                "amount_sats": 1523,
                                "amount_btc": "0.00001523",
                                "received_sats": 1523,
                                "confirmed_sats": 1523,
                                "confirmations_required": 3,
                                "expires_at": "2026-12-11T03:51:12.000Z",
                                "payments": [{
                                    "txid": "ab".repeat(32),
                                    "value_sats": 1523,
                                    "confirmations": 4,
                                    "match": "exact",
                                }],
                                "credential": credential,
                            });
                            (StatusCode::OK, Json(answer))
                        }
                    }),
                )
                .route(
                    "/support/supporter/:id/claim",
                    post(
                        |UrlPath(id): UrlPath<String>,
                         headers: HeaderMap,
                         Json(body): Json<Value>| async move {
                            if !authorized(&id, &headers)
                                || body != json!({ "txid": "ab".repeat(32) })
                            {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({ "error": "refused" })),
                                );
                            }
                            let note = "the status updates within a minute";
                            (StatusCode::OK, Json(json!({ "claimed": 1, "note": note })))
                        },
                    ),
                );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        api
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// The text of an error that main prints on one line: no causes, no line breaks.
    fn one_line_error(error: anyhow::Error) -> String {
        assert_eq!(error.chain().count(), 1, "{error:?}");
        let text = error.to_string();
        assert!(!text.contains('\n'), "{text}");
        text
    }

    #[test]
    fn canonical_json_and_digest_match_the_fixture() {
        let fixtures = fixtures();
        let canonical = canonical_json(fixtures["supporter"].as_object().unwrap(), false).unwrap();
        assert_eq!(canonical, fixtures["canonical_unsigned"].as_str().unwrap());
        assert_eq!(
            hex::encode(Sha256::digest(&canonical)),
            fixtures["digest_hex"].as_str().unwrap()
        );
        assert_eq!(
            TRUSTED_CREDENTIAL_KEYS,
            [fixtures["test_public_key"].as_str().unwrap()]
        );
    }

    #[test]
    fn fixture_credentials_verify_and_changed_or_untrusted_ones_do_not() {
        let fixtures = fixtures();
        for name in ["supporter", "anonymous", "receipt"] {
            verify(fixtures[name].clone()).unwrap_or_else(|error| panic!("{name}: {error}"));
        }
        let error = verify_supporter(fixtures["receipt"].clone()).unwrap_err();
        assert!(error.to_string().contains("receipt"), "{error}");
        let error = verify(fixtures["tampered"].clone()).unwrap_err();
        assert!(error.to_string().starts_with("bad signature"), "{error}");

        // The same signature with s replaced by n - s (high-S) is refused (SPEC §4).
        let mut high = fixtures["supporter"].clone();
        let mut compact = hex::decode(high["sig"].as_str().unwrap()).unwrap();
        let order = secp256k1::constants::CURVE_ORDER;
        let mut borrow = 0i16;
        for i in (0..32).rev() {
            let diff = i16::from(order[i]) - i16::from(compact[32 + i]) - borrow;
            borrow = i16::from(diff < 0);
            compact[32 + i] = diff.rem_euclid(256) as u8;
        }
        high["sig"] = json!(hex::encode(compact));
        let error = verify(high).unwrap_err();
        assert!(error.to_string().starts_with("bad signature"), "{error}");

        // Signed correctly, but with a key this build does not trust.
        let secp = Secp256k1::new();
        let secret = SecretKey::from_slice(&[7; 32]).unwrap();
        let key = hex::encode(PublicKey::from_secret_key(&secp, &secret).serialize());
        let mut other = fixtures["supporter"].as_object().unwrap().clone();
        other.insert("key".to_owned(), json!(key));
        let digest: [u8; 32] = Sha256::digest(canonical_json(&other, false).unwrap()).into();
        let sig = secp.sign_ecdsa(&Message::from_digest(digest), &secret);
        other.insert(
            "sig".to_owned(),
            json!(hex::encode(sig.serialize_compact())),
        );
        verify_with(Value::Object(other.clone()), &[key.as_str()]).expect("a valid signature");
        let error = verify(Value::Object(other)).unwrap_err();
        assert!(error.to_string().starts_with("untrusted key"), "{error}");

        let mut nested = fixtures["supporter"].clone();
        nested["extra"] = json!({ "lifetime": true });
        let mut upper = fixtures["supporter"].clone();
        upper["sig"] = json!(upper["sig"].as_str().unwrap().to_uppercase());
        for bad in [nested, upper, json!({ "v": 2 }), json!([SUPPORTER])] {
            let error = verify(bad.clone()).unwrap_err();
            assert!(
                error.to_string().starts_with("bad format"),
                "{bad}: {error}"
            );
        }
    }

    #[test]
    fn the_code_form_round_trips() {
        let fixtures = fixtures();
        let code = fixtures["supporter_code"].as_str().unwrap();
        let credential = verify_supporter(credential_from_input(&format!(" {code}\n")).unwrap())
            .expect("the code verifies");
        assert_eq!(Value::Object(credential.clone()), fixtures["supporter"]);
        assert_eq!(credential_code(&credential).unwrap(), code);
        let error = credential_from_input("anet-supporter:not base64").unwrap_err();
        assert!(error.to_string().starts_with("bad format"), "{error}");
    }

    #[test]
    fn bip21_uris_carry_btc_amounts_without_trailing_zeros() {
        for (sats, btc) in [
            (1523, "0.00001523"),
            (100_000_000, "1"),
            (150_000_000, "1.5"),
            (1, "0.00000001"),
            (MAX_SATS, "21000000"),
        ] {
            assert_eq!(btc_amount(sats), btc);
        }
        assert_eq!(
            bip21(Some(1523), "A%20Network"),
            "bitcoin:bc1qyzdee7vhlcu87calyc4e00ez8l5gh2778tjvn7?amount=0.00001523&label=A%20Network"
        );
        assert_eq!(
            bip21(None, "A%20Network%20supporter"),
            "bitcoin:bc1qyzdee7vhlcu87calyc4e00ez8l5gh2778tjvn7?label=A%20Network%20supporter"
        );
        assert!(
            qr(&bip21(Some(1523), "A%20Network"))
                .unwrap()
                .lines()
                .count()
                > 10
        );

        assert_eq!(donation(None, None).unwrap(), None);
        assert_eq!(donation(Some(1523), None).unwrap(), Some(1523));
        assert_eq!(donation(None, Some(" 0.0005 ")).unwrap(), Some(50_000));
        assert_eq!(donation(None, Some("21000000")).unwrap(), Some(MAX_SATS));
        for (sats, btc) in [
            (Some(0), None),
            (Some(MAX_SATS + 1), None),
            (None, Some("0")),
            (None, Some("0.00000000")),
            (None, Some("-1")),
            (None, Some("21000000.00000001")),
            (None, Some("99999999999999999999")),
            (None, Some("1.123456789")),
            (None, Some("1e3")),
            (None, Some(".5")),
        ] {
            assert!(donation(sats, btc).is_err(), "{sats:?} {btc:?}");
        }
    }

    #[test]
    fn names_and_txids_are_checked_before_anything_is_sent() {
        let longest = "x".repeat(32);
        for name in ["Alice", "Test Supporter", "a.b_c-d 9", longest.as_str()] {
            assert!(check_name(name).is_ok(), "{name:?}");
        }
        let too_long = "x".repeat(33);
        for name in [
            "",
            too_long.as_str(),
            "Ñandú",
            "a/b",
            "<b>",
            "tab\there",
            "🐜",
        ] {
            assert!(check_name(name).is_err(), "{name:?}");
        }

        let txid = format!("F2739C523A74{}", "a".repeat(52));
        assert_eq!(
            parse_txid(&format!(" {txid}\n")).unwrap(),
            txid.to_ascii_lowercase()
        );
        let (short, long, not_hex) = (&txid[1..], format!("{txid}0"), txid.replace('F', "g"));
        for bad in ["", short, long.as_str(), not_hex.as_str()] {
            assert!(parse_txid(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_welcome_shows_once_and_only_on_a_terminal() {
        let dir = TestDir::new("welcome");
        let support = dir.0.join("support");
        assert!(!first_welcome(&support, false), "not on a pipe");
        assert!(!support.join(".welcome-shown").exists());
        assert!(first_welcome(&support, true));
        assert!(support.join(".welcome-shown").exists());
        assert!(!first_welcome(&support, true), "never again");
    }

    #[test]
    fn restore_saves_only_a_valid_supporter_credential() {
        let fixtures = fixtures();
        let dir = TestDir::new("restore");
        let file = dir.0.join("credential.json");
        for bad in ["tampered", "receipt"] {
            fs::write(&file, fixtures[bad].to_string()).unwrap();
            let error = restore(&dir.0, file.to_str().unwrap()).unwrap_err();
            assert!(
                error.to_string().starts_with("not restored: bad"),
                "{bad}: {error}"
            );
        }
        assert!(
            restore(&dir.0, "anet-supporter:e30").is_err(),
            "an empty object"
        );
        assert!(restore(&dir.0, "no-such-file.json").is_err());
        assert!(!dir.0.join("supporter.json").exists());

        restore(&dir.0, fixtures["supporter_code"].as_str().unwrap()).unwrap();
        let saved = dir.0.join("supporter.json");
        assert_eq!(credential_from_file(&saved).unwrap(), fixtures["supporter"]);
        fs::write(&file, fixtures["anonymous"].to_string()).unwrap();
        restore(&dir.0, file.to_str().unwrap()).unwrap();
        assert_eq!(credential_from_file(&saved).unwrap(), fixtures["anonymous"]);
        #[cfg(unix)]
        assert_eq!(mode(&saved), 0o600);
    }

    #[tokio::test]
    async fn an_unreachable_service_fails_on_one_line_and_saves_nothing() {
        let dir = TestDir::new("unreachable");
        let error = become_supporter(&dir.0, "http://127.0.0.1:9", None, false)
            .await
            .unwrap_err();
        let error = one_line_error(error);
        assert!(
            error.starts_with("cannot reach the payment service http://127.0.0.1:9 ("),
            "{error}"
        );
        assert!(!dir.0.join("requests").exists());
    }

    #[tokio::test]
    async fn a_quote_for_another_address_is_refused_and_nothing_is_saved() {
        let api = mock_service("bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq").await;
        let dir = TestDir::new("address");
        let error = become_supporter(&dir.0, &api, Some("Test Supporter"), true)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("SECURITY WARNING"), "{error}");
        assert!(error.contains("Do not pay it"), "{error}");
        assert!(!dir.0.join("requests").exists());
    }

    #[tokio::test]
    async fn become_then_status_saves_the_issued_credential() {
        let api = mock_service(OFFICIAL_BTC_ADDRESS).await;
        let dir = TestDir::new("service");
        let id = become_supporter(&dir.0, &format!("{api}/"), Some("Test Supporter"), true)
            .await
            .unwrap();
        let path = request_path(&dir.0, &id);
        let saved: Request = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            (saved.id.as_str(), saved.token.as_str(), saved.amount_sats),
            ("req-1", TOKEN, 1523)
        );
        assert_eq!(saved.api, api);
        #[cfg(unix)]
        assert_eq!((mode(&path), mode(&dir.0.join("requests"))), (0o600, 0o700));
        assert!(!dir.0.join("supporter.json").exists());

        status(&dir.0, None, None).await.unwrap();
        let credential = credential_from_file(&dir.0.join("supporter.json")).unwrap();
        assert_eq!(credential, fixtures()["supporter"]);

        claim(&dir.0, &id, &"AB".repeat(32), None).await.unwrap();
        assert!(claim(&dir.0, &id, "abc", None).await.is_err());

        // A token the service does not accept: a non-2xx answer, on one line.
        let stranger = Request {
            id: "req-2".to_owned(),
            token: "wrong".to_owned(),
            ..saved
        };
        write_private(
            &request_path(&dir.0, &stranger.id),
            &serde_json::to_string(&stranger).unwrap(),
        )
        .unwrap();
        let error = status(&dir.0, Some("req-2"), None).await.unwrap_err();
        assert_eq!(
            one_line_error(error),
            format!(
                "the payment service {api} answered 401 Unauthorized: unknown request or token"
            )
        );
    }
}
