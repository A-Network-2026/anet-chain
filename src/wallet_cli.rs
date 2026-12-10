//! The command-line wallet (docs/CLI_WALLET.md): `anet-node wallet | watch |
//! balance | send | tx`, or the same binary named `anet-cli`. Keys stay on
//! this computer; nodes only ever see addresses and signed transfers. A
//! transfer settles when the network's block producer seals it in a block.

use std::{
    env, fs,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{SubsecRound, TimeZone, Utc};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::{
    activation::MIN_SESSIONS_FOR_ANET,
    authority::MAINNET_CHAIN_ID,
    fee::FIXED_NETWORK_FEE_ANTS,
    transaction::{is_valid_anet_wallet, SignedTransactionRequest, MIN_FEE_ANTS},
    wallet::{self, format_amount, group_digits, Keystore, WalletDir, WalletFile},
};

const DEFAULT_NODE: &str = "https://explorer.a-network.net";

/// `anet-cli`: this binary under a wallet-only name (a copy or a link).
#[derive(Debug, Parser)]
#[command(
    name = "anet-cli",
    version,
    about = "A Network (ANET) command-line wallet"
)]
pub struct AnetCli {
    #[command(subcommand)]
    pub command: Command,
}

pub fn invoked_as_anet_cli() -> bool {
    env::args_os().next().is_some_and(|program| {
        Path::new(&program)
            .file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case("anet-cli"))
    })
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create, restore, list and back up wallets (keys stay encrypted on this computer)
    Wallet {
        #[command(subcommand)]
        action: WalletAction,
        #[command(flatten)]
        opts: Options,
    },
    /// Watch addresses without keys
    Watch {
        #[command(subcommand)]
        action: WatchAction,
        #[command(flatten)]
        opts: Options,
    },
    /// Show the balance, locked and unlocked ANET, vesting and the next nonce
    Balance {
        /// ANET address, or a wallet or watch-only name
        target: String,
        #[command(flatten)]
        opts: Options,
    },
    /// Send ANET: fetch the nonce, confirm, sign and broadcast
    Send {
        #[command(flatten)]
        transfer: Transfer,
        #[command(flatten)]
        opts: Options,
    },
    /// Sign a transfer offline, broadcast a signed transfer, or look one up
    Tx {
        #[command(subcommand)]
        action: TxAction,
        #[command(flatten)]
        opts: Options,
    },
    /// Support A Network (optional): every feature works without paying
    Support(crate::support::Support),
}

