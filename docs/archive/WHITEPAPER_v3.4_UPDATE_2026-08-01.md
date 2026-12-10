# A-Network Whitepaper Update

## Mined-Coin Vesting — Value Protection for wANET Swap-Outs — August 1, 2026

**Version**: v3.4 (supersedes v3.3 of 2026-06-16)
**Effective Date**: August 1, 2026
**Status**: PRODUCTION (code) — enforced in `bridge_burn_anet`, `dex_wrap_anet`,
and the ANET-outbound leg of `dex_swap`; anchors are sealed in
`SessionActivation` block events and rebuilt from chain history on every node

> This update documents one deliberate economic-policy addition: mined coins
> may move out of the Layer 1 economy (bridge burn to wANET, DEX wrap to
> WANET, ANET-outbound native-DEX swaps) only on a fixed vesting schedule —
> a **6-month cliff from the wallet's first on-chain activation, then 25%
> unlocked every 3 months** (fully unlocked at 15 months). P2P transfers are
> never gated by this rule, and bridge-purchased (backed) coins are exempt.
> The schedule is transparent code applied identically to every wallet, and
> the vesting anchor is an immutable, block-derived record. **No supply,
> threshold, balance, or custody change is introduced** — all protocol
> constants below are quoted directly from the running source.

---

## Executive Summary

The mining network keeps growing while on-chain claiming is just beginning.
Without a schedule, the earliest activations could exit to wANET at full size
the moment they claim, concentrating sell pressure against every later miner.
v3.4 makes exit timing a fixed protocol rule:

- ✅ **On-chain anchor**: a wallet's vesting clock starts at its FIRST sealed
  `SessionActivation` credit event; the event now carries an explicit
  `vesting_anchor_ms` attribute, and `collect_activation_anchors` rebuilds the
  full anchor ledger from block history on every restart — live == replay
- ✅ **6-month cliff, 25% per quarter**: `vested_fraction_bps` returns 0 during
  the cliff, then 2,500 bps per 3-month tranche, clamped at 10,000
- ✅ **Swap-out paths gated**: bridge burn (`bridge_burn_anet`), native-DEX wrap
  (`dex_wrap_anet`), and ANET-outbound swaps (`dex_swap`) all call
  `ensure_vested_for_swap_out`: the balance remaining after the debit must
  still cover the unvested share of the wallet's lifetime mined total
- ✅ **P2P untouched**: `queue_transaction` is not modified — once a wallet
  passes the unchanged 1,000-session activation gate, P2P opens immediately
- ✅ **Backed coins exempt**: vesting applies only to mined
  `total_activated_ants`; bridge-funded balances stay freely movable
  (the v3.x exemption is preserved byte-for-byte)
- ✅ **Publicly verifiable**: `GET /accounts/:address` now reports
  `total_activated_ants`, `vesting_anchor_ms`, `swap_vested_bps`, and
  `swap_locked_ants`
- ✅ **No confiscation**: the schedule affects only when mined value may exit
  to wANET — never ownership, balances, issuance, or the 21,000,000 cap

---

## Protocol Constants (source of truth)

| Constant | Value | Source |
|----------|-------|--------|
| Vesting cliff | 6 × 30 days (`VESTING_CLIFF_MS`) | `activation.rs` |
| Tranche interval | 3 × 30 days (`VESTING_TRANCHE_MS`) | `activation.rs` |
| Tranche size | 2,500 bps (25%) (`VESTING_TRANCHE_BPS`) | `activation.rs` |
| Full unlock | cliff + 3 tranches = 15 months | `vested_fraction_bps` |
| Anchor source | first `SessionActivation` event with `credited_ants > 0` | `state.rs` `collect_activation_anchors` |
| Min sessions for L1 activation | 1,000 (unchanged) | `activation.rs` `MIN_SESSIONS_FOR_ANET` |
| Max supply | 21,000,000 ANET (unchanged) | `activation.rs` `MAX_SUPPLY_ANET` |

---

## 1. The Anchor: an Immutable, Block-Derived Record

**Status**: ✅ PRODUCTION
**Code**: `state.rs` (`activation_anchors`, `collect_activation_anchors`,
`sync_activated_accounts`)

When the activation sync credits mined coins to a wallet for the first time,
the node records the wall-clock instant and seals it into the wallet's
`SessionActivation` block event as `vesting_anchor_ms`. Because events are
committed to the v4 block hash, the anchor is immutable history. On startup,
`collect_activation_anchors` scans every sealed `SessionActivation` event and
keeps the EARLIEST credited anchor per wallet, so a restarted or replaying
node reconstructs an identical schedule — no database, oracle, or admin input.
Events sealed before this upgrade carry no explicit attribute; for them the
event's own timestamp is used, and wallets with no sealed credit event remain
swap-out locked until their next activation sync seals one.

## 2. The Gate: Balance After Debit Must Cover Unvested Coins

**Status**: ✅ PRODUCTION
**Code**: `state.rs` (`ensure_vested_for_swap_out`), `activation.rs`
(`vested_fraction_bps`, `unvested_activated_ants`)

The rule is one comparison: `balance_after_debit >= unvested_mined`, where
`unvested_mined = total_activated_ants × (10000 − vested_bps) / 10000`,
clamped to the current balance. Consequences:

- A wallet holding both mined and bridge-purchased coins can always move the
  purchased portion plus whatever mined share has vested.
- A pure bridge wallet (`total_activated_ants == 0`) is never gated.
- The error message states the locked amount and the current unlocked
  percentage, so a refusal is always explainable.

## 3. Scope: Exit Ramps Only

Gated: `bridge_burn_anet` (L1 → BSC wANET), `dex_wrap_anet` (ANET → WANET),
`dex_swap` when `anet_to_token` (ANET leaving into any pool asset).
Not gated: P2P transfers, receiving coins, `dex_unwrap_wanet` (WANET → ANET,
coins returning), liquidity withdrawal, and every read path.

## 4. Transparency Surface

`AccountView` (served by `GET /accounts/:address`) adds four fields:

| Field | Meaning |
|-------|---------|
| `total_activated_ants` | lifetime mined ANTS credited to the wallet |
| `vesting_anchor_ms` | first-activation anchor (ms), `null` if not yet sealed |
| `swap_vested_bps` | basis points of mined coins currently unlocked |
| `swap_locked_ants` | ANTS that cannot exit via bridge/wrap/swap yet |

## 5. What Did NOT Change

The 21,000,000 ANET cap, the emission and halving schedule, the 1,000-session
activation threshold, P2P enforcement, validator selection (max 2,100 seats),
the bridge-funded exemption, and every existing balance. v3.4 adds one
time-based gate on the mined-coin exit ramp — nothing else.

---

*Verified against `cargo test` (87 passing, including 5 vesting-schedule unit
tests and a block-replay anchor-rebuild test) and `cargo clippy
--all-targets -- -D warnings` (clean) at the time of writing.*
