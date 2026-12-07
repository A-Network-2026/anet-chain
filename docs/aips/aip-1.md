# AIP-1: PI/ANET peer-to-peer market

| Field | Value |
|---|---|
| Kind | Consensus (new chain feature) |
| Standard | `anet-pi-market-v1` |
| Status | Draft, revision 3 (answers the design review of 2026-12-07 and its re-review). The owner approved building the market on 2026-12-07 |
| Activation | A block height set by the release that implements it, after the community vote on the market; never earlier |

## 1. Motivation

Miners who reach 1,000 sessions receive native ANET on Layer 1, and many hold PI. They have no way to
exchange one for the other without handing either asset to a third party. The NFT Identity Terms
(nft-terms-2026-12-07) and whitepaper 5.5 announce a PI/ANET market that requires an NFT Identity and
1,000 verified sessions and is offered only on a-network.net.

This AIP specifies that market so that **A Network never holds either asset**:

- the seller's ANET waits in a Layer 1 escrow that only these rules can move;
- the buyer pays PI directly to the seller's own Pi account;
- the escrow pays the buyer when that payment is attested from Pi's public ledger (§7, §13); the
  seller gets the ANET back only by cancelling an offer that has no live reservation.

### Trust model

**Settlement assumes an honest producer payment oracle. Followers verify A Network authorization,
state transitions and balances, not the truth of Pi payments. This exchange is not atomic across
chains.** A dishonest producer could settle a reservation that was never paid (the seller loses the
ANET) or expire one that was paid (the buyer loses the PI and the bond). Every attestation carries its
Pi evidence (§9), so such an act is provable after the fact, but nothing in this AIP prevents it or
restores the funds. Removing this trust needs independent attestations enforced by consensus (§17).

## 2. Lifecycle

```
pim_create ──> OPEN ──pim_take──> RESERVED ──pim_settle──> SOLD
                 ^                    │
                 └──── pim_expire ────┘
OPEN ──pim_cancel──> CANCELLED
```

An offer is `open` (no live reservation), `reserved` (exactly one live reservation), `sold` or
`cancelled`. A reservation is `live`, `settled` or `expired`. `sold`, `cancelled`, `settled` and
`expired` are terminal. Every offer and reservation is kept forever and its id is never reused.

Offer fields:

| Field | Rule |
|---|---|
| `offer_id` | `PIM-` + first 20 uppercase hex characters of `sha256("anet-pi-market-v1|offer|" + SELLER + "|" + NONCE)` |
| `seller` | the wallet that signed `pim_create`; `SELLER` is its canonical uppercase form, as in the `action-v1` signing preimage |
| `amount_ants` | ANET sold, in ANTS: 1,000,000 (0.01 ANET) to 2^53−1 |
| `price_pi_stroops` | price in PI stroops (1 PI = 10,000,000): 1,000,000 (0.1 PI) to 10,000,000,000,000 (1,000,000 PI), a multiple of `TAG_STEP_STROOPS`, so every invoice has at most 6 decimal places |
| `pi_address` | the seller's own Pi account: a 56-character `G…` StrKey with a valid checksum (§6) |

`NONCE` is the decimal `nonce` of the `pim_create` authorization, the same value its signature covers.
A create whose `offer_id` equals any existing offer id is rejected. Offers cannot be edited; to change
one, cancel it and create another. There are no partial fills in v1.

Reservation fields:

| Field | Rule |
|---|---|
| `reservation_id` | `PIR-` + first 20 uppercase hex characters of `sha256("anet-pi-market-v1|reservation|" + offer_id + "|" + BUYER + "|" + NONCE)`, with the buyer's canonical wallet and the `pim_take` nonce |
| `buyer` | the wallet that signed `pim_take` |
| `invoice_amount_stroops` | the exact PI the seller's account must receive (§6) |
| `bond_ants` | `max(RESERVATION_BOND_MIN_ANTS, amount_ants × RESERVATION_BOND_BPS / 10,000)`, rounded down |
| `sealed_at_ms` | the market clock (§4) of the block that seals the reservation. It sets the deadline; it is not a lower bound for payments (§7) |
| `pay_by_ms` | `sealed_at_ms + RESERVATION_MS`, the payment deadline |
| `pi_ledger_watermark` | the last Pi ledger the watcher had fully read when the producer sealed the reservation |
| `sealed_height` | the height of that block; its hash is served with every invoice |

