# A-Network L1 Whitepaper Update — v3.5 (2026-08-14)

**Supersedes:** v3.4 (2026-08-01). All prior sections remain in force except where amended below.
**Companion:** public site whitepaper v4.4 (`A-Network-2026/whitepaper.html#v44-changelog`).

---

## 1. The One-Way Bridge Policy (new protocol invariant)

> **No amount of purchasing, transferring, swapping, liquidity activity, wallet
> movement, or completion of the 1,000-session requirement can turn
> market-acquired wANET into newly spendable native Layer 1 ANET. Native
> Layer 1 ANET originates only from A-Network's mining/issuance rules.**

Permitted direction: `Mining → native ANET → (eligibility + vesting) → bridge-out burn → wANET → open market`.
Prohibited direction (now technically impossible): `open market → wANET/BNB/tokens → native L1 ANET`.

wANET circulates freely on external markets — buy, sell, swap, transfer,
provide liquidity — and none of those activities creates any claim against
native L1 supply.

## 2. Enforcement (code, not policy)

| Layer | Change | Location |
|---|---|---|
| State (authoritative) | `queue_bridge_credit` refuses unconditionally — no env var, admin key, or signer set can mint native ANET from an external event. Tripwire: `one_way_bridge_in_active()` + invariant test. | `src/state.rs` |
| RPC | `POST /admin/bridge/evm/credit` answers **410 Gone** before any gate; `EVM_BRIDGE_CREDITS_ENABLED` is no longer honored. | `src/rpc.rs::post_admin_bridge_evm_credit` |
| RPC (portal) | `portal_credit_enabled()` hard-coded `false`; `ANET_PORTAL_CREDIT_ENABLED` ignored. `POST /bridge/x/mint-credit` can never reach the credit step. | `src/rpc.rs` |
| Export gate | `bridge_burn_anet` (also used by `POST /bridge/x/lock`) now requires an **eligible miner wallet** (≥ `MIN_SESSIONS_FOR_ANET` on-chain sessions) or a historical bridge-funded wallet — closing the fresh-wallet transfer-shuffle bypass. Vesting (v3.4) still applies on top. | `src/state.rs` |
| Consensus surface | `/network/consensus` `issuance_sources` no longer lists `backed_1to1_evm_bridge_credit`; the only issuance source is `session_mining_activation`. | `src/rpc.rs` |

Historical `bridge_credit` transactions sealed in blocks **remain valid,
auditable, and replayable** — replay applies block transactions directly and
never touches the disabled live path. No balance is confiscated; wallets
holding pre-policy credits keep them, keep their P2P/DEX exemption, and keep
their export right.

## 3. Canonical supply invariant (single statement)

- **Native L1 ANET** is created *only* by the mining/activation schedule
  (hard cap 21,000,000 ANET = 2,100,000,000,000,000 ANTS; Bitcoin-style
  halvings per v3.2). It can only *decrease* thereafter (bridge-out burns).
  `1 ANET = 100,000,000 ANTS` is a **denomination rule**, not a value claim.
- **Legacy BEP-20 "wANET/ANET" (0x791055…E46A)** is a separate external
  market asset with its own fixed 21,000,000 pre-minted supply. It is
  released from `AnetBridgeVault` against verified L1 burns, and confers
  **no redemption right** into native ANET. The two 21M caps are parallel
  accounting domains — the same economic unit is never spendable on both
  sides, because export burns native supply *before* release, and imports no
  longer exist.
- **Portal-generation WrappedANET** (mint-on-lock) obeys
  `Σ wANET(portal) ≤ ANET burned via portal locks` — mint requires an M-of-N
  attested L1 burn; the return direction is disabled.
- **L1-internal `WANET` accounting asset** exists only via `dex_wrap` of
  native ANET and is destroyed by unwrap — a closed loop with no connection
  to any external supply.

## 4. Provenance model

Enforcement lives at the **issuance boundary**, which fungibility cannot
bypass: with every external credit path closed, mining is the only mint, so
every native coin is mining-originated *by construction* regardless of how
many wallets it crosses. Per-coin tracking is unnecessary for the invariant.
Per-wallet gates (export eligibility + vesting anchors, both rebuilt from
sealed block history on every restart) govern *when* coins may exit.

## 5. The 1,000-session rule (clarified)

1,000 sessions = eligibility to activate and use **mined** ANET (claim, P2P,
DEX, export subject to vesting). It is **not** a right to convert purchased
wANET into native ANET — no session count grants that; the conversion does
not exist.

## 6. Price relationship (honest statement)

The bridge is one-way, so classic two-way arbitrage does not exist. If the
external wANET price exceeds miners' reservation price, eligible miners can
export and sell (downward pressure); nothing mechanically lifts the external
price toward any target. **A-Network does not guarantee price parity between
native ANET and wANET**, or any price, liquidity, or return of either asset.

## 7. Deprecated (historically documented, not hidden)

- `POST /admin/bridge/evm/credit` — retired (410). Historical credits remain
  on-chain under `bridge:evm:<txhash>` memos.
- `POST /bridge/x/mint-credit` — gate hard-coded closed.
- `bsc-relayer` BSC→L1 scan/mint loop — disabled; L1→BSC release loop and fee
  processor continue.
- `AnetSwap` deposits toward L1 credit — app/site no longer submit them; the
  contract should be paused by the pauser key and open deposits refunded.

## 8. Consumer disclosure

Purchasing wANET does **not** grant a right to redeem it for native L1 ANET,
any claim on L1 supply, or any entitlement from completing mining sessions.
This architecture is flagged for legal review; interfaces disclose the
restriction before any bridge/trade action.

## 9. Verification

`cargo test` — 92/92 passing, including the new invariant suite:
`one_way_bridge_in_policy_is_hardwired_on`,
`export_gate_blocks_ineligible_and_transfer_shuffled_wallets`,
`bridge_burn_conserves_and_reduces_native_supply`,
`bridge_burn_fee_flows_to_reserve_without_validators`,
`portal_spoke_to_l1_credit_is_permanently_disabled`, plus the pre-existing
replay-integrity tests proving historical credits still reconstruct.
`cargo clippy --all-targets -- -D warnings` — clean.