#[derive(Debug, Args)]
pub struct Options {
    /// Node to read from and broadcast to [env: ANET_NODE] [default: https://explorer.a-network.net]
    #[arg(long, global = true, value_name = "URL")]
    node: Option<String>,
    /// Chain to sign for; `send` checks that the node is on it
    #[arg(long, global = true, value_name = "ID", default_value = MAINNET_CHAIN_ID)]
    chain_id: String,
    /// Wallet directory [env: ANET_WALLET_DIR] [default: ~/.anet/wallets, on Windows %APPDATA%\ANET\wallets]
    #[arg(long, global = true, value_name = "DIR")]
    wallet_dir: Option<PathBuf>,
    /// Answer yes to confirmation questions (scripts)
    #[arg(long, global = true)]
    yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum WalletAction {
    /// Create a wallet with a new 12-word recovery phrase
    New { name: String },
    /// Restore a wallet from its recovery phrase or private key (typed hidden, or read from stdin)
    Restore {
        name: String,
        /// Use the phrase exactly as typed when capitals or spaces change the wallet
        #[arg(long, conflicts_with = "standard")]
        as_typed: bool,
        /// Use the phrase in standard form (lowercase words, single spaces)
        #[arg(long)]
        standard: bool,
    },
    /// Print the address of a wallet or watch-only name
    Address { name: String },
    /// List wallets and watch-only addresses
    List,
    /// Print a wallet's recovery phrase or private key
    Export {
        name: String,
        /// Confirm that the secret may be shown on this screen
        #[arg(long)]
        show_secret: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum WatchAction {
    /// Watch an address under a name
    Add { name: String, address: String },
    /// Stop watching a name (wallets with keys are never removed)
    Remove { name: String },
    /// List watch-only addresses
    List,
}

#[derive(Debug, Subcommand)]
pub enum TxAction {
    /// Sign a transfer without any network access
    Sign {
        #[command(flatten)]
        transfer: Transfer,
        /// The sender's next nonce (`balance` on an online computer shows it)
        #[arg(long)]
        nonce: u64,
        /// Network fee in ANTS
        #[arg(long, default_value_t = FIXED_NETWORK_FEE_ANTS)]
        fee: u64,
        /// Write the signed transfer to a new file instead of stdout
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Broadcast a signed transfer file
    Broadcast { file: PathBuf },
    /// Look up a transaction: queued, or confirmed in which block
    Status {
        /// Transaction hash (tx_hash)
        hash: String,
        /// Sender address or name: also searches the producer's queue
        #[arg(long)]
        from: Option<String>,
        /// How many recent blocks to search
        #[arg(long, default_value_t = 1024)]
        blocks: u64,
    },
}

#[derive(Debug, Args)]
pub struct Transfer {
    /// Wallet that pays (name)
    #[arg(long)]
    from: String,
    /// Recipient: ANET address, or a wallet or watch-only name
    #[arg(long)]
    to: String,
    /// Amount in ANET, up to 8 decimals
    #[arg(long, required_unless_present = "ants", conflicts_with = "ants")]
    amount: Option<String>,
    /// Amount in ANTS (1 ANET = 100,000,000 ANTS)
    #[arg(long)]
    ants: Option<u64>,
    /// Public note signed into the transfer (up to 160 characters)
    #[arg(long)]
    memo: Option<String>,
}

pub async fn run(command: Command) -> Result<()> {
    match command {
        Command::Wallet { action, opts } => wallet_command(action, &opts),
        Command::Watch { action, opts } => watch_command(action, &opts),
        Command::Balance { target, opts } => balance(&target, &opts).await,
        Command::Send { transfer, opts } => send(&transfer, &opts).await,
        Command::Tx { action, opts } => match action {
            TxAction::Sign {
                transfer,
                nonce,
                fee,
                out,
            } => sign_offline(&transfer, nonce, fee, out.as_deref(), &opts),
            TxAction::Broadcast { file } => broadcast(&file, &opts).await,
            TxAction::Status { hash, from, blocks } => {
                status(&hash, from.as_deref(), blocks, &opts).await
            }
        },
        Command::Support(support) => crate::support::run(support).await,
    }
}

fn wallet_command(action: WalletAction, opts: &Options) -> Result<()> {
    let wallets = opts.wallets()?;
    match action {
        WalletAction::New { name } => {
            wallets.ensure_free(&name)?;
            save_keystore(&wallets, &name, &wallet::new_phrase()?)?;
            eprintln!(
                "\nWrite down the 12-word recovery phrase now and keep it offline: it restores this \
                 wallet in this command-line wallet, the ANET Wallet browser extension or the \
                 website wallet (the A Network app opens only its own account's wallet). Show it once with:\n  {} wallet export {name} --show-secret",
                program()
            );
            crate::support::welcome(wallets.path());
        }
        WalletAction::Restore {
            name,
            as_typed,
            standard,
        } => {
            wallets.ensure_free(&name)?;
            let input = read_secret()?;
            save_keystore(&wallets, &name, &chosen_form(&input, as_typed, standard)?)?;
            eprintln!("Check that this is the address you expect before you rely on it.");
            crate::support::welcome(wallets.path());
        }
        WalletAction::Address { name } => println!("{}", wallets.load(&name)?.address()),
        WalletAction::List => list(&wallets, false)?,
        WalletAction::Export { name, show_secret } => {
            let keystore = keystore(&wallets, &name)?;
            if !show_secret {
                bail!(
                    "this prints the secret that controls {}: add --show-secret. For an encrypted \
                     backup, copy {} and keep its password.",
                    keystore.address,
                    wallets.file_of(&name)?.display()
                );
            }
            eprintln!(
                "Anyone who sees this secret can take everything in {}. Never type it into a \
                 website or give it to anyone, A Network support included.",
                keystore.address
            );
            confirm("Show it on this screen now?", opts.yes)?;
            let secret = keystore.open(&password(&format!("Password for {name}: "))?)?;
            let kind = if keystore.secret_kind == "phrase" {
                "Recovery phrase"
            } else {
                "Private key"
            };
            eprintln!("{kind} of {}:", keystore.address);
            println!("{}", secret.as_str());
        }
    }
    Ok(())
}

fn save_keystore(wallets: &WalletDir, name: &str, secret: &str) -> Result<()> {
    let keystore = Keystore::seal(secret, &new_password()?)?;
    let path = wallets.save(name, &WalletFile::Keystore(keystore.clone()))?;
    println!("Wallet:   {name}");
    println!("Address:  {}", keystore.address);
    println!("Keystore: {} (encrypted)", path.display());
    Ok(())
}

/// The recovery phrase or private key, typed hidden. In a terminal a phrase
/// pasted over several lines is read to its end (a complete BIP-39 phrase,
/// a private key, or an empty line), and anything pasted after it is
/// discarded, so no word of it shows or reaches the password prompts or the shell.
fn read_secret() -> Result<Zeroizing<String>> {
    let secret = if io::stdin().is_terminal() {
        hidden_lines(
            "Recovery phrase or private key (hidden): ",
            "Enter the rest of the phrase, or press Enter if that was all of it (hidden): ",
        )?
    } else {
        hidden_line("")?
    };
    refuse_single_word(&secret)?;
    Ok(secret)
}

/// A private key, or a BIP-39 phrase with a valid checksum in standard form.
fn is_complete_secret(secret: &str) -> bool {
    let text = wallet::trim_secret(secret);
    wallet::is_private_key(text)
        || wallet::is_bip39(
            &wallet::standard_phrase(text).unwrap_or_else(|| Zeroizing::new(text.to_owned())),
        )
}

/// No recovery phrase is one word, and a one-word secret is easy to guess:
/// it is almost always the first line of a phrase pasted over several lines.
fn refuse_single_word(secret: &str) -> Result<()> {
    let text = wallet::trim_secret(secret);
    if !wallet::is_private_key(text) && text.split_whitespace().count() < 2 {
        bail!(
            "that is a single word, not a recovery phrase (a private key has 64 hex characters): \
             enter the whole phrase, with spaces between the words"
        );
    }
    Ok(())
}

/// Terminal lines joined by spaces until they form a complete secret or a
/// line is empty. Echo stays off for all of them; afterwards input that was
/// pasted but not read is discarded before echo returns.
#[cfg(unix)]
fn hidden_lines(prompt: &str, more: &str) -> Result<Zeroizing<String>> {
    struct Restore(libc::termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            // Let the rest of a paste arrive, drop it, then echo again.
            std::thread::sleep(Duration::from_millis(100));
            // SAFETY: plain calls on the terminal's file descriptor.
            unsafe {
                libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
            }
        }
    }
    // SAFETY: termios is plain data, filled in by tcgetattr.
    let mut term: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut term) } != 0 {
        bail!("cannot read the terminal settings");
    }
    let _restore = Restore(term);
    term.c_lflag &= !libc::ECHO;
    term.c_lflag |= libc::ECHONL;
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term) } != 0 {
        bail!("cannot hide the input");
    }
    let mut secret = Zeroizing::new(String::with_capacity(1024));
    eprint!("{prompt}");
    loop {
        io::stderr().flush()?;
        let mut line = Zeroizing::new(String::with_capacity(256));
        if io::stdin().lock().read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if !secret.is_empty() {
            secret.push(' ');
        }
        secret.push_str(line.trim_end_matches(['\n', '\r']));
        if is_complete_secret(&secret) {
            break;
        }
        eprint!("{more}");
    }
    Ok(secret)
}

