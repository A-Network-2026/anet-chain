# AIP-5: Hash time-locked transfers for P2P atomic swaps

| Field | Value |
|---|---|
| Kind | Consensus: a new record kind that moves ANET. Not a soft fork: every node must upgrade before *H* (§3) |
| Status | Accepted: purpose approved by the owner on 2026-12-16; activation at block 60,000 approved on 2026-12-19 with AIP-7 (White Paper v6.0). Released in ANET Core 0.10.0 |
| Addresses | The P2P market: any wallet sells its Layer 1 ANET to buyers who pay USDT, USDC or wANET on BNB Chain, settled as a cross-chain atomic swap (White Paper v6.0, AIP-7); coins still vesting sell only to buyers with 1,000 sessions |
| Activation | Mainnet (`anet-private-mainnet-1`): block 60,000, about mid-January 2027 (a projection), 2,000 blocks after AIP-4 (§4) |
| Changes to supply, issuance, fees or vesting | None. A lock pays today's 25,000 ANTS network fee; coins still vesting keep their unlock times (AIP-2) |
| Implementation | `src/htlc.rs` (rules, records, activation); `src/vesting.rs` (AIP-2), `src/attribution.rs` (AIP-4), `src/ledger.rs` (followers), `src/state.rs` (producer), `src/rpc.rs` and `src/follower.rs` (routes); devnets: `ANET_TEST_AIP5_HEIGHT` |

## 1. Motivation

A seller and a buyer who do not trust each other, the website or A Network can swap Layer 1 ANET
for a token on BNB Chain with two hash time-locked contracts that share one hashlock. The BNB Chain
side is a separate contract (SHA-256 hashlock, built separately). This AIP adds the Layer 1 side:

1. The buyer makes a secret *S* of 32 bytes and locks the payment on BNB Chain for the seller with
   *h* = SHA-256(*S*) and a long timeout *T*.
2. The seller checks that lock, then locks Layer 1 ANET for the buyer with the same *h*, an expiry
   height *E* and a deadline *D* well before *T* (`POST /htlc/lock`).
3. The buyer checks the lock on its own node and claims the ANET by revealing *S*
   (`POST /htlc/claim`).
4. A keeper reads *S* from the claim and claims the BNB Chain payment for the seller.
5. Nobody claims: the seller refunds the ANET from height *E* (`POST /htlc/refund`), the buyer the
   payment after *T*.

## 2. Specification

### 2.1 Definitions

- ***H***: the activation height. **Height of an operation**: the height of the block that seals
  it. The producer seals everything it accepts in `next_block_height()` and a failed seal retries
  the same height, so a rule judged when it accepts an operation still holds when it seals it.
- **Lock**: `id` (the `action_hash` of its signed request), sender, recipient, amount, hashlock,
  expiry height *E*, optional deadline *D*, optional `counter`, and status `open`, `claimed` or
  `refunded`. A lock is **open** from the block that seals it until it settles.
- **Escrow**: the keyless account `__htlc_escrow__`. It is not a valid wallet address, so no
  transfer reaches it and nobody can sign for it; it holds the coins of every open lock.

### 2.2 Records and the signed request

| Record | Attributes | Moves |
|---|---|---|
| `HtlcLocked` | `id`, `sender`, `recipient`, `amount_ants`, `hashlock`, `expiry_height`, `auth` (the signed request, canonical JSON, as AIP-4 R6 records seal it) | sender → escrow, plus its `NetworkFee` record (route `htlc_lock`) |
| `HtlcClaimed` | `id`, `preimage` (64 lowercase hex characters), `recipient`, `amount_ants` | escrow → recipient |
| `HtlcRefunded` | `id`, `sender`, `amount_ants` | escrow → sender |

Attribute values are strings, as in every record.

`htlc_lock` is a fee route (`fee::FEE_ROUTES`). Its signed payload, as the website signs it:

```json
{"route": "htlc_lock", "wallet": "ANET…", "recipient": "ANET…", "amount_ants": "150000000",
 "hashlock": "<64 lowercase hex>", "expiry_height": 60150, "deadline": "2027-01-17T12:00:00Z",
 "counter": {"chain": "bnb-56", "contract": "0x…", "lock": "0x<64 hex>", "trade": "t-1042"},
 "network_fee_ants": 25000}
```

