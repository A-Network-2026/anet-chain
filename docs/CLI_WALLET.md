# ANET command-line wallet

Create or restore an ANET wallet, check balances and vesting, sign transfers offline and
broadcast them from a terminal: no mobile app, no A Network account and no founder web
service is involved in handling your keys. The wallet is part of the node binary
(`anet-node`, `anet-private-mainnet`), so the same verified download runs a node and holds a
wallet.

One honest limit first: a transfer settles only when the network's single block producer
(`https://explorer.a-network.net`) seals it in a block. Your keys, signatures, balances
checked on your own follower node and the recovery of your wallet do not depend on anyone,
but settlement still does (section 11).

| Task | Command |
|---|---|
| Create | `anet-cli wallet new NAME` |
| Restore from phrase or private key | `anet-cli wallet restore NAME` |
| Back up | `anet-cli wallet export NAME --show-secret` |
| List, address | `anet-cli wallet list`, `anet-cli wallet address NAME` |
| Balance, locked/unlocked, vesting | `anet-cli balance NAME-OR-ADDRESS` |
| Send | `anet-cli send --from NAME --to ADDRESS --amount 1.5` |
| Sign offline | `anet-cli tx sign --from NAME --to ADDRESS --amount 1.5 --nonce N --out tx.json` |
| Broadcast | `anet-cli tx broadcast tx.json` |
| Transaction status | `anet-cli tx status HASH --from NAME-OR-ADDRESS` |
| Watch-only | `anet-cli watch add NAME ADDRESS`, `watch list`, `watch remove NAME` |

## 1. Install

The wallet commands ship in ANET Core 0.7.0 and later; `anet-node wallet --help` shows
whether yours has them.

1. Download `anet-core-<tag>-<platform>.tar.gz` and `SHA256SUMS` from
   <https://github.com/A-Network-2026/anet-chain/releases> (only there).
2. Check the download: `shasum -a 256 -c SHA256SUMS --ignore-missing` (macOS, Linux) or
   `Get-FileHash <file> -Algorithm SHA256` (Windows) and compare with `SHA256SUMS`.
3. Extract it. The binary is `anet-private-mainnet` (`.exe` on Windows). The node installers
   in `packaging/` install the same binary as `anet-node`.

Or build it yourself: `cargo build --release --locked` gives `target/release/anet-private-mainnet`.

Optional, a wallet-only name: when the binary is started as `anet-cli`, it offers only the
wallet commands and its help shows nothing else.

```bash
cp anet-private-mainnet anet-cli                  # macOS, Linux, Termux; then run ./anet-cli
ln -s "$(command -v anet-node)" anet-cli          # or link the installed node
copy anet-private-mainnet.exe anet-cli.exe        # Windows
```

The examples below use `anet-cli`; `anet-node wallet ...` and `anet-private-mainnet wallet ...`
do exactly the same.

Why subcommands of the node binary: one download to verify and update, and the wallet signs
with the node's own transaction code, so a signature the wallet makes is checked by the same
code that admits it. Node behaviour is unchanged: the node's flags work as before, a wallet
command cannot be combined with them, and wallet commands start no node and do not read the
node's `.env` file.

## 2. Create a wallet

```bash
anet-cli wallet new alice
```

You choose a password (typed hidden, twice). The wallet gets a new 12-word recovery phrase,
the same kind the A Network app gives new wallets, and is saved encrypted in
`~/.anet/wallets/alice.json` (`%APPDATA%\ANET\wallets` on Windows). Names use lowercase
letters, digits, `-` and `_`.

Back up the phrase right away (section 4). Until you do, the keystore file and its password
are the only way into the wallet.

## 3. Restore a wallet (independent recovery)

```bash
anet-cli wallet restore alice
```

Type or paste the 12-word recovery phrase or the 64-character private key (input is hidden).
The wallet is derived on your computer exactly as the A Network app, the ANET Wallet browser
extension, the website and the SDKs derive it, so you get the same address: no app, login or
server is needed to recover it. Check the address it prints before relying on it.

