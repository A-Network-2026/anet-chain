# Support A Network

ANET Core is free and open-source software. Everything works without paying: the wallet, full node,
mining, the Genesis Unlock, validators, governance, updates and exchange integration.

Two optional ways to support development:

- **Lifetime supporter license, $1 in Bitcoin.** Recognition only: a signed supporter credential, a
  certificate and, if the supporter chooses, a name on the public list. No ANET, no privileges, no
  returns. It never expires.
- **Bitcoin donations, any amount.** Anonymous; a signed receipt is optional.

Every payment goes to one official Bitcoin address. Received and spent amounts are public on the
[transparency page](https://a-network.net/transparency/).

| Document | Contents |
|---|---|
| [SPEC.md](SPEC.md) | Address, payment matching, verification, credential format, API, CLI, separation rules |
| [PAYMENT_OPTIONS.md](PAYMENT_OPTIONS.md) | Payment method comparison and processing fee analysis |
| [SECURITY.md](SECURITY.md) | Treasury security, threat model, security review |
| [TESTING.md](TESTING.md) | The 20 required tests, evidence and reproducible commands |

## How it works

```
 payer's wallet ── Bitcoin mainnet ──> official address (owner's wallet; keys never on a server)
                         │
  mempool.space + Blockstream + mempool.emzy.de (two must agree)
                         │
 payment service  api.a-network.net/support   (watch-only; signs credentials, holds no Bitcoin keys)
        │                                   │
 website a-network.net/fund/          ANET Core  anet-node support …
 (verifies credentials offline)       (verifies credentials offline)
```

- **Website** (`/fund/`, `/transparency/`): donation QR codes are built in the browser from the
  compiled-in address. Supporter requests, claims and receipts use the payment service. The
  transparency page reads the address's totals directly from two block explorers in the browser.
- **Payment service** (A Network backend, `/support` routes): quotes unique amounts, watches the
  address through three block explorers (any two must agree), credits payments at 3 confirmations and signs credentials. It never
  receives, holds or moves bitcoin.
- **ANET Core** (`anet-node support`): shows the address and a terminal QR code offline, creates and
  tracks supporter requests, and verifies and restores credentials offline.
- **Mobile apps:** not included. App store payment rules apply to paid recognition in apps
  ([PAYMENT_OPTIONS.md](PAYMENT_OPTIONS.md#app-stores)).

## Using it

Website: https://a-network.net/fund/

ANET Core:

```bash
anet-node support                        # options, free-software statement, transparency link
anet-node support donate --sats 50000    # address, payment URI and QR code (offline)
anet-node support become --name Ana --public
anet-node support status                 # saves the credential once confirmed
anet-node support claim <request-id> <txid>
anet-node support restore anet-supporter:…   # or a credential file
```

Details: [CLI_WALLET.md §14](../CLI_WALLET.md).

## Implementation

| Part | Path |
|---|---|
| ANET Core commands | `src/support.rs`, `src/wallet_cli.rs` (this repository) |
| Credential test vectors | `test-fixtures/support/credentials.json` |
| Payment service | `backend/routes/support.js`, `backend/utils/btcSupport.js`, `backend/utils/supportPayments.js`, `backend/utils/supportCredential.js`, `backend/scripts/migration_support_v1_2026_12_11.sql` (A Network backend, private repository) |
| Website | `fund/index.html`, `transparency/index.html`, `assets/js/fund.js`, `assets/js/transparency.js`, `assets/css/fund.css`, `data/treasury-ledger.json`, terms §2C, privacy §4E ([A-Network-2026](https://github.com/A-Network-2026/A-Network-2026)) |

## Operating the payment service

| Setting | Meaning |
|---|---|
| `SUPPORT_ENABLED` | `true` to open supporter requests; while off, the service does not publish the address |
| `SUPPORT_NETWORK` | `mainnet` (default), `testnet` or `signet`. On mainnet the address is compiled in |
| `SUPPORT_SIGNING_SEED` | at least 32 random characters; the credential key is derived from it. Generate it in the hosting dashboard; never copy it anywhere |
| `SUPPORT_BTC_ADDRESS`, `SUPPORT_EXPLORERS` | test networks only; ignored or refused on mainnet |
| `SUPPORT_POLL_SECONDS` | explorer polling interval, default 60, minimum 15 |

1. Apply `backend/scripts/migration_support_v1_2026_12_11.sql` once (idempotent).
2. Set the variables above and deploy.
3. Read the public key from `GET /support/config` → `credential_keys`. Add it to
   `TRUSTED_CREDENTIAL_KEYS` in `src/support.rs` and `TRUSTED_KEYS` in the website's `fund.js`, then
   release ANET Core and publish the website.
4. Monitor `GET /support/config` → `last_cycle` (time of the last reconciliation, or its error).

A supporter can ask support to remove their name from the public list:
`POST /support/admin/hide { "ref": "SUP-…" }` (admin token).
