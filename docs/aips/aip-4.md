# AIP-4: Followers attribute every balance change

| Field | Value |
|---|---|
| Kind | Consensus (what followers accept); soft fork for followers |
| Status | Accepted: owner answers to §8 (questions 1, 2 and 5) and the activation height recorded on 2026-12-15. Active from block 58,000 on mainnet (ANET Core 0.9.0) |
| Addresses | Finding H5 of `docs/SECURITY_MODEL.md` (§6, §7); `docs/aips/aip-3.md` §5 (last row) and §8 question 5; `docs/ANT_DOMAINS_SPEC.md` §8 |
| Activation | Mainnet (`anet-private-mainnet-1`): block 58,000, about 11 January 2027, 5,000 blocks after AIP-3 (block 53,000) (§4) |
| Changes to supply, issuance, fees or vesting | None. From the activation height two DEX records also seal their amounts, wraps and unwraps get a record, every DEX, wrap, unwrap, export and portal-lock record seals the wallet's signed request, and wallet migrations and unsigned ANRC-20 records are refused (§2) |
| Implementation | `src/attribution.rs`; mainnet's height is compiled into ANET Core 0.9.0 (devnets: `ANET_TEST_AIP4_HEIGHT`) |

## 1. Motivation

### 1.1 What followers check today

Every block carries the full post-state of each account it changes (`account_state_changes`,
`NodeState::create_block`). A follower applies the block's transfers and fee split, then overwrites
each listed account with its post-state (`replay_block_incremental`, `src/state.rs`). It then checks
that signed transfers, ANRC-20, `.ant` and Creator NFT operations are authorized and replay exactly,
that the `.ant` escrow backs the open bids, the AIP-2 locks, and that native ANET is conserved
(`LedgerVerifier::apply`, `src/ledger.rs`).

Nothing checks that an account's post-state is what the block's operations make it. A block that
moves 1 ANTS from one wallet to another with no operation is accepted by a 0.7.2 follower: supply is
unchanged (unit test `a_balance_moved_without_an_operation_is_rejected_from_the_activation_height`,
AIP-4 inactive; devnet: `scripts/devnet/rogue-peer.py shift`). So a dishonest or compromised producer
could move any balance to any account, as long as the total stays the same.

### 1.2 Every producer path that changes a balance

"Recomputable" means a follower can compute the exact effect from the block's own records and the
state it already holds (its accounts after the previous block, and the previous block's DEX pools and
token registry).

