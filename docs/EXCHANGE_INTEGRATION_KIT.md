# Native ANET Exchange Integration Kit

Status: 28 December 2026, ANET Core 0.12.x. This kit describes what an exchange can do with **native Layer 1 ANET**,
from the code and from tests anyone can rerun. It is not a listing application, and nothing in it requires permission
from the A Network founders.

> **Rules in force (AIP-2, live since block 48,000).** Any wallet sends and receives **unlocked** ANET (L1), so
> per-customer deposit addresses, hot and cold wallets work as on other account chains. Coins still vesting keep their
> unlock times and move only to wallets with 1,000 sessions; the producer refuses any other debit of them, so a fresh
> deposit address only ever receives unlocked ANET. `GET /accounts/<address>` reports `locked_ants`, `unlocked_ants`
> and `unlocks`. From block 60,000, AIP-5 atomic-swap locks can also credit an address (section 14).
> *(Until 27 Dec 2026 this box described the pre-AIP-2 blocker: receiving and sending needed 1,000 sessions.)*

## 1. Network facts

| Item | Value |
|---|---|
| Chain ID | `anet-private-mainnet-1` (signed into every transaction) |
| Genesis block hash | `24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b` |
| Block producer | `ANET42B8FE58FF57D3F095B5C26294DCD785C2B0`; every block from height 44,677 (chain position 44,684) carries its signature, checked by every node (amendment 5.3) |
| Unit | 1 ANET = 100,000,000 ANTS (8 decimals). All amounts on the wire are integer ANTS (u64) |
| Maximum supply | 21,000,000 ANET, enforced by every node |
| Block interval | A block is sealed when there is work, in practice every 4–6.5 minutes on mainnet; pauses of days have happened. From 0.12.1, while an AIP-5 lock is open, at least every 5 minutes |
| Activation heights | AIP-2 vesting follows the coins: 48,000 (live). AIP-3 fee-recipient validators: 53,000. AIP-4 every balance change attributed: 58,000. AIP-5 hash time-locked transfers and AIP-7 circulating ANET: 60,000. AIP-8 bootstrap seats retired, native burns: 66,000. Run ANET Core 0.11.0 or later before 66,000; 0.12.x is current |
| Network fee | Exactly 25,000 ANTS (0.00025 ANET) per transfer since height 44,650 (`GET /network/fee` → `active: true`) |
| Public endpoints | `https://explorer.a-network.net` (producer); `https://anet-private-mainnet.onrender.com` (founder-operated); `https://anet-i5.tailaadc35.ts.net` (read-only follower on the owner's home PC). Run your own follower (section 3) |

Block **heights are not unique** in early history (heights 73, 74, 92, 94, 1193, 1381 and 1602 each
appear twice). Index blocks by **chain position** (`/blocks?from=&to=&position=true`) or by hash.

## 2. Addresses and keys

- Address = `ANET` + the first 36 uppercase hex characters of RIPEMD160(compressed secp256k1 public
  key): 40 characters, for example `ANET42B8FE58FF57D3F095B5C26294DCD785C2B0`.
- Validate with `^ANET[0-9A-F]{36}$`. **There is no checksum**: confirm withdrawal addresses with the
  customer and never "correct" a mistyped one.
- Keys are 32-byte secp256k1 private keys. Any secp256k1 HSM that returns recoverable signatures
  works.

## 3. Run your own node

Do not trust a single endpoint. Run at least one follower (two on separate machines is better). It
re-verifies every block from genesis, needs no database and no keys, and serves the read-only RPC
your systems use. See `docs/NODE_OPERATOR_GUIDE.md`; install packages are in `packaging/` (macOS,
Linux, Windows, Docker). A full sync takes about two minutes and 150–170 MB of disk (December 2026).

Followers are **read-only**: they cannot accept transactions. Broadcast through the producer
(section 7). This is a current dependency on the founder-operated producer (section 11).

## 4. RPC used by an exchange

Only these routes exist; nothing else in this kit is assumed.

| Route | Served by | Use |
|---|---|---|
| `GET /sync/head` | producer, follower | chain ID, genesis hash, tip height and hash, `block_count` |
| `GET /blocks?from=N&to=M&position=true` | producer, follower (follower: positions) | up to 256 blocks by chain position; each signed transfer includes `tx_hash` and `signature` |
| `GET /accounts/{address}` | producer, follower | `ants_balance`, `total_activated_ants`, `sessions`, token balances; once AIP-2 is active also `locked_ants`, `unlocked_ants` and `unlocks` (unlock time and ANTS of each locked installment), and on the producer `spendable_ants` (unlocked minus queued transfers) |
| `GET /accounts/{address}/activity?limit=&offset=` | producer | newest-first history with `status` (`queued`/`confirmed`), `confirmations`, `tx_hash`; and `next_nonce` |
| `GET /accounts/{address}/unlock-status` | producer | whether the wallet may send P2P, swap or bridge; once AIP-2 is active also the four balance fields above |
| `GET /network/fee` | producer | `active`, `fixed_fee_ants` |
| `POST /transactions` | producer | broadcast a signed transfer |
| `GET /transactions/{hash}` | producer, follower | from 0.11.1: the transfer with that `tx_hash`, its block, index in the block, `confirmations`; `status` `confirmed`, or on the producer `pending` while queued |
| `GET /node/status` | follower | peers and the ledger report: `native_supply_ants`, `activation_credited_ants`, itemized `legacy_issuance` |
| `GET /network/consensus` | producer | the published rule set |
| `GET /health` | producer, follower | liveness |

Not available: a mempool feed, push notifications, address validation over RPC, raw broadcast
through followers.

## 5. Transfer format and signing

```json
{
  "tx_type": "transfer",
  "from": "ANET…", "to": "ANET…",
  "amount_ants": 100000000, "fee_ants": 25000, "nonce": 7,
  "timestamp": "2026-12-08T00:00:00.000Z",
  "chain_id": "anet-private-mainnet-1",
  "payload": {"memo": "customer-tag"},
  "signature": "<130 hex>", "tx_hash": "<64 hex>"
}
```

1. Preimage (UTF-8):
   `v1|transfer|{from}|{to}|{amount_ants}|{fee_ants}|{nonce}|{timestamp in ms}|{chain_id}|{canonical payload}`.
   The payload is `{}` or `{"memo":"…"}`; canonical JSON sorts keys and has no spaces.
2. `tx_hash` = hex SHA-256 of the preimage; this is also the digest that is signed.
3. `signature` = secp256k1 over the digest, RFC 6979, low-s, as `r ‖ s ‖ recovery id` (65 bytes,
   130 hex). The node recovers the public key, so none is sent.
4. `nonce` = the sender's `next_nonce` from `/accounts/{from}/activity`. Nonces are sequential; a
   repeated or stale nonce is refused, which also makes a re-broadcast of the same signed
   transaction harmless.
5. `fee_ants` must be exactly 25,000 while `/network/fee` reports `active: true`.

Signing needs no network access. Reference implementations, checked against the same test vector as
the node: TypeScript `sdk/typescript` (`signTransfer`, `AnetClient`) and Python
`sdk/python/anet_reference.py` (`sign_transfer`, `recover_signer`; tests in
`sdk/python/test_anet_reference.py`). The node binary's command-line wallet signs and broadcasts
the same format from a terminal (`tx sign`, `tx broadcast`; `docs/CLI_WALLET.md`).

## 6. Deposits

1. Give each customer a fresh deposit address (AIP-2). It receives unlocked ANET only: a transfer of coins still
   vesting to a wallet without 1,000 sessions is refused by the producer before it reaches a block.
2. Read blocks from **your own follower** by position, from your last scanned position to the tip.
3. A deposit is a `transfer` with `to` = one of your addresses. Credit it by `tx_hash` (signed transfers always have
   one) exactly once; record the position and block hash.
4. **Credit transfers only.** From block 60,000 an address can also be credited by an AIP-5 claim or refund
   (`HtlcClaimed`, `HtlcRefunded` events, section 14), which has no transfer. Never credit those automatically: hold
   them in a suspense account and reconcile by hand; do not offer deposit addresses for P2P trades.
5. If your follower is unreachable, credit nothing (fail closed).

## 7. Withdrawals

1. Validate the address format and the customer's balance; debit the customer.
2. Fetch `next_nonce` and the fee rule (online), sign (offline), **store the signed transaction**,
   then `POST /transactions` to the producer.
3. Retries re-send the same signed transaction; never sign a second one for the same request.
4. If the node refuses it (for example a recipient without 1,000 sessions today), refund the
   customer.
5. Confirm when the transaction's `tx_hash` appears in a block your follower verified.

## 8. Finality and confirmations

There is one block producer and no fork choice. Followers accept only blocks that extend their
verified chain and carry the producer's signature; a conflicting block at the same position is
reported as `divergent` and is never adopted automatically. A transfer in a block your follower
verified is therefore final under the current consensus. Recommended: credit after that block is
verified by your own follower, and for large amounts wait for one more block and check that
`/sync/head` on a second follower and on the producer report the same hash. If any of your
followers reports a `divergent` or `rejected` peer, stop crediting and investigate.

## 9. Balances, vesting and eligibility (current rules)

| Rule | Since block 48,000 (AIP-2) |
|---|---|
| Send and receive unlocked ANET (L1) | Any wallet |
| Coins still vesting | Keep their unlock times wherever they go; move only to wallets with 1,000 sessions (and, from 60,000, into an AIP-5 lock to such a wallet) |
| Vesting schedule | 0% at activation; 25% after 6 months, 50% after 9, 75% after 12, 100% after 15, from the wallet's first activation |
| What an exchange sees | `GET /accounts/<address>`: `ants_balance`, `locked_ants`, `unlocked_ants`, `unlocks` (unlock time and ANTS), `sessions` |
| Followers check | Balances, signatures, supply, issuance, the vesting of every debit (AIP-2) and, from 58,000, the attribution of every balance change (AIP-4). Session counts come from sealed records |

A fresh deposit address never holds coins still vesting, so a deposit there is always spendable. The exchange
simulator below dates from before AIP-2 was live on mainnet.

## 10. Exchange simulator

`scripts/devnet/exchange-sim-test.sh` starts a devnet producer on a throwaway PostgreSQL and the
exchange's own follower, then runs `scripts/devnet/exchange-sim.ts`: refused fresh deposit
address, refused ineligible depositor, memo-tagged deposits detected from verified blocks only, a
follower outage (credits nothing), exactly-once crediting, offline-signed withdrawals with
idempotent retries, invalid-address and insufficient-balance refusals, a refused withdrawal to a
fresh wallet with refund, and reconciliation (hot wallet = starting funds − fees paid + validator
fee income + customer liabilities). With `WINDOWS_SSH_HOST=<host>`, a second computer verifies the
same chain. Result on 2026-12-08: all 20 checks passed, 19 of them without the second computer
(log in the release evidence). The run also prints 3 `FINDING` notes about the current
1,000-session recipient rule and account-level vesting; these are observations, not checks.

`scripts/devnet/exchange-sim-test.sh aip2` runs the same exchange on a devnet that crosses its
[AIP-2](aips/aip-2.md) height live: a fresh deposit address per customer, swept to a hot wallet with
no sessions, withdrawals to a customer's fresh wallet, exactly-once crediting by deposit address,
idempotent retries and reconciliation; a deposit of coins still vesting is refused by the producer,
and when a rogue producer seals one anyway, the exchange's own follower rejects the block and
credits nothing. Result on 2026-12-08 (AIP-2 not active on mainnet): all 25 checks passed.

## 11. Founder dependencies an exchange should know

- One producer, operated by the founders, orders and seals all blocks; followers verify it but
  cannot replace it. Its signing key and a designated successor key are published (amendment 5.3).
- Transactions can be broadcast only to the producer.
- Mining issuance depends on session counts from the founders' Web2 backend; followers verify the
  sealed activation receipts, not the sessions themselves.
- Bridge export is switched on or off by the operator.

## 12. Native ANET and wANET

wANET is a wrapped token on external chains, created only by the bridge from burned native ANET.
It is not native ANET and is not covered by this kit. Native ANET has no exchange allocation and no
pre-mine for exchanges: all post-checkpoint native ANET comes from sealed mining activation, and
the 251.89 ANET of pre-checkpoint issuance is itemized by every follower (`legacy_issuance` in
`/node/status`).

Two supply figures are published. The follower's `native_supply_ants` is all native ANET (wallet
balances, DEX pool reserves and WANET backing), recomputed from every block. The producer's
`GET /stats/investor` field `activated_supply_ants` is only the sum of wallet balances (137.38 ANET
on 2026-12-08); despite its name it does not mean Genesis Unlock activation, which is
`activation_credited_ants` in the follower report (0 until the first wallet reaches 1,000 sessions).