- A phrase pasted over several lines (for example one word per line) is read to its end: the
  CLI joins the lines with spaces and stops at a complete BIP-39 phrase or private key, or at
  an empty line. On macOS and Linux anything pasted after it is discarded, so no word of the
  phrase reaches the password prompts or your shell history; on Windows, paste it on one line.
- A single word is refused: no recovery phrase is one word, and a one-word secret is easy to
  guess.

- Spaces and line breaks before and after the phrase never count, as in every A Network
  wallet.
- Capitals and extra spaces inside a phrase do count: the key is SHA-256 of the exact text.
  When they change the wallet, the CLI shows both addresses, "as typed" and "standard form"
  (lowercase, single spaces), and asks which one to restore. Check both with
  `anet-cli balance ADDRESS` if unsure. In scripts, choose with `--as-typed` or `--standard`.
- A phrase that is not a valid BIP-39 phrase gets a warning: older wallets used other phrases
  and still work, but a 12-word phrase from the app with a typo opens a different, empty
  wallet.
- A private key may start with `0x`; letter case does not matter. A key broken by spaces or
  line breaks is refused, because every wallet would read it as a phrase.
- When stdin is not a terminal, the secret is its first line and the password its next line
  (unless `ANET_WALLET_PASSWORD` is set), for example `anet-cli wallet restore alice < secret.txt`.
  Never put a secret on the command line, where shell history and process lists can see it.

## 4. Back up

```bash
anet-cli wallet export alice --show-secret
```

It asks for confirmation and the password, then prints the recovery phrase (or private key).
Write it on paper and keep it offline. Anyone with it controls the wallet on any computer,
and nobody, A Network included, can reset or replace it.

The keystore file (its path is printed when the wallet is created, by default
`~/.anet/wallets/NAME.json`) is an encrypted backup too, but only together with its password. If you lose both the phrase and the keystore or its password,
the ANET is lost.

`anet-cli wallet list` shows names and addresses; `anet-cli wallet address alice` prints one
address.

## 5. Balances, locked ANET and vesting

```bash
anet-cli balance alice
anet-cli balance ANET... --node http://127.0.0.1:9090     # your own follower node
```

| Line | Meaning |
|---|---|
| Total | All ANET in the wallet (1 ANET = 100,000,000 ANTS) |
| Locked / Unlocked | Shown when the node reports them (AIP-2, a draft that is not active): locked ANET still vests and goes only to wallets with 1,000 sessions. Today the line says "none reported" |
| Spendable | The largest single transfer now: total (or unlocked) minus queued transfers and the 0.00025 ANET fee. 0 when the wallet may not send yet |
| Swap vesting | How much mined ANET has vested for wANET swaps, the DEX and the bridge, and how much has not. P2P transfers are not affected |
| Vesting from | When the vesting schedule started (first mining activation) |
| Sessions | Completed mining sessions; today a wallet needs 1,000 to send or receive transfers unless it is bridge-funded |
| Unlock | The producer's explanation of what the wallet may do |
| Next nonce | The nonce the next transfer must use (needed for offline signing) |

The producer reports everything. A follower node reports only the balances it verified
itself (Total, Locked/Unlocked, Sessions); ask the producer for vesting, queued transfers and
nonces.

## 6. Send

```bash
anet-cli send --from alice --to ANET... --amount 1.5
anet-cli send --from alice --to bob --ants 2500000 --memo "invoice 42"
```

`send` checks that the node is on the chain you sign for (`--chain-id`, mainnet by default),
reads the fee rule, the balance and the next nonce, then shows exactly what will be signed:
sender, recipient, amount, fee, total, nonce, chain id, memo and node. Only after you confirm
and type the password does it sign, on your computer, check the signature with the node's own
verifier, and broadcast it. It prints the transaction hash.

