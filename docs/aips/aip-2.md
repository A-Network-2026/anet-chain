# AIP-2: Vesting follows the coins; unlocked ANET moves freely

| Field | Value |
|---|---|
| Kind | Consensus (vesting enforcement) and producer admission rules |
| Status | Draft for owner and community review, 2026-12-08. Not implemented, not active |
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
