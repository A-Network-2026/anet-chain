# AIP-2: Vesting follows the coins; unlocked ANET moves freely

| Field | Value |
|---|---|
| Kind | Consensus (vesting enforcement) and producer admission rules |
| Status | Approved by the owner on 2026-12-10. Activation height 48,000 published in release 0.7.1 (§8 decisions as implemented); active from that block, projected around 2026-12-14 |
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
From release 0.8.5 every follower checks it from the activation height: a wallet's first credit must
be anchored within its block's time (at most one hour before the block's window, never after it), and
later credits must carry the same anchor, so no block can start the unlock clock in the past. A
producer that could not seal a first credit within the hour anchors it to the block that seals it,
which only moves the clock later.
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
  validators are unlocked. The leak is bounded by the fixed fee. *(Superseded in the
  implementation, for review: locked coins that pay a fee keep their unlock times in the fee
  recipients' hands, so nothing leaks; §8, decision 8.)*

**Every other payment** (bridge burn, DEX wrap, swap, liquidity, ANRC-20, `.ant`, Creator NFT,
escrow, bids) may use only `unlocked(t)`.

**Bridge-funded wallets** need no special case: their coins carry no installments.

**Clawback** of an account that falls out of the eligible snapshot removes its own unmatured
installments together with the activated balance; coins it already passed on keep their
installments in the recipient. It applies only below 1,000 sessions: session counts never fall, so
once a wallet reaches 1,000 credited sessions its activation is final, like its validator seat
(AIP-3 §8, answer 3).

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
| Fee leak | At most 25,000 ANTS per transaction, from locked to validators (implementation: none, the fee keeps its unlock times; §8, decision 8) |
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
is inactive on `anet-private-mainnet-1` and mainnet behaviour and output are unchanged: every change
below takes effect only on a chain past its AIP-2 height. A devnet enables it with
`ANET_TEST_AIP2_HEIGHT` and may shorten the vesting month with `ANET_TEST_VESTING_MONTH_MS`; the day
used for rounding then shrinks with it (a thirtieth of the month). Both are ignored on mainnet and on
any chain with a published amendment height. Code: `src/vesting.rs` (installments and block rules),
`src/state.rs` (producer), `src/ledger.rs` (followers); tests: the unit tests of `src/vesting.rs` and
`src/ledger.rs`, `scripts/devnet/aip2-test.sh` and `scripts/devnet/exchange-sim-test.sh aip2`. The
activation proposal is [aip-2-activation.md](aip-2-activation.md).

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
   A locked part of the fee follows decision 8.
4. **Rounding.** Day rounding and the ⌊*C*/4⌋ split mean that for coins that never move the lock ends
   at most one day later, and holds at most 3 ANTS more per credit, than today's
   `unvested_activated_ants`; never earlier. The §4 invariant is tested in that form (transfers and
   fees conserve locked coins; only time and clawbacks reduce them) in unit tests, not on every block
   in production.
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
   stay.
8. **Fees paid with locked coins keep their unlock times.** This replaces "fee credits to validators
   are unlocked" (§2) and the "Fee leak" row of §4.

   *The leak it closes.* Fees go to the block's `miners`, the producer's validator set: every wallet
   with 1,000 sessions, up to 2,100, organic first, with operator bootstrap seats filling in until 21
   organic validators exist. Each gets `fee_per_miner` = ⌊fees / miners⌋ and the fee reserve gets the
   remainder. **On mainnet today (2026-12-08) the set is two bootstrap seats, both founder-operated
   (`ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44`, `ANETE53B24FD164529753D5B2CEA1251D616C923`; every block
   since 2026-06-08 lists exactly these two), so every fee goes to founder wallets, 12,500 ANTS each
   per 25,000 ANTS fee.** With fees credited unlocked, locked coins that paid a fee would reach
   founder wallets unlocked: a founder privilege as well as a leak. With the estimated activations
   (1 wallet on 2026-12-19, 18 by 2027-01-01, 130 by 2027-01-15) the founders would still take 2/3 of
   every fee on 19 December and 1/10 on 1 January; the bootstrap seats retire once 21 organic
   validators exist. Followers check only that `miners` are distinct valid wallets, not that they are
   the session-derived set, so the producer decides who is paid. The fee is 25,000 ANTS per signed
   action; a block holds up to 10,000 queued transfers (the mempool cap, the only per-block cap; 2.5
   ANET of transfer fees) and any number of fee-paying actions; blocks come at most every 2 seconds
   (mainnet seals about 270 a day today, without fees since block 4,770). Repeated fees, transfers
   between one's own eligible wallets, circular transfers between colluding wallets and spam all move
   the amount's locked part with its unlock times, but each released its 25,000 ANTS fee early: a
   payer holding *k* of *n* seats got *k*/*n* of it back unlocked (half, for a founder seat today);
   validators colluding with payers, or a producer listing its own wallets as miners, got all of it,
   up to 2.5 ANET a block from transfers alone, bounded only by the payers' locked balances and the
   producer's throughput. The fee reserve takes `fees mod miners` (fewer ANTS than miners) per block,
   or every fee of a block without miners; it is debited only by the Pi settlement top-up
   (`record_pi_settlement`, operator key; never used on mainnet).

   *Rule.* The locked coins that pay a block's fees (the locked part of each transfer fee, and the
   locked coins an account spends outside its transfers, which decision 2 allows only up to its
   network fees) keep their unlock times. Every miner's share holds the same part of them as the
   block's fees: ⌊locked × `fee_per_miner` / fees⌋, earliest unlock first, miners in block order; the
   few ANTS of rounding go to the miners in block order, up to `fee_per_miner` each; the fee reserve
   takes the rest, never more than its own share. Fee amounts, recipients and `fee_per_miner` do not
   change, no recipient is credited more locked ANTS than ANTS (so every account keeps `locked ≤
   balance`), and transfers and fees now conserve the total locked; only time and clawbacks reduce
   it. The producer runs the rule in its pre-seal check, which is the follower check. Admission and
   `retain_transfers` need no change: fee shares are credited after everything else in the block, so
   they never decide whether an operation is valid, and admission reads the installments of the
   sealed blocks, fee shares included.

   *Liveness.* A block that spends an account's locked coins outside a transfer, beyond the network
   fees it pays, is rejected, so a producer admitting such a debit would fail its pre-seal check at
   every attempt and stop sealing. Fee recipients now hold locked coins, so every debit path was
   checked. DEX, bridge, `.ant` and Creator NFT payments are admitted only from unlocked coins of the
   installments of the sealed blocks at the wall clock (earlier than the block's time, so stricter).
   Clawbacks take the removed ANTS from the locked installments first, which keeps `locked ≤
   balance`. A legacy wallet migration moves the installments and needs an eligible secp wallet. The
   fee reserve's only debit, the Pi settlement top-up, may now use only its unlocked ANTS (nothing is
   locked while AIP-2 is inactive, so nothing changes before activation). Miners are wallets with
   1,000 sessions or bootstrap seats, never system accounts (blocks with a non-wallet miner are
   invalid). The split itself cannot fail: no payer contributes more than its own fee, so the
   locked coins never exceed the block's fees.

   *Alternatives.* Paying fees only from unlocked coins also closes the leak, more simply, but a
   wallet whose coins are all still vesting (every miner for six months after its Genesis Unlock)
   could then send nothing, which reverses "P2P opens at activation". Keeping locked coins out of the
   fee reserve would unlock its rounding (fewer ANTS than miners per block), not zero, in an account
   the operator spends. A slice of every unlock date for every miner would be fairer on dates, at the
   cost of more state and code.
9. **RPC and explorer.** Once active, `/accounts/{address}` adds `locked_ants`, `unlocked_ants`,
   `spendable_ants` (unlocked minus the wallet's queued transfers) and `unlocks` (`[{"unlock_ms",
   "ants"}]`, earliest first); `swap_locked_ants` reports `locked_ants` and `swap_vested_bps` the
   unlocked share of the balance. `/accounts/{address}/unlock-status` adds the same four fields,
   reports P2P as open to every wallet (only locked coins need a recipient with 1,000 sessions) and
   explains the balances in `reason`. A follower's `/accounts/{address}` adds `locked_ants`,
   `unlocked_ants` and `unlocks` (it has no mempool, so no `spendable_ants`). The explorer's account
   page adds Locked, Unlocked, Spendable and the next 12 unlocks, explained behind (i) buttons. Before
   activation the new fields are omitted, the old ones are computed as before, and the explorer adds
   nothing (its styles travel with the new section), so every response is byte-identical.
10. **State.** Unlock times are UTC midnights (devnets: the scaled day) no later than 15 months and a
    day after the latest credit, so an account holds at most 451 future installments however many
    wallets or fees pay it (tested; the bound is reached), about 10 KB in memory. An account's past
    installments are dropped when a block next touches it.
11. **Determinism.** Results do not depend on hash-map iteration order: each account's checks are
    independent, transfers and fee shares go in block order, and installments are ordered maps.
    Random histories replayed into fresh ledgers give identical state (tested).

Tests: unit tests for repeated fees, transfers between one's own wallets and in circles, coins
received and sent on in the same block, transfer order, fee shares and their rounding, the fee
reserve, clawbacks and migrations of fee shares, overflow, the installment bound, and a property test
over random blocks (transfers and fees never change the total locked, the producer never seals a
block followers reject, and replays are identical); `scripts/devnet/aip2-test.sh`; and
`scripts/devnet/exchange-sim-test.sh aip2`, where an exchange takes deposits on fresh per-customer
addresses, sweeps them to a hot wallet with no sessions and pays withdrawals to fresh addresses, while
a deposit of coins still vesting is refused by the producer and, sealed by a rogue producer, rejected
by the exchange's own follower.

Not done: wallets (the app, the web wallet and the browser extension) do not show the new balances
(the website's bridge page reads `swap_locked_ants`, which reports AIP-2's locked ANTS once active);
followers do not check a block's `miners` against the session-derived validator set (pre-existing);
and no activation height is published: [aip-2-activation.md](aip-2-activation.md) proposes how to set
one, which needs the owner's approval, the sealed whitepaper amendment and an independent review.