/// Without Unix terminal control, each line is read hidden on its own.
#[cfg(not(unix))]
fn hidden_lines(prompt: &str, more: &str) -> Result<Zeroizing<String>> {
    let mut secret = hidden_line(prompt)?;
    while !is_complete_secret(&secret) {
        let line = hidden_line(more)?;
        if line.trim().is_empty() {
            break;
        }
        secret = Zeroizing::new(format!("{} {}", secret.as_str(), line.as_str()));
    }
    Ok(secret)
}

/// The text that derives a restored wallet. Spaces around it never count, as
/// in every A Network wallet; capitals and inner spaces do, so when they
/// change the address both addresses are shown and the user chooses.
fn chosen_form(input: &str, as_typed: bool, standard: bool) -> Result<Zeroizing<String>> {
    if wallet::is_spaced_private_key(input) {
        bail!("this looks like a private key broken by spaces or line breaks: enter its 64 hex characters without spaces");
    }
    let typed = Zeroizing::new(wallet::trim_secret(input).to_owned());
    if typed.len() != input.len() {
        eprintln!("Note: spaces and line breaks around the secret were removed, as every A Network wallet does.");
    }
    let chosen = match wallet::standard_phrase(&typed) {
        None => typed,
        Some(standard_form) => {
            let typed_address = wallet::address(&wallet::secret_key(&typed)?);
            let standard_address = wallet::address(&wallet::secret_key(&standard_form)?);
            eprintln!("Capitals or extra spaces in this phrase change the wallet it opens:");
            eprintln!("  1. as typed:      {typed_address}");
            eprintln!("  2. standard form: {standard_address} (lowercase, single spaces)");
            eprintln!(
                "Restore the one that holds your ANET (check both with `balance <address>`)."
            );
            let use_standard = if as_typed || standard {
                standard
            } else if io::stdin().is_terminal() {
                loop {
                    match prompt("Restore which one? [1/2] ")?.trim() {
                        "1" => break false,
                        "2" => break true,
                        _ => {}
                    }
                }
            } else {
                bail!("choose one with --as-typed or --standard");
            };
            if use_standard {
                standard_form
            } else {
                typed
            }
        }
    };
    if !wallet::is_private_key(&chosen) {
        let words = wallet::standard_phrase(&chosen).unwrap_or_else(|| chosen.clone());
        if wallet::is_bip39(&words) {
            eprintln!("Checked: a valid BIP-39 recovery phrase.");
        } else {
            eprintln!(
                "Note: not a BIP-39 word-list phrase. Older A Network wallets used other phrases and \
                 still work; if yours came from the app with 12 words, check each word for typos."
            );
        }
    }
    Ok(chosen)
}

fn list(wallets: &WalletDir, watch_only: bool) -> Result<()> {
    let mut shown = 0;
    for (name, file) in wallets.list()? {
        let kind = match file {
            WalletFile::Keystore(_) => "wallet",
            WalletFile::WatchOnly { .. } => "watch-only",
        };
        if !watch_only || kind == "watch-only" {
            println!("{name:<24} {}  {kind}", file.address());
            shown += 1;
        }
    }
    if shown == 0 {
        let what = if watch_only {
            "watch-only addresses"
        } else {
            "wallets"
        };
        eprintln!("No {what} in {}", wallets.path().display());
    }
    Ok(())
}

