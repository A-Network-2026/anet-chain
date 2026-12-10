# A-Network Whitepaper Update

## Decentralization, Phase B — On-Chain Mining Ledger — June 16, 2026

**Version**: v3.3 (supersedes v3.2 of 2026-06-07)
**Effective Date**: June 16, 2026
**Status**: PRODUCTION (code) — self-verifying TPoW proofs are sealed into every
block and a block-derived mining ledger is rebuilt from history on every node

> This update documents Phase B: the chain now keeps its **own** trustless
> record of mining work. Accepted TPoW proofs are sealed into blocks in full,
> self-verifying form, and every node (or third-party auditor) rebuilds an
> identical per-miner ledger by independently re-verifying those proofs from
> block bytes alone — no database, oracle, or admin input. This is the
> foundation for deriving eligibility and issuance from on-chain history rather
> than a trusted Web2 feed. **No new minting and no economic policy change is
> introduced in this phase** — issuance still follows the capped emission
> schedule, and the 21,000,000 ANET ceiling is unchanged. All protocol
> constants below are quoted directly from the running source.

---

## Executive Summary

Since v3.2, the focus has been **on-chain provability of mining work**. The
v3.2 signed Web2 session oracle made the Web2 → consensus boundary *auditable*;
Phase B makes the mining record itself *block-derived and independently
verifiable*, closing the gap the oracle module itself flagged: removing trust
entirely requires recording the proofs on-chain so the chain derives its own
history.

- ✅ **Self-verifying proofs in blocks**: each block's `tpow_proofs` now seals
  the complete proof (`miner`, `nonce`, `timestamp`, `chain_id`, `proof_hash`,
  `difficulty`, `signature`) — not a decorative summary
- ✅ **Block-derived mining ledger**: every node rebuilds a per-miner accepted-
  proof count purely from block history by re-verifying each sealed proof
- ✅ **Freshness-exempt re-verification**: proof verification is split into a
  timeless cryptographic core (`verify_tpow_proof_crypto`) and a live freshness
  window (`verify_tpow_proof_submission`), so historical proofs re-verify
  identically no matter how old they are
- ✅ **Deterministic live == replay**: the ledger is incremented from each
  sealed block using the exact function a cold replay uses, so a restarted node
  reconstructs byte-identical state
- ✅ **Publicly surfaced**: `mined_proofs` on the account view; an
  `on_chain_accrual` descriptor under `GET /network/capabilities`
- ✅ **Activity seals a block**: any pending mining proof marks pending block
  work, so the consensus loop closes a block promptly rather than leaving work
  unrecorded
- ✅ **No economic change**: no new ANET is minted; the capped emission schedule
  and the 21,000,000 ANET hard ceiling are untouched
- ✅ **No sybil surface**: proof submission remains gated to eligible validators

---

## Protocol Constants (source of truth)

| Constant | Value | Source |
|----------|-------|--------|
| Min TPoW difficulty (leading zero bits) | 12 | `transaction.rs` `MIN_TPOW_DIFFICULTY_BITS` |
| Max TPoW difficulty (leading zero bits) | 32 | `transaction.rs` `MAX_TPOW_DIFFICULTY_BITS` |
| Proof hash preimage | `{MINER_UPPER}\|{TIMESTAMP_MS}\|{NONCE}` | `transaction.rs` `compute_pow_hash` |
| Proof signature preimage | `proof-v1\|{MINER_UPPER}\|{NONCE}\|{TIMESTAMP_MS}\|{CHAIN_ID}\|{PROOF_HASH_LOWER}\|{DIFFICULTY}` | `transaction.rs` `canonical_proof_bytes` |
| Live freshness window | +600 s / −60 s | `transaction.rs` `verify_tpow_proof_submission` |
| Max supply | 21,000,000 ANET | `activation.rs` `MAX_SUPPLY_ANET` |
| Min sessions for L1 activation | 1,000 | `activation.rs` `MIN_SESSIONS_FOR_ANET` |
| Max validators | 2,100 | `activation.rs` `MAX_VALIDATORS` |

---

## 1. Self-Verifying Proofs Sealed Into Blocks

**Status**: ✅ PRODUCTION
**Code**: `state.rs` (`PendingMiningProof`, `pending_proofs_for_block`),
`rpc.rs` (`post_mining_proof`)

