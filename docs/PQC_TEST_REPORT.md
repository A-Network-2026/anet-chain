# Post-quantum test report

Two levels of evidence:

- **Node level, 1 January 2027** (below, first): the activation boundary on every validation path, real
  history replays and node-level timings, on ANET Core 0.12.3 plus the uncommitted changes of
  [PQC_CHANGELOG.md](PQC_CHANGELOG.md) (2027-01-01).
- **Node level, 27 December 2026.** ANET Core 0.12.0 implements Phase 1, hybrid block authentication
  ([AIP-9](aips/aip-9.md), [`src/pq.rs`](../src/pq.rs)), active on the public testnet `anet-testnet-1` from
  position 110. Repository `A-Network-2026/anet-chain`, release tag `v0.12.0`.
- **Library level, 26 December 2026.** The isolated research crate [`research/pq-bench`](../research/pq-bench)
  exercises the candidate libraries on ANET-style hashes (unchanged below).

Nothing post-quantum is active on mainnet: 0.12.0 has no mainnet activation position and ignores the testnet
settings there.

## Node level, 1 January 2027: every validation path

Same machine as below (Mac17,5, Apple A18 Pro), release build, load averages 17–20 from other work.

```bash
cargo test --release --locked                    # the activation-boundary tests listed below
cargo test --release --locked --lib -- --ignored measure_block_authentication --nocapture
ANET_VERIFY_DIR=<unpacked chain-archive> cargo test --release --locked --lib -- --ignored verify_downloaded_history
```

| Check | Result |
|---|---|
| Tests | 281 library tests passed (271 before, 10 new), 6 ignored (the replays and the timing run below), 2 binary tests, and 1 integration test (`tests/pq_testnet_settings.rs`, new); 0 failed; also in a debug build |
| Activation boundary (test chain, rule from position 2) | On the follower ledger, the producer's startup check, `--restore-from`, `--verify-peer`, a follower syncing from a peer, the chain archive and a follower restart: the last block before the position passes without an SLH-DSA signature; the first block under the rule is refused without it, with one bit flipped, with the next block's signature, or without the ECDSA signature; a valid hybrid history is accepted whole |
| Live and catching-up followers | A follower verifying each block as it is sealed and one verifying the history in one pass end with the same head, ledger report and stored blocks, and both refuse the same next block without (or with a replayed) SLH-DSA signature |
| Tests fail without the rule | With `pq::check` removed from `authority::check`, the 5 path tests fail |
| Same block data as ECDSA | ECDSA signs SHA-256 of `anet-block-v1\|chain_id\|height\|hash`, SLH-DSA `anet-block-v2\|0302\|chain_id\|height\|hash`: the same chain id, height and block hash (which commits to every consensus field); a changed block voids both; neither is in the hash |
| Settings | A malformed or half-set `ANET_TEST_PQ_*` is refused on every block and seal (0.12.3 ran without the rule: `--verify-peer` with a truncated key passed the testnet); a lower-case `ANET_PRODUCER_ADDRESS` works as on the follower |
| Mainnet | Neither needs nor takes the rule: settings ignored, no signature required at any position, the producer adds none even with a key, blocks serialize and hash as before AIP-9. All 54,454 archived mainnet blocks (tip height 54,446, archive SHA-256 `15f521a9…4b75`) replay to the same ledger report as 0.12.3; the producer restart replay gives the same state digest (5,395 accounts, `c898848e…24be5`) |
| Public testnet | `--verify-peer` PASSED: 2,080 blocks (1,970 under the rule). Offline replay of 2,067 downloaded blocks: same report as 0.12.3; with the SLH-DSA signature of position 109 removed it passes, of position 110 it fails ("the block has no SLH-DSA signature") |

Timings through ANET Core's own code (`measure_block_authentication`, three runs):