`amount_ants` is a number or a decimal string, signed as sent; `deadline` and `counter` are null
when unused. `counter` binds the lock to the other chain for the website; consensus checks only its
size and never reads it.

### 2.3 Rules

From *H*, the producer before it accepts an operation and every follower on every sealed record
reject:

- **R1. Locks.** A lock whose `auth` is not a valid `htlc_lock` signature for this chain by
  `sender`, whose payload does not name the record's `wallet` (the sender), `recipient`,
  `amount_ants`, `hashlock` and `expiry_height`, or whose `id` is not its `action_hash`; a nonce not
  above the last one sealed for (sender, `htlc_lock`); a recipient that is not another valid
  wallet; an amount of 0; a hashlock that is not 64 lowercase hex characters or is all zero; an
  expiry height not 12 to 2,016 blocks above the lock's height; a deadline that is not an RFC 3339
  time; a counter that is not a JSON object of at most 512 bytes; a missing network fee (v4.9; AIP-4
  R4).
- **R2. Claims.** A claim of a lock that is not open or was sealed in the same block; at or above
  *E*; whose preimage is not exactly 32 bytes (64 hex characters) whose SHA-256 is the hashlock
  (§2.4); that pays anyone but the recipient or another amount.
- **R3. Refunds.** A refund below *E*, of a lock that is not open, or that pays anyone but the
  sender or another amount.
- **R4. Escrow.** After every block the escrow holds exactly the open locks.
- **R5. Vesting (AIP-2).** A lock takes the sender's unlocked coins first (after the network fee,
  as a transfer does). Coins still vesting may make up the rest only when the recipient holds 1,000
  sealed sessions; they keep their unlock times in escrow and in the wallet the claim (recipient) or
  refund (sender) pays. Otherwise the block spends locked ANTS outside a transfer and is rejected.
- **R6. Attribution (AIP-4).** The replay applies each record's payment; nothing else may move a
  balance.
- **Before *H*:** any block with an HTLC record is rejected, and the routes answer
  "AIP-5 (hash time-locked transfers) is not active yet: it activates at block *H*".

### 2.4 The preimage is exactly 32 bytes

The BNB Chain contract takes the secret as a `bytes32` (`claim(bytes32 id, bytes32 preimage)`,
hashlock `sha256(abi.encodePacked(preimage))`, SHA-256 of exactly 32 bytes) and refuses a zero
hashlock. Layer 1 follows it: a lock's hashlock is 64 hex characters, never all zero, and a claim's
preimage exactly 32 bytes. Otherwise a buyer could choose *h* as the hash of a 31- or 33-byte
secret, claim the ANET on Layer 1 with it, never let the seller claim on BNB Chain, and refund the
payment there after *T*. `POST /htlc/claim` takes 64 hex characters (either case, `0x` optional)
and refuses any other length; `HtlcClaimed` seals them as 64 lowercase hex characters, which a
keeper passes unchanged to the BNB Chain claim.

### 2.5 Producer

- **Deadline (policy, not consensus).** The producer refuses a claim requested at or after the
  lock's signed deadline: "the lock's deadline *D* has passed; it can only be refunded at its expiry
  height *E*". Layer 1 blocks come only when there is work (pauses of 7.8 and 10.7 days,
  amendment 5.3), so *E* is no fixed time and may come after *T*; the deadline keeps an honest
  producer from accepting a claim the seller could no longer match on BNB Chain. Followers never
  read a clock, so this can never stall a block. Refunds stay height-based. It also refuses a lock
  whose deadline has passed.
- **Heartbeat blocks (policy, not consensus; ANET Core 0.12.1, owner decision of 28 December 2026).**
  While any lock is open, the producer seals a block at least every 5 minutes
  (`htlc::HEARTBEAT_SECONDS`), even with no other work, so expiry heights keep pace with time: a lock
  expiring 73 blocks ahead expires within about 6 hours instead of after a pause of days. Followers
  check nothing new, and blocks still come faster when there is other work.