The signed transfer is saved in the wallet directory (`sent/HASH.json`) before it is
broadcast. If the node does not answer, times out or reports a server error, the outcome is
unknown: the producer may have queued the transfer. Check with `anet-cli tx status HASH --from
alice` and, if it is not there, resend the same file with `anet-cli tx broadcast
~/.anet/wallets/sent/HASH.json`: its nonce means it can never be paid twice. Do not run `send`
again for the same payment until you know, because that signs a second, separate transfer.
A refusal (for example "insufficient balance" or "stale nonce") means nothing was queued.

- Amounts: ANET with at most 8 decimals (`--amount 1.5`) or whole ANTS (`--ants 150000000`).
  Negative numbers, more than 8 decimals and amounts that overflow are refused; the wallet
  uses integer arithmetic only.
- Fee: exactly 25,000 ANTS (0.00025 ANET) per transfer on mainnet.
- Today the producer accepts a transfer only when both sender and recipient have 1,000
  sessions (or are bridge-funded); AIP-2 may change that.
- `--to` takes an address or one of your wallet or watch-only names.
- ANET addresses have no checksum: paste them, compare the first and last characters with
  the recipient, and send a small amount first.
- The memo is public and part of the signature.

Check settlement with `anet-cli tx status HASH --from alice`: "queued" until the producer
seals the next block, then "confirmed in block N". Add `--node http://127.0.0.1:9090` to see
it confirmed by your own follower (it searches the last 1,024 blocks; `--blocks` changes
that).

## 7. Sign offline (cold wallet)

The computer that holds the keys never needs a network:

1. Online, find the next nonce: `anet-cli balance alice` (a watch-only name or the address
   works too) and read "Next nonce".
2. Offline: `anet-cli tx sign --from alice --to ANET... --amount 2 --nonce 7 --out transfer.json`.
   It shows the summary, asks for confirmation and the password, and writes the signed
   transfer. The fee defaults to 25,000 ANTS (`--fee` to change it) and the chain id to
   mainnet. Without `--out` the JSON goes to stdout.
3. Carry `transfer.json` to any online computer and run `anet-cli tx broadcast transfer.json`.
   It verifies the file, shows the summary and asks before sending.

A signed transfer contains no secret, but it does not expire: anyone holding the file can
broadcast it (it can only pay the recipient you chose). To cancel one that was not broadcast,
send another transfer with the same nonce first. Broadcasting the same file twice is
harmless; the producer refuses the copy (duplicate or stale nonce).

The file format is the one of the SDKs and `docs/EXCHANGE_INTEGRATION_KIT.md` section 5.

## 8. Watch-only addresses

```bash
anet-cli watch add savings ANET...
anet-cli balance savings
anet-cli watch list
anet-cli watch remove savings
```

Watch-only entries hold no key; `watch remove` never deletes a wallet that has keys.

## 9. Options

| Option | Environment | Default |
|---|---|---|
| `--node URL` | `ANET_NODE` | `https://explorer.a-network.net` (the producer) |
| `--chain-id ID` | none | `anet-private-mainnet-1`; shown in every confirmation |
| `--wallet-dir DIR` | `ANET_WALLET_DIR` | `~/.anet/wallets`, on Windows `%APPDATA%\ANET\wallets` |
| `--yes` | none | ask; `--yes` skips confirmations in scripts |
| password | `ANET_WALLET_PASSWORD` | typed hidden in a terminal, else the next line of stdin |

`ANET_WALLET_PASSWORD` is for scripts and tests: other programs of the same user can read the
environment.

## 10. Security

- Your recovery phrase or private key is your ANET. Never share it, never type it into a
  website, chat or form, and never give it to anyone who asks, including people who say they
  are A Network support. A Network will never ask for it.
- Signing in to the A Network app cannot undo key theft. Whoever has your phrase can sign
  transfers on any computer, and no password reset, app login or second factor stops that.
  If you think the phrase was exposed, create a new wallet at once and send everything to it.
