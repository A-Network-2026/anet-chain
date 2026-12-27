# CertiK Post-Quantum Tracker: technical submission package

| Field | Value |
|---|---|
| Project | A Network (ANET), a Layer 1 blockchain. Operator: A Network LLC, California |
| Prepared | 27 December 2026, from [`security/pqc-status.json`](https://a-network.net/security/pqc-status.json) (manifest 1.1.0, SHA-256 `6b72c3c3f13d8b4f65d1f28583898f20c77671ba9c5b6b2146ca24be877f20ab`), sealed on Layer 1 in block 52,563 ([`security/pqc-seal.json`](https://a-network.net/security/pqc-seal.json)) |
| Public roadmap | https://a-network.net/post-quantum-roadmap/ |
| Source code | https://github.com/A-Network-2026/anet-chain (ANET Core, Rust). New references are pinned to commit `d5b6d440a6b9df5001ab818757c81a885987c095`, release v0.12.0; references unchanged since manifest 1.0.0 stay pinned to `c95d67382f89421665444fa7f96823a984ba489c`, whose node source is identical to release v0.11.1 |
| Contact | info@a-network.net |
| CertiK relationship | A Network submitted the Tracker form on 22 December 2026. **There is no CertiK audit, certification or partnership**, and nothing in this package claims one |

## 1. Summary

- **Nothing post-quantum is active on mainnet.** On the public testnet `anet-testnet-1`, every block from position 110
  must carry both the ECDSA producer signature and an SLH-DSA-SHA2-128s (FIPS 205) signature (AIP-9, ANET Core 0.12.0,
  27 December 2026). Wallets and apps have no post-quantum signatures yet.
- Every mainnet signature is secp256k1 ECDSA (libsecp256k1 0.29.1); hashing is SHA-256.
- Targets: hybrid ECDSA + **SLH-DSA-SHA2-128s** (FIPS 205) producer block signatures (Phase 1), then
  hybrid ECDSA + **ML-DSA-65** (FIPS 204) accounts (Phase 2), a migration window in 2028–2029, and a
  cut-off for new ECDSA-only signatures before 2030, announced at least 24 months ahead.
- Stage today: **specification approved** (owner, 26 December 2026); Phase 1 **public testnet verified**. No mainnet
  activation height is set. No independent audit has been completed.

## 2. Clarifications to earlier statements

1. **Phase 1 runs on the public testnet.** It was implemented in ANET Core 0.12.0 and activated on `anet-testnet-1` at
   position 110 on 27 December 2026. Mainnet activation needs an independent review and a height announced in advance in
   a release. The Q1 2027 date is an engineering target, not a commitment.
2. **Parameter set.** Accounts target **ML-DSA-65** (NIST category 3). The earlier plan text named
   ML-DSA-44; [QUANTUM_PLAN.md](QUANTUM_PLAN.md) has been revised.
3. **Hybrid accounts first.** The first post-quantum account type requires both an ECDSA and an
   ML-DSA-65 signature; pure ML-DSA-65 accounts may follow.

## 3. Verified deployment stage per layer

| Layer | Stage | Audit | Activation height |
|---|---|---|---|
| Block authentication; follower verification | Public testnet verified (required from position 110) | Not audited | Mainnet: not set |
| Account signatures; transaction and action authorization | Specification approved | Not audited | Not set |
| Wallet key generation; wallet recovery and key transition | Specification approved | Not audited | Not set |
| Native DEX, ANRC-20, NFT Identity, Creator NFTs, Layer 1 HTLC | Specification approved | Not audited | Not set |
| Phone nodes | Implemented: the phone node runs ANET Core's follower; ships with the next app build | Not audited | Not set |
| Bridge (Layer 1 side), SDKs | Research | Not audited | Not set |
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
| ANET Core 0.12.0 tests (`cargo test --release --locked`), including 6 post-quantum tests in `src/pq.rs` | 268 passed, 0 failed, 5 ignored; CI on Linux, macOS and Windows | [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md) |
| Cross-implementation known answers: ANET Core (RustCrypto `slh-dsa` 0.2.0) against the `fips205` 0.4.1 crate | Same public key and signature | same |
| Public testnet, hybrid blocks from position 110: re-verified by an ANET Core follower and `--verify-peer`, checked independently with `fips205`; blocks with a removed or changed SLH-DSA signature refused | 115 blocks, 0 failures | same; [research/pq-verify](../research/pq-verify) |
| Mainnet history re-verified with ANET Core 0.12.0 | 52,564 blocks, 0 failures | [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md) |
| The live testnet rule | `post_quantum.block_authentication` | https://testnet.a-network.net/network/consensus |
| Key exchange in transit: a-network.net, wallet, api, explorer, testnet and the app API negotiate X25519MLKEM768 in TLS 1.3 (hosting edges, not ANET Core) | Verified 27 Dec 2026 with OpenSSL 3.6.2 | manifest `transport` |
| Release v0.12.0: binaries, SHA256SUMS, CycloneDX SBOM, build provenance | Published | https://github.com/A-Network-2026/anet-chain/releases/tag/v0.12.0 |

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
- On the testnet, the producer's SLH-DSA key is held on its hosting service, like its ECDSA key.
- No independent security audit of ANET Core or of the post-quantum work has been completed, and no review of AIP-9 or
  `src/pq.rs` has been done.

## 7. Requests to CertiK

1. Any additional technical requirements of the Tracker's assessment framework, so that future updates
   of this package and of the manifest align with it.
2. The evidence CertiK would need before block authentication moves from "Public testnet verified" to a mainnet activation,
   and before the other layers move beyond "Specification approved".
3. A scoping discussion for a review of AIP-9 ([docs/aips/aip-9.md](aips/aip-9.md)) and its implementation (`src/pq.rs`,
   release v0.12.0), which now exist. No review has been commissioned.

Updates are published in [PQC_CHANGELOG.md](PQC_CHANGELOG.md) and in a new sealed version of the manifest.