- It checks a lock's nonce under its state lock (`SealedActionNonces`), debits the fee with
  `with_network_fee` (restored if the lock is refused) and judges every rule on its sealed state as
  followers judge it; a claim or refund settles a lock in its state at once, so the next request
  sees it settled. A lock that needs coins still vesting waits until the sender's queued transfers
  are sealed: its block spends the unlocked coins on the lock first, and the transfers were accepted
  on them.
- **Pending operations.** A claim or refund it accepted shows at once on its `GET /htlc/:id` and
  `GET /htlc`: status `claimed` or `refunded`, and `"pending": true` until the block that seals it.
  Followers report it once sealed. **From ANET Core 0.12.2 (policy, not consensus; owner directive of
  28 December 2026) a pending claim shows `"preimage": null`**, its secret only once sealed: a restart
  forgets an unsealed claim and its deadline may pass before it can be sent again, so a secret shown
  earlier could pay the BNB Chain side while the buyer's claim never seals. Keepers act on sealed claims
  (A Network's keeper also waits until an independent follower shows the same seal). Before 0.12.2 the
  preimage showed at once.
- A restart forgets operations not yet sealed: a claim or refund can be sent again by anyone, a lock
  must be signed again (a new nonce, so a new `id`).
- **Late claims (policy, not consensus; ANET Core 0.12.3, owner directive of 28 December 2026).** A
  producer that stops sealing but stays up (a database outage, a paused host) keeps the claims it
  accepted and would seal them on resuming, possibly after the BNB Chain timelock *T* that *D*
  protects: the buyer could then refund on BNB Chain and also receive the ANET. The producer never
  seals a claim `htlc::LATE_CLAIM_SECONDS` (300 s) or more after its lock's *D*: it exits instead,
  and the restart drops every unsealed operation, so the lock stays open and refunds from *E*.
  Blocks seal within seconds of a claim, so a claim accepted before *D* is this late only when block
  production stopped. Followers do not check this; making it a consensus rule needs its own AIP (draft: `aip-10.md`).

### 2.6 Routes

Producer: all six. Followers (`--rpc-bind`): the three `GET` routes, from their own verified state.
Both return the same JSON for sealed data. Errors are `{"error": "..."}` (400 rule, 401 signature
or payload, 404 unknown lock, 409 nonce).

| Route | Request | Response |
|---|---|---|
| `POST /htlc/lock` | `{"wallet", "recipient", "amount_ants", "hashlock", "expiry_height", "deadline", "counter", "auth"}`, the signed fields of §2.2 without `route` | the lock (below), `"pending": true` |
| `POST /htlc/claim` | `{"id": "<64 hex>", "preimage": "<64 hex, 0x optional>"}`, unsigned, no fee | the lock, `"status": "claimed"`, `"pending": true` |
| `POST /htlc/refund` | `{"id": "<64 hex>"}`, unsigned, no fee | the lock, `"status": "refunded"`, `"pending": true` |
| `GET /htlc/:id` | | the lock |
| `GET /htlc?wallet=&status=` | both optional: locks the wallet sends or receives; `open`, `claimed`, `refunded` | `{"wallet", "status", "locks": [lock, …]}`, newest first |
| `GET /accounts/eligible?offset=&limit=` | `limit` 100 by default, at most 500; at every height | `{"threshold_sessions": 1000, "total", "offset", "limit", "accounts": [{"address", "sessions", "ants_balance", "unlocked_ants", "is_bootstrap"}]}`: wallets with 1,000 sealed sessions by sessions, then address; `unlocked_ants` null before AIP-2 |

A lock: `{"id", "sender", "recipient", "amount_ants", "hashlock", "expiry_height", "deadline",
"counter", "status", "locked_height", "settled_height", "preimage", "unlocks", "pending"}`, where
`unlocks` lists the lock's ANTS still vesting in escrow (`[{"unlock_ms", "ants"}]`, null before
AIP-2), so a buyer sees before claiming what it will receive. `/node/status` reports
`ledger.aip5_height`.

## 3. Compatibility