| # | Operation | Producer code | Block record | Recomputable? | AIP-4 (§2) |
|---|---|---|---|---|---|
| 1 | Signed transfer | `queue_transaction`, `create_block` → `apply_block` | `transactions` (signed, nonce, H1) | Yes | Debit amount and fee, credit amount |
| 2 | Fee split and fee reserve | `distribute_fees` | `total_fees_ants`, `miners`, `fee_per_miner` | Yes (who is listed: AIP-3) | Each miner `fee_per_miner`, the reserve the rest |
| 3 | Network fee (v4.9) | `with_network_fee` | `NetworkFee` (payer, route, nonce, hash, fee) | Amount yes; authorization only where the operation seals it (rows 7, 8, 10) | Debit; pays for one operation (R4) |
| 4 | Activation credit | `sync_activated_accounts` (Web2), `apply_session_oracle` (counts only) | `SessionActivation` | Amount yes; its input, the session data, no | Credit; stated total checked (§2.4) |
| 5 | Activation clawback | `sync_activated_accounts` | `SessionActivationClawback` | Amount yes; its cause, lost eligibility, no | Below 1,000 sessions only (§2.4) |
| 6 | Export (bridge burn, portal lock) | `bridge_burn_anet` | `NativeBurned` and `NetworkFee` | Amount yes; the signed request is sealed only for a bridge burn (0.8.2) | Debit; signed request (R6) |
| 7 | `.ant` payments (buy, bid and refund, settle) | `domain_action`, `stage_payments` | `AntDomain`, signed and replayed (`domain::apply_sealed`) | Yes | Payments of the verified record |
| 8 | Creator NFT purchase (proceeds, royalty) | `creator_nft_action`, `stage_creator_nft_payments` | `CreatorNft`, signed and replayed | Yes | Payments of the verified record |
| 9 | NFT Identity | `queue_nft_identity_claims` | `NftIdentity` | No ANET moves on Layer 1 (the service payment is off-chain) | None |
| 10 | ANRC-20 create, mint, transfer | `anrc20_*` | `TokenTransferred` with `auth` (since 0.2.0) | Yes | Fee only; token balances (R3); must be signed |
| 11 | DEX pool creation | `dex_create_pool` | `PoolCreated` (pair, provider, token) | No: amounts and fee not sealed | Seals them; pool math; signed request (R6) |
| 12 | DEX liquidity added | `dex_add_liquidity` | `LiquidityAdded` (LP minted) | No: amounts not sealed (LP units are rounded) | Seals them; pool math; signed request (R6) |
| 13 | DEX liquidity removed | `dex_remove_liquidity` | `LiquidityRemoved` (LP burned, amounts) | Yes, from the pool before the block | Pool math; signed request (R6) |
| 14 | DEX swap | `dex_swap` | `SwapExecuted` (direction, in, out) | Yes, from the pool before the block | Pool math; signed request (R6) |
| 15 | Wrap, unwrap (ANET ↔ WANET) | `dex_wrap_anet`, `dex_unwrap_wanet` | None: only the account and the WANET registry change | No | New records `AnetWrapped`, `WanetUnwrapped`; signed request (R6) |
| 16 | Legacy wallet migration | `migrate_legacy_to_secp` (refused in production by `validate_production_safety_flags`) | `WalletMigration` (only once AIP-2 is active) | Effect yes; its authorization, a reveal of the legacy key, is never sealed | Refused (R5) |
| 17 | Bridge credit | `queue_bridge_credit` (refused: one-way bridge) | unsigned `bridge_credit` transfer | No (treasury funded off chain) | Refused after the issuance checkpoint (H2) |
| 18 | Pi settlement marker, migration re-sweep | retired in 0.7.1 (H3) | unsigned transfers | Funded off chain | Refused from 48,000 (H3) |
| 19 | Legacy issuance | replay top-ups (`allows_replay_sender_topup`), the bootstrap DEX pool of height 44 | none | No | Up to the issuance checkpoint only; later, the sender cannot pay (R1) |
| 20 | Fee share of AIP-2 locked coins | `vesting::Ledger::share_locked_fees` | derived from the fee split | Yes | Balances as row 2; locks unchanged |

Data only the producer has: the Web2 session counts (rows 4, 5), the signed requests of DEX, wrap,
unwrap, export and portal-lock actions, which the producer verifies but, except a bridge burn's,
does not seal before *H* (rows 3, 6, 11 to 15; from *H* it seals them, R6), the migration reveal
(row 16), the bootstrap seat list (AIP-3), its genesis configuration (5,371 accounts and no balances
on mainnet, `MAINNET_GENESIS_CONFIG_SHA256`), and, before *H*, request fields such as swap slippage
limits and deadlines. No other code changes a balance: session counts, seats, validator lists,
proofs, session roots and milestones, app activity and protocol updates do not.

### 1.3 Mainnet history

From the public archive of 10 December 2026 (46,943 blocks, tip height 46,935, SHA-256 `8afbf9d5…`):
10 unsigned legacy transfers (an integration test, a Pi settlement, 4 bridge credits and 4 migration
re-sweeps, heights 1 to 4,770) and no signed one, 9 blocks with fees, no activation credit, no network
fee, 1 wrap, 1 pool creation and 4 swaps (heights 19,577 to 44,541), 3 ANRC-20 creations (heights
33,753 to 33,757) and 378 NFT Identity records; no `.ant` or Creator NFT operation.

Rehearsal (`rehearse_aip4_on_downloaded_history`, §6): 12 blocks break R1 to R5 and every later block
passes, so without R6 the lowest height AIP-4 could apply from is 33,758. With R6 (owner answer 1),
the four swaps break it too: their records carry no signed request. On the chain as of
14 December 2026, 23:12 UTC (48,439 blocks, tip height 48,431) 17 blocks break the rule, among them a
fifth swap at 48,404, and every later block passes, so the lowest height is **48,405**, far below the
activation height 58,000. A DEX record sealed before 58,000 carries no signed request (R6 applies
from *H* only), so each one until then moves this height up.

