# AIP-2 activation proposal

| Field | Value |
|---|---|
| Proposal for | [AIP-2](aip-2.md): vesting follows the coins; unlocked ANET moves freely |
| Status | **Height published: *H* = 48,000** (release 0.7.1, owner approval 2026-12-10). Projected around 2026-12-14 04:30 UTC at the 7-day rate of 308 blocks a day; between 13 and 16 December if the rate changes by 40%. Drafted 2026-12-08 |
| Needs before a height is published | The owner's approval of AIP-2 and its §8 decisions (given 2026-12-10), the sealed whitepaper amendment (drafted; awaiting the owner), an independent review (the owner chose to activate without it) |
| Kind of change | Soft fork for followers; producer admission changes (§3) |

## 1. Facts this proposal relies on (2026-12-08)

- **Code.** AIP-2 is in `main` behind `vesting::ACTIVATIONS`, which is empty, so it is inactive on
  `anet-private-mainnet-1`. Version 0.6.9 (the first with AIP-2) was committed with `[skip render]`
  and never tagged; release 0.7.0 is the first to ship it. On 2026-12-08 the producer and standby run 0.6.7 (the explorer's asset version)
  and the founder's Mac follower 0.6.6: every deployed node predates AIP-2.
- **Block rate.** Mainnet seals a block only when there is work, at most one per 2-second epoch.
  Over the 14 days to 2026-12-08 it sealed 270 blocks a day (255–294 per day; 293 in the last 24
  hours). Tip: height 46,037 at 2026-12-08 06:10:34 UTC.
- **Genesis Unlock estimate** (production data read with the producer's own counting rule,
  2026-12-08 05:40 UTC; an estimate, not a commitment): no wallet has 1,000 sessions yet; the highest
  has 954 and mines 4 a day. The first wallet is expected to activate on **2026-12-19 between about
  11:40 and 17:40 UTC**; cumulative activations are projected at 6 by 2026-12-25, 18 by 2027-01-01,
  130 by 2027-01-15 and 916 by 2027-02-01.
- **Validators.** Every block since 2026-06-08 (44,296 blocks, from height 1,742) lists the same
  two bootstrap seats, both founder-operated, as its miners; they receive every network fee. They
  retire automatically once 21 organic validators exist, which the estimate above puts between 1 and
  15 January 2027.
- **Bridge export** is disabled network-wide (an operator setting).

## 2. Height policy

The activation height *H* is a block height, written into `ACTIVATIONS` by the release that
activates AIP-2. Rules, in order of priority:

1. **Before bridge export is enabled.** Hard requirement: export stays disabled until *H* is sealed
   and followers verify blocks past it.
2. **At least one day after the release is live** on the producer and the standby and its binaries
   are published, so node operators can upgrade first. Compute *H* = tip when the release is live +
   2 × (blocks sealed in the 24 hours before). At today's rate that is about two days later, and it
   stays above one day even if the block rate doubles.
3. **Ideally before the first Genesis Unlock** (estimated 2026-12-19, from 11:40 UTC). Then no
   activated coin has moved under today's rules, and the migration rule (AIP-2 §2, §8 decision 5)
   never has to treat moved coins. To meet it the release must be live by about **2026-12-16 12:00
   UTC**. Example only, to be recomputed at release time: with the tip near 48,260 on 2026-12-16 12:00
   UTC and about 270 blocks a day, *H* ≈ 48,800, sealed around 2026-12-18 12:00 UTC.
4. **If rule 3 is missed**, activate as soon as rules 1 and 2 allow. Until *H* the current rules
   apply: in the first week after the Genesis Unlock only 1 to 6 wallets are eligible, they can move
   activated coins only to each other and to historical bridge-funded wallets, and their only exit
   from Layer 1 is the ANET–WANET pool, which applies today's vesting rule to the sender. At *H* every wallet's lock is rebuilt from its
   own mined total, capped at its balance; coins that moved before *H* keep today's treatment.

*H* fixes the order of events, not the date: if blocks come faster or slower, the date moves with
them. Re-check the projected date daily after the release and announce it in UTC with the height.

## 3. Compatibility

What changes in blocks: no new block fields. From *H* the producer admits transfers of unlocked
coins between any addresses (senders and recipients need no sessions), refuses every other spending
of locked coins, and seals a `WalletMigration` event when a legacy wallet with locked coins migrates.
The installments are not stored in blocks: every node derives them from the sealed blocks.

| Node | What it does with blocks from *H* |
|---|---|
| Follower 0.6.0 to 0.6.8 (same rules in every tag; earlier releases not checked) | Accepts them. Its follower rules check balances, signatures, supply, issuance, fees, tokens, `.ant`, Creator NFTs and NFT Identity; it checks sessions only for activation credits (`SessionActivation` needs 1,000) and `.ant`/Creator NFT eligibility. There is no session rule on transfers, no vesting rule, and unknown event types (`WalletMigration`) are ignored. It does not enforce AIP-2: it would also accept a block that breaks it |
| 0.6.9 (untagged `main`) | Same as ≤ 0.6.8: it carries AIP-2 code but no height, and the devnet settings are ignored on mainnet, so AIP-2 never activates. Its unreleased fee rule (fees from locked coins credited unlocked) differs from this release: never mix 0.6.9 and later nodes on one devnet with `ANET_TEST_AIP2_HEIGHT` |
| The activating release | Enforces AIP-2 from *H*, and from *H* refuses a peer's block dated more than two hours ahead of its clock (accepting it once the clock catches up) |

So AIP-2 is a **soft fork**: every block valid under the new rules is valid under the old ones.

- **Must upgrade before *H*: the producer and the standby.** They share one database. A standby on
  an old release that took over after *H* would admit operations under today's rules, for example a
  wallet wrapping locked coins it received, and every upgraded follower would reject that block and
  stop at the last valid one. A deploy from `main` updates both services.
- **Should upgrade: every follower whose answers someone relies on**, above all exchanges and
  independent verifiers. An old follower keeps following, but it cannot tell locked coins from
  unlocked ones and would accept a rogue block that sends locked coins to a fresh deposit address
  (`scripts/devnet/exchange-sim-test.sh aip2` shows an upgraded follower rejecting one).
- **May stay:** other followers; they keep the same chain.
- **Clients.** Before *H* every JSON response and page is unchanged. From *H*, `/accounts/{address}`
  and `/accounts/{address}/unlock-status` add `locked_ants`, `unlocked_ants`, `spendable_ants` and
  `unlocks`, and `swap_locked_ants` and `swap_vested_bps` report AIP-2 numbers (AIP-2 §8 decision 9).
  Clients that ignore unknown fields keep working; wallets should show the locked and unlocked
  balances before *H*.
- **Clocks.** Every node needs automatic network time (the two-hour rule).

## 4. Upgrade procedure

1. **Release.** Set `ACTIVATIONS` to `{ chain_id: "anet-private-mainnet-1", height: H }` in
   `src/vesting.rs`, bump the version, run the checks of section 6, tag `vX.Y.Z` so CI publishes the
   binaries and `SHA256SUMS`, and deploy `main` (a commit without `[skip render]`) to the producer
   and the standby.
2. **Producer and standby.** Check `/health`, that blocks keep being sealed, and the log line
   `created TPoW block`. Before *H* nothing visible changes.
3. **Followers.** Install the new binary with the platform's installer (section 5 of the node
   operator guide; the Termux installer always takes the latest release), or replace the binary and
   restart. The node re-verifies its store in seconds and continues. `/node/status` must show
   `ledger.aip2_height` = *H*.
