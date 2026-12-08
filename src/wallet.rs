//! Wallet keys and files of the command-line wallet (docs/CLI_WALLET.md).
//!
//! Keys derive exactly as in the A Network app, the browser extension and the
//! SDKs: a secret of 64 hex characters (optionally `0x`) is the secp256k1
//! private key; anything else is a recovery phrase and the key is SHA-256 of
//! its UTF-8 text without surrounding whitespace. Capitals and inner spaces
//! count. The address is `ANET` + the first 36 hex characters of
//! RIPEMD-160(compressed public key).
//!
//! A keystore is a JSON file holding the secret encrypted with AES-256-GCM
//! under a key derived from the password with Argon2id. Watch-only entries
//! are address-only files in the same directory.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Key, Nonce,
};
use anyhow::{anyhow, bail, Context, Result};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use chrono::{DateTime, Utc};
use secp256k1::{PublicKey, Secp256k1, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{activation::ANTS_PER_ANET, transaction::derive_address_from_public_key};

const KDF_NAME: &str = "argon2id";
const CIPHER_NAME: &str = "aes-256-gcm";
/// Argon2id cost of new keystores: 64 MiB of memory, 3 passes, 1 lane.
const KDF_COST: (u32, u32, u32) = (64 * 1024, 3, 1);

/// The secret without the whitespace every A Network wallet ignores around it.
pub fn trim_secret(secret: &str) -> &str {
    secret.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
}

pub fn is_private_key(text: &str) -> bool {
    let hex = text.strip_prefix("0x").unwrap_or(text);
    hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The signing key of a recovery phrase or private key.
pub fn secret_key(secret: &str) -> Result<SecretKey> {
    let text = trim_secret(secret);
    if text.is_empty() {
        bail!("the recovery phrase or private key is empty");
    }
    let mut key = Zeroizing::new([0_u8; 32]);
    if is_private_key(text) {
        hex::decode_to_slice(text.strip_prefix("0x").unwrap_or(text), key.as_mut())?;
    } else {
        key.copy_from_slice(&Sha256::digest(text.as_bytes()));
    }
    SecretKey::from_slice(key.as_ref()).map_err(|_| anyhow!("not a valid secp256k1 private key"))
}

pub fn address(key: &SecretKey) -> String {
    derive_address_from_public_key(&PublicKey::from_secret_key(&Secp256k1::signing_only(), key))
}

/// The standard form of a phrase (lowercase words, single spaces) when it
/// differs from the phrase as typed, which then opens a different wallet.
pub fn standard_phrase(secret: &str) -> Option<Zeroizing<String>> {
    let text = trim_secret(secret);
    if is_private_key(text) {
        return None;
    }
    let lower = Zeroizing::new(text.to_lowercase());
    let standard = Zeroizing::new(
        lower
            .split(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    );
    (*standard != text).then_some(standard)
}

/// A private key broken by spaces or line breaks. Every wallet would read it
/// as a phrase and open another, empty wallet.
pub fn is_spaced_private_key(secret: &str) -> bool {
    let text = trim_secret(secret);
    let joined = Zeroizing::new(text.split_whitespace().collect::<String>());
    !is_private_key(text) && is_private_key(&joined)
}

/// A new 12-word recovery phrase: BIP-39 English from 128 random bits, the
/// format the A Network app gives new wallets.
pub fn new_phrase() -> Result<Zeroizing<String>> {
    let mut entropy = Zeroizing::new([0_u8; 16]);
    random(entropy.as_mut())?;
    phrase_from_entropy(entropy.as_ref())
}

fn phrase_from_entropy(entropy: &[u8]) -> Result<Zeroizing<String>> {
    let mnemonic = bip39::Mnemonic::from_entropy(entropy).map_err(|error| anyhow!("{error}"))?;
    Ok(Zeroizing::new(mnemonic.to_string()))
}

/// Whether a phrase in standard form is BIP-39 English with a valid checksum.
pub fn is_bip39(phrase: &str) -> bool {
    bip39::Mnemonic::parse_in_normalized(bip39::Language::English, phrase).is_ok()
}

fn random(buffer: &mut [u8]) -> Result<()> {
    getrandom::getrandom(buffer).map_err(|error| anyhow!("no secure random numbers: {error}"))
}

/// ANTS from an ANET amount with at most 8 decimals, in integer math only.
pub fn parse_anet(text: &str) -> Result<u64> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !is_digits(whole) || !is_digits(fraction) {
        bail!("invalid ANET amount {text:?}: use digits and an optional decimal point, like 12.5");
    }
    if fraction.len() > 8 {
        bail!("ANET has at most 8 decimals (0.00000001 ANET = 1 ANTS)");
    }
    let fraction: u64 = format!("{fraction:0<8}").parse()?;
    let ants = whole
        .parse::<u64>()
        .ok()
        .and_then(|whole| whole.checked_mul(ANTS_PER_ANET))
        .and_then(|ants| ants.checked_add(fraction))
        .ok_or_else(|| anyhow!("the amount {text} is too large"))?;
    if ants == 0 {
        bail!("the amount must be greater than zero");
    }
    Ok(ants)
}

/// `1.50000000 ANET (150,000,000 ANTS)`
pub fn format_amount(ants: u64) -> String {
    format!(
        "{} ANET ({} ANTS)",
        crate::state::format_anet_fixed(ants),
        group_digits(ants)
    )
}

pub fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// An encrypted recovery phrase or private key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keystore {
    pub version: u32,
    pub address: String,
    /// `phrase` or `private_key`.
    pub secret_kind: String,
    pub kdf: Kdf,
    pub cipher: Cipher,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kdf {
    pub name: String,
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub salt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cipher {
    pub name: String,
    pub nonce: String,
    /// Includes the 16-byte GCM tag.
    pub ciphertext: String,
}

impl Keystore {
    /// Encrypts a recovery phrase or private key under `password`.
    pub fn seal(secret: &str, password: &str) -> Result<Self> {
        let (m_cost_kib, t_cost, p_cost) = KDF_COST;
        Self::seal_with_cost(secret, password, m_cost_kib, t_cost, p_cost)
    }

    fn seal_with_cost(
        secret: &str,
        password: &str,
        m_cost_kib: u32,
        t_cost: u32,
        p_cost: u32,
    ) -> Result<Self> {
        let text = trim_secret(secret);
        let address = address(&secret_key(text)?);
        let (secret_kind, stored) = if is_private_key(text) {
            let hex = text.strip_prefix("0x").unwrap_or(text);
            ("private_key", Zeroizing::new(hex.to_ascii_lowercase()))
        } else {
            ("phrase", Zeroizing::new(text.to_owned()))
        };
        let (mut salt, mut nonce) = ([0_u8; 16], [0_u8; 12]);
        random(&mut salt)?;
        random(&mut nonce)?;
        let kdf = Kdf {
            name: KDF_NAME.to_owned(),
            m_cost_kib,
            t_cost,
            p_cost,
            salt: hex::encode(salt),
        };
        let key = kdf.derive(password)?;
        let aad = associated_data(&address, secret_kind);
        let payload = Payload {
            msg: stored.as_bytes(),
            aad: aad.as_bytes(),
        };
        let ciphertext = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key.as_ref()))
            .encrypt(Nonce::from_slice(&nonce), payload)
            .map_err(|_| anyhow!("encryption failed"))?;
        Ok(Self {
            version: 1,
            address,
            secret_kind: secret_kind.to_owned(),
            kdf,
            cipher: Cipher {
                name: CIPHER_NAME.to_owned(),
                nonce: hex::encode(nonce),
                ciphertext: hex::encode(ciphertext),
            },
            created_at: Utc::now(),
        })
    }

    /// The secret. Fails with a wrong password and after any change to the file.
    pub fn open(&self, password: &str) -> Result<Zeroizing<String>> {
        if self.version != 1 || self.kdf.name != KDF_NAME || self.cipher.name != CIPHER_NAME {
            bail!("unsupported keystore format");
        }
        let nonce = hex::decode(&self.cipher.nonce)?;
        if nonce.len() != 12 {
            bail!("damaged keystore: the nonce must be 12 bytes");
        }
        let key = self.kdf.derive(password)?;
        let (ciphertext, aad) = (
            hex::decode(&self.cipher.ciphertext)?,
            associated_data(&self.address, &self.secret_kind),
        );
        let payload = Payload {
            msg: &ciphertext,
            aad: aad.as_bytes(),
        };
        let plaintext = Zeroizing::new(
            Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key.as_ref()))
                .decrypt(Nonce::from_slice(&nonce), payload)
                .map_err(|_| anyhow!("wrong password, or the keystore file was changed"))?,
        );
        let secret = Zeroizing::new(
            std::str::from_utf8(&plaintext)
                .map_err(|_| anyhow!("damaged keystore"))?
                .to_owned(),
        );
        if address(&secret_key(&secret)?) != self.address {
            bail!(
                "damaged keystore: its secret is not the key of {}",
                self.address
            );
        }
        Ok(secret)
    }
}

