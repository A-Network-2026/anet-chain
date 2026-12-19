# AIP-7: White Paper v6.0 — circulating ANET for every wallet

| Field | Value |
|---|---|
| Kind | Consensus policy and interface. Ships with AIP-5 in ANET Core 0.10.0; every node upgrades before *H* because of AIP-5 (§3) |
| Status | Accepted: the owner approved activation at block 60,000 with AIP-5 and kept AIP-2's fee rule on 2026-12-19 (§9). Released in ANET Core 0.10.0 |
| Addresses | Owner directive "A Network Version 6.0" (19 December 2026), §5 (restricted mining rewards vs circulating ANET), §6 (scenarios A–F), §8 (native P2P), §11 (supply data), §15 (consensus upgrade) |
| Activation | With AIP-5: *H* = AIP-5's height, block 60,000 on mainnet (a projection: about mid-January 2027) |
| Changes to supply, issuance, fees or vesting | None |
| Implementation | `src/state.rs` (`unlocked_anet_trades_freely`, DEX gate), `src/htlc.rs` (lock sender), `src/activation.rs` (unlock status), `src/ledger.rs` and `src/follower.rs` (supply report, `GET /supply`) |

## 1. Baseline: what v6.0 asks and what the chain already enforces

| v6.0 requirement | Status before this AIP | Enforced by |
|---|---|---|
| Restricted mining rewards are separate from circulating ANET | Live since AIP-2 (block 48,000): activated coins vest (6-month cliff, then 25% every 3 months, unlock times rounded up to 00:00 UTC); locked coins move only by transfer to a wallet with 1,000 sessions and keep their unlock times; every other debit uses only unlocked coins | Every follower (`src/vesting.rs`) |
| No universal recipient session restriction | Live since AIP-2: the 1,000-session sender and recipient rule of native transfers applies only below block 48,000. Any wallet, with 0 sessions, receives, holds and sends unlocked ANET | Producer (`queue_transaction`) and followers |
| Mining rewards keep the 1,000-session rule | Live: rewards accrue in the Web2 ledger; a block that credits activation below 1,000 sessions, or above 4,882,812 ANTS per session, is rejected; from AIP-4 (58,000) the stated running total must equal the credits | Followers (`check_activation_receipts`, `attribution`) |
| Purchased wANET never becomes native ANET | Live: `one_way_bridge_in_active()` is `true` with no switch; followers refuse any bridge credit after the issuance checkpoint | Producer and followers |
| Native fee 25,000 ANTS (0.00025 ANET) | Live since block 44,650 (amendment 4.9) | Producer and followers |
| 21,000,000 ANET cap; no issuance outside mining | Live: followers reject a block above the cap and, after the issuance checkpoint (position 4,777), any native increase beyond its sealed activation credits | Followers (`src/ledger.rs`) |
| Non-miners can **sell** circulating ANET | Native transfer: live. Native DEX: 1,000 sessions required. Atomic swaps: AIP-5 draft required 1,000 sessions | This AIP |

## 2. Specification

From the block at height *H* (the first block governed by AIP-5):

- **R1. Atomic-swap locks from any wallet.** AIP-5's `htlc_lock` no longer requires the sender to
  hold 1,000 sealed sessions (the draft rule is removed before any release). AIP-5 R5 is unchanged:
  unlocked coins go first, and coins still vesting may be locked only for a recipient with 1,000
  sessions, keeping their unlock times through escrow, claim and refund.
- **R2. Native DEX for any wallet's unlocked ANET.** The producer accepts pool creation, liquidity,
  swaps, wraps and unwraps from any wallet (`NodeState::unlocked_anet_trades_freely`). They still
  spend only unlocked ANET (`ensure_spendable`), and every follower rejects a block in which any
  debit other than a transfer or the network fee spends locked coins (AIP-2). Below *H* the old rule
  stays: 1,000 sessions or a bridge-funded wallet.
- **R3. Unlock status.** `GET /accounts/:address/unlock-status` reports `native_dex_swap` as
  available for every wallet from *H*.
