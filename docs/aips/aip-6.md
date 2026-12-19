# AIP-6: Reversible bridge for miners (draft for White Paper v6.0)

| Field | Value |
|---|---|
| Kind | Consensus (a new escrow and two new record kinds on Layer 1) plus a BNB Chain contract for returns. Every node upgrades before its height |
| Status | **Draft.** Proposal announced on 19 December 2026 ("A Network: Upcoming White Paper v6.0"). Not implemented, no activation height. It activates only after technical validation, a security audit and formal protocol approval, and is published in White Paper v6.0 |
| Amends | The Version 4.4 bridge policy (one-way export: native ANET is burned on Layer 1 and the bridge vault releases wANET on BNB Chain) |
| Changes to supply, issuance, mining, halving or vesting | **None.** 21,000,000 maximum native supply; no premine; no native founder allocation; 100% mining-based native issuance; mining and halving unchanged; the 1,000-session rule and the AIP-2 vesting schedule unchanged; bridging never creates native ANET |

## 1. Motivation

Under Version 4.4 a miner who exports native ANET (L1) to BNB Chain gives up the coins on Layer 1 for
good: they are burned, and the bridge vault releases the same amount of wANET (BNB Chain). A miner who
later wants the coins back on Layer 1 cannot. This AIP lets **eligible miners** bring back to Layer 1
**up to the amount they exported**, without any new issuance:

- An export **locks** the ANET (L1) in a protocol escrow instead of burning it.
- Returning wANET (BNB Chain) to the vault **releases** the same amount from that escrow to the
  miner's wallet, limited to what that wallet exported and has not yet brought back.

**Mining earns redemption rights. Purchasing wANET does not.** wANET bought on the market gives no
bridge-back right; only the export allowance of a wallet does.

## 2. Today (Version 4.4)

1. A wallet with 1,000 sealed sessions signs `bridge_burn` for unlocked ANET (L1) (AIP-2: vesting
   coins cannot be exported). Layer 1 burns it and seals the request (AIP-4 attributes it).
2. The AnetBridgeVault (`0x31438362a7667ce5559500023D025c7c14168B49`, threshold signers, governor)
   releases the same amount of wANET to the miner's BNB Chain address from the token's fixed
   21,000,000 supply (minted once; ownership renounced).
3. There is no way back. Exports have **not opened yet** (`ANET_BRIDGE_BURN_ENABLED` is off and the
   vault is paused), so no miner has exported under 4.4.

## 3. Proposal

### 3.1 Export locks instead of burning

From the activation height *H*, a sealed export moves its amount from the wallet to the system
account `__bridge_escrow__` and adds it to the wallet's **export allowance**:
`exported[w] += a`. The BNB Chain side is unchanged: the vault releases `a` wANET to the miner.
Escrowed ANET is native supply that is not in circulation; it backs, one for one, the wANET the vault
released for it.

### 3.2 Bringing coins back

1. **Intent (Layer 1).** The miner signs `bridge_return` for an amount
   `a ≤ exported[w] − returned[w] − reserved[w]`, from the same wallet that exported. Layer 1 seals it,
   reserves the amount (`reserved[w] += a`) and gives it an id and an expiry height.
2. **Deposit (BNB Chain).** The miner deposits exactly `a` wANET into the return contract with that id
   before the intent expires. The contract holds it; nothing is minted or burned on BNB Chain.
3. **Release (Layer 1).** Once the deposit is final (a fixed number of confirmations), the bridge
   attestors (today the vault signers; later the AIP-3 validators) attest it; Layer 1 checks the
   attestation against the sealed intent, moves `a` from `__bridge_escrow__` to `w`, and records
   `returned[w] += a`, `reserved[w] -= a`. The deposited wANET goes back into the vault.
4. **Expiry.** An intent without an attested deposit expires: the reservation is released. A deposit
   that matches no live intent (wrong id, late, wrong amount) is refundable to its sender from the
   return contract after a timeout; it never releases ANET.

### 3.3 Who qualifies

Only a wallet with a remaining export allowance: it exported its own mined ANET after *H*. The
allowance is not transferable (it stays with the exporting wallet), and the wallet must still have
1,000 sealed sessions. Holding or buying wANET (BNB Chain) gives no allowance. Released coins are
unlocked (only unlocked coins can be exported, AIP-2), so no vesting state travels with them.

## 4. Invariants (checked by every node)

- **I1 Escrow:** `balance(__bridge_escrow__) = Σ exported − Σ returned` at every height.
- **I2 Per wallet:** `returned[w] + reserved[w] ≤ exported[w]`.
- **I3 Backing:** wANET released by the vault for exports minus wANET returned into the vault equals the
  escrowed ANET (checked from both chains' public records; reconciled on the reserves page).
- **I4 Supply:** no record created by this AIP increases native supply; the 21,000,000 cap and the
  halving schedule are untouched.
- **I5 Replay:** each intent releases at most once; each BNB Chain deposit is attested at most once.

## 5. Open questions (for approval)

1. Intent lifetime, confirmations on BNB Chain, and per-transaction and 24-hour caps (as the vault has).
2. Whether bridge-back pays the network fee only, or also a bridge fee.
3. Attestor set and threshold before and after the AIP-3 validator transition.
4. Whether the return contract is a new contract next to AnetBridgeVault or a vault upgrade.

## 6. Rollout

Specification review → implementation (Layer 1 records, return contract, relayer) → public devnet →
independent security audit → White Paper v6.0 sealed on Layer 1 → activation height announced at least
four weeks ahead → every node upgrades. **Recommended:** exports stay closed until this AIP is active,
so every miner export happens under the lock rule.