- Use only official releases from <https://github.com/A-Network-2026/anet-chain/releases>,
  check `SHA256SUMS`, or build from source. The binaries are not code-signed yet.
- Keystores: the secret is encrypted with AES-256-GCM under a key derived from your password
  with Argon2id (64 MiB, 3 passes); the address is authenticated with it, so a changed file
  does not open. Files are created readable only by you (`0600`, directory `0700`; on
  Windows the per-user `%APPDATA%` folder) and are never overwritten. A strong password matters: someone who copies the file can try
  passwords offline.
- The wallet prints a secret only on `wallet export --show-secret`, and wipes secrets from
  memory after use where Rust allows it. Your terminal may keep what was shown: clear the
  scrollback after an export.
- Nodes never see your keys and cannot sign for you, but a node could report wrong balances
  or nonces. Check important balances on your own follower node
  (`docs/NODE_OPERATOR_GUIDE.md`) and compare with the producer.

## 11. Current limits

- Settlement needs the single block producer. Followers verify every block independently
  but do not produce blocks. If the producer is down, keep the signed transfer: it does not
  expire and can be broadcast later.
- Nonces, queued transfers and broadcasting come from the producer; followers serve verified
  balances and blocks only.
- Nodes have no lookup by transaction hash: `tx status` searches the sender's history on the
  producer and recent blocks on any node.
- Today's 1,000-session rule for senders and recipients (AIP-2 is a draft).
- One key per wallet, no hardware wallets, no tokens, `.ant` names or DEX commands (the
  TypeScript SDK covers those), and no `.ant` name as `--to`.

## 12. Formats and design decisions

**Recovery phrase.** `wallet new` makes a 12-word BIP-39 English phrase from 128 random bits,
the same format the A Network backend generates (`bip39.generateMnemonic(128)`). The ANET key
is SHA-256 of the phrase text, the derivation the app, the ANET Wallet browser extension, the
website wallet and the SDKs all use. The phrase restores the wallet in this CLI, the browser
extension and the website wallet; the A Network app opens only the wallet of the account you
sign in with, so it cannot import a wallet created here. The word list comes from the `bip39`
crate (rust-bitcoin, CC0); none is copied into this repository.

**Keys and addresses.** A secret of 64 hex characters (optionally `0x`) is the secp256k1
private key; anything else is a phrase and the key is SHA-256 of its UTF-8 text without
surrounding whitespace. The address is `ANET` + the first 36 uppercase hex characters of
RIPEMD-160 of the compressed public key.

**Keystore** (`<name>.json`, one per wallet):

```json
{
  "type": "anet-keystore",
  "version": 1,
  "address": "ANET...",
  "secret_kind": "phrase",
  "kdf": { "name": "argon2id", "m_cost_kib": 65536, "t_cost": 3, "p_cost": 1, "salt": "<16 bytes, hex>" },
  "cipher": { "name": "aes-256-gcm", "nonce": "<12 bytes, hex>", "ciphertext": "<hex, GCM tag included>" },
  "created_at": "2026-12-08T06:01:41.903889Z"
}
```

Argon2id is version 1.3 with a 32-byte output. The associated data is
`anet-keystore|1|<address>|<secret_kind>`. The plaintext is the phrase as restored, or the
private key as 64 lowercase hex characters. On opening, the wallet derives the address from
the decrypted secret and refuses the file if it differs. Watch-only entries are
`{"type": "anet-watch-only", "version": 1, "address": "ANET..."}`.

**Transfers** are signed with the node's own code (`SignedTransactionRequest::sign` in
`src/transaction.rs`): the preimage
`v1|transfer|FROM|TO|amount_ants|fee_ants|nonce|timestamp_ms|chain_id|canonical_payload`,
SHA-256, RFC 6979 low-s recoverable signature (r, s, recovery id). Before anything is sent,
the result is checked with the verifier the node uses to admit transfers.