- **R4. Supply report (interface, any height).** A follower's `/node/status` ledger report adds
  `burned_ants` (native ANET destroyed by sealed exports and clawbacks), `locked_ants` (ANET still
  vesting at the last block's time, in wallets and HTLC escrow) and `tip_time`. ANET Core serves
  `GET /supply` (followers answer every origin's GET requests, so a website can read it):

  ```json
  {"chain_id", "height", "block_time", "max_supply_ants", "activation_issued_ants",
   "legacy_issuance_ants", "burned_ants", "outstanding_ants", "locked_ants", "spendable_ants",
   "remaining_ants", "reconciles", "source"}
  ```

  `outstanding_ants` = wallets + DEX pool ANET + ANET backing WANET; `spendable_ants` =
  outstanding − locked; `remaining_ants` = maximum − activation − legacy issuance; `reconciles` =
  (activation + legacy − burned = outstanding). Every value comes from blocks the node verified.

Unchanged: mining sessions, the 1,000-session activation rule, vesting, the emission and halving
schedule, the network fee, the one-way bridge, validator eligibility (1,000 sessions), `.ant` names
(1,000 sessions), bridge exports (eligible miner wallets), ANRC-20 and NFT rules. Receiving ANET
never grants sessions, activation, validator seats or governance rights.

## 3. Compatibility

| Node | Below 58,000 | 58,000 to *H* − 1 | From *H* |
|---|---|---|---|
| 0.8.x and older | Follows | Follows (AIP-3/AIP-4 are soft forks) but does not check them | Unreliable: may accept or reject HTLC records; must upgrade |
| 0.9.0 | Follows | Follows, checks AIP-3 and AIP-4 | Rejects the first block with an HTLC record (AIP-4: unattributed balance change) and stops following |
| 0.10.0 | Follows | Follows | Follows and checks AIP-5 and AIP-7 |

- R2 and R3 change only producer policy and reporting: no follower version checks DEX session
  counts, so R2 alone would never split the chain.
- R1 belongs to AIP-5, which is not a soft fork: **every follower must run 0.10.0 before *H***.
  An old follower cannot produce blocks, so it stalls rather than forking; it resumes once upgraded.
- R4 is read-only.

## 4. Activation

*H* is compiled into `ACTIVATIONS` in `src/htlc.rs` (mainnet `anet-private-mainnet-1`) and judged
on the height of the block being built or verified, never on a clock. Proposed: block 60,000.
At about 360 blocks a day on 19 December 2026 (height 49,914), that is mid-January 2027 — a
projection, since blocks are produced only when there is work. The height must be at least one day
after the release (`docs/AIP.md`).

## 5. State transition

None. No balance, session count, installment or record changes at *H*; R1 removes a check, R2 and
R3 read existing state, R4 sums existing verified state. No database migration.

## 6. Rollout and divergence prevention

1. Owner approves *H* (§9). Release 0.10.0: tag, SHA256SUMS, SLSA build provenance (CI).
2. Deploy the standby follower, then the producer, then the public followers (Windows, Mac); post
   the node-page notice "Update to ANET Core 0.10.0 before block 60,000" and the guide's upgrade steps.
3. Before *H* the HTLC routes answer "not active yet" and the DEX keeps its old rule; at *H* both open
   on every upgraded node at the same block.
4. Monitor: every public follower's `/node/status` (`last_error`, `version`, tip), the explorer's
   `/htlc`, and `/supply` (`reconciles`).
5. Before *H*, rolling back to 0.9.0 is safe (no difference in state). After an HTLC record is
   sealed, never roll back across it: fix forward.

## 7. Tests

- `state::tests::v6_scenarios` — the directive's scenarios on the producer's block building and a
  follower with AIP-2, AIP-4 and AIP-5: (A) an ANET Core wallet with 0 sessions receives 100 ANET,
  sends 40 with the fee, mints nothing and gets no validator seat; (B) a miner at 500 sessions cannot
  activate rewards, while ANET it receives stays spendable and its sessions stay 500; (C) a miner at
  1,000 sessions vests, cannot be activated twice for the same sessions, and after the cliff sends
  only its unlocked quarter to a wallet without sessions; (D) a wallet's coins stay with its key and
  a forged signature is rejected; (E) a bridge credit for a wANET deposit is rejected; (F) a mixed
  balance spends only its circulating part and pays the fee from it first.
- `htlc::locks_settle_once_by_their_preimage_before_expiry_or_by_refund_from_it`: a lock by a sender
  with 999 sessions now passes.
- `activation::tests::under_aip2_every_wallet_may_send_and_sees_its_vesting_balances`: the DEX is
  reported open from *H*.
- Devnet: `DEVNET_AIP5=1 scripts/devnet/aip2-test.sh`.
- History: on 19 December 2026 a 0.10.0 follower verified all 49,922 mainnet blocks from the chain
  archive and peers and served `/supply` with `reconciles: true` (outstanding 251.89021715 ANET, all
  of it itemized legacy-era issuance; 0 activation; 0 burned; 1,000 ANTS locked).

## 8. Limits stated plainly

- One operator-run producer orders and signs every block (amendment 5.3); followers verify but do
  not produce. Activation credits come from the Web2 session ledger the producer reads: followers
  bound them (1,000 sessions, 4,882,812 ANTS per session, AIP-4 running totals) but cannot see the
  Web2 rewards themselves.
- The network fee may be paid from locked coins (AIP-2). Those coins stay locked, with their original
  unlock times, in the fee recipients' wallets: nothing unlocks early. The directive's scenario F
  says fees come only from spendable balances; a wallet that has unlocked coins pays from them first
  (tested), but a wallet holding only locked coins can still pay the fee from them. Changing that is
  a consensus change (§9, question 2).
- Little unlocked native ANET exists yet: 251.89 ANET of legacy-era issuance, and mined coins unlock
  at the earliest six months after their first activation. Outside buyers can only buy from willing
  sellers.

## 9. Questions for the owner

1. **Activation.** Activate AIP-5 and this AIP at block 60,000 with ANET Core 0.10.0?
   *Answer (2026-12-19): yes.*
2. **Fees from locked coins.** Keep AIP-2's rule (recommended: nothing unlocks early, and newly
   activated miners can still move their locked coins to eligible wallets), or require every fee to
   come from unlocked coins (a new consensus amendment)?
   *Answer (2026-12-19): keep AIP-2's rule.*