/// Authenticated with the ciphertext, so the address and kind cannot be edited.
fn associated_data(address: &str, secret_kind: &str) -> String {
    format!("anet-keystore|1|{address}|{secret_kind}")
}

impl Kdf {
    fn derive(&self, password: &str) -> Result<Zeroizing<[u8; 32]>> {
        if self.m_cost_kib > 1 << 20 || self.t_cost > 100 || self.p_cost > 16 {
            bail!("the keystore asks for an unreasonable Argon2 cost");
        }
        let params = Params::new(self.m_cost_kib, self.t_cost, self.p_cost, Some(32))
            .map_err(|error| anyhow!("keystore Argon2 parameters: {error}"))?;
        let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
        let mut key = Zeroizing::new([0_u8; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(
                password.as_bytes(),
                &hex::decode(&self.salt)?,
                key.as_mut(),
                &mut memory[..],
            )
            .map_err(|error| anyhow!("Argon2: {error}"))?;
        Ok(key)
    }
}

/// A file in the wallet directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WalletFile {
    #[serde(rename = "anet-keystore")]
    Keystore(Keystore),
    #[serde(rename = "anet-watch-only")]
    WatchOnly { version: u32, address: String },
}

impl WalletFile {
    pub fn address(&self) -> &str {
        match self {
            Self::Keystore(keystore) => &keystore.address,
            Self::WatchOnly { address, .. } => address,
        }
    }
}

/// The wallet directory: one `<name>.json` per wallet or watch-only address.
pub struct WalletDir(PathBuf);

impl WalletDir {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    /// `~/.anet/wallets`, or `%APPDATA%\ANET\wallets` on Windows.
    pub fn default_path() -> Result<PathBuf> {
        let (variable, parts) = if cfg!(windows) {
            ("APPDATA", ["ANET", "wallets"])
        } else {
            ("HOME", [".anet", "wallets"])
        };
        let base = std::env::var_os(variable)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("{variable} is not set: pass --wallet-dir"))?;
        Ok(parts
            .iter()
            .fold(PathBuf::from(base), |path, part| path.join(part)))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Names have 1-32 lowercase letters, digits, `-` or `_`.
    pub fn file_of(&self, name: &str) -> Result<PathBuf> {
        let valid = (1..=32).contains(&name.len())
            && !name.starts_with('-')
            && name.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte)
            });
        if !valid {
            bail!("{name:?} is not a wallet name: use 1-32 lowercase letters, digits, '-' or '_'");
        }
        Ok(self.0.join(format!("{name}.json")))
    }

    pub fn load(&self, name: &str) -> Result<WalletFile> {
        let path = self.file_of(name)?;
        let text = fs::read_to_string(&path)
            .with_context(|| format!("no wallet named {name:?} in {}", self.0.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("{} is not a wallet file", path.display()))
    }

    pub fn ensure_free(&self, name: &str) -> Result<()> {
        if self.file_of(name)?.exists() {
            bail!(
                "a wallet named {name:?} already exists in {}",
                self.0.display()
            );
        }
        Ok(())
    }

    /// Writes a new file that only this user can read; never overwrites one.
    pub fn save(&self, name: &str, file: &WalletFile) -> Result<PathBuf> {
        let path = self.file_of(name)?;
        if !self.0.exists() {
            fs::create_dir_all(&self.0)
                .with_context(|| format!("cannot create {}", self.0.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700))?;
            }
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut out = options
            .open(&path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        out.write_all(format!("{}\n", serde_json::to_string_pretty(file)?).as_bytes())?;
        out.sync_all()?;
        Ok(path)
    }

    pub fn remove_watch_only(&self, name: &str) -> Result<()> {
        match self.load(name)? {
            WalletFile::WatchOnly { .. } => Ok(fs::remove_file(self.file_of(name)?)?),
            WalletFile::Keystore(_) => {
                bail!("{name:?} is a wallet with keys, not watch-only: not removed")
            }
        }
    }

    /// Every readable wallet file, sorted by name.
    pub fn list(&self) -> Result<Vec<(String, WalletFile)>> {
        let entries = match fs::read_dir(&self.0) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", self.0.display()))
            }
        };
        let mut wallets = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                let name = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or_default();
                if let Ok(file) = self.load(name) {
                    wallets.push((name.to_owned(), file));
                }
            }
        }
        wallets.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(wallets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::SignedTransactionRequest;

    const LEGAL: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    const KEY: &str = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";

    // Expected values come from the browser extension and website wallet
    // (A-Network-2026 assets/js/anet-wallet.js, AnetWallet.addressFromSecret),
    // the TypeScript SDK and the Python reference; docs/CLI_WALLET.md,
    // "Compatibility", shows how to recompute them.
    #[test]
    fn addresses_match_the_app_browser_and_sdks() {
        let vectors = [
            (KEY, "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C"),
            ("  0x4F3EDF983AC636A65A842CE7C78D9AA706D3B113BCE036F7A4F6F7D6F7F6F7F6\n", "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C"),
            (LEGAL, "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7"),
            (" \tlegal winner thank year wave sausage worth useful legal winner thank yellow \n", "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7"),
            ("\u{feff}legal winner thank year wave sausage worth useful legal winner thank yellow", "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7"),
            ("Legal winner thank year wave sausage worth useful legal winner thank yellow", "ANET2150DFCED29CF446CB8D480A1011BB50A7F7"),
            ("legal winner thank year wave sausage worth useful legal  winner thank yellow", "ANETC0D13EA1A034E1061A571C537EE4841BAD8B"),
            ("my old ant wallet 2026", "ANET2F94BB240D9626CF9445E553638530C48108"),
            ("ñandú café 🐜", "ANET144D4A2E164A33FC5BE7D3323F04DE12E40E"),
            (&KEY[..63], "ANET19DADA6C03550FEC24360ACAEEB5B19F062A"),
            ("0X4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6", "ANET8B9E23CA1EC30DF5F4D81DC7304C0D631EB0"),
        ];
        for (secret, expected) in vectors {
            assert_eq!(
                address(&secret_key(secret).unwrap()),
                expected,
                "{secret:?}"
            );
        }
        assert!(secret_key(" \n ").is_err());
    }

    #[test]
    fn capitals_and_inner_spaces_have_a_standard_form() {
        assert!(standard_phrase(LEGAL).is_none());
        assert!(
            standard_phrase(&format!("  {LEGAL}\n")).is_none(),
            "outer spaces never count"
        );
        let capital = "Legal winner thank year wave sausage worth useful legal winner thank yellow";
        assert_eq!(standard_phrase(capital).unwrap().as_str(), LEGAL);
        let spaced =
            "legal  winner\tthank year wave sausage worth useful legal winner thank yellow";
        assert_eq!(standard_phrase(spaced).unwrap().as_str(), LEGAL);
        assert!(
            standard_phrase(&KEY.to_uppercase()).is_none(),
            "keys are never normalized"
        );
        // As in the browser wallet, "0X" makes a phrase whose standard form is the key.
        let upper_prefix = standard_phrase(&format!("0X{KEY}")).unwrap();
        assert_eq!(
            address(&secret_key(&upper_prefix).unwrap()),
            "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C"
        );
        assert!(is_spaced_private_key(&format!(
            "{} {}",
            &KEY[..32],
            &KEY[32..]
        )));
        assert!(!is_spaced_private_key(LEGAL) && !is_spaced_private_key(KEY));
    }

    #[test]
    fn new_phrases_are_bip39_like_the_app() {
        // BIP-39 test vector; the backend's `bip39` package gives the same words.
        assert_eq!(phrase_from_entropy(&[0x7f; 16]).unwrap().as_str(), LEGAL);
        assert!(is_bip39(LEGAL));
        assert!(!is_bip39(
            "legal winner thank year wave sausage worth useful legal winner thank zoo"
        ));
        let (first, second) = (new_phrase().unwrap(), new_phrase().unwrap());
        assert_ne!(first, second);
        assert_eq!(first.split(' ').count(), 12);
        assert!(is_bip39(&first));
    }

    #[test]
    fn amounts_use_exact_integer_math() {
        for (text, ants) in [
            ("1", 100_000_000),
            ("0.00000001", 1),
            ("1.5", 150_000_000),
            (" 0007.25 ", 725_000_000),
            ("21000000", 2_100_000_000_000_000),
            ("184467440737.09551615", u64::MAX),
        ] {
            assert_eq!(parse_anet(text).unwrap(), ants, "{text:?}");
        }
        for bad in [
            "",
            "0",
            "0.00000000",
            "-1",
            "+1",
            "1.",
            ".5",
            "1.123456789",
            "1e8",
            "1,000",
            "1 000",
            "١",
            "0x10",
            "NaN",
            "184467440737.09551616",
            "99999999999999999999",
        ] {
            assert!(parse_anet(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            format_amount(150_025_000),
            "1.50025000 ANET (150,025,000 ANTS)"
        );
        assert_eq!(format_amount(999), "0.00000999 ANET (999 ANTS)");
    }

    #[test]
    fn transfers_signed_with_a_phrase_key_verify_on_the_node() {
        let key = secret_key(LEGAL).unwrap();
        let signed = SignedTransactionRequest {
            tx_type: "transfer".to_owned(),
            from: String::new(),
            to: "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C".to_owned(),
            amount_ants: 150_000_000,
            fee_ants: crate::fee::FIXED_NETWORK_FEE_ANTS,
            nonce: 3,
            timestamp: Utc::now(),
            chain_id: crate::authority::MAINNET_CHAIN_ID.to_owned(),
            payload: serde_json::json!({ "memo": "rent" }),
            signature: String::new(),
            tx_hash: String::new(),
        }
        .sign(&key)
        .unwrap();
        assert_eq!(signed.from, "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7");
        signed
            .clone()
            .into_transaction()
            .expect("the node accepts the signature");
        let mut changed = signed;
        changed.amount_ants += 1;
        assert!(changed.into_transaction().is_err());
    }

    fn cheap(secret: &str, password: &str) -> Keystore {
        Keystore::seal_with_cost(secret, password, 64, 1, 1).unwrap()
    }

    #[test]
    fn keystores_round_trip_and_refuse_a_wrong_password() {
        let keystore = Keystore::seal(LEGAL, "correct horse").unwrap();
        assert_eq!(keystore.address, "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7");
        assert_eq!(
            (
                keystore.kdf.m_cost_kib,
                keystore.kdf.t_cost,
                keystore.kdf.p_cost
            ),
            (65_536, 3, 1)
        );
        assert_eq!(keystore.open("correct horse").unwrap().as_str(), LEGAL);
        assert!(keystore.open("correct horsE").is_err());

        let keystore = cheap(&format!(" 0x{}\n", KEY.to_uppercase()), "password");
        assert_eq!(
            (keystore.secret_kind.as_str(), keystore.address.as_str()),
            ("private_key", "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C")
        );
        let file = serde_json::to_string(&WalletFile::Keystore(keystore)).unwrap();
        let Ok(WalletFile::Keystore(reloaded)) = serde_json::from_str(&file) else {
            panic!("not a keystore: {file}");
        };
        assert_eq!(reloaded.open("password").unwrap().as_str(), KEY);
    }

    #[test]
    fn tampered_keystores_do_not_open() {
        let keystore = cheap(LEGAL, "password");
        let flip = |hex: &str| {
            format!(
                "{}{}",
                if hex.starts_with('0') { '1' } else { '0' },
                &hex[1..]
            )
        };
        let mut tampered = vec![keystore.clone(); 6];
        tampered[0].cipher.ciphertext = flip(&keystore.cipher.ciphertext);
        tampered[1].cipher.nonce = flip(&keystore.cipher.nonce);
        tampered[2].kdf.salt = flip(&keystore.kdf.salt);
        tampered[3].kdf.t_cost += 1;
        tampered[4].address = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C".to_owned();
        tampered[5].secret_kind = "private_key".to_owned();
        for changed in tampered {
            assert!(changed.open("password").is_err(), "{changed:?}");
        }
        assert_eq!(keystore.open("password").unwrap().as_str(), LEGAL);
    }

    #[test]
    fn wallet_files_are_private_and_never_overwritten() {
        let dir = WalletDir::new(std::env::temp_dir().join(format!(
            "anet-wallet-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        )));
        let wallet = WalletFile::Keystore(cheap(LEGAL, "password"));
        let watch = WalletFile::WatchOnly {
            version: 1,
            address: "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C".to_owned(),
        };
        let path = dir.save("alice", &wallet).unwrap();
        assert!(path.ends_with("alice.json"));
        assert!(dir.save("alice", &watch).is_err());
        assert!(dir.ensure_free("alice").is_err());
        for bad in ["Alice", "../alice", "", "-x", "a.b"] {
            assert!(dir.save(bad, &watch).is_err(), "{bad:?}");
        }
        dir.save("bob_watch", &watch).unwrap();
        let listed: Vec<_> = dir
            .list()
            .unwrap()
            .into_iter()
            .map(|(name, file)| (name, file.address().to_owned()))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "alice".to_owned(),
                    "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7".to_owned()
                ),
                (
                    "bob_watch".to_owned(),
                    "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C".to_owned()
                ),
            ]
        );
        assert!(dir.remove_watch_only("alice").is_err());
        dir.remove_watch_only("bob_watch").unwrap();
        assert_eq!(dir.list().unwrap().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        fs::remove_dir_all(dir.path()).unwrap();
    }
}