**Not a soft fork:** AIP-5 widens what followers accept. A follower before this release rejects the
first block with an HTLC record: its `NetworkFee` route is unknown to it ("malformed network fee
record") and, from AIP-4's height, the record's balance changes have no record it knows (R1 of
AIP-4). The producer, the standby and every follower must run the implementing release before *H*;
one that does not stops at that block. Blocks without HTLC records are unchanged, and so is every
response except the new routes and `aip5_height`.

## 4. Activation

- **Mainnet: *H* = 60,000** (`ACTIVATIONS`, `src/htlc.rs`), after AIP-2 (48,000), AIP-3 (53,000) and
  AIP-4 (58,000): AIP-4 attributes every HTLC balance change from its first block. Dates are
  estimates: blocks come only when there is work.
- The release that compiles *H* must be live at least one day before it (`docs/AIP.md`), and long
  enough before it for followers to upgrade (§3). The specification is sealed on Layer 1 with a
  `ProtocolUpdate` record.

## 5. Security

| Attack | Result |
|---|---|
| The producer seals a lock the seller did not sign, or for other terms | Rejected (R1) |
| It replays a signed lock | Rejected: nonce (R1); `id` is unique |
| It claims without the secret, or pays a claim or refund to someone else | Rejected (R2, R3, R6) |
| A buyer claims with a 31- or 33-byte secret whose hash is the hashlock, then refunds on BNB Chain | Refused and rejected (§2.4): the preimage is exactly 32 bytes; a zero hashlock is refused |
| It settles a lock twice, or claims and refunds it | Rejected (R2, R3: only an open lock settles) |
| It refunds early or claims late | Rejected (R2, R3), by height |
| It moves coins out of the escrow without a record | Rejected (R4, and AIP-4) |
| A seller locks coins still vesting for a buyer below 1,000 sessions | Refused and rejected (R5) |
| A buyer receives coins still vesting without knowing it | Not possible unless it has 1,000 sessions; the lock's `unlocks` shows them before it reveals the secret |
| Anyone front-runs a claim or refund | Harmless: a claim pays only the recipient, a refund only the sender |
| **The producer censors a claim:** it holds back the buyer's claim until *E*, then the seller refunds, and the secret it saw lets the seller claim the BNB Chain payment | **Not prevented** with one producer. The buyer reveals the secret only to the producer; it should claim early, on a lock its own node shows sealed, well before *D* and *E*. A claim not sealed within a few blocks is evidence; any keeper can resend it (claims are unsigned) |
| The producer accepts a claim after the deadline | Not rejected by followers (§2.5 is policy); bounded by *E* |
| A wallet reveals the secret after *D* | The producer refuses the claim but has seen the secret: wallets must check *D* themselves and never send the secret after it |
| It delays or leaves out a lock or refund | Not prevented, as for every operation; the coins stay in escrow, then refund from *E* |
| **Timeouts across the two chains** | The seller is safe while every claim Layer 1 accepts comes well before *T*: with an honest producer claims stop at *D*; A Network's website signs *D* = *T* − 12 h, leaving a keeper 12 hours to claim on BNB Chain. *E* binds even a dishonest producer but is no fixed time, so it cannot replace *D*; from 0.12.1 an honest producer seals a block at least every 5 minutes while a lock is open (§2.5), which bounds the time to *E*, but a stopped producer still stalls it. The buyer needs the lock sealed and *D* and *E* far enough ahead (at least 12 blocks) before revealing the secret. The website should always sign a deadline. A claim accepted but not sealed is the buyer's exposure: if its secret paid the BNB Chain side and a restart then dropped the claim past *D*, the seller would keep both, so from 0.12.2 the producer shows a claim's secret only once sealed and keepers act only on sealed claims; a dropped claim leaves both sides refundable. A producer that stopped sealing and resumes would seal such a claim late: from 0.12.3 it exits instead (§2.5, late claims), so no claim seals 5 minutes or more past *D*; the operator rule (restart after a long stall, never resume) remains as a second line. This is producer policy: a dishonest producer can still seal late, and only a consensus rule could stop it |
| Spam | Every lock pays the 25,000 ANTS network fee; claims and refunds are free but each lock settles once, and the producer refuses invalid ones |

## 6. Test plan