| Operation | Median |
|---|---:|
| SLH-DSA-SHA2-128s signing (`pq::sign`, 30 runs) | 98.7–99.6 ms (min 94.4, max 127.9) |
| SLH-DSA verification from the block field (`pq::verify`, 1,000 runs) | 101–108 µs |
| Both signatures (ECDSA recovery + SLH-DSA) | 125–130 µs |
| ECDSA alone: sign / recover the signer | 19–21 µs / 22–25 µs |
| SLH-DSA key generation | 12–20 ms |

Block size: the signature adds exactly 10,502 bytes to a block's JSON (10,475 base64url characters and the
field name), on every one of the 1,979 signed testnet blocks; the median testnet block is 15,958 bytes with it
and 3,241 without. At about 335 blocks a day that is about 3.5 MB a day.

## Node level: ANET Core 0.12.0 and the public testnet

```bash
cargo test --release --locked                    # the workspace, including the 6 tests of src/pq.rs
cd research/pq-verify && cargo run --release -- https://testnet.a-network.net   # independent FIPS 205 check
set -a; . scripts/testnet/testnet.env; set +a     # the testnet's rule and public key
anet-private-mainnet --verify-peer https://testnet.a-network.net --expect-chain-id anet-testnet-1 --verify-once
```

| Check | Result |
|---|---|
| ANET Core tests (`cargo test --release --locked`) | 268 library tests passed, 0 failed, 5 ignored (as before 0.12.0); CI green on Linux, macOS and Windows |
| `src/pq.rs` tests | 6 passed: a signed block verifies and nothing else does (another hash, height, chain id or key; one flipped bit; empty, malformed and oversized input); the signature changes no block hash and survives JSON; both signatures are required from the activation position (unsigned, ECDSA-only, SLH-DSA-only and another ECDSA signer refused); rules parse strictly and mainnet has none; keys round-trip; output pinned |
| Cross-implementation known answers | ANET Core (RustCrypto `slh-dsa` 0.2.0) and the independent `fips205` 0.4.1 crate derive the same public key from fixed seeds and the same signature (SHA-256 `3cd88bed…d6a2`) with a fixed randomizer |
| Testnet key and rule | Key created on the producer's disk with `--new-pq-block-key` (file mode 0600, never copied); public key `9960a87f9f761515b0c23017bdd4fcd36f0cfec567cccc9af9cd7bed29df0337`; `GET /network/consensus` reports the rule from position 110 |
| Testnet blocks | Block 87: ECDSA only. Blocks 88 to 114: ECDSA and SLH-DSA (the producer signs as soon as it holds the key; both are required from 110). 27 test transfers were sent through a local 0.12.0 follower |
| Follower (ANET Core 0.12.0) | Followed the testnet to 115 blocks without an error |
| `--verify-peer` (full re-verification) | PASSED: 115 blocks, 92 transactions |
| Independent verifier (`research/pq-verify`, `fips205`) | Blocks 110 to 114 verify; each fails with one flipped bit or under another height |
| Downgrade and tampering (block 112 served by a modifying proxy) | Signature removed: refused ("fails post-quantum block authentication (required from position 110)"). One character changed: refused ("SLH-DSA signature does not verify") |
| Mainnet history with 0.12.0 | PASSED against `https://explorer.a-network.net`, 27 December 2026, 04:03 UTC: 52,564 blocks to height 52,556; hash chain, producer signatures and ledger invariants valid. Mainnet needs and gets no post-quantum signature |
| Block size | Block 87 (one transfer) is 3,233 bytes as JSON, block 88 (one transfer) 13,743 bytes: the 7,856-byte signature adds 10,510 bytes as base64url |

## Library level: research/pq-bench

Verified: 26 December 2026, 18:22–18:33 UTC, at `c95d67382f89421665444fa7f96823a984ba489c` (`main`, release
tag `v0.11.1`). The crate has its own workspace and is not linked into the node.

### How to reproduce