## 3. Constants

| Constant | Value |
|---|---|
| `ESCROW_ADDRESS` | `__pi_market_escrow__` |
| `PI_NETWORK` | `pi-mainnet` (Pi Network Mainnet) |
| `RESERVATION_MS` | 1,800,000 (30 minutes to pay) |
| `EXPIRY_DELAY_MS` | 3,600,000 (an unpaid reservation can expire 60 minutes after `pay_by_ms`, at the earliest) |
| `TAG_STEP_STROOPS` | 10 (0.000001 PI) |
| `MAX_TAG` | 9,999 |
| `MAX_OPEN_OFFERS_PER_SELLER` | 10 offers that are `open` or `reserved` |
| `RESERVATION_BOND_BPS` | 200 (2% of `amount_ants`) |
| `RESERVATION_BOND_MIN_ANTS` | 2,500,000 (0.025 ANET, 100 network fees) |
| `NO_PAY_COOLDOWN_MS` | 86,400,000 (24 hours) |

The escrow is not a wallet: it cannot sign, mine, receive activation credits, hold a vesting anchor or
swap out.

## 4. Clock

- The **market clock** of a block is its `epoch_end`, in milliseconds. Every `PiMarket` event's
  timestamp must equal the `epoch_end` of the block that contains it. A block with market events must
  have an `epoch_end` no earlier than its own `epoch_start` and no earlier than the `epoch_end` of the
  previous block with market events, so the market clock never goes back.
- Deadlines use checked 64-bit arithmetic; an overflow rejects the operation.
- Whether a payment was on time is decided by the **Pi ledger close time** sealed in `pim_settle`, not
  by when the watcher saw it.
- Followers check these rules, never their own clocks. They cannot check that block times or Pi ledger
  times match real time: the 30- and 60-minute windows are only as accurate as the honest producer and
  oracle of §1.

## 5. Eligibility

Seller and buyer must each, on the state before the block:

1. pass the `.ant` lifecycle check (`domain::check_eligible`): at least 1,000 verified mining sessions
   and a sealed Layer 1 settlement;
2. hold an NFT Identity sealed in an earlier block (`creator_nft::check_identity`);
3. not be listed in `EXCLUDED_WALLETS` (Appendix A).

A buyer must also be outside its no-pay cooldown (§8).

`EXCLUDED_WALLETS` is a fixed list per chain, compiled into the implementing release and sealed with
this specification. The producer and every follower use the same list; no node reads it from its own
configuration (such as `ANET_BOOTSTRAP_VALIDATORS`). Changing it needs a new AIP.

## 6. Invoices

An **invoice** is the key `(PI_NETWORK, pi_address, invoice_amount_stroops)`: what must arrive in the
seller's account.

When the producer seals a `pim_take`, it gives the reservation the smallest `tag` from 1 to `MAX_TAG`
for which

```
invoice_amount_stroops = price_pi_stroops + tag × TAG_STEP_STROOPS
```

forms an invoice that **no reservation has ever had**, for any offer and any seller using that
`pi_address`. The invoice is bound to that reservation forever: it is never released or reused, even
after the reservation is settled or expired. A late or repeated payment therefore can never be
credited to another reservation. If all 9,999 invoices are taken, the take is refused before any fee
or bond is charged; the seller can offer a different price or address.

Paying:

- The buyer pays from any Pi wallet. The market page shows the amount the seller's account must
  **receive exactly**, with a copy button and a QR code.
- Exchanges deduct fees, so the page shows a withdrawal amount only for an exchange on its published
  list: one with a fixed withdrawal fee in PI, confirmed by a test withdrawal, that accepts the
  decimal places the amount needs. The amount shown is the invoice plus that fee. For any other
  exchange the page shows no amount and asks the buyer to pay from a Pi wallet, because automatic
  settlement is not supported. The list belongs to the website, not to consensus: matching (§7) only
  looks at the amount delivered.
