# AIP-2: Vesting follows the coins; unlocked ANET moves freely

| Field | Value |
|---|---|
| Kind | Consensus (vesting enforcement) and producer admission rules |
| Status | Draft for owner and community review, 2026-12-08. Implemented behind an unpublished activation height (§8); not active |
| Activation | A block height set by the implementing release, after approval and a sealed whitepaper amendment; before bridge export is enabled and before any native exchange integration |
| Changes to supply, issuance or the vesting schedule | None |

## 1. Motivation

Two problems in the current rules, both reproducible:

1. **The vesting lock stays with the account, not with the coins.** A wallet's lock is computed
   from its own mined total (`ensure_vested_for_swap_out`, `src/state.rs`). P2P transfers are never
   gated, and only bridge burns, DEX wraps and ANET-to-token swaps check the lock. Coins sent P2P
   to another eligible wallet arrive unlocked there, so a group of miners can move each other's
   locked coins out of Layer 1 early: with *n* cooperating wallets, up to (*n*−1)/*n* of their mined
   coins, and all of them through a historical bridge-funded wallet, which has no lock. Payments for
   `.ant` names, Creator NFTs and ANRC-20 tokens, and DEX liquidity, are not gated either.
   Exposure on mainnet today is limited: bridge export is disabled network-wide, no P2P transfer of
   activated coins has happened yet (the first activation is expected around 2026-12-19), and the
   only Layer 1 pool is ANET–WANET. It becomes material the day bridge export or an exchange
   opens.
2. **Ordinary exchange custody is impossible.** Both sender and recipient need 1,000 sessions
   (`queue_transaction`), so fresh deposit addresses, hot and cold wallets cannot be used, and
   customers can withdraw only to miners' wallets (`scripts/devnet/exchange-sim-test.sh`).

Dropping the recipient rule alone would make problem 1 worse: locked coins could flow straight to
exchanges. The two must be solved together.

## 2. Specification

Time *t* is the sealing block's `epoch_end`, so the producer and every follower compute the same
result.

**Installments.** Each account keeps a list of locked installments `(unlock_time, amount)`.
Installments with `unlock_time ≤ t` are unlocked and dropped. `locked(t)` is the sum of the rest;
`unlocked(t) = balance − locked(t)`.

**Activation (unchanged schedule).** A wallet's first activation sets its anchor *a* (as today).
Every activation credit *C* adds four installments of ⌊*C*/4⌋ ANTS (the last takes the remainder)
unlocking at *a* + 6, 9, 12 and 15 months. This reproduces today's
`unvested_activated_ants(total_activated, anchor, t)` exactly for coins that never move.

**Transfers.** For a transfer of *X* ANTS from *S* to *R* at time *t*:

- If *X* ≤ `unlocked_S(t)`, nothing else applies: *R* may be **any valid address**, and *S* needs no
  session count.
- Otherwise the locked part *L* = *X* − `unlocked_S(t)` may move only to a wallet with at least
  1,000 sessions, and *L* moves *with* the coins: installments are taken from *S* in order of
  earliest `unlock_time` first (splitting the last one) and added to *R* with the same
  `unlock_time`. No unlock time ever moves earlier.
- The 25,000 ANTS fee is paid from `unlocked` first and then from `locked`; fee credits to
  validators are unlocked. The leak is bounded by the fixed fee.

**Every other payment** (bridge burn, DEX wrap, swap, liquidity, ANRC-20, `.ant`, Creator NFT,
escrow, bids) may use only `unlocked(t)`.

**Bridge-funded wallets** need no special case: their coins carry no installments.

**Clawback** of an account that falls out of the eligible snapshot removes its own unmatured
installments together with the activated balance; coins it already passed on keep their
installments in the recipient.

**Storage bound.** `unlock_time` is rounded up to the next UTC day, so an account holds at most
about 460 installments however many wallets send to it. Rounding only delays unlocking.

**Followers.** Followers replay installments from sealed blocks and reject a block that spends
locked coins in any way other than above, or moves locked coins to a wallet with fewer than 1,000
on-chain sessions. Vesting becomes a consensus rule that every node verifies, instead of a producer
policy.

**Migration.** At the activation height every account's installments are built from its
`total_activated_ants` and anchor. No locked coins have moved on mainnet before activation, so no
history needs reinterpreting; if some move before activation, they keep today's treatment.

## 3. Compatibility

For followers this is a soft fork: it only adds checks (current followers do not check session
eligibility or vesting, so they already accept transfers between any addresses). Producer admission
changes in two directions: it refuses locked-coin payments that are accepted today, and accepts
unlocked transfers to and from any address, which today's producer refuses. Wallets must show
`locked` and `unlocked` balances (the RPC would add both to `/accounts/{address}`).

## 4. Security

| Attack | Result |
|---|---|
| Move locked coins to a fresh wallet, an exchange or a bridge-funded wallet, then export | Refused: locked coins move only to 1,000-session wallets and keep their unlock times |
| Split locked coins across many miners | Each installment keeps its unlock time; aggregate unlocking is unchanged |
| Pay for an NFT, name or token with locked coins | Refused: only `unlocked` pays |
| Add locked coins to a DEX pool | Refused |
| Exchange deposit of coins still vesting | Refused by the producer and every follower: an exchange address has no sessions, so only unlocked coins can reach it |
| Fee leak | At most 25,000 ANTS per transaction, from locked to validators |
| State growth | Bounded per account by day rounding |
| Producer ignores the rule | Followers reject the block (same as other consensus rules) |