fn watch_command(action: WatchAction, opts: &Options) -> Result<()> {
    let wallets = opts.wallets()?;
    match action {
        WatchAction::Add { name, address } => {
            wallets.ensure_free(&name)?;
            let address = parse_address(&address)?;
            let file = WalletFile::WatchOnly {
                version: 1,
                address: address.clone(),
            };
            wallets.save(&name, &file)?;
            println!("Watching {address} as {name}");
        }
        WatchAction::Remove { name } => {
            wallets.remove_watch_only(&name)?;
            println!("Stopped watching {name}");
        }
        WatchAction::List => list(&wallets, true)?,
    }
    Ok(())
}

async fn balance(target: &str, opts: &Options) -> Result<()> {
    let (address, name) = resolve(opts, target)?;
    let node = Node::new(opts)?;
    let head = node.sync_head().await?;
    let chain = head["chain_id"].as_str().unwrap_or_default();
    if chain != opts.chain_id {
        eprintln!(
            "Warning: {} is on chain {chain}, not {}",
            node.url, opts.chain_id
        );
    }
    let label = name.map(|name| format!(" ({name})")).unwrap_or_default();
    println!("Address:      {address}{label}");
    let tip = head["tip_height"]
        .as_u64()
        .map(group_digits)
        .unwrap_or_default();
    println!("Node:         {} ({chain}, block {tip})", node.url);
    let Some(account) = node.get(&format!("/accounts/{address}")).await? else {
        println!(
            "Total:        0 ANET: no account on this chain yet (it appears with its first credit)"
        );
        return Ok(());
    };
    let total = account["ants_balance"].as_u64().unwrap_or(0);
    let sessions = account["sessions"].as_u64().unwrap_or(0);
    println!("Total:        {}", format_amount(total));
    // Present only once AIP-2 is active on the node.
    let (locked, unlocked) = (
        account["locked_ants"].as_u64(),
        account["unlocked_ants"].as_u64(),
    );
    match locked {
        Some(locked) => {
            println!(
                "Locked:       {} still vesting; it moves only to wallets with {} sessions",
                format_amount(locked),
                group_digits(MIN_SESSIONS_FOR_ANET)
            );
            let unlocked = unlocked.unwrap_or(total.saturating_sub(locked));
            println!("Unlocked:     {}", format_amount(unlocked));
        }
        None => println!("Locked:       none reported (AIP-2 is not active on this node)"),
    }

    // Producer only: queued transfers, the next nonce and the unlock status.
    let activity = node
        .get(&format!("/accounts/{address}/activity?limit=100"))
        .await
        .ok()
        .flatten();
    let unlock = node
        .get(&format!("/accounts/{address}/unlock-status"))
        .await
        .ok()
        .flatten();
    let queued: u64 = activity
        .iter()
        .flat_map(|activity| activity["history"].as_array().into_iter().flatten())
        .filter(|item| item["status"] == "queued" && item["direction"] == "outgoing")
        .filter_map(|item| item["total_debit_ants"].as_u64())
        .fold(0, u64::saturating_add);
    let can_send = locked.is_some()
        || unlock
            .as_ref()
            .and_then(|unlock| unlock["p2p_enabled"].as_bool())
            .unwrap_or(sessions >= MIN_SESSIONS_FOR_ANET);
    if can_send {
        let fee = node.transfer_fee().await.unwrap_or(FIXED_NETWORK_FEE_ANTS);
        let available = unlocked.unwrap_or(total).saturating_sub(queued);
        println!(
            "Spendable:    {} in one transfer, after the {} ANET fee",
            format_amount(available.saturating_sub(fee)),
            crate::state::format_anet_fixed(fee)
        );
    } else {
        println!(
            "Spendable:    0 ANET: sending needs {} sessions (this wallet has {}) unless it is bridge-funded",
            group_digits(MIN_SESSIONS_FOR_ANET),
            group_digits(sessions)
        );
    }
    if queued > 0 {
        println!(
            "Queued out:   {} waiting for the next block",
            format_amount(queued)
        );
    }
    if let (Some(bps), Some(swap_locked)) = (
        account["swap_vested_bps"].as_u64(),
        account["swap_locked_ants"].as_u64(),
    ) {
        println!(
            "Swap vesting: {}.{:02}% vested; {} not yet available for wANET, DEX or bridge (P2P transfers unaffected)",
            bps / 100,
            bps % 100,
            format_amount(swap_locked)
        );
    }
    if let Some(anchor) = account["vesting_anchor_ms"]
        .as_i64()
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
    {
        println!("Vesting from: {}", anchor.format("%Y-%m-%d %H:%M UTC"));
    }
    println!("Sessions:     {}", group_digits(sessions));
    if let Some(reason) = unlock.as_ref().and_then(|unlock| unlock["reason"].as_str()) {
        println!("Unlock:       {reason}");
    }
    match activity.as_ref().and_then(|activity| activity["next_nonce"].as_u64()) {
        Some(nonce) => println!("Next nonce:   {nonce}"),
        None => eprintln!(
            "This node reports only verified balances (a follower): ask the producer for vesting, queued transfers and nonces."
        ),
    }
    Ok(())
}