```bash
cd research/pq-bench
./run.sh > raw-output.txt        # environment, 3 benchmark runs with self-checks, upstream test suites
python3 summarize.py raw-output.txt
cargo audit --file Cargo.lock    # and: git show HEAD:Cargo.lock > /tmp/l && cargo audit --file /tmp/l
```

Machine: Mac17,5 (Apple A18 Pro, 2 performance + 4 efficiency cores, 8 GiB), macOS 27.2.1, on AC power,
rustc 1.95.0, release profile. Load averages before the run: 2.92 / 4.30 / 4.87. Total time 10 min 53 s, exit 0.

### Results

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

## Tests required before any mainnet activation

The exit criteria of Phase 1 and Phase 2 in [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md) and
[PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md) §8.

| Test | Status |
|---|---|
| NIST known-answer tests through the node's own encoder/decoder | In part: ANET Core's pinned known answers match the independent `fips205` crate; the upstream ACVP suites pass at library level |
| Malformed public keys, truncated and oversized signatures at the node's parser | Done for block signatures (`src/pq.rs`; the length is checked before decoding) |
| Cross-chain replay (mainnet ⇄ testnet chain-id binding of the post-quantum signature) | Done for block signatures: the chain id is in the signed message and in the FIPS 205 context, and a signature does not verify under another chain id |
| Algorithm downgrade and hybrid-signature bypass (block without the SLH-DSA part after activation) | Done: unit tests and the live testnet (block 112 without, or with a modified, SLH-DSA signature is refused); from 1 January 2027 on every validation path at the activation position |
| Nonce replay with post-quantum authorizations | Phase 2 (accounts): not yet performed |
| Wallet migration (key-transition transaction) | Phase 2: not yet performed |
| Supply and vesting invariants across migration | Phase 2: not yet performed |
| Full historical mainnet replay with the new rules | Done for Phase 1: ANET Core 0.12.0 re-verified all 52,564 mainnet blocks (to height 52,556) on 27 December 2026; again on 1 January 2027, 54,454 blocks (to height 54,446) with the same ledger report and producer state digest as 0.12.3; mainnet rules unchanged |
| Multi-node devnet and public testnet compatibility | Done for Phase 1: the testnet producer and an independent 0.12.0 follower, across ECDSA-only blocks before position 110 and hybrid blocks after it; a live and a catching-up follower agree across the position (tests, 1 January 2027) |
| Fuzzing of the new encodings | Not yet performed |
| Mobile CPU, memory and battery | Not yet performed (the phone node runs the same follower code; Apple A18 Pro numbers only) |
| Block size and bandwidth with real blocks | Done on the testnet: exactly 10,502 more bytes per block as JSON (all 1,979 signed blocks to position 2,066; the 10,510 measured on 27 December compared two different blocks) |
| Denial-of-service resistance (verification cost per block) | In part: one SLH-DSA verification per block (94.9 µs median on an Apple A18 Pro, [PQC_BENCHMARKS.md](PQC_BENCHMARKS.md); 101–108 µs through ANET Core's own code, 1 January 2027); the input length is checked first |
| Cross-platform deterministic verification (x86-64, ARM64, Windows) | Done: the pinned known answers pass in CI on Linux x86-64, macOS ARM64 and Windows x86-64 |
| Independent review of AIP-9 and `src/pq.rs` | Not started |

## Known limitations of these results

- The RustCrypto `ml-dsa`, `slh-dsa` and `ml-kem` crates state in their READMEs that they have never been
  independently audited. Cross-checks against libcrux (formally verified in parts by its authors) reduce but
  do not remove that risk; an implementation choice is part of the Phase 1 review.
- One machine, one run of three. Numbers are a planning input, not a guarantee.
- The testnet has one producer. Its SLH-DSA key, like its ECDSA key, is held on its hosting service.
- No independent review of AIP-9 or `src/pq.rs` has been done.
- Raw output of this run is kept by the maintainers; `RESULTS.md` embeds the full raw output of the
  20 December 2026 run with the same harness.
