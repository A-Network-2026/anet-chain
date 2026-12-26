# CertiK Post-Quantum Tracker: technical submission package

| Field | Value |
|---|---|
| Project | A Network (ANET), a Layer 1 blockchain. Operator: A Network LLC, California |
| Prepared | 26 December 2026, from [`security/pqc-status.json`](https://a-network.net/security/pqc-status.json) (manifest 1.0.0, SHA-256 `7609ee9e91d12283a6653e316a77e201d5712ddcbb3ed19aaa5ec2288f22bbc3`), sealed on Layer 1 in block 52,447 ([`security/pqc-seal.json`](https://a-network.net/security/pqc-seal.json)) |
| Public roadmap | https://a-network.net/post-quantum-roadmap/ |
| Source code | https://github.com/A-Network-2026/anet-chain (ANET Core, Rust). References below are pinned to commit `c95d67382f89421665444fa7f96823a984ba489c`, whose node source is identical to release v0.11.1 (`0dd27bf`) |
| Contact | info@a-network.net |
| CertiK relationship | A Network submitted the Tracker form on 22 December 2026. **There is no CertiK audit, certification or partnership**, and nothing in this package claims one |

## 1. Summary

- **Nothing post-quantum is live** on A Network: not on mainnet, the public testnet, the wallets or the
  apps. ANET Core contains no post-quantum code.
- Every Layer 1 signature is secp256k1 ECDSA (libsecp256k1 0.29.1); hashing is SHA-256.
- Targets: hybrid ECDSA + **SLH-DSA-SHA2-128s** (FIPS 205) producer block signatures (Phase 1), then
  hybrid ECDSA + **ML-DSA-65** (FIPS 204) accounts (Phase 2), a migration window in 2028–2029, and a
  cut-off for new ECDSA-only signatures before 2030, announced at least 24 months ahead.
- Stage today: research and **draft specification**. No activation height is set. No independent audit
  has been completed.

## 2. Clarifications to earlier statements

1. **Phase 1 (Q1 2027) is at risk.** Its implementation has not started. It activates only after an
   approved amendment (AIP-9), public testnet validation and an independent review, at a height
   announced in advance. The date is an engineering target, not a commitment.
2. **Parameter set.** Accounts target **ML-DSA-65** (NIST category 3). The earlier plan text named
   ML-DSA-44; [QUANTUM_PLAN.md](QUANTUM_PLAN.md) has been revised.
3. **Hybrid accounts first.** The first post-quantum account type requires both an ECDSA and an
   ML-DSA-65 signature; pure ML-DSA-65 accounts may follow.

## 3. Verified deployment stage per layer

| Layer | Stage | Audit | Activation height |
|---|---|---|---|
| Account signatures; transaction and action authorization; block authentication; follower verification | Draft specification | Not audited | Not set |
| Wallet key generation; wallet recovery and key transition | Draft specification | Not audited | Not set |
| Native DEX, ANRC-20, NFT Identity, Creator NFTs, Layer 1 HTLC | Draft specification | Not audited | Not set |
| Bridge (Layer 1 side), SDKs, phone nodes | Research | Not audited | Not set |
| External contracts on BNB Chain and Ethereum | Research; outside this roadmap's protection | Not audited | Not applicable |

Full matrix with evidence links: [PQC_READINESS_MATRIX.md](PQC_READINESS_MATRIX.md).

## 4. Cryptographic specification

| Topic | Where |
|---|---|
| Current primitives and preimages (`v1\|…`, `action-v1\|…`, `anet-block-v1\|…`), address derivation | [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md) §1 |
| Algorithm choices and reasons | §2 |
| Scheme registry (`0x0001` … `0x0302`) | §3 |
| Version-2 records, FIPS 204/205 context strings `anet/<chain_id>/<record>/v2`, encodings and limits | §4 |
| Version-2 address: SHA-256(`"anet-addr-v2"` ‖ scheme_id ‖ public_key), 256 bits | §5 |
| Hybrid, downgrade, replay and determinism rules | §6 |
| Wallet key derivation (HKDF-SHA-256 from the BIP-39 seed; fresh entropy for phrases that left the device) | §7 |
| Activation conditions | §8 |
| Threat model | [PQC_THREAT_MODEL.md](PQC_THREAT_MODEL.md) |
| Migration (`KeyMigration`, preserved state, legacy and inaccessible keys) | [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md) |

## 5. Engineering evidence

| Evidence | Result | Where |
|---|---|---|
| Post-quantum self-checks (sign/verify round trips, tamper rejection, cross-implementation checks against libcrux) | 30 passed, 0 failed | [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md) |
| Upstream NIST known-answer and unit suites of the candidate crates | 417 passed, 0 failed, 7 ignored (long-running ML-KEM vectors) | same |
| Benchmarks (Apple A18 Pro, one thread): ML-DSA-65 verify 79.9 µs from bytes; SLH-DSA-SHA2-128s sign 106 ms, verify 94.9 µs; hybrid ECDSA + ML-DSA-65 verify 107 µs | Measured 26 Dec 2026 | [PQC_BENCHMARKS.md](PQC_BENCHMARKS.md) |
| Dependency audit (`cargo audit`) | 0 vulnerabilities (4 warnings in ANET Core, 1 in the benchmark) | [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md) |
| Chain integrity: every hash-version-4 block hash recomputed and every producer signature verified from the public archive | 50,327 hashes and 7,511 signatures, 0 failures | same |
| Benchmark source, reproducible with `./run.sh` | `research/pq-bench`, not linked into the node | [research/pq-bench](../research/pq-bench) |
| Release v0.11.1: binaries, SHA256SUMS, CycloneDX SBOM | Published | https://github.com/A-Network-2026/anet-chain/releases/tag/v0.11.1 |
| Node-level post-quantum tests | **Not yet performed**: no post-quantum code exists in ANET Core | — |

The candidate libraries (RustCrypto `ml-dsa` 0.1.3, `slh-dsa` 0.2.0, `ml-kem` 0.3.8) state that they
have not been independently audited.

## 6. Known limitations

- One operator-run producer signs every block with an ECDSA key held on its hosting service; post-quantum
  signatures do not decentralize block production.
- Every address that has signed has its public key on record; addresses that never signed are protected
  by a 144-bit RIPEMD-160 hash.
- Legacy (pre-secp256k1) addresses can move only by revealing their private key, until block 58,000.
- Hosted mining-app wallets are recoverable by the server; their post-quantum keys must come from a
  fresh phrase created on the device.
- wANET, the bridge vault and the other BNB Chain contracts depend on BNB Chain and Ethereum
  cryptography.
- No independent security audit of ANET Core or of the post-quantum work has been completed.

## 7. Requests to CertiK

1. Any additional technical requirements of the Tracker's assessment framework, so that future updates
   of this package and of the manifest align with it.
2. The evidence CertiK would need to move a layer from "draft specification" to a higher stage.
3. A scoping discussion for a future review of the AIP-9 specification and implementation, once they
   exist. No review has been commissioned.

Updates are published in [PQC_CHANGELOG.md](PQC_CHANGELOG.md) and in a new sealed version of the manifest.
