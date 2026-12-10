# Support A Network: technical specification

Version 1, 11 December 2026. Overview and reports: [README.md](README.md).

ANET Core is free. This document specifies the optional $1 lifetime supporter license and voluntary
Bitcoin donations. Nothing here is part of consensus: no node checks a supporter credential, no
block records a payment, and no ANET is created, moved or locked by these payments.

## 1. Official donation address

| Network | Address |
|---|---|
| Bitcoin mainnet | `bc1qyzdee7vhlcu87calyc4e00ez8l5gh2778tjvn7` |

- Every donation and every supporter payment goes to this one address. It is compiled into ANET
  Core, the payment service and the website; none of them accepts it from configuration or from
  the network on mainnet.
- Ownership statement, signed by the address (or proven by a payment from it) and published in
  [treasury.json](treasury.json): `A Network official Bitcoin donation address: <address> (2026-12-11)`.
- Clients that receive an address from the payment service compare it with their own compiled-in
  address and refuse to show a different one.
- Changing the address needs a new ANET Core release, a website change and a statement from the
  old address ([SECURITY.md](SECURITY.md) §3).

## 2. Payment requests (supporter license)

A supporter request quotes a unique amount, so a payment to the shared address can be matched to it
without the payer doing anything else.

| Field | Rule |
|---|---|
| `amount_sats` | `ceil(1e8 / btc_usd)` + a random tag from 1 to 199, unique among open requests; at least 546 |
| `btc_usd` | median of the available price sources (mempool.space, Coinbase); refused if two sources differ by more than 3% |
| window | the payment must first be seen within 60 minutes of the request; confirmation may take longer |
| token | 32 random bytes (hex), returned once; the service stores only its SHA-256 |
| `name` | optional, `^[A-Za-z0-9 ._-]{1,32}$` |
| `public` | optional, default `false`: show `name` and the month on the public supporter list |

Matching, in order:

1. **Exact:** an output to the address whose value equals the `amount_sats` of an open request and
   that the service first saw inside that request's window.
2. **Claim:** the token holder submits a txid. Accepted if the transaction pays the address, the
   output is not matched to any request, and the service first saw it between the request's
   creation and 24 hours after its window. Several claims add up (an underpayment, then the rest).

A request is paid when the confirmed value matched to it is at least `amount_sats`. Anything above is
recorded as a donation. A payment output is matched to at most one request: the database key is
`(network, txid, vout)`.

Statuses: `awaiting` (nothing seen), `pending` (seen, unconfirmed), `confirming` (1 or 2
confirmations), `underpaid`, `confirmed` (credential issued), `expired` (window over, nothing seen).

## 3. Payment verification