## 13. Compatibility vectors

The Rust test `addresses_match_the_app_browser_and_sdks` (`src/wallet.rs`) and the TypeScript
SDK test in `sdk/typescript/test/sdk.test.ts` check fixed vectors, including:

| Secret | Address |
|---|---|
| `legal winner thank year wave sausage worth useful legal winner thank yellow` | `ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7` |
| the same with a capital `L` | `ANET2150DFCED29CF446CB8D480A1011BB50A7F7` |
| the same with two spaces before the last `winner` | `ANETC0D13EA1A034E1061A571C537EE4841BAD8B` |
| `my old ant wallet 2026` | `ANET2F94BB240D9626CF9445E553638530C48108` |
| `4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6` (key) | `ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C` |

The expected values were computed with the website and extension wallet code
(`assets/js/anet-wallet.js`, `AnetWallet.addressFromSecret`, run in Node.js), the TypeScript
SDK and the Python reference, which all agree. To recompute one:

```bash
cd sdk/typescript && npm ci
node --input-type=module -e '
import { addressFromPrivateKey } from "./src/index.ts";
import { sha256 } from "@noble/hashes/sha2.js";
import { utf8ToBytes } from "@noble/hashes/utils.js";
const phrase = "legal winner thank year wave sausage worth useful legal winner thank yellow";
console.log(addressFromPrivateKey(sha256(utf8ToBytes(phrase.trim()))));'

cd ../python && python3 -c 'import hashlib; from anet_reference import address_from_private_key as a
print(a(hashlib.sha256("legal winner thank year wave sausage worth useful legal winner thank yellow".encode()).hexdigest()))'
```

The devnet test `scripts/devnet/cli-wallet-test.sh` runs the whole flow against a local
producer and follower: create, fund, restore in another wallet directory, send, settlement
verified by the follower, offline signing and broadcast from another directory, and refusal
of a duplicate, a wrong chain id and an overdraft.

## 14. Support A Network (optional)

ANET Core is free and open source, and every feature works without paying. If you want to
support its development, there are two optional ways, both in Bitcoin:

| Task | Command | Network |
|---|---|---|
| The options, and the supporter status of this device | `anet-cli support` | no |
| Donate: official address, payment URI and QR code | `anet-cli support donate [--sats N \| --btc X]` | no |
| Become a lifetime supporter ($1, once) | `anet-cli support become [--name NAME] [--public]` | yes |
| Payment history of this device; saves the credential when issued | `anet-cli support status [ID]` | yes |
| Claim a payment of a different amount | `anet-cli support claim ID TXID` | yes |
| Restore supporter status on another device | `anet-cli support restore FILE\|CODE` | no |

- The official donation address is `bc1qyzdee7vhlcu87calyc4e00ez8l5gh2778tjvn7` (Bitcoin
  mainnet only). It is compiled into ANET Core: check it against the release notes and
  <https://a-network.net/fund/>. `become` refuses a payment request for any other address.
- Supporter status is recognition only: no mining, validator, governance or economic
  advantage. Donations are voluntary, not refundable, and buy no ANET and no privileges. The
  sender pays the Bitcoin network fee.
- Only `become`, `status` and `claim` use the payment service (`--api URL`, `ANET_SUPPORT_API`,
  default `https://api.a-network.net`); nothing else in the node or the wallet depends on it.
- The supporter credential is verified offline against signing keys compiled into ANET Core;
  `restore` takes the credential file or its `anet-supporter:...` code. This release does not
  include the payment service's key yet, so credentials verify only once a later release adds
  it.
- Data lives in `<wallet-dir>/support/` (requests with their access tokens, `supporter.json`),
  readable only by you. After the first `wallet new` or `wallet restore` in a terminal, these
  options are shown once; nothing is asked.
- Transparency: <https://a-network.net/transparency/>. Specification: `docs/support/SPEC.md`.