Invariant tested at every block: the total of all `locked(t)` equals the total of every miner's
own unvested amount under today's formula.

## 5. Alternatives considered

- **Vest P2P as well** (no locked coin moves at all): simplest, but reverses the published "P2P opens
  at activation" rule.
- **Exchange allow-list:** a privileged list run by the operator; rejected (hidden exemptions,
  centralization).
- **Keep the current rules:** no native exchange custody, and the bypass remains.

## 6. Test plan

Unit tests for installment arithmetic, ordering, splitting and day rounding; the invariant above on
every replayed block; the full-history replay; `scripts/devnet/multinode-test.sh`;
`scripts/devnet/unlock-boundary-test.sh`; and `scripts/devnet/exchange-sim-test.sh` extended so a
fresh deposit address receives unlocked coins, a locked deposit is refused, received locked coins
cannot be exported, and a hostile block that moves locked coins to a fresh wallet is rejected by
followers.

## 7. Open questions for review

1. Should installments move earliest-unlocking first (proposed) or latest first? Aggregate unlocking
   is the same either way; it only changes which party holds which installments.
2. Should the activation height be before the first Genesis Unlock, or before bridge export,
   whichever comes first? Bridge export is the latest safe point.

## 8. Implementation status

Implemented in the node (unreleased) behind an activation height. No height is published, so AIP-2
is inactive on `anet-private-mainnet-1` and mainnet behaviour is unchanged. A devnet enables it with
`ANET_TEST_AIP2_HEIGHT` and may shorten the vesting month with `ANET_TEST_VESTING_MONTH_MS`; the day
used for rounding then shrinks with it (a thirtieth of the month). Both are ignored on mainnet and on
any chain with a published amendment height. Code: `src/vesting.rs` (installments and block rules),
`src/state.rs` (producer), `src/ledger.rs` (followers); test: `scripts/devnet/aip2-test.sh`.

Decisions for review:

1. **Order within a block.** The block's other operations come first, as the producer applies them,
   then its transfers in block order, then the fee distribution; *t* is the block's `epoch_end`. From
   the activation height a node refuses a block from a peer that is dated more than two hours ahead
   of its own clock (Bitcoin's rule), so a producer cannot unlock coins early by dating blocks in the
   future; the node accepts the block once its clock catches up, and does not re-check blocks it
   already stored. Nodes need a correct clock (automatic network time).
2. **Other debits** (bridge, DEX, `.ant` and Creator NFT payments, bids) are verified by followers per
   account per block: the balance left before the transfers must cover the locked coins, except up to
   the network fees the account paid in that block. So followers verify `.ant` and Creator NFT
   payments too, by their effect on the account rather than operation by operation. The producer is
   stricter: each debit must fit the unlocked balance left after its fee and the queued transfers.
3. **Transfers.** The fee, then the amount, come from unlocked coins first. The locked part keeps its
   unlock times and needs a recipient whose last sealed session count reaches 1,000 before the block.
   Locked coins that pay a fee leave the earliest installments and reach the validators unlocked.
4. **Rounding.** Day rounding and the ⌊*C*/4⌋ split mean that for coins that never move the lock ends
   at most one day later, and holds at most 3 ANTS more per credit, than today's
   `unvested_activated_ants`; never earlier. The §4 invariant is tested in that form (transfers
   conserve locked coins; only time, fees and clawbacks reduce them) in unit tests, not on every
   block in production.
5. **Migration** keeps only the latest installments up to the balance, as today's lock is capped at
   the balance. Mined coins without a sealed anchor vest from the last block before the activation
   height, never earlier than from their real anchor: a legacy wallet that migrated before activation
   passes its coins, but not its anchor, to its secp wallet. Today such coins stay locked for
   swap-out until a credit seals an anchor. In mainnet's sealed history one wallet has such coins,
   1,000 ANTS left by an early integration-test transfer.
6. **Clawback** removes the clawed-back ANTS from the wallet's locked installments, earliest unlock
   first, and the rest stay locked: every debit lowers the activated balance a clawback removes, so a
   wallet that spent received coins first would otherwise keep mined coins without their lock. A
   **legacy wallet migration** seals a `WalletMigration` event that moves the installments to the secp
   wallet, which must hold 1,000 sessions after the block.
7. **Producer.** Admission uses the wall clock, normally earlier than the sealing block's
   `epoch_end`, and every block is checked with the follower rules before it is sealed: a transfer
   that can no longer be sealed is dropped with the sender's later transfers. Once active the
   unlocked check replaces today's swap-out rule; the 1,000-session gates of the DEX and the bridge
   stay. `/accounts/{address}` adds `locked_ants` and `unlocked_ants` (also on followers); the
   `swap_*` fields and `/accounts/{address}/unlock-status` still describe today's rules.

Not done: wallets and the explorer do not show the new balances, `exchange-sim-test.sh` still
describes today's rules (its AIP-2 cases are in `aip2-test.sh`), and no activation height is proposed.