- Three independent Esplora APIs: `https://mempool.space/api`, `https://blockstream.info/api` and
  `https://mempool.emzy.de/api` (test networks: the first two's `/testnet` paths).
- An output counts as confirmed only when at least two sources report it in a block with the same
  hash and value. Confirmations = the smaller of `tip - height + 1` over those sources.
- **3 confirmations** issue a credential or a receipt. Payments are watched until 6.
- If fewer than two sources answer, the cycle is skipped: no decision is made on one source.
- An output that the sources stop reporting (reorganization, replacement, double spend) loses its
  confirmations and its match. It is never counted twice. Exception: while a source lists a full
  page of 50 unconfirmed transactions, a missing unconfirmed output only loses its confirmations.
- **Treasury change:** an output of a transaction that spends from the address is change, not a
  payment. It is never matched, claimed or receipted.
- An output in a block more than 2 hours older than a request is never matched to it or claimed
  for it, even if the service first sees it later.
- Nothing is credited from a txid, a screenshot or a notification alone. There is no inbound
  webhook.

## 4. Credentials and receipts

A credential is a JSON object signed with the payment service's secp256k1 key.

| Field | Supporter credential | Donation receipt |
|---|---|---|
| `v` | `1` | `1` |
| `type` | `"anet-supporter"` | `"anet-donation-receipt"` |
| `ref` | `"SUP-"` + 12 uppercase hex | `"DON-"` + first 12 hex of the txid, uppercase |
| `issued` | `"YYYY-MM-DD"` (UTC) | `"YYYY-MM-DD"` (UTC) |
| `network` | `"bitcoin"` (test networks: `"bitcoin-testnet"`, `"bitcoin-signet"`) | same |
| `lifetime` | `true` | absent |
| `name` | optional | absent |
| `public` | `true` or `false` | absent |
| `txid`, `amount_sats`, `address` | absent (privacy) | present |
| `key` | signer's compressed public key, 66 lowercase hex | same |
| `sig` | 128 lowercase hex: ECDSA `r ‖ s`, low-S | same |

- **Message:** SHA-256 of the canonical JSON of every field except `sig`: keys sorted by code
  point, no whitespace, integers in decimal, `true`/`false`. All values are ASCII.
- **Signature:** RFC 6979 deterministic ECDSA over that 32-byte digest, `s` in the low half.
- **Valid** when the signature verifies and `key` is in the verifier's compiled-in list of trusted
  keys.
- **Code form**, for copying between devices: `anet-supporter:` + base64url (no padding) of the
  canonical JSON including `sig`.
- Credentials never expire and are never checked online. ANET Core and the website verify them
  offline.

## 5. Payment service API (`https://api.a-network.net`)

| Method and path | Purpose |
|---|---|
| `GET /support/config` | `enabled`, `network`, `address` (`null` while the service is switched off), `supporter_usd`, `btc_usd`, `fee_estimate`, `confirmations`, `credential_keys`, `quote_minutes`, `last_cycle` |
| `POST /support/supporter` | body `{ name?, public? }` → `{ id, token, address, amount_sats, btc_usd, expires_at, bip21 }`; 5 per 10 minutes per IP |
| `GET /support/supporter/:id` | header `x-support-token` → `{ id, status, address, amount_sats, amount_btc, received_sats, confirmed_sats, confirmations_required, expires_at, bip21, payments: [{ txid, value_sats, confirmations, match }] }`, plus `credential` and `code` once confirmed. `status`: `awaiting`, `pending`, `confirming`, `confirmed`, `underpaid` or `expired` |
| `POST /support/supporter/:id/claim` | header `x-support-token`, body `{ txid }` → `{ claimed, note }` |
| `GET /support/receipt/:txid` | `{ receipt, confirmations }` once the transaction has 3 confirmations; `409` with `confirmations` before |
| `GET /support/transparency` | received, spent and balance of the address (both sources must agree), supporter and donation totals, public supporters |

BIP 21 URI: `bitcoin:<address>?amount=<BTC, 8 decimals>&label=A%20Network`. Supporter requests use
the label `A%20Network%20supporter`.

## 6. ANET Core (`anet-node support`)

| Command | Network | Does |
|---|---|---|
| `support` | no | free-software statement, options, transparency link |
| `support donate [--sats N \| --btc X]` | no | official address, BIP 21 URI, terminal QR code, fee note |
| `support become [--name N] [--public] [--api URL]` | yes | creates a supporter request, saves it, shows amount and QR code |
| `support status [ID]` | yes | payment history of this device; saves the credential when issued |
| `support claim ID TXID` | yes | claims a payment of a different amount |
| `support restore FILE\|CODE` | no | verifies a credential offline and saves it on this device |

- Data lives in `<wallet-dir>/support/`.
- After the first `wallet new` or `wallet restore` on a terminal, ANET Core prints the support
  options once and never again. It never waits for an answer.
- If the payment service is unreachable, only `become`, `status` and `claim` fail, with a clear
  message. Nothing else depends on it.

## 7. Separation guarantees

- No payment changes mining, rewards, the Genesis Unlock, vesting, validator eligibility,
  governance, node operation, updates or exchange integration.
- Supporter status grants recognition only.
- Donations are never converted into ANET or wANET and never touch bridge or liquidity reserves.
- The service holds no Bitcoin keys. It reads public blockchain data and signs credentials with a
  key that cannot move funds.