- A memo is optional and only informational; matching never uses it. There is no tolerance on the
  amount.
- `pi_address` must be the seller's own Pi account. An exchange deposit address that needs a memo is
  not supported: a payment without the exchange's memo can be lost at the exchange.

## 7. Matching a payment

A Pi payment operation `P` settles reservation `R` only if:

1. `P` is an operation of type `payment` in the native asset, in a successful transaction on
   `PI_NETWORK`. Path payments, account creation, claimable balances and all other operation types
   are excluded in v1;
2. `P`'s destination is `R`'s `pi_address` and the amount it delivers, in stroops, equals
   `R.invoice_amount_stroops`;
3. `P` is in a Pi ledger after `R.pi_ledger_watermark` that closed at or before `R.pay_by_ms` (Pi
   close times are whole seconds, compared in milliseconds). The watermark is the only lower bound:
   a reservation is payable as soon as it is stored (§12), which can be up to one epoch before
   `sealed_at_ms`, because the producer seals a block during its epoch, before its `epoch_end`;
4. its **payment id** `(PI_NETWORK, transaction hash as 64 lowercase hex characters, operation index
   in the transaction)` was never used by an earlier settlement, in an earlier block or earlier in the
   same block. Other operations of the same transaction stay usable;
5. `R` is `live`.

A matching payment can be settled whenever it is found: there is no settlement deadline.

## 8. Expiry

The producer seals `pim_expire` for a live reservation `R` only when all of these hold:

- the watcher has read every payment to `R.pi_address`, with no read error, through a Pi ledger `S`
  that closed after `R.pay_by_ms`;
- no match for `R`'s invoice is waiting to be sealed; and
- the market clock is at least `R.pay_by_ms + EXPIRY_DELAY_MS`.

If any of these is unknown, `R` stays live: the offer can be neither cancelled nor reserved again, and
the bond stays in escrow.

Followers check that `R` is live, that the clock rule holds, that the sealed
`pi_scanned_through_ledger` (`S`) is after `R.pi_ledger_watermark` and that the sealed
`pi_scanned_close_ms` (the close time of `S`) is after `R.pay_by_ms`. They cannot check that these Pi
facts are true or that no payment exists (§1).

On expiry the offer is `open` again with its ANET still in escrow; the bond goes to the seller as
compensation; the buyer cannot take any offer until `cooldown_until_ms = clock + NO_PAY_COOLDOWN_MS`;
and `R`'s invoice stays bound to `R`.

## 9. Operations

| Operation | Signer | Rule |
|---|---|---|
| `pim_create` | seller | eligible (§5); fewer than `MAX_OPEN_OFFERS_PER_SELLER` offers that are `open` or `reserved`; valid fields; spendable balance covers `amount_ants + 25,000` after every earlier debit in the block |
| `pim_take` | buyer | eligible (§5); not the seller; the offer is `open`; the buyer has no live reservation and no running cooldown; signs the offer's exact `offer_id`, `amount_ants`, `price_pi_stroops`, `pi_address` and `bond_ants`; an invoice is free (§6); spendable balance covers `bond_ants + 25,000` after every earlier debit in the block |
| `pim_cancel` | seller | the offer is `open` |
| `pim_settle` | producer | §7, sealing `reservation_id`, `pi_address`, `pi_tx_hash`, `pi_op_index`, `pi_amount_stroops`, `pi_ledger` and `pi_ledger_close_ms` |
| `pim_expire` | producer | §8, sealing `reservation_id`, `pi_scanned_through_ledger` and `pi_scanned_close_ms` |

## 10. Balances

Each event moves exactly:

| Event | Movements | Network fee |
|---|---|---|
| `pim_create` | seller → escrow: `amount_ants` | seller |
| `pim_take` | buyer → escrow: `bond_ants` | buyer |
| `pim_cancel` | escrow → seller: `amount_ants` | seller |
| `pim_settle` | escrow → buyer: `amount_ants + bond_ants` | none |
| `pim_expire` | escrow → seller: `bond_ants` | none |

At every block, using 128-bit sums:

```
escrow balance = Σ amount_ants of offers that are open or reserved
               + Σ bond_ants of live reservations
```