4. **Exchanges and integrators.** Upgrade your followers before *H*. From *H* credit deposits only
   from blocks your upgraded follower verified; read `locked_ants`, `unlocked_ants` and `unlocks`
   from your follower and `spendable_ants` from the producer. Fresh per-customer deposit addresses
   and hot and cold wallets without sessions work from *H*: they can receive only unlocked coins.
5. **At *H*.** Follow section 7.

## 5. Postponing, and why there is no rollback

**Before *H*:** publish a release that moves the entry to a later height (or removes it), deploy it
to the producer and the standby, and ask every operator who installed the activating release to
upgrade again before the old *H*. A follower left on the activating release starts enforcing AIP-2
at the old *H*: it keeps following as long as the producer's blocks happen to satisfy AIP-2, stops
at the first that does not (for example a wallet wrapping coins it received), reports it in
`/health`, and resumes after upgrading. The chain itself is not affected.

**After *H* there is no rollback**, only forward fixes:

- Turning AIP-2 off at a later height would accept blocks that AIP-2 rejects: a hard fork, which
  every upgraded node would refuse unless all of them upgraded at once.
- The state built after *H* depends on AIP-2. Coins moved with their unlock times would lose them
  (today's lock follows the account, so recipients could spend them at once), reopening the leak
  AIP-2 closes, and coins held by fresh addresses (exchange deposit, hot and cold wallets) could no
  longer move, because today's rules need 1,000 sessions on both sides.
- Sealed blocks cannot be rewritten: they are replicated and verified by every follower.

A problem found after *H* is handled by a new AIP with its own activation height.

## 6. Readiness checklist

Status on 2026-12-10, 18:25 UTC (*H* = 48,000; tip 46,950):

- [x] Owner approval of AIP-2, including §8 decisions 8 (fees keep their unlock times) and 9 (RPC):
      2026-12-10
- [x] Whitepaper amendment sealed on-chain: version 5.10, SHA-256 `c80dee41…2efd9`, `ProtocolUpdate`
      in block 46,950 (`whitepaper-seal.json`)
- [ ] Independent review of `src/vesting.rs` and its wiring in `src/state.rs` and `src/ledger.rs`:
      not done; the owner chose to activate without it (AI reviews only)
- [x] `cargo build --release --locked && cargo test --release --locked`; CI green on Linux, macOS and
      Windows; release binaries and `SHA256SUMS` published (v0.7.1, with SBOM and build provenance)
- [x] Full mainnet history replay with the release (`verify_downloaded_history`): 46,946 blocks,
      supply unchanged, `aip2_height` 48,000. Rehearsal: the same code with the height set to 5,000
      verified every mainnet block and a new live block, with every balance unchanged
- [x] Devnet suites with the release: `aip2-test.sh`, `exchange-sim-test.sh` and
      `exchange-sim-test.sh aip2`, `multinode-test.sh`, `unlock-boundary-test.sh`
      (`scripts/devnet/security-suite.sh`: all passed)
- [x] Producer and standby on the release at least one day before *H*: live 2026-12-10 17:47 UTC
      (standby 17:40); *H* is projected for 13 to 16 December
- [ ] The founder's followers (Mac, Windows, phone) and at least one follower outside the founder's
      control report `ledger.aip2_height` = *H*: Mac and Windows (the public seed) do; phone and
      outside followers not yet confirmed
- [x] Network time on the producer, the standby and the followers (Mac offset 0.01 s, Windows
      0.02 s; the producer's blocks carry the current time)
- [x] Bridge export disabled until after *H*
- [x] Wallet apps, web wallet and extension show locked and unlocked balances, or a notice is
      published: notice on a-network.net (home page) and in whitepaper 5.10; wallet display of
      locked and unlocked balances still to build
- [x] Announcement with height, projected UTC time, and what changes for users, exchanges and node
      operators: a-network.net home page (10 Dec); the owner posts it in the community channels
- [x] Monitoring of section 7 in place: `chain-monitor.yml` (hourly cross-node comparison, full
      verification every 6 hours) plus the checks of section 7 around *H*

## 7. Monitoring

From the release until a week after *H*:

- **Producer.** It must keep sealing blocks across *H*. The log line `refusing to seal a block that
  breaks the AIP-2 vesting rules` must never appear: it means the producer admitted something its own
  follower check rejects, and it stops sealing until that operation is removed. Count `dropped
  queued transfers that would move locked ANET to an ineligible wallet (AIP-2)` (expected after
  wallets race their own transfers; a burst may mean a client bug).
- **Followers.** `/health` stays `ok`; in `/node/status`, `last_error` must not contain `breaks the
  AIP-2 vesting rules` or `more than 2 hours ahead`, no peer may be `divergent` or `rejected`, and
  `ledger.native_supply_ants` must agree across nodes at the same tip.
- **Producer and followers agree.** For a sample of wallets (the two bootstrap seats, the first
  activated wallets, recently active ones) `ants_balance`, `locked_ants` and `unlocked_ants` must be
  equal on the producer and on independent followers at the same tip.
- **Fee recipients.** From *H*, fees paid with locked coins appear as locked ANTS in the miners'
  accounts and, for the rounding, in the fee reserve (`/accounts/__tpow_fee_reserve__` on the
  producer); nothing reaches a validator unlocked before its unlock time.
- **Clocks.** Alert on more than a few seconds of drift on the producer and the standby.