| Height (position) | Date | Block | Why it fails |
|---|---|---|---|
| 1 (1), 10 (10) | 26, 28 Apr 2026 | integration transfer; Pi settlement | unsigned transfer from a sender funded by a replay top-up |
| 44 (44) | 16 May 2026 | Genesis: Bootstrap DEX Pool | the ANET-USDC pool appears with 10 ANET and no record |
| 165, 1,802, 1,806, 1,809 (169, 1,809, 1,813, 1,816) | 31 May to 11 Jun 2026 | EVM bridge credits | the treasury sender is funded by a replay top-up |
| 19,577 (19,584) | 30 Aug 2026 | DEX wrap | no record: 1 ANET leaves the wallet, 1 WANET appears |
| 19,582 (19,589) | 30 Aug 2026 | DEX pool creation | the record seals no amounts |
| 19,584, 19,623, 19,626 (19,591, 19,630, 19,633) | 30 Aug 2026 | DEX swaps | no signed request (R6) |
| 33,753, 33,756, 33,757 (33,760, 33,763, 33,764) | 22 Oct 2026 | ANRC-20 creations | token records without a signed authorization (before 0.2.0) |
| 44,541 (44,548) | 2 Dec 2026 | DEX swap | no signed request (R6) |
| 48,404 (48,411) | 14 Dec 2026 | DEX swap | no signed request (R6) |

The first seven are the legacy issuance followers already itemize (251.89 ANET, before the issuance
checkpoint at position 4,777). There is no exposure yet: no wallet has an activation credit, and that
legacy ANET, held by six wallets and the two DEX pools, is all there is. It starts with the first
Genesis Unlock (expected 19 December 2026, `docs/aips/aip-2-activation.md` §1).

## 2. Specification

### 2.1 Definitions

- ***H***: the activation height.
- **State before block *N***: what every follower holds after block *N* − 1: its accounts (from the
  replay of every block) and the previous block's sealed DEX pools and token registry.
- **Attributed**: each account's `ants_balance`, `activated_ants` and `total_activated_ants`; each DEX
  pool except its `updated_at` time; the WANET supply; and the balances of WANET and of every token
  with a DEX pool before or after the block. Other token balances are already attributed by the token
  rule (`docs/ANRC20_SPEC.md` §6); session counts are AIP-3's (R2); the `asset_balances` mirror in
  accounts is not used by followers (§8, question 4).

### 2.2 Replay

For a block at height *N* ≥ *H*, a follower replays from the state before *N*, in the producer's
order: first the block's events in order, then its transactions in block order, then its fee split.
A debit takes activated ANTS first (`activated = max(0, activated − amount)`, as `debit_anet`); a
credit changes only ANTS; any overdraft or overflow fails the block.

| Record | Effect |
|---|---|
| `SessionActivation` | `credited_ants` added to ANTS, activated and total activated ANTS; its `total_activated_ants` must equal the replayed total |
| `SessionActivationClawback` | Only for a wallet with fewer than 1,000 sessions before the block; `removed_ants` must equal its replayed activated ANTS; ANTS lose them, activated and total activated ANTS become 0 |
| `NetworkFee` | `fee_ants` debited from `payer` |
| `NativeBurned` | `amount_ants` debited from `address` |
| `AntDomain` | buy: buyer pays the seller the price; bid: the escrow refunds the previous bid, the bidder pays the bid into escrow; settle: the escrow pays the seller |
| `CreatorNft` (buy) | the buyer pays the seller `seller_ants` and the creator `royalty_ants` (not when the creator buys) |
| `PoolCreated` | new from *H*: `anet_amount_ants`, `token_amount_units`, `fee_bps`. The pool `ANET-<token>` must not exist and the fee is at most 300 bps; the provider pays both amounts into it and holds ⌊√(ANTS × units)⌋ LP units |
| `LiquidityAdded` | new from *H*: `anet_amount_ants`, `token_amount_units`. Units within 1 of ⌊ANTS × token reserve / ANET reserve⌋; `lp_minted` = ⌊ANTS × LP units / ANET reserve⌋ > 0 |
| `LiquidityRemoved` | `lp_burned` at most the provider's LP units; it receives ⌊LP × reserve / LP units⌋ of each reserve, both above 0 and equal to the record; a pool with no LP units left is removed |
| `SwapExecuted` | `amount_out` = the pool's own price (`dex::quote_amount_out`: fee, then constant product, rounded down); the trader pays `amount_in` into the pool and receives `amount_out` |
| `AnetWrapped` | new from *H* (`wallet`, `amount_ants`): ANTS become WANET 1:1 |
| `WanetUnwrapped` | new from *H* (`wallet`, `amount_ants`): WANET becomes ANTS 1:1 |
| `TokenTransferred` | `ANET`: none (it mirrors a transaction). Any other token: must carry a signed ANRC-20 authorization; a pooled token moves from `from` to `to` (`MINT` creates units) |
| `WalletMigration` | refused |
| any other record | none |