Exact payouts are checked, not only totals:

- A block that contains a `PiMarket` event is a **market block**: it holds no transactions, no
  activation credits and no events other than `PiMarket` events and their `NetworkFee` records.
- In a market block, each wallet's balance must change by exactly its movements above, minus the
  network fees it paid, plus its share of those fees (`fee_per_miner` to each of `block.miners`, the
  remainder to the fee reserve, as amendment 4.9 splits them). Any other change, such as a payout to
  another wallet or of another amount, makes the block invalid.
- Each event applies all its movements or the block is invalid.

Market movements are plain balance moves, like peer-to-peer transfers. They never change a wallet's
mined total (`total_activated_ants`) or its vesting anchor. Swapping out to wANET still checks the
vesting schedule on the wallet's balance, as it does after any transfer.

## 11. Ordering, signatures and replay

- Events of a market block apply in the order sealed in `block.events`. Eligibility (§5) is judged on
  the state before the block; every other rule of §9 on the state left by the previous event. The
  producer's local queues only decide what it seals; followers use the sealed order alone.
- `pim_create`, `pim_take` and `pim_cancel` are `action-v1` envelopes on chain
  `anet-private-mainnet-1`, built like Creator NFT operations (CREATOR_NFT_SPEC §5): the signed
  payload contains `route`, the fields below and `"network_fee_ants": 25000`.
- Nonces per `(wallet, action)` strictly increase. The rebuild of nonces from sealed history
  (`SealedActionNonces`) and the fee-route check include the three routes.
- Every sealed event must equal, attribute for attribute and with the same timestamp, the event a
  follower recomputes from the signed payload and its own registry.
- All amounts, balances and deadlines use checked 64-bit arithmetic and escrow sums use 128-bit
  arithmetic; an overflow invalidates the operation.

| Route | `POST` | Signed fields |
|---|---|---|
| `pim_create` | `/pi-market/create` | `amount_ants`, `price_pi_stroops`, `pi_address` |
| `pim_take` | `/pi-market/take` | `offer_id`, `amount_ants`, `price_pi_stroops`, `pi_address`, `bond_ants` |
| `pim_cancel` | `/pi-market/cancel` | `offer_id` |

`pim_settle` and `pim_expire` are not signed by a user; only the producer seals them, inside a block
that carries the producer's signature (amendment 5.3).

## 12. Pending is not payable

- An accepted operation is pending until the market block that contains it is stored. `POST
  /pi-market/take` answers `{"status": "pending", "payable": false, "reservation_id": …}`.
- The market registry changes only through stored blocks. Invoices and
  `GET /pi-market/reservations` come only from stored reservations, each with `sealed_height` and that
  block's hash. The watcher reads only those.
- A stored reservation is payable at once, until `pay_by_ms`. Payments in Pi ledgers the watcher had
  already read when the reservation was sealed (up to its watermark) never match it. If the producer
  restarts before storing the block, the take is lost before anything was payable.

## 13. Settlement flow

1. The watcher (the A Network backend) reads `GET /pi-market/reservations` and, for each
   `pi_address`, pages through Pi's public Horizon payments with a stored cursor, without gaps.
2. It records each match (§7) with its payment id, delivered amount, ledger and close time, and keeps
   the last ledger it read completely for each address.
3. The producer seals `pim_settle` for each match and `pim_expire` when §8 allows.
4. Every node checks §4–§11 and applies §10.

## 14. Fees

`pim_create`, `pim_take` and `pim_cancel` join the network-fee routes of amendment 4.9 (25,000 ANTS
from the signer, sealed as a `NetworkFee` record). `pim_settle` and `pim_expire` pay no fee. There is no
market fee and no commission: A Network receives no PI and no ANET from trades. The bond is not a fee:
it goes back to the buyer or to the seller.

## 15. Events and reads

Each operation is sealed as a `PiMarket` event with its replayed result: `op`, `offer_id`, the fields of
§2 that it sets or moves and, for signed operations, the authorization.

Reads, served by the producer and every follower from stored blocks:

- `GET /pi-market/config`: `standard`, `activation_height`, `active`, the constants of §3 and
  `EXCLUDED_WALLETS`