## 13. Security recommendations

- Verify `chain_id` and the genesis hash at startup; refuse any other chain.
- Read balances and deposits only from your own followers; compare two of them.
- Keep keys in an HSM or an offline signer; the signing format is fixed and documented above.
- Store every signed withdrawal before broadcasting; reconcile daily against verified balances.
- Alert on `divergent` or `rejected` peers, on `/health` reporting `degraded`, and on a stalled tip
  (no new block for 20 minutes).
- Never accept a deposit address or memo you did not issue; there is no address checksum.

## 14. AIP-5 atomic swaps (from block 60,000)

AIP-5 adds hash time-locked transfers, used by the P2P market (ANET (L1) against USDT, USDC or wANET on BNB Chain).
An exchange needs no part of it; it only has to recognise it.

| Item | Fact |
|---|---|
| Records in blocks | `HtlcLocked` (the sender's coins move to the escrow), `HtlcClaimed` (escrow to the recipient, with the 32-byte preimage), `HtlcRefunded` (escrow back to the sender) |
| Escrow account | `__htlc_escrow__`: keyless; only a claim with the preimage or a refund from the expiry height moves its coins |
| Reads | `GET /htlc/:id` and `GET /htlc?wallet=&status=` on any follower (sealed data only) |
| Writes | `POST /htlc/lock` (signed, network fee), `POST /htlc/claim`, `POST /htlc/refund` (unsigned, free), to the producer |
| Pending claims | The producer shows an accepted claim at once with `"pending": true`; from ANET Core 0.12.2 its `preimage` is null until sealed. Act only on sealed claims |
| Supply | Coins in escrow stay in circulation; `GET /supply` reconciles them |

For deposits: credit transfers only and hold any `HtlcClaimed` or `HtlcRefunded` credit to your addresses for manual
reconciliation (section 6). Never lock customer funds in an AIP-5 lock.