Before Phase B, a block's `tpow_proofs` array stored only a summary
(`miner`, `proof_hash`, `difficulty`, `submitted_at`). That is **not**
independently verifiable: a third party reading the block could not re-check
the work, because the `nonce`, `timestamp`, `chain_id`, and `signature` were
absent.

Phase B seals the **complete submission** into the block, serialized through
the proof's own type so the sealed bytes round-trip exactly back into a
`TPoWProofSubmission` during re-verification:

```text
{ miner, nonce, timestamp, chain_id, proof_hash, difficulty, signature, submitted_at }
```

The proof commitment (`proof_root`, a Bitcoin-style double-SHA256 Merkle root
introduced in the block-format work) is computed over these self-verifying
entries, and the whole set is committed to the v4 block hash. Existing blocks
are unaffected: legacy summary proofs simply fail to re-verify and are ignored.

## 2. Block-Derived Mining Ledger

**Status**: ✅ PRODUCTION
**Code**: `state.rs` (`verify_sealed_proof`,
`collect_mining_accrual_from_blocks`, `mined_proof_counts`)

Every node maintains `mined_proof_counts`: a per-miner tally of accepted TPoW
proofs. It is built **only** from block history:

1. On startup, `collect_mining_accrual_from_blocks` scans every block's
   `tpow_proofs` and re-verifies each one cryptographically, tallying the
   accepted count per miner.
2. As each new block is sealed, the same re-verification increments the live
   ledger, so the running state is byte-identical to what a cold replay
   computes.

Because the ledger is a pure function of the chain's own blocks, any node or
external auditor derives exactly the same numbers from the same history — with
no database, oracle, or admin input.

## 3. Timeless Re-Verification

**Status**: ✅ PRODUCTION
**Code**: `transaction.rs` (`verify_tpow_proof_crypto`,
`verify_tpow_proof_submission`)

Proof verification is split so historical proofs remain verifiable forever:

- `verify_tpow_proof_crypto` — wallet validity, nonce, chain-id match,
  difficulty floor, proof-hash preimage binding, target check, and secp256k1
  signature recovery. **No wall-clock dependency.**
- `verify_tpow_proof_submission` — calls the crypto core, then enforces the
  live freshness window (+600 s / −60 s) so the mempool only buffers recent
  proofs.

The block-derived ledger uses the crypto core, so a proof sealed days ago
re-verifies identically today.

## 4. Surfacing & Block Production on Activity

**Status**: ✅ PRODUCTION
**Code**: `state.rs` (`account_view`, `has_pending_block_work`,
`create_block`), `rpc.rs` (`get_network_capabilities`), `consensus.rs`

- The account view exposes `mined_proofs`, and `GET /network/capabilities`
  advertises `tpow.on_chain_accrual = "block_derived_self_verifying_proofs"`.
- A block that seals proofs is labelled `Consensus: TPoW Proofs sealed (N)` so
  the work is visible in the explorer and block history.
- Any pending mining proof sets `has_pending_block_work`, so the consensus loop
  promptly closes a block — mining activity is always recorded on-chain rather
  than left buffered.

---

## What Phase B Does *Not* Change

- **No new issuance.** ANET still enters circulation only via the existing
  capped emission schedule (mining credit) and backed 1:1 bridge credit. The
  ledger records *work*, it does not mint.
- **The 21,000,000 ANET ceiling is unchanged** and remains independently
  enforceable.
- **Eligibility is unchanged**: `sessions >= 1,000`. Proof submission remains
  gated to eligible validators, so the ledger introduces no sybil/bootstrap
  surface.

## Roadmap — Issuance Cutover (future phase)

Phase B is the substrate, not the cutover. The remaining, deliberately separate
step is to make the block-derived ledger the *sole* source of mining issuance
and retire the Web2 crediting path. That cutover must be atomic (Web2 mint off
⇄ on-chain mint on) to preserve the supply-cap invariant, and is gated on
proving the on-chain ledger in production first. It is documented here as a
roadmap item, not shipped in this phase.

---

*All claims above correspond to code in this repository at the v3.3 commit.
Constants are quoted from source and verified by the test suite
(`cargo test`), including `crypto_verify_accepts_stale_proof_that_live_submission_rejects`
and `sealed_proof_reverifies_from_block_bytes_and_rejects_tampering`.*