- `GET /pi-market/offers`: open offers, newest first (`limit`, `offset`)
- `GET /pi-market/offer/:offer_id`, with its reservations
- `GET /pi-market/seller/:wallet`
- `GET /pi-market/reservations`: live reservations with `pi_address`, `invoice_amount_stroops`,
  `sealed_at`, `pay_by`, `pi_ledger_watermark`, `sealed_height` and the sealing block hash
- `GET /pi-market/reservation/:reservation_id`: status and, once settled or expired, its Pi evidence

## 16. Compatibility and security

A new event type: nodes older than the implementing release reject blocks that contain it, so every
node must upgrade before the activation height. Below it, the producer refuses every market operation
and every node rejects a block with a `PiMarket` event. Earlier history, the supply, issuance, vesting
and fees do not change; ANET only moves between wallets and the escrow.

| Attack | Result |
|---|---|
| Seller takes the PI and keeps the ANET | The ANET is in escrow from creation; cancelling needs an offer with no live reservation |
| Producer pays the escrow to the wrong wallet or amount | Market blocks are reconciled wallet by wallet (§10); the block is invalid |
| Buyer reserves and never pays | Expiry after a complete scan; the bond goes to the seller; 24-hour cooldown; one live reservation per buyer |
| Two prices produce the same amount | Invoices are unique per Pi address and amount across all offers, forever |
| A late payment is credited to the next buyer | Invoices are never reused |
| The watcher is slow | A timely payment settles whenever it is found; expiry needs a scan through a Pi ledger that closed after the deadline |
| One payment used twice, or a batched payment lost | Each payment id (transaction hash and operation index) settles once; other operations stay usable |
| An old payment matches a new invoice | It must be in a Pi ledger after the reservation's watermark and close by its deadline |
| The buyer pays the moment the reservation is stored | It settles: the watermark, not the block's `epoch_end`, is the lower bound |
| An exchange deducts a fee from the payment | The page gives a withdrawal amount only for listed exchanges with a confirmed fixed fee (§6) |
| A take vanishes after the buyer paid | Only stored reservations are payable |
| Seller changes the Pi address after payment | Offers are immutable and the buyer signs the address |
| Two buyers take the same offer | The producer orders them; the second is refused and pays nothing |
| Operator seats trade | `EXCLUDED_WALLETS` is part of consensus |
| The producer lies about Pi payments | Trusted, provable after the fact, not prevented (§1) |

## 17. Test plan and open questions

Tests:

- unit tests for every rule of §4–§12;
- two prices that would collide; an invoice never reused after settle or expiry; refusal when no
  invoice is free;
- a payment found after `pay_by_ms`; a payment in a Pi ledger after the watermark that closed before
  `sealed_at_ms`; expiry refused without a complete scan or when the scanned ledger closed at or
  before `pay_by_ms`;
- two payments in one transaction; a duplicate payment id in one block;
- an unsealed take is not payable; replay of every event and of nonces from sealed history;
- the per-wallet reconciliation of market blocks; the escrow invariant with bonds; bond and cooldown
  flows; an excluded wallet; vesting anchors unchanged;
- `scripts/devnet/multinode-test.sh` with the activation height moved by
  `ANET_TEST_PI_MARKET_HEIGHT` (ignored on `anet-private-mainnet-1`);
- the full-history replay (`verify_downloaded_history`).

Open questions:

- Independent payment attestations enforced by consensus, so no single oracle is trusted.
- Partial fills and offers to buy ANET with PI.
- The bond rate and minimum, after the first months of trading.

## Appendix A: EXCLUDED_WALLETS

| Chain | Wallets |
|---|---|
| `anet-private-mainnet-1` | `ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44`, `ANETE53B24FD164529753D5B2CEA1251D616C923` |
| devnets and tests | none |

These are the two operator bootstrap seats: the `is_bootstrap` validators at
https://explorer.a-network.net/validators and the only addresses in `block.miners` of recent mainnet
blocks (checked 2026-12-07). The implementing release compiles exactly this list. A seat added before
the activation height needs a new revision of this AIP; the activation height cannot be set while a
seat is missing from this list.