async fn send(transfer: &Transfer, opts: &Options) -> Result<()> {
    let wallets = opts.wallets()?;
    let from = keystore(&wallets, &transfer.from)?.address;
    let node = Node::new(opts)?;
    let chain = node.sync_head().await?["chain_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if chain != opts.chain_id {
        bail!(
            "{} is on chain {chain:?}, not {:?}: nothing was signed. Pass the matching --chain-id or --node.",
            node.url,
            opts.chain_id
        );
    }
    let fee = node.transfer_fee().await?;
    let needed = transfer
        .amount_ants()?
        .checked_add(fee)
        .ok_or_else(|| anyhow!("the amount is too large"))?;
    let balance = node
        .get(&format!("/accounts/{from}"))
        .await?
        .and_then(|account| account["ants_balance"].as_u64())
        .unwrap_or(0);
    if needed > balance {
        bail!(
            "insufficient balance: this transfer needs {} (amount plus fee) and {from} holds {}",
            format_amount(needed),
            format_amount(balance)
        );
    }
    let nonce = node
        .get(&format!("/accounts/{from}/activity?limit=1"))
        .await?
        .and_then(|activity| activity["next_nonce"].as_u64())
        .ok_or_else(|| {
            anyhow!(
                "{} does not report nonces (followers do not): send through the producer, or sign offline with `tx sign --nonce`",
                node.url
            )
        })?;
    let signed = sign_transfer(
        &wallets,
        transfer,
        nonce,
        fee,
        opts,
        Some(node.url.as_str()),
    )?;
    let file = save_signed(&wallets, &signed)?;
    submit(&node, &signed, &file).await
}

/// Keeps the signed transfer before it is broadcast, so an unknown outcome
/// can be checked and this same transfer resent: never a second one.
fn save_signed(wallets: &WalletDir, signed: &SignedTransactionRequest) -> Result<PathBuf> {
    let dir = wallets.path().join("sent");
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join(format!("{}.json", signed.tx_hash));
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(signed)?),
    )
    .with_context(|| format!("cannot write {}", path.display()))?;
    eprintln!(
        "Signed transfer {} saved to {}",
        signed.tx_hash,
        path.display()
    );
    Ok(path)
}

fn sign_offline(
    transfer: &Transfer,
    nonce: u64,
    fee: u64,
    out: Option<&Path>,
    opts: &Options,
) -> Result<()> {
    if nonce == 0 {
        bail!("nonces start at 1: use the sender's next nonce");
    }
    if let Some(path) = out.filter(|path| path.exists()) {
        bail!("{} already exists: choose a new file", path.display());
    }
    let signed = sign_transfer(&opts.wallets()?, transfer, nonce, fee, opts, None)?;
    let text = format!("{}\n", serde_json::to_string_pretty(&signed)?);
    match out {
        Some(path) => {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .and_then(|mut file| file.write_all(text.as_bytes()))
                .with_context(|| format!("cannot write {}", path.display()))?;
            eprintln!(
                "Signed transfer {} written to {}",
                signed.tx_hash,
                path.display()
            );
            eprintln!(
                "Broadcast it from any online computer: {} tx broadcast {}",
                program(),
                path.display()
            );
        }
        None => print!("{text}"),
    }
    Ok(())
}

/// Shows the transfer, asks for confirmation and the password, signs it, and
/// checks the signature with the node's own verifier.
fn sign_transfer(
    wallets: &WalletDir,
    transfer: &Transfer,
    nonce: u64,
    fee: u64,
    opts: &Options,
    node: Option<&str>,
) -> Result<SignedTransactionRequest> {
    let keystore = keystore(wallets, &transfer.from)?;
    let (to, _) = resolve(opts, &transfer.to)?;
    if to == keystore.address {
        bail!("the sender and the recipient are the same wallet");
    }
    let memo = transfer.memo.as_deref().unwrap_or_default().trim();
    if memo.chars().count() > 160 {
        bail!("the memo is longer than 160 characters");
    }
    let unsigned = SignedTransactionRequest {
        tx_type: "transfer".to_owned(),
        from: keystore.address.clone(),
        to,
        amount_ants: transfer.amount_ants()?,
        fee_ants: fee,
        nonce,
        timestamp: Utc::now().trunc_subsecs(3),
        chain_id: opts.chain_id.trim().to_owned(),
        payload: if memo.is_empty() {
            json!({})
        } else {
            json!({ "memo": memo })
        },
        signature: String::new(),
        tx_hash: String::new(),
    };
    show(&unsigned, Some(transfer.from.as_str()), node);
    let question = match node {
        Some(_) => "Send this transfer?",
        None => "Sign this transfer?",
    };
    confirm(question, opts.yes)?;
    let secret = keystore.open(&password(&format!("Password for {}: ", transfer.from))?)?;
    let mut key = wallet::secret_key(&secret)?;
    let signed = unsigned.sign(&key);
    key.non_secure_erase();
    let signed = signed?;
    signed
        .clone()
        .into_transaction()
        .context("the signed transfer does not verify; nothing was sent")?;
    Ok(signed)
}

