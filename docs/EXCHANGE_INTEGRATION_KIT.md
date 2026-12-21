# Native ANET Exchange Integration Kit

Status: December 2026, node 0.6.6. This kit describes what an exchange can do with **native Layer 1
ANET** today, from the code and from tests anyone can rerun. It is not a listing application, and
nothing in it requires permission from the A Network founders.

> **Current blocker.** Under the rules in force, a native ANET address can send or receive only if
> its wallet has completed 1,000 mining sessions (historical bridge-funded wallets are exempt). An
> exchange therefore cannot use ordinary deposit addresses, hot wallets or cold wallets, and its
> customers can withdraw only to wallets with 1,000 sessions. The vesting lock also stays with the
> miner's account instead of the coins. Draft [AIP-2](aips/aip-2.md) proposes one rule for everyone
> that fixes both. Until an AIP like it is approved and activated, **native exchange integration is
> blocked**; wrapped wANET on external chains is a separate asset (section 12).

## 1. Network facts

| Item | Value |
|---|---|
| Chain ID | `anet-private-mainnet-1` (signed into every transaction) |
| Genesis block hash | `24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b` |
| Block producer | `ANET42B8FE58FF57D3F095B5C26294DCD785C2B0`; every block from height 44,677 (chain position 44,684) carries its signature, checked by every node (amendment 5.3) |
| Unit | 1 ANET = 100,000,000 ANTS (8 decimals). All amounts on the wire are integer ANTS (u64) |
| Maximum supply | 21,000,000 ANET, enforced by every node |
| Block interval | A block is sealed when there is work, in practice every 5–6.5 minutes on mainnet |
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

Because a fresh deposit address cannot receive today, the only workable pattern under the current
rules is one exchange wallet that has 1,000 sessions, with customers identified by the transfer
memo. When AIP-2 or an equivalent is active, per-customer addresses work as on other account chains.

1. Read blocks from **your own follower** by position, from your last scanned position to the tip.
2. A deposit is a `transfer` with `to` = your address. Credit it by `tx_hash` (signed transfers
   always have one) exactly once; record the position and block hash.
3. Unknown or missing memo: hold the amount in a suspense account for manual handling.
4. If your follower is unreachable, credit nothing (fail closed).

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

| Rule | Today |
|---|---|
| Receive native ANET | Recipient wallet needs 1,000 sessions, or is a historical bridge-funded wallet |
| Send native ANET | Sender needs 1,000 sessions, or is bridge-funded |
| Vesting of mined ANET | 0% may leave Layer 1 at activation; 25% after 6 months, 50% after 9, 75% after 12, 100% after 15, counted from the wallet's first activation |
| What vesting gates | Bridge burns, DEX wraps and ANET-to-token swaps from the miner's own wallet |
| What vesting does not gate | P2P transfers, DEX liquidity, ANRC-20, `.ant`, Creator NFT payments |
| Bridge export to other chains | Disabled network-wide until an official unlock announcement (an operator setting) |
| Followers check | Balances, signatures, supply and issuance. They do **not** check session eligibility or vesting; those are enforced only by the producer |

The vesting lock is computed from the wallet's own mined total, so coins moved P2P to another
eligible wallet are not locked there. An exchange **cannot tell from the chain whether a deposit is
still vesting**. The exchange simulator (section 10) shows such a deposit being accepted. This is
why the blocker above must be solved by a protocol rule, not by an exchange policy.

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