Transactions debit `amount + fee` from the sender and credit `amount` to the recipient. The fee split
credits `fee_per_miner` to each miner and the rest of `total_fees_ants` to the fee reserve
(`__tpow_fee_reserve__`), all of it when `miners` is empty. Each `PoolCreated`, `LiquidityAdded`,
`LiquidityRemoved`, `SwapExecuted`, `AnetWrapped`, `WanetUnwrapped` and `NativeBurned` record also
seals `auth`, the wallet's signed request (R6).

### 2.3 Rules

A follower rejects a block at height *N* ≥ *H* that breaks any of these, and stops at the last valid
block:

- **R1. Accounts.** Every account the block lists in `account_state_changes` or its records touch ends
  the block with exactly the replayed attributed fields. A change no record explains is rejected, and
  so is a record whose effect is missing.
- **R2. Pools.** Every DEX pool after the block is the replayed pool; none appears, disappears or
  changes otherwise.
- **R3. Tokens.** The WANET supply moves by the ANTS wrapped less the ANTS unwrapped, and every holder
  of WANET or of a pooled token holds exactly the replayed balance.
- **R4. Fees.** While the v4.9 network fee applies, each `NetworkFee` record pays for exactly one
  operation record of its route by the same wallet in the same block (`bridge_burn` and `portal_lock`
  both seal `NativeBurned`), and each such operation has one.
- **R5. Retired records.** `WalletMigration`, and `TokenTransferred` records of tokens other than ANET
  without a signed authorization.
- **R6. Signed requests.** Every DEX, wrap, unwrap and export record carries `auth`, the wallet's
  signed request (a `SignedActionAuthorization`, as ANRC-20 records seal it), and:
  - its signature is valid for this chain and the record's route, the one its request names for an
    export (`bridge_burn` or `portal_lock`), and the request's `route` is that route;
  - it is signed by the record's wallet, which the request names too;
  - every field the route binds equals the record or is honoured by it (table below), and the
    request declares the network fee while it applies;
  - its nonce is above the last one sealed for that wallet and route.

  Amounts may be signed as JSON numbers or decimal strings, as the routes accept them.

  | Route | Record | Signed fields the record must match |
  |---|---|---|
  | `dex_create_pool` | `PoolCreated` | `provider`, `token_symbol`, `anet_amount_ants`, `token_amount_units`, `fee_bps` (null: the default, 30) |
  | `dex_add_liquidity` | `LiquidityAdded` | `provider`, `token_symbol` (the pool's), `anet_amount_ants`, `token_amount_units` |
  | `dex_remove_liquidity` | `LiquidityRemoved` | `provider`, `token_symbol`, `lp_units` (`lp_burned`) |
  | `dex_swap` | `SwapExecuted` | `trader`, `token_symbol`, `amount_in`, `anet_to_token` (the direction); `amount_out` at least `min_amount_out` and the block's height at most `deadline_block` (null: no limit) |
  | `dex_wrap` | `AnetWrapped` | `wallet`, `amount_ants` |
  | `dex_unwrap` | `WanetUnwrapped` | `wallet`, `amount_units` (`amount_ants`) |
  | `bridge_burn` | `NativeBurned` | `sender` (`address`), `amount_ants`, `bsc_recipient`, `token_symbol` |
  | `portal_lock` | `NativeBurned` | `sender` (`address`), `amount_ants`; the destination (`dst_chain_id`, `dst_recipient`) is only inside the sealed request: the release on the destination chain is not tied to it on Layer 1 |

The existing checks (signatures, nonces, fee totals, escrow, supply, AIP-2 locks) are unchanged.

### 2.4 Records whose inputs followers cannot see

These stay explicit, capped exceptions: followers check every cap below, not the input itself.

| Record | Input only the producer has | Checked by followers |
|---|---|---|
| Activation credit | session counts (Web2) | at least 1,000 sessions in the receipt; total activated ≤ sessions × 4,882,812 ANTS, now cumulative because the total is attributed; block total = `activated_supply_ants`; 21,000,000 ANET cap; credited only to the named wallet; AIP-2 lock |
| Clawback | that the wallet lost eligibility | only a wallet below 1,000 sealed sessions; exactly its activated ANTS; the coins leave supply. With AIP-3 R2 (counts never lowered) no wallet activated on chain can be clawed back |
| DEX, wrap and unwrap records | none: the signed request is sealed (R6) | the wallet's signature, nonce, amounts and limits (R6); the wallet's own funds; the pool's price and LP shares; sealed amounts; its 25,000 ANTS fee (R4) |
| Export (`NativeBurned`) | the release on BSC or on the portal's chain | the wallet's signature, nonce, amount and, for a bridge burn, recipient (R6); the wallet's own funds (AIP-2: unlocked only); the coins leave supply; its fee (R4) |
| Network fee of those routes | none | exactly 25,000 ANTS, one per operation record (R4), declared in the signed request (R6) |

Before *H* a dishonest producer could seal, without the wallet's signature, a trade at the pool's
price, a wrap or unwrap, or an export of the wallet's unlocked ANET. From *H* it can no longer: each
of these records carries the wallet's signed request for exactly that operation, sealed once (R6;
question 1). It can still delay or leave out a signed request, and order the requests of a block,
which moves a swap's price within the trader's signed minimum and deadline. It can no longer set a
price, pay itself from another account, or move a balance with no record.