async fn broadcast(file: &Path, opts: &Options) -> Result<()> {
    let text =
        fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let signed: SignedTransactionRequest = serde_json::from_str(&text)
        .with_context(|| format!("{} is not a signed ANET transfer", file.display()))?;
    signed
        .clone()
        .into_transaction()
        .with_context(|| format!("{} does not verify; nothing was sent", file.display()))?;
    let node = Node::new(opts)?;
    show(&signed, None, Some(node.url.as_str()));
    confirm("Broadcast this signed transfer?", opts.yes)?;
    submit(&node, &signed, file).await
}

/// Broadcasts a signed transfer saved at `file`. When the outcome is unknown
/// (no answer, a timeout, a server error) the user is told to check and to
/// resend this same transfer, which its nonce makes impossible to pay twice.
async fn submit(node: &Node, signed: &SignedTransactionRequest, file: &Path) -> Result<()> {
    let node_flag = if node.url == DEFAULT_NODE {
        String::new()
    } else {
        format!(" --node {}", node.url)
    };
    let check = format!(
        "{} tx status {} --from {}{node_flag}",
        program(),
        signed.tx_hash,
        signed.from
    );
    let answer = match node.post_transfer(signed).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(refusal)) => bail!(
            "{refusal}\nNothing was queued: transfer {} was not sent.",
            signed.tx_hash
        ),
        Err(error) => bail!(
            "{error:#}\nThe outcome is unknown: {} may have queued transfer {}. Check first:\n  {check}\n\
             If it is not there, resend this same signed transfer, which can never be paid twice:\n  {} tx broadcast {}{node_flag}\n\
             Do not run `send` again for this payment until you know: that would sign a second transfer.",
            node.url,
            signed.tx_hash,
            program(),
            file.display()
        ),
    };
    let status = answer["status"].as_str().unwrap_or("queued");
    println!("Broadcast:    accepted by {} ({status})", node.url);
    println!("Transaction:  {}", signed.tx_hash);
    eprintln!("It settles when the block producer seals its next block. Check with:\n  {check}");
    Ok(())
}

async fn status(hash: &str, from: Option<&str>, blocks: u64, opts: &Options) -> Result<()> {
    let hash = hash.trim().to_ascii_lowercase();
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("a transaction hash has 64 hex characters");
    }
    let node = Node::new(opts)?;
    // The sender's history on the producer includes its queued transfers.
    if let Some(from) = from {
        let (address, _) = resolve(opts, from)?;
        let activity = node
            .get(&format!("/accounts/{address}/activity?limit=500"))
            .await?;
        let history = activity
            .as_ref()
            .and_then(|activity| activity["history"].as_array());
        if let Some(item) = history
            .into_iter()
            .flatten()
            .find(|item| item["tx_hash"] == hash.as_str())
        {
            let state = match item["block_number"].as_u64() {
                Some(height) => confirmed(height, item["confirmations"].as_u64().unwrap_or(0)),
                None => "queued: the block producer seals it in its next block".to_owned(),
            };
            print_transaction(
                &hash,
                &state,
                &item["from_address"],
                &item["to_address"],
                &item["amount"],
                &item["fee_ants"],
            );
            return Ok(());
        }
    }
    // Recent blocks, which every node serves.
    let head = node.sync_head().await?;
    let (count, tip) = (
        head["block_count"].as_u64().unwrap_or(0),
        head["tip_height"].as_u64().unwrap_or(0),
    );
    let lowest = count.saturating_sub(blocks);
    let mut end = count;
    while end > lowest {
        let start = end.saturating_sub(256).max(lowest);
        let page = node
            .get(&format!(
                "/blocks?from={start}&to={}&position=true",
                end - 1
            ))
            .await?
            .unwrap_or_default();
        for block in page.as_array().into_iter().flatten() {
            let mut transactions = block["transactions"].as_array().into_iter().flatten();
            if let Some(tx) = transactions.find(|tx| tx["tx_hash"] == hash.as_str()) {
                let height = block["block_height"].as_u64().unwrap_or(0);
                let state = confirmed(height, tip.saturating_sub(height) + 1);
                print_transaction(
                    &hash,
                    &state,
                    &tx["from"],
                    &tx["to"],
                    &tx["amount_ants"],
                    &tx["fee_ants"],
                );
                return Ok(());
            }
        }
        end = start;
    }
    let hint = if from.is_none() {
        "; if it was just sent it may still be queued: add --from <sender> to search the producer's queue"
    } else {
        ""
    };
    bail!(
        "{hash} is not in the last {blocks} blocks of {}{hint}",
        node.url
    )
}

fn confirmed(height: u64, confirmations: u64) -> String {
    format!(
        "confirmed in block {} ({} confirmations)",
        group_digits(height),
        group_digits(confirmations)
    )
}

fn print_transaction(
    hash: &str,
    state: &str,
    from: &Value,
    to: &Value,
    amount: &Value,
    fee: &Value,
) {
    println!("Transaction:  {hash}");
    println!("Status:       {state}");
    println!("From:         {}", from.as_str().unwrap_or("?"));
    println!("To:           {}", to.as_str().unwrap_or("?"));
    println!(
        "Amount:       {}",
        format_amount(amount.as_u64().unwrap_or(0))
    );
    println!("Fee:          {}", format_amount(fee.as_u64().unwrap_or(0)));
}

