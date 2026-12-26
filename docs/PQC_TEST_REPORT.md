# Post-quantum test report

Verified: 26 December 2026, 18:22–18:33 UTC. Repository: `A-Network-2026/anet-chain` at
`c95d67382f89421665444fa7f96823a984ba489c` (`main`, release tag `v0.11.1`).

**Scope.** ANET Core contains no post-quantum code: no node, wallet, SDK or app signs or verifies a
post-quantum signature. Every result below comes from the isolated research crate
[`research/pq-bench`](../research/pq-bench) (its own workspace, not linked into the node), which exercises
the candidate libraries on ANET-style transaction hashes. Tests that need a node implementation are listed
as **not yet performed**; they become possible in Phase 1 (see [QUANTUM_PLAN.md](QUANTUM_PLAN.md)).

## How to reproduce

```bash
cd research/pq-bench
./run.sh > raw-output.txt        # environment, 3 benchmark runs with self-checks, upstream test suites
python3 summarize.py raw-output.txt
cargo audit --file Cargo.lock    # and: git show HEAD:Cargo.lock > /tmp/l && cargo audit --file /tmp/l
```

Machine: Mac17,5 (Apple A18 Pro, 2 performance + 4 efficiency cores, 8 GiB), macOS 27.2.1, on AC power,
rustc 1.95.0, release profile. Load averages before the run: 2.92 / 4.30 / 4.87. Total time 10 min 53 s, exit 0.

## Results

| Suite | Passed | Failed | Skipped / ignored | Notes |
|---|---:|---:|---:|---|
| pq-bench self-checks and cross-implementation checks (10 checks × 3 runs) | 30 | 0 | 0 | Listed below |
| Upstream test suites of the exact crate versions, cloned at their release tags | 417 | 0 | 7 | NIST ACVP and Wycheproof vectors; the 7 ignored are long-running accumulated ML-KEM vectors (10k/1M), run separately on 20 Dec 2026 (`RESULTS.md`, Appendix C) |
| `cargo audit`, node `Cargo.lock` (311 crates) | 0 vulnerabilities | – | 4 warnings | Unmaintained: `chrono` (RUSTSEC-2026-0543), `fxhash` (RUSTSEC-2025-0057), `instant` (RUSTSEC-2024-0384); yanked: `pin-project-lite` 0.2.17 |
| `cargo audit`, `research/pq-bench/Cargo.lock` (133 crates) | 0 vulnerabilities | – | 1 warning | Unmaintained: `proc-macro-error2` (RUSTSEC-2026-0173) |

The 10 checks, each passed in all 3 runs:

1. ECDSA: libsecp256k1 0.29.1 (the node's binding) and k256 0.14.0 give byte-identical RFC 6979 signatures,
   recovery ids, public keys and ANET addresses (256 random keys).
2. ECDSA node path (`recover_address_from_signature` replica): a tampered signature recovers a different
   address; a high-s signature is rejected.
3. ML-DSA-44 (ml-dsa 0.1.3): deterministic key generation and signing reproducible; wrong message, context,
   key and corrupted signature rejected.
4. ML-DSA-65: the same.
5. ML-DSA-87: the same.
6. ML-DSA-65: RustCrypto ml-dsa 0.1.3 and Cryspen libcrux-ml-dsa 0.0.13 derive identical keys from the same
   seed, produce identical deterministic signatures and verify each other's hedged signatures (64 seeds).
7. SLH-DSA-SHA2-128f (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted
   signature rejected.
8. SLH-DSA-SHA2-128s: the same.
9. ML-KEM-768 (ml-kem 0.3.8): seed-deterministic key generation; decapsulation matches encapsulation; a
   modified ciphertext yields an unrelated key (implicit rejection).
10. ML-KEM-768: RustCrypto ml-kem 0.3.8 and libcrux-ml-kem 0.0.13 agree on keys and shared secrets
    (256 seeds).

Every scheme signs with the FIPS 204/205 context string `anet-tx-v2`, so checks 3–5, 7 and 8 also show that
a signature made under one context does not verify under another (domain separation).

## Tests required before any activation, not yet performed

None of these can run until a post-quantum implementation exists in ANET Core. They are the exit criteria of
Phase 1 and Phase 2 in [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md).

| Test | Status |
|---|---|
| NIST known-answer tests through the node's own encoder/decoder | Not yet performed (library-level KATs above pass) |
| Malformed public keys, truncated and oversized signatures at the node's parser | Not yet performed |
| Cross-chain replay (mainnet ⇄ testnet chain-id binding of the post-quantum signature) | Not yet performed |
| Algorithm downgrade and hybrid-signature bypass (block without the SLH-DSA part after activation) | Not yet performed |
| Nonce replay with post-quantum authorizations | Not yet performed |
| Wallet migration (key-transition transaction) | Not yet performed |
| Supply and vesting invariants across migration | Not yet performed |
| Full historical mainnet replay with the new rules | Not yet performed |
| Multi-node devnet and public testnet compatibility | Not yet performed |
| Fuzzing of the new encodings | Not yet performed |
| Mobile CPU, memory and battery | Not yet performed (desktop-class Apple A18 Pro numbers only) |
| Block size and bandwidth with real blocks | Not yet performed (sizes derived in PQC_BENCHMARKS.md) |
| Denial-of-service resistance (verification cost per block) | Not yet performed |
| Cross-platform deterministic verification (x86-64, ARM64, Windows) | Not yet performed |

## Known limitations of these results

- The RustCrypto `ml-dsa`, `slh-dsa` and `ml-kem` crates state in their READMEs that they have never been
  independently audited. Cross-checks against libcrux (formally verified in parts by its authors) reduce but
  do not remove that risk; an implementation choice is part of the Phase 1 review.
- One machine, one run of three. Numbers are a planning input, not a guarantee.
- Raw output of this run is kept by the maintainers; `RESULTS.md` embeds the full raw output of the
  20 December 2026 run with the same harness.