### 2.5 Producer

From *H* the producer seals the new fields and records and refuses wallet migrations. Each DEX, wrap
and unwrap operation seals the signed request its route verified, and a portal lock seals it in its
export record as a bridge burn does (since 0.8.2, at every height). Under its state lock the producer
refuses a request whose nonce is not above the last one it accepted for that wallet and route
(`SealedActionNonces`, as for ANRC-20, `.ant` and Creator NFT requests), so it never seals two out of
order. It runs the same check before it signs a block (`NodeState::create_block`, against its sealed
accounts and the previous block's pools and tokens), as it does for AIP-2: it never seals a block
followers reject.
At every height (the fixes of §3), it lists in `account_state_changes` every account the block's
transfers and fee split touch, changed or not (`state::post_states`), since followers' replay applies
those before the post-states, and it seals only the transfers that the balances before the block
fund.
`/node/status` reports `ledger.aip4_height` (`null` while AIP-4 has no height). Devnets set *H* with
`ANET_TEST_AIP4_HEIGHT`; mainnet and every published chain ignore it.

### 2.6 Constants

None new: the 25,000 ANTS network fee, the 1,000-session threshold and the 300 bps DEX fee ceiling are
today's.

## 3. Compatibility

**Soft fork.** R1 to R6 only narrow what followers accept. Older followers ignore the new records and
fields, so they accept every block valid under AIP-4 and keep following. No RPC response changes,
except the new `aip4_height` in `/node/status`.

AIP-4 cannot apply to the whole history: 17 blocks fail (§1.3, as of 14 December 2026).

- **Must upgrade before *H*: the producer and the standby.** A producer before 0.9.0 seals wraps
  without a record, pool creations without amounts and DEX records without the signed request, which
  R1 to R3 and R6 reject.
- **Followers:** release 0.9.0 asks every follower to upgrade before block 53,000 (AIP-3's height), so
  it enforces AIP-3 and AIP-4. One that does not keeps following without enforcing them.

Two related findings in the 0.7.2 producer, fixed independently of AIP-4, at every height, in its
next release (question 3). 0.7.x followers accept the fixed producer's blocks: the extra post-states
are the accounts' true states, as every listed post-state is, and a block seals fewer transfers.

- **Unlisted offsets.** The producer lists only the accounts whose state changed, while followers
  replay transfers and fee shares on every account they touch before applying the post-states. When
  the only miner pays a network fee and earns it back as its share, and nothing else in its account
  changes (it holds no activated ANTS, and its operation, such as minting its ANRC-20 token to another
  wallet, credits someone else), its account is not listed and every follower credits it 25,000 ANTS
  no record debits: 0.7.2 followers reject the block ("creates 25000 ANTS of native ANET outside
  sealed mining activation"). Other exact offsets between records and transfers leave a follower's
  copy of the account wrong without an error. *Fixed:* the producer lists every account its transfers
  and fee split touch, changed or not (`state::post_states`).
- **Transfers funded in the same block.** The producer funds a transfer from its balances after the
  block's other operations (an activation credit, a swap or unwrap, `.ant` or Creator NFT proceeds),
  while followers apply transfers to the balances before the block. A transfer funded by such a credit
  in the same block is sealed by the producer and rejected by every follower ("without sufficient
  balance"). AIP-4 replays in the producer's order and does not change this. *Fixed:* the producer
  seals a transfer only when both the balances before the block (as followers replay it) and its own
  balances after the block's other operations fund it, counting the transfers sealed before it
  (`state::retain_applicable_transactions`). A transfer that only a credit of the same block funds
  stays queued, with the sender's later transfers, and the next block seals it; it is not dropped.
  One that nothing funds any more is dropped, as before.

## 4. Activation

- **Mainnet: *H* = 58,000**, about 11 January 2027 (owner decision of 15 December 2026), compiled into
  ANET Core 0.9.0 (`ACTIVATIONS`, `src/attribution.rs`) after the full-history replay passed (§6).
  It comes 5,000 blocks, about 14 days, after AIP-3's height, 53,000 (about 28 December 2026); the
  same release sets both.
- *H* is chosen when the owner approves, written into the implementing release, and at least one day
  after that release is live (`docs/AIP.md`).
- Only after AIP-2 (height 48,000) and AIP-3 are active and stable. Proposed: at least 14 days of
  blocks past AIP-3's height with no block rejected by an upgraded follower and no correction pending.
  AIP-4 checks the fee split against `miners`, which AIP-3 fixes; one consensus change at a time keeps
  a failure easy to trace.
- The specification is sealed on Layer 1 with a `ProtocolUpdate` record.

## 5. Security

| Attack | Result |
|---|---|
| The producer moves ANET between accounts with no record | Rejected (R1) |
| It mints in one account and burns the same amount in another | Rejected (R1) |
| It credits a fee share, or the rounding of the fee reserve, to another account | Rejected (R1). Who is listed in `miners` is AIP-3's rule |
| It raises a `.ant` or Creator NFT payment | Rejected: the records are signed and replayed, and R1 applies their payments |
| It charges a wallet a network fee for nothing | Rejected (R4) |
| It pays itself from a pool with a swap at a false price, or burns LP units it does not hold | Rejected (R2) |
| It moves WANET or a pooled token between holders, then unwraps or swaps it into ANET | Rejected (R3) |
| It adds tokens nobody paid to a pool's reserve | Rejected (R2, R3) |
| It moves a wallet's balance with a `WalletMigration` | Rejected (R5) |
| It lowers a wallet's total activated ANTS in a post-state to credit it again | Rejected (R1, and the receipt's stated total) |
| It claws back a wallet with 1,000 sessions | Rejected (§2.2) |
| It seals a trade, wrap, unwrap or export the wallet did not sign | Rejected (R6): the record must carry the wallet's signed request for exactly that operation (question 1) |
| It seals one signed request twice, or another amount, token, pool fee or recipient than the wallet signed | Rejected (R6: nonce and signed fields). The recipient is checked for bridge burns; a portal lock's destination is only inside its sealed request, and the release on the destination chain is not tied to it on Layer 1 |
| It seals a swap below the trader's signed minimum or after its signed deadline block | Rejected (R6) |
| It seals again, after *H*, a request signed before *H* | Not prevented until the wallet's first request of that route after *H*: followers count nonces from *H* (DEX, wrap, unwrap and portal-lock requests are first sealed there; bridge-burn requests have been sealed since 0.8.2 but are counted only from *H*). Bounded by the request's own terms (amounts, minimum, deadline) and the wallet's funds |
| It delays or leaves out a signed request, or orders a block's requests | Not prevented: the producer chooses what it seals, as for transfers. A swap's price then stays within the trader's signed minimum and deadline |
| It seals false activation credits | Not prevented beyond the existing caps: session counts come from the Web2 database (`docs/SECURITY_MODEL.md` §6) |
| An honest producer seals a block AIP-4 rejects | Prevented: it runs the check first and refuses to seal, as for AIP-2 |

## 6. Test plan

- **Unit tests** (`src/attribution.rs`):
  - `a_balance_moved_without_an_operation_is_rejected_from_the_activation_height`: accepted below
    *H* and without AIP-4, rejected from *H*; `aip4_height` reported, `null` when inactive.
  - `every_operation_is_attributed_and_a_post_state_one_ants_off_is_rejected`: transfers with fee
    rounding, an activation credit, a clawback, an export, `.ant` registrations, listings, a purchase,
    two bids and a settlement, an NFT Identity, a Creator NFT mint, listing, sale and resale, a wrap,
    a pool creation, swaps both ways, liquidity added and removed, an unwrap, an ANRC-20 creation, its
    pool and a signed transfer of the pooled token, each sealed as the producer seals it. Each block
    passes; with any listed account ±1 ANTS, 1 ANTS moved between two wallets, a pool reserve +1 or
    1 unit of WANET or of the pooled token moved between holders, it is rejected.
  - `locked_fee_shares_are_attributed_with_aip2`: locked coins pay a fee split 12,500 + 12,500 + 1
    for the reserve; AIP-2 and AIP-4 both pass and the locks stay with the shares; a share moved by
    1 ANTS is rejected.
  - `random_honest_histories_pass_and_one_ants_moved_without_an_operation_is_caught`: 300 random
    blocks of transfers, fee splits, credits and exports pass; 1 ANTS moved between two accounts is
    rejected with AIP-4 and accepted without it.
  - `dex_records_follow_the_pools_own_math`: mainnet's swap at height 19,584 (10,000,000 ANTS for
    9,066,108 WANET) passes; the same swap paying 9,066,109, with balances and reserves to match, and
    a swap whose WANET is paid by another holder are rejected.
  - `records_that_cannot_be_attributed_are_rejected`: a fee without its operation, a wrap without its
    fee, a clawback of a wallet with 1,000 sessions, a receipt with a false total, an unsigned token
    record and a wallet migration.
  - `dex_and_export_records_carry_the_wallets_signed_request` (R6): below *H* a wrap without its
    request passes. From *H* two of each record (wraps, pool creations, liquidity added and removed,
    swaps both ways with a minimum signed as a decimal string and a deadline, unwraps, bridge burns,
    portal locks) pass, and each is rejected without its request, signed by another wallet, signed
    for another chain, with any signed field changed (amount, token, pool fee, direction, LP units,
    BSC recipient, a minimum above the amount out, a deadline below the block) and, the second time,
    with the first request's nonce.
  - `a_fee_share_that_offsets_a_network_fee_is_listed`: the producer's listing (§2.5) passes with and
    without AIP-4; without it the block fails both.
  - `.ant` and Creator NFT tests: the payments read from a sealed record equal the rule engine's.
- **Full-history replay** (`docs/AIP.md`): `verify_downloaded_history` passes with mainnet's height.
  Rehearsal: `ANET_VERIFY_DIR=<dir> cargo test --release -- --ignored rehearse_aip4_on_downloaded_history`
  lists the blocks that break the rule and the lowest height every later block passes, verifies every
  block from that height and rejects the block below it (on 14 December 2026, 23:12 UTC: 48,405, and block
  48,404 is rejected with *H* = 48,404; §1.3; without R6, 33,758 and 33,757).
- **Devnet:** `scripts/devnet/multinode-test.sh` and `scripts/devnet/aip2-test.sh` with AIP-4
  inactive; `ANET_TEST_AIP4_HEIGHT=0 scripts/devnet/multinode-test.sh` (`.ant`, Creator NFTs, ANRC-20,
  fees and activation under AIP-4 from genesis); `DEVNET_AIP4=1 scripts/devnet/aip2-test.sh` (AIP-4
  from the AIP-2 height: locked fee shares, wrap, unwrap, pool creation, liquidity added and removed,
  swaps both ways, an export and a portal lock, each sealed with its signed request, then a peer
  serving the chain with 1 ANTS moved between two accounts is rejected by an AIP-4 follower and
  accepted by a follower without it).
- **Results** (11 December 2026, implementation on `wt-aip4`, rebased on AIP-3, with the producer
  fixes of §3): 223 unit tests pass (203 at 0.7.2, 213 with AIP-3, 220 with AIP-4); the replay of all
  46,943 archived blocks (tip 46,935) passes with AIP-3 and AIP-4 inactive; the rehearsal gives §1.3,
  and AIP-3's rehearsal from 1,862 still passes; devnets: `aip2-test.sh` 35/35 and multinode 97/97
  with AIP-4 inactive, `DEVNET_AIP4=1 aip2-test.sh` 45/45 and multinode with AIP-4 from genesis 97/97
  (in the AIP-4 run of `aip2-test.sh` the producer refused no block and its follower rejected none),
  `aip3-test.sh` 11/11, and `sealing-test.sh` 7/7 for the fixes of §3 (a 0.7.2 or 0.7.1 follower
  accepts every block).
- **Results of ANET Core 0.9.0** (15 December 2026, R6 and mainnet's height): 234 unit tests pass
  (233 at 0.8.5); the replay of the chain up to 14 December 2026, 23:12 UTC (48,439 blocks, tip
  48,431, the last 311 from the standby) passes with AIP-3 at 53,000 and AIP-4 at 58,000, and so does
  AIP-3's rehearsal from 48,000; the AIP-4 rehearsal gives §1.3 (every block from 48,405 passes); the
  producer's restart replay rebuilds the same state as 0.8.5 on that history (5,381 accounts, digest
  `14a1e58c…4fff13`); devnets: `DEVNET_AIP4=1 aip2-test.sh` 50/50 (every DEX,
  wrap, unwrap, export and portal-lock record sealed its request and the follower checked it; the
  producer refused no block), `aip2-test.sh` 39/39, `cli-wallet-test.sh` 34/34.

## 7. Alternatives considered

- **Followers compute every post-state and ignore `account_state_changes`.** Same result with a larger
  change; the sealed post-states remain the producer's commitment (`state_root`), and AIP-4 checks it.
- **Seal the signed request of DEX, wrap, unwrap and export records.** Closes the §2.4 exception for
  them. First proposed separately because it touches eight RPC routes (question 1); adopted from *H*
  (R6) without changing their payload formats, since every route already verifies the request.
- **Trust the amounts in DEX records and check only that pool reserves move by them.** Leaves a
  self-consistent swap at a false price, which drains a pool.
- **Keep wallet migrations as an uncapped exception.** Any wallet could be emptied into another.
- **Check conservation per record.** Does not catch a move between two accounts.

## 8. Questions for the owner, and answers

The owner answered questions 1, 2 and 5 on 2026-12-15; question 4 stays open.

1. **Signed DEX and export records.** Seal the signed request (`auth`) in DEX, wrap, unwrap, export and
   portal-lock records from a later height, as `.ant` and Creator NFT records already do, so followers
   check the wallet's signature and nonce and the §2.4 exception closes?
   *Answer: yes, from H.* The eight routes (`dex_create_pool`, `dex_add_liquidity`,
   `dex_remove_liquidity`, `dex_swap`, `dex_wrap`, `dex_unwrap`, `bridge_burn`, `portal_lock`) seal
   the wallet's signed request in the record they produce, and followers check it (R6). Records sealed
   before *H* stay valid without it.
2. **Wallet migrations.** Refuse them from *H* (proposed; the route is already disabled in
   production), or allow them later with a sealed proof (a new AIP)?
   *Answer: refused from H* (R5; the producer refuses them too, §2.5).
3. **The two related findings** (§3). In the producer's next release, independent of AIP-4: list
   every account the transfers and fee split touch from now on, and seal only transfers that the
   balances before the block fund?
   *Answer: yes, fixed now,* ungated (§3).
4. **Token balances in accounts.** `asset_balances` repeats the token registry for the producer's own
   use. Attribute them too, or leave them out of what followers verify (today)?
5. **Timing.** Activate AIP-4 after AIP-3 as proposed, or in the same release with a later height?
   *Answer: the same release, ANET Core 0.9.0, with a later height:* AIP-3 at block 53,000 and AIP-4
   at block 58,000 (§4), set only after the full mainnet-history replay passed.