/// The transfer as it will be signed or sent (on stderr, so stdout stays clean).
fn show(tx: &SignedTransactionRequest, from_name: Option<&str>, node: Option<&str>) {
    let label = from_name
        .map(|name| format!(" ({name})"))
        .unwrap_or_default();
    eprintln!("Check every line before you confirm:");
    eprintln!("  From:      {}{label}", tx.from);
    eprintln!("  To:        {}", tx.to);
    eprintln!("  Amount:    {}", format_amount(tx.amount_ants));
    eprintln!("  Fee:       {}", format_amount(tx.fee_ants));
    eprintln!(
        "  Total:     {}",
        format_amount(tx.amount_ants.saturating_add(tx.fee_ants))
    );
    eprintln!("  Nonce:     {}", tx.nonce);
    eprintln!("  Chain id:  {}", tx.chain_id);
    if let Some(memo) = tx.payload.get("memo").and_then(Value::as_str) {
        eprintln!("  Memo:      {memo}");
    }
    eprintln!("  Node:      {}", node.unwrap_or("none (signing offline)"));
}

impl Options {
    fn wallets(&self) -> Result<WalletDir> {
        wallet_dir(self.wallet_dir.as_deref())
    }
}

/// `--wallet-dir`, else `ANET_WALLET_DIR`, else the default directory.
pub fn wallet_dir(flag: Option<&Path>) -> Result<WalletDir> {
    let from_env = env::var_os("ANET_WALLET_DIR").filter(|dir| !dir.is_empty());
    let path = match (flag, from_env) {
        (Some(dir), _) => dir.to_owned(),
        (None, Some(dir)) => PathBuf::from(dir),
        (None, None) => WalletDir::default_path()?,
    };
    Ok(WalletDir::new(path))
}

impl Transfer {
    fn amount_ants(&self) -> Result<u64> {
        match (&self.amount, self.ants) {
            (Some(anet), _) => wallet::parse_anet(anet),
            (None, Some(ants)) if ants > 0 => Ok(ants),
            _ => bail!("the amount must be greater than zero"),
        }
    }
}

fn keystore(wallets: &WalletDir, name: &str) -> Result<Keystore> {
    match wallets.load(name)? {
        WalletFile::Keystore(keystore) => Ok(keystore),
        WalletFile::WatchOnly { .. } => bail!("{name:?} is watch-only: it has no key"),
    }
}

/// An address as typed, or the address of a wallet or watch-only name.
fn resolve(opts: &Options, target: &str) -> Result<(String, Option<String>)> {
    let target = target.trim();
    let looks_like_address = target.len() == 40
        && target
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("anet"));
    if looks_like_address {
        return Ok((parse_address(target)?, None));
    }
    let address = opts.wallets()?.load(target)?.address().to_owned();
    Ok((address, Some(target.to_owned())))
}

fn parse_address(text: &str) -> Result<String> {
    let address = text.trim().to_uppercase();
    if !is_valid_anet_wallet(&address) {
        bail!("{text:?} is not an ANET address (ANET and 36 hex characters)");
    }
    Ok(address)
}

fn confirm(question: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        bail!("{question} Answer in a terminal, or pass --yes");
    }
    let answer = prompt(&format!("{question} [y/N] "))?;
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => bail!("cancelled"),
    }
}

fn prompt(text: &str) -> Result<String> {
    eprint!("{text}");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(line)
}

/// The wallet password: `ANET_WALLET_PASSWORD` when set (scripts), else typed
/// hidden in a terminal, else the next line of stdin.
fn password(prompt: &str) -> Result<Zeroizing<String>> {
    match env::var("ANET_WALLET_PASSWORD") {
        Ok(password) if !password.is_empty() => Ok(Zeroizing::new(password)),
        _ => hidden_line(prompt),
    }
}

fn new_password() -> Result<Zeroizing<String>> {
    let from_env = env::var("ANET_WALLET_PASSWORD").is_ok_and(|password| !password.is_empty());
    let password = password("New password for this wallet (8+ characters): ")?;
    if password.chars().count() < 8 {
        bail!("the password needs at least 8 characters");
    }
    if !from_env && io::stdin().is_terminal() && *hidden_line("Repeat the password: ")? != *password
    {
        bail!("the passwords differ");
    }
    Ok(password)
}

/// A line typed without echo in a terminal, or the next line of stdin.
fn hidden_line(prompt: &str) -> Result<Zeroizing<String>> {
    if io::stdin().is_terminal() {
        return Ok(Zeroizing::new(rpassword::prompt_password(prompt)?));
    }
    let mut line = Zeroizing::new(String::new());
    io::stdin().lock().read_line(&mut line)?;
    Ok(Zeroizing::new(
        line.trim_end_matches(['\n', '\r']).to_owned(),
    ))
}