- **Unit tests:**
  - `htlc::a_claim_reveals_exactly_the_32_byte_secret_the_bnb_chain_contract_takes`: 64 hex
    characters normalized (case, `0x`); 31- and 33-byte secrets refused even when their hash is the
    hashlock; the right secret accepted, a wrong one refused; hashlock (zero, case, length),
    expiry bounds, amount, recipient, deadline and counter rules; mainnet's height.
  - `htlc::a_claim_is_refused_from_the_signed_deadline`: accepted 1 ms before *D*, refused at and
    after it, any time without a deadline.
  - `htlc::a_heartbeat_block_is_due_only_while_a_lock_is_open` (producer policy, 0.12.1): due once
    the latest block is 300 s old while a lock is open; never without an open lock or before a block.
  - `htlc::a_claim_is_too_late_to_seal_well_after_its_deadline` (producer policy, 0.12.3): too late
    from 300 s after *D*, never without a deadline. End to end: rmp-site
    `backend/scripts/p2p-timeout-drill.sh` pauses a producer that accepted a claim past *D* + 300 s;
    resumed, it exits without sealing, and after the restart both sides refund.
- **Public testnet, 28 December 2026 (ANET Core 0.12.1):** a lock sealed in block 431 (01:31:44 UTC)
  with no other work; the producer sealed empty heartbeat blocks 432 (01:36:46) and 433 (01:41:48),
  each with both block signatures (AIP-9); `--verify-peer` with 0.12.1 passed on all 434 blocks; the
  lock was then claimed.
  - `htlc::locks_settle_once_by_their_preimage_before_expiry_or_by_refund_from_it` (followers, with
    AIP-4): a lock before *H*, without its fee, with an altered amount, or claimed in its own
    block is rejected; a lock from a sender with 999 sessions passes (White Paper v6.0); a wrong
    preimage, an early refund, a second claim, a reused nonce and a late claim are rejected; the
    claim and the refund pass.
  - `htlc::the_escrow_holds_exactly_the_open_locks`: 1 ANTS moved out of the escrow is rejected by
    R4 alone without AIP-4, and by AIP-4 with it.
  - `vesting::htlc_locks_keep_the_unlock_times_of_locked_coins_through_claim_and_refund`: coins
    still vesting refused for a fresh wallet, kept with their unlock times through a claim and a
    refund; unlocked coins go first; a restart replay rebuilds the escrow.
  - `rpc::htlc_request_tests::the_website_lock_request_rebuilds_its_signed_payload`: the website's
    exact payload (string amount, whole-second deadline, BNB Chain counter) matches what the node
    rebuilds and verifies.
  - `state::…sealed_action_nonces…`: a sealed lock's nonce is restored at startup.
- **Devnet:** `DEVNET_AIP5=1 scripts/devnet/aip2-test.sh` (AIP-2 and AIP-4 as 0.9.0, AIP-5 one block
  after AIP-2): the routes answer before *H*; B locks coins still vesting for D, refused for a fresh
  wallet; wrong, 31- and 33-byte preimages and an early refund are refused; anyone claims with the
  secret (`0x`, upper case); the producer serves the pending claim and its preimage at once; D gets
  the coins with B's unlock times; C's lock is refused a claim after its deadline, and expires and is
  refunded; the follower verifies every record and serves the same locks and eligible wallets; a
  follower without AIP-5 rejects the first HTLC record.
- **History:** the replays of `docs/aips/aip-4.md` §6 pass unchanged (no HTLC record exists before
  *H*), with the same producer state digest.

## 7. Questions for the owner

1. **Deadline.** Optional, as specified. Should a lock without a deadline be refused, since the
   seller's protection against a stall depends on it (§5)? The website always signs one.
2. **Expiry window.** 12 to 2,016 blocks. With blocks only when there is work, 2,016 blocks can last
   weeks; is that the right ceiling for coins waiting in escrow?
3. **Bootstrap seats** may sell like any wallet; `/accounts/eligible` marks
   them (`is_bootstrap`). Refuse them, as `.ant` names and Creator NFT purchases do?
4. **Free claims and refunds.** No fee, so a keeper needs no ANET; each lock settles once. Keep?