/// The name this binary was started with, for hints.
pub fn program() -> String {
    env::args_os()
        .next()
        .and_then(|program| {
            Path::new(&program)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "anet-node".to_owned())
}

/// The `error` of a JSON answer, else the answer itself, shortened.
fn reason(text: &str) -> String {
    let reason = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|body| body["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| text.to_owned());
    reason.trim().chars().take(400).collect()
}

/// A read-only JSON client for one node.
struct Node {
    url: String,
    http: reqwest::Client,
}

impl Node {
    fn new(opts: &Options) -> Result<Self> {
        let url = opts
            .node
            .clone()
            .or_else(|| env::var("ANET_NODE").ok())
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_NODE.to_owned());
        let url = url.trim().trim_end_matches('/').to_owned();
        if !url.starts_with("https://") && !url.starts_with("http://") {
            bail!("the node URL must start with https:// or http:// (got {url})");
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("anet-cli/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { url, http })
    }

    /// The document at `path`, or `None` when this node has none (404).
    async fn get(&self, path: &str) -> Result<Option<Value>> {
        let response = self
            .http
            .get(format!("{}{path}", self.url))
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .with_context(|| format!("cannot reach {}", self.url))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        self.read(response).await.map(Some)
    }

    /// Submits a signed transfer. `Ok(Err(reason))`: the node refused it (a
    /// 4xx answer), so nothing was queued. `Err`: the outcome is unknown.
    async fn post_transfer(
        &self,
        body: &SignedTransactionRequest,
    ) -> Result<std::result::Result<Value, String>> {
        let response = self
            .http
            .post(format!("{}/transactions", self.url))
            .json(body)
            .send()
            .await
            .with_context(|| format!("cannot reach {}", self.url))?;
        let status = response.status();
        if status.is_client_error() {
            let text = response.text().await.unwrap_or_default();
            return Ok(Err(format!(
                "{} refused ({status}): {}",
                self.url,
                reason(&text)
            )));
        }
        self.read(response).await.map(Ok)
    }

    async fn read(&self, response: reqwest::Response) -> Result<Value> {
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            let verb = if status.is_server_error() {
                "failed"
            } else {
                "refused"
            };
            bail!("{} {verb} ({status}): {}", self.url, reason(&text));
        }
        serde_json::from_str(&text)
            .with_context(|| format!("{} did not answer with JSON", self.url))
    }

    async fn sync_head(&self) -> Result<Value> {
        self.get("/sync/head")
            .await?
            .ok_or_else(|| anyhow!("{} is not an ANET node (no /sync/head)", self.url))
    }

    /// The fee a transfer must carry now: the fixed network fee while it is
    /// active, else the legacy minimum.
    async fn transfer_fee(&self) -> Result<u64> {
        Ok(match self.get("/network/fee").await? {
            Some(rules) if rules["active"] == true => rules["fixed_fee_ants"]
                .as_u64()
                .unwrap_or(FIXED_NETWORK_FEE_ANTS),
            Some(_) => MIN_FEE_ANTS,
            None => FIXED_NETWORK_FEE_ANTS,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(line: &str) -> Result<Command, clap::Error> {
        AnetCli::try_parse_from(line.split_whitespace()).map(|cli| cli.command)
    }

    #[test]
    fn wallet_commands_parse_with_their_options() {
        AnetCli::command().debug_assert();
        let line = "anet-cli send --from alice --to bob --amount 1.5 --chain-id anet-devnet-1";
        let Ok(Command::Send { transfer, opts }) = parse(line) else {
            panic!("{line}");
        };
        assert_eq!(transfer.amount_ants().unwrap(), 150_000_000);
        assert_eq!(opts.chain_id, "anet-devnet-1");
        let line = "anet-cli tx sign --from alice --to bob --ants 0 --nonce 1";
        let Ok(Command::Tx {
            action: TxAction::Sign { transfer, fee, .. },
            opts,
        }) = parse(line)
        else {
            panic!("{line}");
        };
        assert!(transfer.amount_ants().is_err(), "zero is refused");
        assert_eq!(
            (fee, opts.chain_id.as_str()),
            (FIXED_NETWORK_FEE_ANTS, MAINNET_CHAIN_ID)
        );
        for bad in [
            "anet-cli send --from a --to b",
            "anet-cli send --from a --to b --amount 1 --ants 5",
            "anet-cli tx sign --from a --to b --amount 1",
            "anet-cli wallet restore x --as-typed --standard",
            "anet-cli --start-node",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pasted_phrase_is_read_until_complete_and_one_word_is_refused() {
        let phrase = "legal winner thank year wave sausage worth useful legal winner thank yellow";
        assert!(super::is_complete_secret(phrase));
        assert!(super::is_complete_secret(
            " Legal Winner thank year wave sausage worth useful legal winner thank yellow\n"
        ));
        assert!(super::is_complete_secret(&"ab".repeat(32)));
        assert!(
            !super::is_complete_secret("legal winner thank year wave sausage"),
            "6 of 12 words"
        );
        assert!(
            !super::is_complete_secret("an older custom phrase"),
            "ends with an empty line"
        );

        assert!(super::refuse_single_word(phrase).is_ok());
        assert!(super::refuse_single_word(&format!("0x{}", "ab".repeat(32))).is_ok());
        for one in ["legal", " legal\n", "Legalwinnerthank"] {
            let error = super::refuse_single_word(one).unwrap_err();
            assert!(error.to_string().contains("single word"), "{error}");
        }
    }
}
