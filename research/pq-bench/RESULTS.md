# pq-bench results: post-quantum signatures and KEM on this Mac

Research artifact for the post-quantum roadmap. It was committed to `main` in `7306c65`
(21 December 2026), is **not part of ANET Core** and changes no consensus code. Nothing here is
post-quantum on the live network: **nothing post-quantum is live on A Network**. This file records
the 20 December 2026 run; the latest run (26 December 2026) is in
[`docs/PQC_TEST_REPORT.md`](../../docs/PQC_TEST_REPORT.md) and
[`docs/PQC_BENCHMARKS.md`](../../docs/PQC_BENCHMARKS.md).

## How to run

```bash
cd research/pq-bench
./run.sh > raw-output.txt            # environment, 3 benchmark runs, upstream known-answer tests
./run.sh --no-kat > raw-output.txt   # benchmark only
./run.sh --quick                     # smoke run (numbers not meaningful)
python3 summarize.py raw-output.txt  # median of the run medians (the table below)
```

- Own `[workspace]` table in `Cargo.toml` and its own `Cargo.lock`; own `rust-toolchain.toml`
  (`stable`, because `ml-kem` 0.3.8 needs Rust 1.89; the node stays pinned to 1.88.0).
- `run.sh` clones the exact release tags of the RustCrypto crates (with their pinned Wycheproof
  submodule) into `kat-src/` and runs their own test suites. `kat-src/`, `target/` and
  `raw-output.txt` are ignored scratch.

## What is measured

| Scheme | Crate (version) | Notes |
|---|---|---|
| ECDSA secp256k1 | `secp256k1` 0.29.1 (libsecp256k1) | The binding and version in ANET Core's `Cargo.lock`; "node path" replicates `transaction::recover_address_from_signature` (hex decode, low-s check, new context, public-key recovery, RIPEMD-160 address) |
| ECDSA secp256k1 | `k256` 0.14.0 (RustCrypto) | Pure-Rust baseline; audited by NCC Group per its README |
| ML-DSA-44/65/87 | `ml-dsa` 0.1.3 (RustCrypto, 9 Dec 2026) | Hedged signing with FIPS 204 context `anet-tx-v2`; "verify from bytes" decodes key and signature first (expands the public matrix), as a node would per transaction. README: never independently audited; RUSTSEC-2025-0144 (timing) fixed since 0.1.0-rc.3 |
| SLH-DSA-SHA2-128s/128f | `slh-dsa` 0.2.0 (RustCrypto, 3 Dec 2026) | Hedged (random `opt_rand`), context `anet-tx-v2`. README: never independently audited |
| ML-KEM-768 | `ml-kem` 0.3.8 (RustCrypto, 12 Dec 2026) | NEON NTT on AArch64. README: never independently audited |
| ML-DSA-65, ML-KEM-768 | `libcrux-ml-dsa`, `libcrux-ml-kem` 0.0.13 (Cryspen, 9 Dec 2026) | Independent second implementation: cross-checks and comparison |

Not used: the PQClean-based `pqcrypto-*` crates. Their maintainers declared them unmaintained and
PQClean is archived (both GitHub repositories are archived).

Every scheme signs the same input: the 32-byte `tx_hash` (SHA-256) of an ANET-style transfer
preimage. Every call is timed on its own (`Instant`); each operation's calls are spread over 10
interleaved rounds that visit every operation in rotating order, so a slow spell of the machine hits
all operations alike; the measuring thread asks macOS for user-interactive QoS (performance cores).
Three full runs; the table below gives, per operation, the median of the three run medians.

## Environment and caveats

- Mac17,5, Apple A18 Pro (2 performance + 4 efficiency cores; the iPhone 16 Pro chip), 8 GiB,
  macOS 27.2.1, **on battery**, rustc 1.95.0, release profile (opt-level 3, thin LTO,
  codegen-units 1).
- The machine was **shared and busy** while measuring: 1-minute load averages of 9.0, 14.7 and
  11.3 at the start of the three runs and 12.8 at the end (6 cores); VS Code used up
  to about two cores. An earlier exploratory run the same evening on a quieter machine (sequential
  harness, Appendix B) measured the operations 1.3–2.6× faster. The absolute numbers below are
  therefore conservative for this Mac; the ratios between schemes are the robust result.
- Wall-clock multi-thread throughput suffered most from the background load (best and median rounds
  differ by up to 3×); quote it only as an order of magnitude.

## Results: median of three runs (single thread)

| Scheme | Operation | median µs (3 runs) | range of run medians µs | ops/s per core |
|---|---|---:|---:|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | keygen (secret + compressed public key) | 18.9 | 18.8–19.1 | 52,966 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | sign tx_hash (RFC 6979, recoverable, low-s) | 27.2 | 27.2–32.5 | 36,697 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | verify (public key known) | 25.5 | 24.8–32.3 | 39,277 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | recover public key | 34.2 | 31.6–40.1 | 29,197 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | node path: recover_address_from_signature() | 35.8 | 35.6–35.8 | 27,972 |
| ECDSA secp256k1 (k256 0.14.0) | keygen (secret + compressed public key) | 25.7 | 25.6–25.7 | 38,956 |
| ECDSA secp256k1 (k256 0.14.0) | sign tx_hash (RFC 6979, recoverable, low-s) | 40.6 | 31.8–41.3 | 24,631 |
| ECDSA secp256k1 (k256 0.14.0) | verify (public key known) | 55.0 | 53.1–64.1 | 18,182 |
| ECDSA secp256k1 (k256 0.14.0) | recover public key | 65.2 | 62.6–66.0 | 15,335 |
| ML-DSA-44 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 102.5 | 90.2–113.2 | 9,752 |
| ML-DSA-44 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 282.7 | 277.4–319.8 | 3,537 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify (parsed key) | 41.0 | 40.4–42.7 | 24,390 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 115.2 | 81.6–116.0 | 8,680 |
| ML-DSA-65 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 212.2 | 212.1–213.7 | 4,713 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 484.1 | 451.4–515.2 | 2,066 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (deterministic, ctx) | 529.4 | 354.0–563.4 | 1,889 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify (parsed key) | 58.4 | 50.1–71.2 | 17,123 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 166.3 | 134.2–168.9 | 6,011 |
| ML-DSA-87 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 271.2 | 271.1–297.7 | 3,687 |
| ML-DSA-87 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 554.9 | 537.5–572.8 | 1,802 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify (parsed key) | 81.5 | 79.1–95.3 | 12,273 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 240.8 | 238.1–262.6 | 4,152 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | keygen | 112.0 | 111.9–112.4 | 8,925 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | sign tx_hash (hedged, ctx) | 297.1 | 274.2–322.9 | 3,366 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | verify from bytes | 99.6 | 81.7–100.8 | 10,038 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | keygen | 305.8 | 302.7–321.0 | 3,271 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 7,468 | 7,461–7,707 | 133.9 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | verify | 427.2 | 418.2–429.9 | 2,341 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | keygen | 20,353 | 19,746–21,921 | 49.1 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 162,927 | 155,689–174,920 | 6.14 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | verify | 144.8 | 140.8–148.0 | 6,904 |
| ML-KEM-768 (ml-kem 0.3.8) | keygen (encode encapsulation key) | 20.4 | 16.6–20.7 | 49,068 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate (parsed key) | 6.67 | 6.62–7.96 | 149,925 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate from bytes (decode key, encapsulate) | 16.9 | 16.8–20.3 | 59,242 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulate | 12.6 | 10.5–12.6 | 79,491 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | keygen | 21.0 | 20.6–23.1 | 47,710 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | encapsulate from bytes | 21.0 | 19.9–24.7 | 47,574 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | decapsulate | 22.6 | 22.0–26.8 | 44,287 |
| SHA-256 (sha2 0.10) | hash a 1,952-byte ML-DSA-65 public key (address v2) | 8.17 | 7.88–8.95 | 122,399 |
| Hybrid ECDSA + ML-DSA-65 | verify both from bytes (node ECDSA path + ML-DSA) | 193.7 | 183.5–197.8 | 5,163 |

| Verification workload | 1 thread, median of rounds (/s) | all threads, median of rounds (/s) | all threads, best round (/s) |
|---|---:|---:|---:|
| ECDSA node path (recover + address) | 16,814 | 32,657 | 70,922 |
| ML-DSA-65 verify from bytes | 5,432 | 23,547 | 26,828 |
| Hybrid ECDSA + ML-DSA-65 verify | 1,178 | 6,742 | 17,601 |
| SLH-DSA-SHA2-128f verify from bytes | 1,857 | 5,314 | 11,272 |
| SLH-DSA-SHA2-128s verify from bytes | 6,925 | 23,520 | 29,619 |

## Encoded sizes (measured from the encodings)

| Scheme | Item | bytes |
|---|---|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | secret key | 32 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (compressed) | 33 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (uncompressed) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | signature as sent by ANET (r‖s‖v) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | ANET address string (ANET + 36 hex = 18-byte hash) | 40 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (expanded encoding) | 2560 |
| ML-DSA-44 (ml-dsa 0.1.3) | public key | 1312 |
| ML-DSA-44 (ml-dsa 0.1.3) | signature | 2420 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (expanded encoding) | 4032 |
| ML-DSA-65 (ml-dsa 0.1.3) | public key | 1952 |
| ML-DSA-65 (ml-dsa 0.1.3) | signature | 3309 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (expanded encoding) | 4896 |
| ML-DSA-87 (ml-dsa 0.1.3) | public key | 2592 |
| ML-DSA-87 (ml-dsa 0.1.3) | signature | 4627 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | signature | 17088 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | signature | 7856 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (64-byte seed d‖z) | 64 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (expanded encoding) | 2400 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulation key | 1184 |
| ML-KEM-768 (ml-kem 0.3.8) | ciphertext | 1088 |
| ML-KEM-768 (ml-kem 0.3.8) | shared secret | 32 |

## Bytes per authorization (derived)

| Authorization | signature | public key carried | total bytes | hex in JSON (chars) | vs today |
|---|---:|---:|---:|---:|---:|
| ECDSA recoverable (today; key recovered, not sent) | 65 | 0 | 65 | 130 | 1x |
| ML-DSA-44, key in every tx | 2420 | 1312 | 3732 | 7464 | 57x |
| ML-DSA-65, key in every tx | 3309 | 1952 | 5261 | 10522 | 81x |
| ML-DSA-65, key registered once on chain | 3309 | 0 | 3309 | 6618 | 51x |
| Hybrid ECDSA + ML-DSA-65, key in every tx | 3374 | 1952 | 5326 | 10652 | 82x |
| Hybrid ECDSA + ML-DSA-65, key registered once | 3374 | 0 | 3374 | 6748 | 52x |
| ML-DSA-87, key in every tx | 4627 | 2592 | 7219 | 14438 | 111x |
| SLH-DSA-SHA2-128s, key in every tx | 7856 | 32 | 7888 | 15776 | 121x |
| SLH-DSA-SHA2-128f, key in every tx | 17088 | 32 | 17120 | 34240 | 263x |

## Correctness

- **Self-checks, every run (10 passed):** deterministic key generation and signing are reproducible;
  wrong message, wrong context, wrong key and corrupted signatures are rejected (ML-DSA-44/65/87,
  SLH-DSA-128s/128f); ML-KEM-768 seed determinism and implicit rejection of a modified ciphertext;
  the replicated node path rejects high-s signatures and a tampered signature recovers another
  address.
- **Cross-implementation:** RustCrypto `ml-dsa` and `libcrux-ml-dsa` derive byte-identical ML-DSA-65
  public and expanded secret keys from the same 64 random seeds, produce byte-identical deterministic
  signatures and verify each other's hedged signatures. RustCrypto `ml-kem` and `libcrux-ml-kem`
  derive identical encapsulation and expanded decapsulation keys from 256 random seeds and
  decapsulate each other's ciphertexts to the same key. `secp256k1` (libsecp256k1) and `k256` give
  byte-identical RFC 6979 signatures, recovery ids, public keys and ANET addresses for 256 random keys.
- **Upstream known-answer tests at the release tags (all passed):** `ml-dsa` v0.1.3 (NIST ACVP
  keyGen/sigGen/sigVer, Wycheproof sign and verify for ML-DSA-44/65/87, property tests), `slh-dsa`
  v0.2.0 (ACVP keyGen/sigGen/sigVer, 11 known-answer tests, 184 unit tests), `ml-kem` v0.3.8 (ACVP
  keyGen/encapDecap, 12 Wycheproof tests; plus the long-running accumulated ML-KEM-768 vectors, 10k
  and 1M, Appendix C), `k256` v0.14.0 (Wycheproof ECDSA, recovery, BIP-340 vectors). Commits are in the
  raw output.

## The ANET Core workspace is unaffected

At the worktree root (`anet-chain-pq`, toolchain 1.88.0 from the root `rust-toolchain.toml`):

- `cargo metadata --format-version 1 --no-deps` lists only `anet-private-mainnet 0.11.0` and
  `anet-node-mobile 0.8.1` (workspace members `.` and `mobile`); `pq-bench` is not listed, so no
  `exclude` entry was needed in the root `Cargo.toml`.
- `cargo metadata --format-version 1 --locked` resolves the full graph without touching `Cargo.lock`.
- `cargo build --locked --workspace` succeeded (233 crates compiled, exit 0).
- `git status`: the only change is the untracked `research/` directory; no tracked file differs.
  CI's commands (`cargo fmt --all --check`, `cargo clippy --workspace`, `cargo build/test --locked`,
  the SBOM from the root `Cargo.lock`) operate on workspace members only, so they do not see this
  package.

```text
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 3m 27s
real	3m28.461s
user	3m25.392s
sys	0m39.136s
exit 0
```

## Raw output of `./run.sh` (20 Dec 2026)

```text
## Environment
date (UTC): 2026-12-20 16:33:41
machine: Mac17,5 | Apple A18 Pro | 2 performance + 4 efficiency cores | 8 GiB
os: macOS 27.2.1 (26B131) arm64
power: 'Battery Power' | lowpowermode 0
load averages before: { 9.48 25.32 20.87 }
rustc 1.95.0 (59807616e 2026-04-14)
cargo 1.95.0 (f2d3ce0bd 2026-03-21)
crates (Cargo.lock):
  ecdsa 0.17.1
  getrandom 0.4.4
  k256 0.14.0
  keccak 0.2.4
  libcrux-ml-dsa 0.0.13
  libcrux-ml-kem 0.0.13
  ml-dsa 0.1.3
  ml-kem 0.3.8
  module-lattice 0.2.7
  ripemd 0.1.3
  secp256k1 0.29.1
  secp256k1-sys 0.10.1
  sha2 0.10.9
  sha2 0.11.3
  sha3 0.12.0
  signature 3.0.0
  slh-dsa 0.2.0

## Benchmark (release build, 3 runs )
### Run 1 of 3 (load averages: { 8.96 24.95 20.77 })
# ANET pq-bench raw output
target: aarch64-macos | neon: true | threads available: 6 | mode: full | build: release
message signed by every scheme: 32-byte SHA-256 tx_hash of an ANET-style transfer preimage; FIPS 204/205 context = "anet-tx-v2"
timing: every call timed on its own; each operation's calls spread over 10 interleaved rounds

## Self-checks and cross-implementation checks
  [PASS] ECDSA: libsecp256k1 and k256 give byte-identical RFC 6979 signatures, recovery ids, public keys and ANET addresses (256 random keys)
  [PASS] ECDSA node path: tampered signature recovers a different address; high-s rejected
  [PASS] ML-DSA-44 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-65 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-87 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-65: RustCrypto ml-dsa 0.1.3 and libcrux-ml-dsa 0.0.13 derive identical keys from the same seed, produce identical deterministic signatures, and verify each other's hedged signatures (64 random seeds)
  [PASS] SLH-DSA-SHA2-128f (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted signature rejected
  [PASS] SLH-DSA-SHA2-128s (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted signature rejected
  [PASS] ML-KEM-768 (ml-kem 0.3.8): seed-deterministic keygen; decapsulation matches encapsulation; a modified ciphertext yields an unrelated key (implicit rejection)
  [PASS] ML-KEM-768: RustCrypto ml-kem 0.3.8 and libcrux-ml-kem 0.0.13 derive identical encapsulation and expanded decapsulation keys from the same seed and decapsulate each other's ciphertexts to the same shared key (256 random seeds)

## Timings (single thread, per call)
  ECDSA secp256k1 (libsecp256k1 0.29.1)  keygen (secret + compressed public key)              n=3000   median      18.83 µs | mean      71.92 | p10      13.67 | p90      40.29
  ECDSA secp256k1 (libsecp256k1 0.29.1)  sign tx_hash (RFC 6979, recoverable, low-s)          n=3000   median      27.25 µs | mean      88.88 | p10      21.38 | p90      57.88
  ECDSA secp256k1 (libsecp256k1 0.29.1)  verify (public key known)                            n=3000   median      25.46 µs | mean      84.50 | p10      19.83 | p90      61.67
  ECDSA secp256k1 (libsecp256k1 0.29.1)  recover public key                                   n=3000   median      31.56 µs | mean      65.61 | p10      25.62 | p90      75.88
  ECDSA secp256k1 (libsecp256k1 0.29.1)  node path: recover_address_from_signature()          n=3000   median      35.58 µs | mean      46.95 | p10      26.88 | p90      73.75
  ECDSA secp256k1 (k256 0.14.0)          keygen (secret + compressed public key)              n=3000   median      25.69 µs | mean      43.47 | p10      20.04 | p90      54.42
  ECDSA secp256k1 (k256 0.14.0)          sign tx_hash (RFC 6979, recoverable, low-s)          n=3000   median      31.77 µs | mean      48.90 | p10      25.00 | p90      65.79
  ECDSA secp256k1 (k256 0.14.0)          verify (public key known)                            n=3000   median      53.12 µs | mean      86.20 | p10      41.50 | p90     124.83
  ECDSA secp256k1 (k256 0.14.0)          recover public key                                   n=3000   median      62.56 µs | mean      89.53 | p10      47.25 | p90     140.42
  ML-DSA-44 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median      90.23 µs | mean     113.66 | p10      70.21 | p90     165.96
  ML-DSA-44 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     277.38 µs | mean     444.71 | p10     115.67 | p90     900.83
  ML-DSA-44 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      41.00 µs | mean      52.81 | p10      25.96 | p90      72.92
  ML-DSA-44 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median      81.56 µs | mean     116.18 | p10      58.17 | p90     137.96
  ML-DSA-65 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     212.17 µs | mean     236.98 | p10     126.12 | p90     309.33
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     451.38 µs | mean     621.78 | p10     156.75 | p90    1256.88
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (deterministic, ctx)                    n=1500   median     353.98 µs | mean     585.77 | p10     130.17 | p90    1411.67
  ML-DSA-65 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      50.12 µs | mean      78.79 | p10      33.88 | p90     124.96
  ML-DSA-65 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     134.25 µs | mean     154.74 | p10      95.17 | p90     219.25
  ML-DSA-87 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     297.73 µs | mean     774.39 | p10     177.92 | p90     550.04
  ML-DSA-87 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     572.75 µs | mean    1088.96 | p10     219.67 | p90    1772.21
  ML-DSA-87 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      81.48 µs | mean     131.68 | p10      51.38 | p90     200.71
  ML-DSA-87 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     262.60 µs | mean     337.56 | p10     157.12 | p90     471.21
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      keygen                                               n=1500   median     112.04 µs | mean     199.77 | p10      74.08 | p90     290.92
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      sign tx_hash (hedged, ctx)                           n=1500   median     297.08 µs | mean     450.60 | p10     125.46 | p90     895.33
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      verify from bytes                                    n=1500   median     100.77 µs | mean     118.83 | p10      58.50 | p90     172.62
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      keygen                                               n=200    median     321.02 µs | mean     417.68 | p10     269.38 | p90     608.00
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=100    median    7460.90 µs | mean    9127.15 | p10    6012.42 | p90   12704.04
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      verify                                               n=1000   median     418.17 µs | mean     498.39 | p10     341.42 | p90     646.96
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      keygen                                               n=30     median   21921.48 µs | mean   26645.12 | p10   16079.75 | p90   41466.96
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=20     median  174920.08 µs | mean  185240.94 | p10  131513.12 | p90  214151.38
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      verify                                               n=1000   median     140.77 µs | mean     179.97 | p10     117.33 | p90     224.54
  ML-KEM-768 (ml-kem 0.3.8)              keygen (encode encapsulation key)                    n=3000   median      16.62 µs | mean      22.25 | p10      12.21 | p90      25.04
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate (parsed key)                             n=3000   median       6.67 µs | mean       9.99 | p10       5.12 | p90      10.75
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate from bytes (decode key, encapsulate)     n=3000   median      16.88 µs | mean      24.83 | p10      12.21 | p90      27.46
  ML-KEM-768 (ml-kem 0.3.8)              decapsulate                                          n=3000   median      10.46 µs | mean      14.99 | p10       8.21 | p90      16.50
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     keygen                                               n=3000   median      20.58 µs | mean      26.04 | p10      16.38 | p90      31.71
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     encapsulate from bytes                               n=3000   median      21.02 µs | mean      39.62 | p10      16.42 | p90      35.38
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     decapsulate                                          n=3000   median      22.58 µs | mean      37.54 | p10      17.88 | p90      37.92
  SHA-256 (sha2 0.10)                    hash a 1,952-byte ML-DSA-65 public key (address v2)  n=2000   median       8.17 µs | mean      11.90 | p10       5.27 | p90      14.15
  Hybrid ECDSA + ML-DSA-65               verify both from bytes (node ECDSA path + ML-DSA)    n=1500   median     197.83 µs | mean     631.16 | p10     119.04 | p90     428.42

## Verification throughput (6 hardware threads available; 3 rounds each, median and best)
  ECDSA node path (recover + address)      1 thread: median    15678 /s, best    17412 /s   6 threads: median    32657 /s, best    52216 /s
  ML-DSA-65 verify from bytes              1 thread: median     1310 /s, best     2267 /s   6 threads: median     9122 /s, best    17547 /s
  Hybrid ECDSA + ML-DSA-65 verify          1 thread: median     1178 /s, best     3163 /s   6 threads: median     4793 /s, best     5999 /s
  SLH-DSA-SHA2-128f verify from bytes      1 thread: median     1424 /s, best     2026 /s   6 threads: median     3268 /s, best     7205 /s
  SLH-DSA-SHA2-128s verify from bytes      1 thread: median     6936 /s, best     6997 /s   6 threads: median    15117 /s, best    15513 /s

## Summary table (single thread)

| Scheme | Operation | n | median µs | mean µs | p10 µs | p90 µs |
|---|---|---:|---:|---:|---:|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | keygen (secret + compressed public key) | 3000 | 18.83 | 71.92 | 13.67 | 40.29 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | sign tx_hash (RFC 6979, recoverable, low-s) | 3000 | 27.25 | 88.88 | 21.38 | 57.88 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | verify (public key known) | 3000 | 25.46 | 84.50 | 19.83 | 61.67 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | recover public key | 3000 | 31.56 | 65.61 | 25.62 | 75.88 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | node path: recover_address_from_signature() | 3000 | 35.58 | 46.95 | 26.88 | 73.75 |
| ECDSA secp256k1 (k256 0.14.0) | keygen (secret + compressed public key) | 3000 | 25.69 | 43.47 | 20.04 | 54.42 |
| ECDSA secp256k1 (k256 0.14.0) | sign tx_hash (RFC 6979, recoverable, low-s) | 3000 | 31.77 | 48.90 | 25.00 | 65.79 |
| ECDSA secp256k1 (k256 0.14.0) | verify (public key known) | 3000 | 53.12 | 86.20 | 41.50 | 124.83 |
| ECDSA secp256k1 (k256 0.14.0) | recover public key | 3000 | 62.56 | 89.53 | 47.25 | 140.42 |
| ML-DSA-44 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 90.23 | 113.66 | 70.21 | 165.96 |
| ML-DSA-44 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 277.38 | 444.71 | 115.67 | 900.83 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 41.00 | 52.81 | 25.96 | 72.92 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 81.56 | 116.18 | 58.17 | 137.96 |
| ML-DSA-65 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 212.17 | 236.98 | 126.12 | 309.33 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 451.38 | 621.78 | 156.75 | 1256.88 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (deterministic, ctx) | 1500 | 353.98 | 585.77 | 130.17 | 1411.67 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 50.12 | 78.79 | 33.88 | 124.96 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 134.25 | 154.74 | 95.17 | 219.25 |
| ML-DSA-87 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 297.73 | 774.39 | 177.92 | 550.04 |
| ML-DSA-87 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 572.75 | 1088.96 | 219.67 | 1772.21 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 81.48 | 131.68 | 51.38 | 200.71 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 262.60 | 337.56 | 157.12 | 471.21 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | keygen | 1500 | 112.04 | 199.77 | 74.08 | 290.92 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | sign tx_hash (hedged, ctx) | 1500 | 297.08 | 450.60 | 125.46 | 895.33 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | verify from bytes | 1500 | 100.77 | 118.83 | 58.50 | 172.62 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | keygen | 200 | 321.02 | 417.68 | 269.38 | 608.00 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 100 | 7460.90 | 9127.15 | 6012.42 | 12704.04 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | verify | 1000 | 418.17 | 498.39 | 341.42 | 646.96 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | keygen | 30 | 21921.48 | 26645.12 | 16079.75 | 41466.96 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 20 | 174920.08 | 185240.94 | 131513.12 | 214151.38 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | verify | 1000 | 140.77 | 179.97 | 117.33 | 224.54 |
| ML-KEM-768 (ml-kem 0.3.8) | keygen (encode encapsulation key) | 3000 | 16.62 | 22.25 | 12.21 | 25.04 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate (parsed key) | 3000 | 6.67 | 9.99 | 5.12 | 10.75 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate from bytes (decode key, encapsulate) | 3000 | 16.88 | 24.83 | 12.21 | 27.46 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulate | 3000 | 10.46 | 14.99 | 8.21 | 16.50 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | keygen | 3000 | 20.58 | 26.04 | 16.38 | 31.71 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | encapsulate from bytes | 3000 | 21.02 | 39.62 | 16.42 | 35.38 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | decapsulate | 3000 | 22.58 | 37.54 | 17.88 | 37.92 |
| SHA-256 (sha2 0.10) | hash a 1,952-byte ML-DSA-65 public key (address v2) | 2000 | 8.17 | 11.90 | 5.27 | 14.15 |
| Hybrid ECDSA + ML-DSA-65 | verify both from bytes (node ECDSA path + ML-DSA) | 1500 | 197.83 | 631.16 | 119.04 | 428.42 |

## Encoded sizes (bytes, measured from the encodings)

| Scheme | Item | bytes |
|---|---|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | secret key | 32 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (compressed) | 33 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (uncompressed) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | signature as sent by ANET (r||s||v) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | ANET address string (ANET + 36 hex = 18-byte hash) | 40 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (expanded encoding) | 2560 |
| ML-DSA-44 (ml-dsa 0.1.3) | public key | 1312 |
| ML-DSA-44 (ml-dsa 0.1.3) | signature | 2420 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (expanded encoding) | 4032 |
| ML-DSA-65 (ml-dsa 0.1.3) | public key | 1952 |
| ML-DSA-65 (ml-dsa 0.1.3) | signature | 3309 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (expanded encoding) | 4896 |
| ML-DSA-87 (ml-dsa 0.1.3) | public key | 2592 |
| ML-DSA-87 (ml-dsa 0.1.3) | signature | 4627 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | signature | 17088 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | signature | 7856 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (64-byte seed d||z) | 64 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (expanded encoding) | 2400 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulation key | 1184 |
| ML-KEM-768 (ml-kem 0.3.8) | ciphertext | 1088 |
| ML-KEM-768 (ml-kem 0.3.8) | shared secret | 32 |

## Per-authorization bytes (derived from the sizes above)

| Authorization | signature | public key carried | total bytes | hex in JSON (chars) | vs today |
|---|---:|---:|---:|---:|---:|
| ECDSA recoverable (today; key recovered, not sent) | 65 | 0 | 65 | 130 | 1x |
| ML-DSA-44, key in every tx | 2420 | 1312 | 3732 | 7464 | 57x |
| ML-DSA-65, key in every tx | 3309 | 1952 | 5261 | 10522 | 81x |
| ML-DSA-65, key registered once on chain | 3309 | 0 | 3309 | 6618 | 51x |
| Hybrid ECDSA + ML-DSA-65, key in every tx | 3374 | 1952 | 5326 | 10652 | 82x |
| Hybrid ECDSA + ML-DSA-65, key registered once | 3374 | 0 | 3374 | 6748 | 52x |
| ML-DSA-87, key in every tx | 4627 | 2592 | 7219 | 14438 | 111x |
| SLH-DSA-SHA2-128s, key in every tx | 7856 | 32 | 7888 | 15776 | 121x |
| SLH-DSA-SHA2-128f, key in every tx | 17088 | 32 | 17120 | 34240 | 263x |

## Verification throughput (wall clock, shared machine)

| Verification workload | 1 thread median (/s) | 1 thread best (/s) | 6 threads median (/s) | 6 threads best (/s) |
|---|---:|---:|---:|---:|
| ECDSA node path (recover + address) | 15678 | 17412 | 32657 | 52216 |
| ML-DSA-65 verify from bytes | 1310 | 2267 | 9122 | 17547 |
| Hybrid ECDSA + ML-DSA-65 verify | 1178 | 3163 | 4793 | 5999 |
| SLH-DSA-SHA2-128f verify from bytes | 1424 | 2026 | 3268 | 7205 |
| SLH-DSA-SHA2-128s verify from bytes | 6936 | 6997 | 15117 | 15513 |

10 self-checks passed.

### Run 2 of 3 (load averages: { 14.70 22.84 20.39 })
# ANET pq-bench raw output
target: aarch64-macos | neon: true | threads available: 6 | mode: full | build: release
message signed by every scheme: 32-byte SHA-256 tx_hash of an ANET-style transfer preimage; FIPS 204/205 context = "anet-tx-v2"
timing: every call timed on its own; each operation's calls spread over 10 interleaved rounds

## Self-checks and cross-implementation checks
  [PASS] ECDSA: libsecp256k1 and k256 give byte-identical RFC 6979 signatures, recovery ids, public keys and ANET addresses (256 random keys)
  [PASS] ECDSA node path: tampered signature recovers a different address; high-s rejected
  [PASS] ML-DSA-44 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-65 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-87 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-65: RustCrypto ml-dsa 0.1.3 and libcrux-ml-dsa 0.0.13 derive identical keys from the same seed, produce identical deterministic signatures, and verify each other's hedged signatures (64 random seeds)
  [PASS] SLH-DSA-SHA2-128f (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted signature rejected
  [PASS] SLH-DSA-SHA2-128s (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted signature rejected
  [PASS] ML-KEM-768 (ml-kem 0.3.8): seed-deterministic keygen; decapsulation matches encapsulation; a modified ciphertext yields an unrelated key (implicit rejection)
  [PASS] ML-KEM-768: RustCrypto ml-kem 0.3.8 and libcrux-ml-kem 0.0.13 derive identical encapsulation and expanded decapsulation keys from the same seed and decapsulate each other's ciphertexts to the same shared key (256 random seeds)

## Timings (single thread, per call)
  ECDSA secp256k1 (libsecp256k1 0.29.1)  keygen (secret + compressed public key)              n=3000   median      19.08 µs | mean      35.90 | p10      14.96 | p90      39.92
  ECDSA secp256k1 (libsecp256k1 0.29.1)  sign tx_hash (RFC 6979, recoverable, low-s)          n=3000   median      27.21 µs | mean      53.42 | p10      21.50 | p90      49.88
  ECDSA secp256k1 (libsecp256k1 0.29.1)  verify (public key known)                            n=3000   median      32.33 µs | mean      54.83 | p10      22.04 | p90      60.50
  ECDSA secp256k1 (libsecp256k1 0.29.1)  recover public key                                   n=3000   median      40.12 µs | mean      62.60 | p10      29.58 | p90      78.08
  ECDSA secp256k1 (libsecp256k1 0.29.1)  node path: recover_address_from_signature()          n=3000   median      35.75 µs | mean     136.39 | p10      30.04 | p90      80.67
  ECDSA secp256k1 (k256 0.14.0)          keygen (secret + compressed public key)              n=3000   median      25.67 µs | mean      93.97 | p10      20.29 | p90      54.96
  ECDSA secp256k1 (k256 0.14.0)          sign tx_hash (RFC 6979, recoverable, low-s)          n=3000   median      40.60 µs | mean     116.09 | p10      27.79 | p90      78.50
  ECDSA secp256k1 (k256 0.14.0)          verify (public key known)                            n=3000   median      55.00 µs | mean     131.06 | p10      47.42 | p90     133.29
  ECDSA secp256k1 (k256 0.14.0)          recover public key                                   n=3000   median      65.21 µs | mean     110.37 | p10      56.12 | p90     156.75
  ML-DSA-44 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     102.54 µs | mean     125.36 | p10      79.33 | p90     160.42
  ML-DSA-44 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     319.81 µs | mean     797.40 | p10     121.38 | p90    1082.17
  ML-DSA-44 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      42.67 µs | mean      74.24 | p10      32.50 | p90      76.54
  ML-DSA-44 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     116.04 µs | mean     174.02 | p10      70.92 | p90     187.33
  ML-DSA-65 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     213.71 µs | mean     403.90 | p10     163.00 | p90     361.67
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     515.17 µs | mean    1083.75 | p10     201.38 | p90    1716.21
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (deterministic, ctx)                    n=1500   median     529.44 µs | mean    1124.65 | p10     149.04 | p90    1553.08
  ML-DSA-65 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      71.25 µs | mean      85.71 | p10      42.79 | p90     102.62
  ML-DSA-65 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     168.88 µs | mean     277.78 | p10     120.46 | p90     230.83
  ML-DSA-87 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     271.10 µs | mean     399.25 | p10     204.92 | p90     404.71
  ML-DSA-87 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     554.85 µs | mean     971.98 | p10     228.00 | p90    1731.00
  ML-DSA-87 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      95.27 µs | mean     113.61 | p10      61.21 | p90     149.33
  ML-DSA-87 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     240.83 µs | mean     322.69 | p10     176.38 | p90     346.04
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      keygen                                               n=1500   median     112.42 µs | mean     132.26 | p10      83.12 | p90     149.83
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      sign tx_hash (hedged, ctx)                           n=1500   median     322.88 µs | mean     611.78 | p10     134.12 | p90    1001.29
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      verify from bytes                                    n=1500   median      99.62 µs | mean     114.77 | p10      65.46 | p90     131.17
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      keygen                                               n=200    median     305.75 µs | mean     341.79 | p10     266.42 | p90     410.83
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=100    median    7706.98 µs | mean    8453.63 | p10    6553.71 | p90   10763.00
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      verify                                               n=1000   median     429.94 µs | mean     500.28 | p10     370.83 | p90     622.50
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      keygen                                               n=30     median   19745.50 µs | mean   21305.35 | p10   18531.17 | p90   26414.04
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=20     median  162926.73 µs | mean  233976.43 | p10  150698.38 | p90  234202.75
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      verify                                               n=1000   median     147.96 µs | mean     194.35 | p10     127.62 | p90     213.04
  ML-KEM-768 (ml-kem 0.3.8)              keygen (encode encapsulation key)                    n=3000   median      20.67 µs | mean      22.87 | p10      14.83 | p90      24.83
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate (parsed key)                             n=3000   median       7.96 µs | mean      11.43 | p10       5.83 | p90      11.12
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate from bytes (decode key, encapsulate)     n=3000   median      20.33 µs | mean      23.38 | p10      14.79 | p90      25.08
  ML-KEM-768 (ml-kem 0.3.8)              decapsulate                                          n=3000   median      12.62 µs | mean      15.76 | p10       8.33 | p90      16.58
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     keygen                                               n=3000   median      23.08 µs | mean      27.89 | p10      18.71 | p90      27.58
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     encapsulate from bytes                               n=3000   median      24.67 µs | mean      29.76 | p10      19.83 | p90      32.75
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     decapsulate                                          n=3000   median      26.83 µs | mean      32.35 | p10      20.71 | p90      33.33
  SHA-256 (sha2 0.10)                    hash a 1,952-byte ML-DSA-65 public key (address v2)  n=2000   median       8.95 µs | mean      12.82 | p10       6.49 | p90      14.48
  Hybrid ECDSA + ML-DSA-65               verify both from bytes (node ECDSA path + ML-DSA)    n=1500   median     193.69 µs | mean     272.46 | p10     141.50 | p90     368.83

## Verification throughput (6 hardware threads available; 3 rounds each, median and best)
  ECDSA node path (recover + address)      1 thread: median    16814 /s, best    21353 /s   6 threads: median    20735 /s, best    29280 /s
  ML-DSA-65 verify from bytes              1 thread: median     7402 /s, best     7831 /s   6 threads: median    23674 /s, best    24042 /s
  Hybrid ECDSA + ML-DSA-65 verify          1 thread: median      449 /s, best      814 /s   6 threads: median    13240 /s, best    17601 /s
  SLH-DSA-SHA2-128f verify from bytes      1 thread: median     1857 /s, best     1916 /s   6 threads: median     5314 /s, best     6671 /s
  SLH-DSA-SHA2-128s verify from bytes      1 thread: median     6633 /s, best     6793 /s   6 threads: median    25321 /s, best    29619 /s

## Summary table (single thread)

| Scheme | Operation | n | median µs | mean µs | p10 µs | p90 µs |
|---|---|---:|---:|---:|---:|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | keygen (secret + compressed public key) | 3000 | 19.08 | 35.90 | 14.96 | 39.92 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | sign tx_hash (RFC 6979, recoverable, low-s) | 3000 | 27.21 | 53.42 | 21.50 | 49.88 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | verify (public key known) | 3000 | 32.33 | 54.83 | 22.04 | 60.50 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | recover public key | 3000 | 40.12 | 62.60 | 29.58 | 78.08 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | node path: recover_address_from_signature() | 3000 | 35.75 | 136.39 | 30.04 | 80.67 |
| ECDSA secp256k1 (k256 0.14.0) | keygen (secret + compressed public key) | 3000 | 25.67 | 93.97 | 20.29 | 54.96 |
| ECDSA secp256k1 (k256 0.14.0) | sign tx_hash (RFC 6979, recoverable, low-s) | 3000 | 40.60 | 116.09 | 27.79 | 78.50 |
| ECDSA secp256k1 (k256 0.14.0) | verify (public key known) | 3000 | 55.00 | 131.06 | 47.42 | 133.29 |
| ECDSA secp256k1 (k256 0.14.0) | recover public key | 3000 | 65.21 | 110.37 | 56.12 | 156.75 |
| ML-DSA-44 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 102.54 | 125.36 | 79.33 | 160.42 |
| ML-DSA-44 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 319.81 | 797.40 | 121.38 | 1082.17 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 42.67 | 74.24 | 32.50 | 76.54 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 116.04 | 174.02 | 70.92 | 187.33 |
| ML-DSA-65 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 213.71 | 403.90 | 163.00 | 361.67 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 515.17 | 1083.75 | 201.38 | 1716.21 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (deterministic, ctx) | 1500 | 529.44 | 1124.65 | 149.04 | 1553.08 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 71.25 | 85.71 | 42.79 | 102.62 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 168.88 | 277.78 | 120.46 | 230.83 |
| ML-DSA-87 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 271.10 | 399.25 | 204.92 | 404.71 |
| ML-DSA-87 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 554.85 | 971.98 | 228.00 | 1731.00 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 95.27 | 113.61 | 61.21 | 149.33 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 240.83 | 322.69 | 176.38 | 346.04 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | keygen | 1500 | 112.42 | 132.26 | 83.12 | 149.83 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | sign tx_hash (hedged, ctx) | 1500 | 322.88 | 611.78 | 134.12 | 1001.29 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | verify from bytes | 1500 | 99.62 | 114.77 | 65.46 | 131.17 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | keygen | 200 | 305.75 | 341.79 | 266.42 | 410.83 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 100 | 7706.98 | 8453.63 | 6553.71 | 10763.00 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | verify | 1000 | 429.94 | 500.28 | 370.83 | 622.50 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | keygen | 30 | 19745.50 | 21305.35 | 18531.17 | 26414.04 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 20 | 162926.73 | 233976.43 | 150698.38 | 234202.75 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | verify | 1000 | 147.96 | 194.35 | 127.62 | 213.04 |
| ML-KEM-768 (ml-kem 0.3.8) | keygen (encode encapsulation key) | 3000 | 20.67 | 22.87 | 14.83 | 24.83 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate (parsed key) | 3000 | 7.96 | 11.43 | 5.83 | 11.12 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate from bytes (decode key, encapsulate) | 3000 | 20.33 | 23.38 | 14.79 | 25.08 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulate | 3000 | 12.62 | 15.76 | 8.33 | 16.58 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | keygen | 3000 | 23.08 | 27.89 | 18.71 | 27.58 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | encapsulate from bytes | 3000 | 24.67 | 29.76 | 19.83 | 32.75 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | decapsulate | 3000 | 26.83 | 32.35 | 20.71 | 33.33 |
| SHA-256 (sha2 0.10) | hash a 1,952-byte ML-DSA-65 public key (address v2) | 2000 | 8.95 | 12.82 | 6.49 | 14.48 |
| Hybrid ECDSA + ML-DSA-65 | verify both from bytes (node ECDSA path + ML-DSA) | 1500 | 193.69 | 272.46 | 141.50 | 368.83 |

## Encoded sizes (bytes, measured from the encodings)

| Scheme | Item | bytes |
|---|---|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | secret key | 32 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (compressed) | 33 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (uncompressed) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | signature as sent by ANET (r||s||v) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | ANET address string (ANET + 36 hex = 18-byte hash) | 40 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (expanded encoding) | 2560 |
| ML-DSA-44 (ml-dsa 0.1.3) | public key | 1312 |
| ML-DSA-44 (ml-dsa 0.1.3) | signature | 2420 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (expanded encoding) | 4032 |
| ML-DSA-65 (ml-dsa 0.1.3) | public key | 1952 |
| ML-DSA-65 (ml-dsa 0.1.3) | signature | 3309 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (expanded encoding) | 4896 |
| ML-DSA-87 (ml-dsa 0.1.3) | public key | 2592 |
| ML-DSA-87 (ml-dsa 0.1.3) | signature | 4627 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | signature | 17088 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | signature | 7856 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (64-byte seed d||z) | 64 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (expanded encoding) | 2400 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulation key | 1184 |
| ML-KEM-768 (ml-kem 0.3.8) | ciphertext | 1088 |
| ML-KEM-768 (ml-kem 0.3.8) | shared secret | 32 |

## Per-authorization bytes (derived from the sizes above)

| Authorization | signature | public key carried | total bytes | hex in JSON (chars) | vs today |
|---|---:|---:|---:|---:|---:|
| ECDSA recoverable (today; key recovered, not sent) | 65 | 0 | 65 | 130 | 1x |
| ML-DSA-44, key in every tx | 2420 | 1312 | 3732 | 7464 | 57x |
| ML-DSA-65, key in every tx | 3309 | 1952 | 5261 | 10522 | 81x |
| ML-DSA-65, key registered once on chain | 3309 | 0 | 3309 | 6618 | 51x |
| Hybrid ECDSA + ML-DSA-65, key in every tx | 3374 | 1952 | 5326 | 10652 | 82x |
| Hybrid ECDSA + ML-DSA-65, key registered once | 3374 | 0 | 3374 | 6748 | 52x |
| ML-DSA-87, key in every tx | 4627 | 2592 | 7219 | 14438 | 111x |
| SLH-DSA-SHA2-128s, key in every tx | 7856 | 32 | 7888 | 15776 | 121x |
| SLH-DSA-SHA2-128f, key in every tx | 17088 | 32 | 17120 | 34240 | 263x |

## Verification throughput (wall clock, shared machine)

| Verification workload | 1 thread median (/s) | 1 thread best (/s) | 6 threads median (/s) | 6 threads best (/s) |
|---|---:|---:|---:|---:|
| ECDSA node path (recover + address) | 16814 | 21353 | 20735 | 29280 |
| ML-DSA-65 verify from bytes | 7402 | 7831 | 23674 | 24042 |
| Hybrid ECDSA + ML-DSA-65 verify | 449 | 814 | 13240 | 17601 |
| SLH-DSA-SHA2-128f verify from bytes | 1857 | 1916 | 5314 | 6671 |
| SLH-DSA-SHA2-128s verify from bytes | 6633 | 6793 | 25321 | 29619 |

10 self-checks passed.

### Run 3 of 3 (load averages: { 11.29 19.69 19.44 })
# ANET pq-bench raw output
target: aarch64-macos | neon: true | threads available: 6 | mode: full | build: release
message signed by every scheme: 32-byte SHA-256 tx_hash of an ANET-style transfer preimage; FIPS 204/205 context = "anet-tx-v2"
timing: every call timed on its own; each operation's calls spread over 10 interleaved rounds

## Self-checks and cross-implementation checks
  [PASS] ECDSA: libsecp256k1 and k256 give byte-identical RFC 6979 signatures, recovery ids, public keys and ANET addresses (256 random keys)
  [PASS] ECDSA node path: tampered signature recovers a different address; high-s rejected
  [PASS] ML-DSA-44 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-65 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-87 (ml-dsa 0.1.3): deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected
  [PASS] ML-DSA-65: RustCrypto ml-dsa 0.1.3 and libcrux-ml-dsa 0.0.13 derive identical keys from the same seed, produce identical deterministic signatures, and verify each other's hedged signatures (64 random seeds)
  [PASS] SLH-DSA-SHA2-128f (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted signature rejected
  [PASS] SLH-DSA-SHA2-128s (slh-dsa 0.2.0): encode/decode round trip; wrong message, context and corrupted signature rejected
  [PASS] ML-KEM-768 (ml-kem 0.3.8): seed-deterministic keygen; decapsulation matches encapsulation; a modified ciphertext yields an unrelated key (implicit rejection)
  [PASS] ML-KEM-768: RustCrypto ml-kem 0.3.8 and libcrux-ml-kem 0.0.13 derive identical encapsulation and expanded decapsulation keys from the same seed and decapsulate each other's ciphertexts to the same shared key (256 random seeds)

## Timings (single thread, per call)
  ECDSA secp256k1 (libsecp256k1 0.29.1)  keygen (secret + compressed public key)              n=3000   median      18.88 µs | mean      26.14 | p10      13.71 | p90      35.83
  ECDSA secp256k1 (libsecp256k1 0.29.1)  sign tx_hash (RFC 6979, recoverable, low-s)          n=3000   median      32.50 µs | mean      38.47 | p10      23.88 | p90      51.88
  ECDSA secp256k1 (libsecp256k1 0.29.1)  verify (public key known)                            n=3000   median      24.75 µs | mean      39.97 | p10      20.88 | p90      66.33
  ECDSA secp256k1 (libsecp256k1 0.29.1)  recover public key                                   n=3000   median      34.25 µs | mean      53.54 | p10      29.00 | p90      75.75
  ECDSA secp256k1 (libsecp256k1 0.29.1)  node path: recover_address_from_signature()          n=3000   median      35.83 µs | mean      57.68 | p10      30.50 | p90      73.79
  ECDSA secp256k1 (k256 0.14.0)          keygen (secret + compressed public key)              n=3000   median      25.60 µs | mean      38.28 | p10      20.12 | p90      52.17
  ECDSA secp256k1 (k256 0.14.0)          sign tx_hash (RFC 6979, recoverable, low-s)          n=3000   median      41.29 µs | mean      62.68 | p10      27.42 | p90      65.54
  ECDSA secp256k1 (k256 0.14.0)          verify (public key known)                            n=3000   median      64.08 µs | mean      97.59 | p10      42.71 | p90     128.42
  ECDSA secp256k1 (k256 0.14.0)          recover public key                                   n=3000   median      65.98 µs | mean     113.03 | p10      56.21 | p90     143.29
  ML-DSA-44 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     113.21 µs | mean     130.66 | p10      70.79 | p90     156.17
  ML-DSA-44 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     282.73 µs | mean     565.19 | p10     104.29 | p90     869.33
  ML-DSA-44 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      40.42 µs | mean      53.90 | p10      29.79 | p90      70.96
  ML-DSA-44 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     115.21 µs | mean     138.49 | p10      70.79 | p90     138.12
  ML-DSA-65 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     212.08 µs | mean     220.11 | p10     135.04 | p90     247.17
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     484.10 µs | mean    1242.25 | p10     173.33 | p90    1686.58
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (deterministic, ctx)                    n=1500   median     563.35 µs | mean     967.52 | p10     200.92 | p90    1474.08
  ML-DSA-65 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      58.40 µs | mean      96.11 | p10      36.50 | p90     102.79
  ML-DSA-65 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     166.35 µs | mean     244.70 | p10      96.21 | p90     227.67
  ML-DSA-87 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=1500   median     271.21 µs | mean     828.58 | p10     186.04 | p90     444.54
  ML-DSA-87 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=1500   median     537.46 µs | mean    1467.29 | p10     216.29 | p90    1962.17
  ML-DSA-87 (ml-dsa 0.1.3)               verify (parsed key)                                  n=1500   median      79.12 µs | mean     128.09 | p10      54.54 | p90     151.25
  ML-DSA-87 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=1500   median     238.08 µs | mean     406.39 | p10     172.96 | p90     373.83
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      keygen                                               n=1500   median     111.88 µs | mean     127.76 | p10      75.46 | p90     140.29
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      sign tx_hash (hedged, ctx)                           n=1500   median     274.21 µs | mean     520.49 | p10     116.21 | p90     813.08
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      verify from bytes                                    n=1500   median      81.65 µs | mean     116.82 | p10      59.29 | p90     124.33
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      keygen                                               n=200    median     302.67 µs | mean     343.22 | p10     261.29 | p90     410.33
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=100    median    7467.94 µs | mean    9530.38 | p10    6196.00 | p90   11517.83
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      verify                                               n=1000   median     427.17 µs | mean     525.93 | p10     351.54 | p90     556.75
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      keygen                                               n=30     median   20353.12 µs | mean   25370.93 | p10   16891.58 | p90   34583.75
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=20     median  155688.85 µs | mean  214445.08 | p10  143835.04 | p90  352804.83
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      verify                                               n=1000   median     144.85 µs | mean     164.15 | p10     121.62 | p90     205.46
  ML-KEM-768 (ml-kem 0.3.8)              keygen (encode encapsulation key)                    n=3000   median      20.38 µs | mean      29.64 | p10      13.58 | p90      25.92
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate (parsed key)                             n=3000   median       6.62 µs | mean       9.14 | p10       5.12 | p90      10.54
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate from bytes (decode key, encapsulate)     n=3000   median      16.79 µs | mean      22.20 | p10      13.21 | p90      22.42
  ML-KEM-768 (ml-kem 0.3.8)              decapsulate                                          n=3000   median      12.58 µs | mean      14.24 | p10       8.25 | p90      15.21
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     keygen                                               n=3000   median      20.96 µs | mean      26.48 | p10      16.17 | p90      26.92
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     encapsulate from bytes                               n=3000   median      19.92 µs | mean      26.18 | p10      16.88 | p90      26.71
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     decapsulate                                          n=3000   median      21.96 µs | mean      30.77 | p10      17.88 | p90      29.79
  SHA-256 (sha2 0.10)                    hash a 1,952-byte ML-DSA-65 public key (address v2)  n=2000   median       7.88 µs | mean       9.23 | p10       5.53 | p90      11.83
  Hybrid ECDSA + ML-DSA-65               verify both from bytes (node ECDSA path + ML-DSA)    n=1500   median     183.48 µs | mean     220.06 | p10     120.25 | p90     283.96

## Verification throughput (6 hardware threads available; 3 rounds each, median and best)
  ECDSA node path (recover + address)      1 thread: median    24062 /s, best    26560 /s   6 threads: median    69626 /s, best    70922 /s
  ML-DSA-65 verify from bytes              1 thread: median     5432 /s, best     6089 /s   6 threads: median    23547 /s, best    26828 /s
  Hybrid ECDSA + ML-DSA-65 verify          1 thread: median     6057 /s, best     6262 /s   6 threads: median     6742 /s, best    15271 /s
  SLH-DSA-SHA2-128f verify from bytes      1 thread: median     2155 /s, best     2175 /s   6 threads: median     7935 /s, best    11272 /s
  SLH-DSA-SHA2-128s verify from bytes      1 thread: median     6925 /s, best     6939 /s   6 threads: median    23520 /s, best    24750 /s

## Summary table (single thread)

| Scheme | Operation | n | median µs | mean µs | p10 µs | p90 µs |
|---|---|---:|---:|---:|---:|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | keygen (secret + compressed public key) | 3000 | 18.88 | 26.14 | 13.71 | 35.83 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | sign tx_hash (RFC 6979, recoverable, low-s) | 3000 | 32.50 | 38.47 | 23.88 | 51.88 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | verify (public key known) | 3000 | 24.75 | 39.97 | 20.88 | 66.33 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | recover public key | 3000 | 34.25 | 53.54 | 29.00 | 75.75 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | node path: recover_address_from_signature() | 3000 | 35.83 | 57.68 | 30.50 | 73.79 |
| ECDSA secp256k1 (k256 0.14.0) | keygen (secret + compressed public key) | 3000 | 25.60 | 38.28 | 20.12 | 52.17 |
| ECDSA secp256k1 (k256 0.14.0) | sign tx_hash (RFC 6979, recoverable, low-s) | 3000 | 41.29 | 62.68 | 27.42 | 65.54 |
| ECDSA secp256k1 (k256 0.14.0) | verify (public key known) | 3000 | 64.08 | 97.59 | 42.71 | 128.42 |
| ECDSA secp256k1 (k256 0.14.0) | recover public key | 3000 | 65.98 | 113.03 | 56.21 | 143.29 |
| ML-DSA-44 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 113.21 | 130.66 | 70.79 | 156.17 |
| ML-DSA-44 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 282.73 | 565.19 | 104.29 | 869.33 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 40.42 | 53.90 | 29.79 | 70.96 |
| ML-DSA-44 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 115.21 | 138.49 | 70.79 | 138.12 |
| ML-DSA-65 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 212.08 | 220.11 | 135.04 | 247.17 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 484.10 | 1242.25 | 173.33 | 1686.58 |
| ML-DSA-65 (ml-dsa 0.1.3) | sign tx_hash (deterministic, ctx) | 1500 | 563.35 | 967.52 | 200.92 | 1474.08 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 58.40 | 96.11 | 36.50 | 102.79 |
| ML-DSA-65 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 166.35 | 244.70 | 96.21 | 227.67 |
| ML-DSA-87 (ml-dsa 0.1.3) | keygen (seed -> key pair, encode public key) | 1500 | 271.21 | 828.58 | 186.04 | 444.54 |
| ML-DSA-87 (ml-dsa 0.1.3) | sign tx_hash (hedged, ctx) | 1500 | 537.46 | 1467.29 | 216.29 | 1962.17 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify (parsed key) | 1500 | 79.12 | 128.09 | 54.54 | 151.25 |
| ML-DSA-87 (ml-dsa 0.1.3) | verify from bytes (decode key+sig, verify) | 1500 | 238.08 | 406.39 | 172.96 | 373.83 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | keygen | 1500 | 111.88 | 127.76 | 75.46 | 140.29 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | sign tx_hash (hedged, ctx) | 1500 | 274.21 | 520.49 | 116.21 | 813.08 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | verify from bytes | 1500 | 81.65 | 116.82 | 59.29 | 124.33 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | keygen | 200 | 302.67 | 343.22 | 261.29 | 410.33 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 100 | 7467.94 | 9530.38 | 6196.00 | 11517.83 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | verify | 1000 | 427.17 | 525.93 | 351.54 | 556.75 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | keygen | 30 | 20353.12 | 25370.93 | 16891.58 | 34583.75 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | sign tx_hash (hedged, ctx) | 20 | 155688.85 | 214445.08 | 143835.04 | 352804.83 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | verify | 1000 | 144.85 | 164.15 | 121.62 | 205.46 |
| ML-KEM-768 (ml-kem 0.3.8) | keygen (encode encapsulation key) | 3000 | 20.38 | 29.64 | 13.58 | 25.92 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate (parsed key) | 3000 | 6.62 | 9.14 | 5.12 | 10.54 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulate from bytes (decode key, encapsulate) | 3000 | 16.79 | 22.20 | 13.21 | 22.42 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulate | 3000 | 12.58 | 14.24 | 8.25 | 15.21 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | keygen | 3000 | 20.96 | 26.48 | 16.17 | 26.92 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | encapsulate from bytes | 3000 | 19.92 | 26.18 | 16.88 | 26.71 |
| ML-KEM-768 (libcrux-ml-kem 0.0.13) | decapsulate | 3000 | 21.96 | 30.77 | 17.88 | 29.79 |
| SHA-256 (sha2 0.10) | hash a 1,952-byte ML-DSA-65 public key (address v2) | 2000 | 7.88 | 9.23 | 5.53 | 11.83 |
| Hybrid ECDSA + ML-DSA-65 | verify both from bytes (node ECDSA path + ML-DSA) | 1500 | 183.48 | 220.06 | 120.25 | 283.96 |

## Encoded sizes (bytes, measured from the encodings)

| Scheme | Item | bytes |
|---|---|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1) | secret key | 32 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (compressed) | 33 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | public key (uncompressed) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | signature as sent by ANET (r||s||v) | 65 |
| ECDSA secp256k1 (libsecp256k1 0.29.1) | ANET address string (ANET + 36 hex = 18-byte hash) | 40 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-44 (ml-dsa 0.1.3) | private key (expanded encoding) | 2560 |
| ML-DSA-44 (ml-dsa 0.1.3) | public key | 1312 |
| ML-DSA-44 (ml-dsa 0.1.3) | signature | 2420 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-65 (ml-dsa 0.1.3) | private key (expanded encoding) | 4032 |
| ML-DSA-65 (ml-dsa 0.1.3) | public key | 1952 |
| ML-DSA-65 (ml-dsa 0.1.3) | signature | 3309 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (32-byte seed, FIPS 204 xi) | 32 |
| ML-DSA-87 (ml-dsa 0.1.3) | private key (expanded encoding) | 4896 |
| ML-DSA-87 (ml-dsa 0.1.3) | public key | 2592 |
| ML-DSA-87 (ml-dsa 0.1.3) | signature | 4627 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | signature | 17088 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | private key | 64 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | public key | 32 |
| SLH-DSA-SHA2-128s (slh-dsa 0.2.0) | signature | 7856 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (64-byte seed d||z) | 64 |
| ML-KEM-768 (ml-kem 0.3.8) | decapsulation key (expanded encoding) | 2400 |
| ML-KEM-768 (ml-kem 0.3.8) | encapsulation key | 1184 |
| ML-KEM-768 (ml-kem 0.3.8) | ciphertext | 1088 |
| ML-KEM-768 (ml-kem 0.3.8) | shared secret | 32 |

## Per-authorization bytes (derived from the sizes above)

| Authorization | signature | public key carried | total bytes | hex in JSON (chars) | vs today |
|---|---:|---:|---:|---:|---:|
| ECDSA recoverable (today; key recovered, not sent) | 65 | 0 | 65 | 130 | 1x |
| ML-DSA-44, key in every tx | 2420 | 1312 | 3732 | 7464 | 57x |
| ML-DSA-65, key in every tx | 3309 | 1952 | 5261 | 10522 | 81x |
| ML-DSA-65, key registered once on chain | 3309 | 0 | 3309 | 6618 | 51x |
| Hybrid ECDSA + ML-DSA-65, key in every tx | 3374 | 1952 | 5326 | 10652 | 82x |
| Hybrid ECDSA + ML-DSA-65, key registered once | 3374 | 0 | 3374 | 6748 | 52x |
| ML-DSA-87, key in every tx | 4627 | 2592 | 7219 | 14438 | 111x |
| SLH-DSA-SHA2-128s, key in every tx | 7856 | 32 | 7888 | 15776 | 121x |
| SLH-DSA-SHA2-128f, key in every tx | 17088 | 32 | 17120 | 34240 | 263x |

## Verification throughput (wall clock, shared machine)

| Verification workload | 1 thread median (/s) | 1 thread best (/s) | 6 threads median (/s) | 6 threads best (/s) |
|---|---:|---:|---:|---:|
| ECDSA node path (recover + address) | 24062 | 26560 | 69626 | 70922 |
| ML-DSA-65 verify from bytes | 5432 | 6089 | 23547 | 26828 |
| Hybrid ECDSA + ML-DSA-65 verify | 6057 | 6262 | 6742 | 15271 |
| SLH-DSA-SHA2-128f verify from bytes | 2155 | 2175 | 7935 | 11272 |
| SLH-DSA-SHA2-128s verify from bytes | 6925 | 6939 | 23520 | 24750 |

10 self-checks passed.

load averages after: { 12.83 18.41 18.98 }

## Upstream known-answer tests (NIST ACVP and Wycheproof vectors of each repository)
### ml-dsa ml-dsa/v0.1.3 (commit 358f4a76d033b9e440d1e2caf3f916af009b4ea1)
     Running unittests src/lib.rs (target/release/deps/ml_dsa-8e73c84c892550f5)
running 37 tests
test crypto::test::g ... ok
test algebra::test::decompose_edge_case ... ok
test algebra::test::high_low_bits_consistency ... ok
test crypto::test::h ... ok
test hint::test::decompose_produces_valid_r0 ... ok
test hint::test::hint_round_trip ... ok
test hint::test::make_hint_correctness ... ok
test encode::tests::bit_pack ... ok
test encode::tests::simple_bit_pack ... ok
test hint::test::use_hint_m_wraparound ... ok
test hint::test::use_hint_r0_is_zero ... ok
test hint::test::use_hint_threshold ... ok
test ntt::test::ntt_matrix ... ok
test ntt::test::ntt ... ok
test sampling::test::test_rej_ntt_poly ... ok
test ntt::test::ntt_vector ... ok
test sampling::test::test_sample_cbd ... ok
test hint::test::use_hint_arithmetic ... ok
test signing::tests::signing_nonce_bounds ... ok
test test::debug_implementations ... ok
test algebra::test::decompose ... ok
test algebra::test::mod_plus_minus ... ok
test test::derived_verifying_key_validates_signatures ... ok
test test::context_length_validation ... ok
test test::output_sizes ... ok
test test::from_seed_implementations_match ... ok
test test::public_from_private ... ok
test test::encode_decode_round_trip ... ok
test test::sign_mu_verify_internal_round_trip ... ok
test test::sign_internal_verify_mu_round_trip ... ok
test test::sign_mu_verify_mu_round_trip ... ok
test test::to_seed_returns_correct_seed ... ok
test test::sign_verify_round_trip ... ok
test test::verification_rejects_invalid_signature ... ok
test test::verification_rejects_wrong_message ... ok
test sampling::test::test_sample_in_ball ... ok
test algebra::test::div_rem_all_coefficients ... ok
test result: ok. 37 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s
     Running tests/key-cache.rs (target/release/deps/key_cache-3579a69608e14a37)
running 3 tests
test key_cache_44 ... ok
test key_cache_65 ... ok
test key_cache_87 ... ok
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/key-gen.rs (target/release/deps/key_gen-0514286e26fce1ee)
test acvp_key_gen ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s
     Running tests/pkcs8.rs (target/release/deps/pkcs8-4dd07831785d8a44)
running 2 tests
test algorithm_identifier_parameters_rejected ... ok
test private_key_serialization ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/proptests.rs (target/release/deps/proptests-fd1cf76374c61a12)
running 9 tests
test mldsa44::round_trip_randomized_digest_test ... ok
test mldsa44::round_trip_digest_test ... ok
test mldsa44::round_trip_test ... ok
test mldsa65::round_trip_digest_test ... ok
test mldsa65::round_trip_randomized_digest_test ... ok
test mldsa65::round_trip_test ... ok
test mldsa87::round_trip_digest_test ... ok
test mldsa87::round_trip_randomized_digest_test ... ok
test mldsa87::round_trip_test ... ok
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.66s
     Running tests/sig-gen.rs (target/release/deps/sig_gen-dfdf815f5f70b507)
test acvp_sig_gen ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.18s
     Running tests/sig-ver.rs (target/release/deps/sig_ver-f7f0d31614219cf1)
test acvp_sig_ver ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/stack.rs (target/release/deps/stack-443d13fb08cd391c)
running 3 tests
test ml_dsa_44_small_stack ... ok
test ml_dsa_87_small_stack ... ok
test ml_dsa_65_small_stack ... ok
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/wycheproof.rs (target/release/deps/wycheproof-55bac5aa68626c51)
running 6 tests
test mldsa_44_sign_seed_test ... ok
test mldsa_44_verify_test ... ok
test mldsa_65_sign_seed_test ... ok
test mldsa_87_sign_seed_test ... ok
test mldsa_65_verify_test ... ok
test mldsa_87_verify_test ... ok
test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.91s
test ml-dsa/src/lib.rs - (line 119) ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

### slh-dsa slh-dsa/v0.2.0 (commit 69d25bc5ba2f1512104e0341e1155801af28d053)
     Running unittests src/lib.rs (target/release/deps/slh_dsa-a07f896172079c5c)
running 184 tests
test fors::tests::test_sign_verify_failure_sha2_128f ... ok
test fors::tests::fors_sign_kat ... ok
test fors::tests::test_sign_verify_failure_sha2_256f ... ok
test fors::tests::test_sign_verify_failure_sha2_192f ... ok
test fors::tests::test_sign_verify_failure_shake128f ... ok
test fors::tests::test_sign_verify_failure_sha2_128s ... ok
test fors::tests::test_sign_verify_failure_shake192f ... ok
test fors::tests::test_sign_verify_failure_shake256f ... ok
test fors::tests::test_sign_verify_sha2_128f ... ok
test fors::tests::test_sign_verify_sha2_128s ... ok
test fors::tests::test_sign_verify_sha2_192f ... ok
test fors::tests::test_sign_verify_failure_shake128s ... ok
test fors::tests::test_sign_verify_sha2_256f ... ok
test fors::tests::test_sign_verify_failure_sha2_192s ... ok
test fors::tests::test_sign_verify_shake128f ... ok
test fors::tests::test_sign_verify_failure_sha2_256s ... ok
test fors::tests::test_sign_verify_shake192f ... ok
test fors::tests::test_sign_verify_shake128s ... ok
test fors::tests::test_sign_verify_shake256f ... ok
test fors::tests::test_sign_verify_sha2_192s ... ok
test hashes::shake::tests::prf_msg_16_30 ... ok
test hashes::tests::h_msg_sha2_128_f ... ok
test hashes::tests::h_msg_sha2_256_f ... ok
test hashes::tests::prf_msg_sha2_128_f ... ok
test hashes::tests::prf_msg_shake128f ... ok
test hypertree::tests::test_ht_sign_kat ... ok
test hypertree::tests::test_ht_sign_verify_fail_sha2_128f ... ok
test fors::tests::test_sign_verify_sha2_256s ... ok
test hypertree::tests::test_ht_sign_verify_fail_sha2_192f ... ok
test hypertree::tests::test_ht_sign_verify_fail_sha2_128s ... ok
test hypertree::tests::test_ht_sign_verify_fail_sha2_256f ... ok
test hypertree::tests::test_ht_sign_verify_fail_sha2_256s ... ok
test hypertree::tests::test_ht_sign_verify_fail_shake128f ... ok
test hypertree::tests::test_ht_sign_verify_fail_sha2_192s ... ok
test hypertree::tests::test_ht_sign_verify_fail_shake192f ... ok
test fors::tests::test_sign_verify_failure_shake192s ... ok
test hypertree::tests::test_ht_sign_verify_fail_shake256f ... ok
test fors::tests::test_sign_verify_shake192s ... ok
test hypertree::tests::test_ht_sign_verify_sha2_128f ... ok
test fors::tests::test_sign_verify_failure_shake256s ... ok
test hypertree::tests::test_ht_sign_verify_sha2_192f ... ok
test hypertree::tests::test_ht_sign_verify_sha2_128s ... ok
test hypertree::tests::test_ht_sign_verify_sha2_256f ... ok
test hypertree::tests::test_ht_sign_verify_sha2_192s ... ok
test fors::tests::test_sign_verify_shake256s ... ok
test hypertree::tests::test_ht_sign_verify_shake128f ... ok
test hypertree::tests::test_ht_sign_verify_sha2_256s ... ok
test hypertree::tests::test_ht_sign_verify_shake192f ... ok
test hypertree::tests::test_ht_sign_verify_shake256f ... ok
test hypertree::tests::test_ht_sign_verify_fail_shake128s ... ok
test signature_encoding::tests::test_deserialize_fail_on_incorrect_length ... ok
test signature_encoding::tests::test_serialize_deserialize_sha2_128f ... ok
test signature_encoding::tests::test_serialize_deserialize_sha2_128s ... ok
test signature_encoding::tests::test_serialize_deserialize_sha2_192f ... ok
test hypertree::tests::test_ht_sign_verify_fail_shake256s ... ok
test signature_encoding::tests::test_serialize_deserialize_sha2_256f ... ok
test hypertree::tests::test_ht_sign_verify_fail_shake192s ... ok
test signature_encoding::tests::test_serialize_deserialize_shake128f ... ok
test signature_encoding::tests::test_serialize_deserialize_sha2_192s ... ok
test hypertree::tests::test_ht_sign_verify_shake128s ... ok
test signature_encoding::tests::test_serialize_deserialize_shake192f ... ok
test signature_encoding::tests::test_serialize_deserialize_sha2_256s ... ok
test signature_encoding::tests::test_serialize_deserialize_shake256f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_sha2_128f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_sha2_128s ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_sha2_192f ... ok
test hypertree::tests::test_ht_sign_verify_shake256s ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_sha2_256f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_sha2_192s ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_shake128f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_sha2_256s ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_shake192f ... ok
test hypertree::tests::test_ht_sign_verify_shake192s ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_shake256f ... ok
test signature_encoding::tests::test_serialize_deserialize_shake128s ... ok
test signing_key::tests::test_deserialize_fail_on_incorrect_length ... ok
test signing_key::tests::test_serialize_deserialize_sha2_128f ... ok
test signing_key::tests::test_serialize_deserialize_sha2_128s ... ok
test signing_key::tests::test_serialize_deserialize_sha2_192f ... ok
test signing_key::tests::test_serialize_deserialize_sha2_192s ... ok
test signing_key::tests::test_serialize_deserialize_sha2_256f ... ok
test signing_key::tests::test_serialize_deserialize_sha2_256s ... ok
test signing_key::tests::test_serialize_deserialize_shake128f ... ok
test signing_key::tests::test_serialize_deserialize_shake128s ... ok
test signing_key::tests::test_serialize_deserialize_shake192f ... ok
test signing_key::tests::test_serialize_deserialize_shake192s ... ok
test signing_key::tests::test_serialize_deserialize_shake256f ... ok
test signing_key::tests::test_serialize_deserialize_shake256s ... ok
test signing_key::tests::test_serialize_deserialize_vec_sha2_128f ... ok
test signing_key::tests::test_serialize_deserialize_vec_sha2_128s ... ok
test signing_key::tests::test_serialize_deserialize_vec_sha2_192f ... ok
test signing_key::tests::test_serialize_deserialize_vec_sha2_192s ... ok
test signing_key::tests::test_serialize_deserialize_vec_sha2_256f ... ok
test signing_key::tests::test_serialize_deserialize_vec_sha2_256s ... ok
test signing_key::tests::test_serialize_deserialize_vec_shake128f ... ok
test signing_key::tests::test_serialize_deserialize_vec_shake128s ... ok
test signing_key::tests::test_serialize_deserialize_vec_shake192f ... ok
test signing_key::tests::test_serialize_deserialize_vec_shake192s ... ok
test signing_key::tests::test_serialize_deserialize_vec_shake256f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_shake128s ... ok
test tests::test_sign_verify_fail_on_modified_signature ... ok
test tests::test_sign_verify_fail_with_wrong_verifying_key ... ok
test signing_key::tests::test_serialize_deserialize_vec_shake256s ... ok
test signature_encoding::tests::test_serialize_deserialize_shake256s ... ok
test tests::test_sign_verify_sha2_128f ... ok
test tests::test_sign_verify_sha2_192f ... ok
test tests::test_sign_verify_nonempty_context ... ok
test tests::test_sign_verify_sha2_256f ... ok
test tests::test_sign_verify_sha2_128s ... ok
test signature_encoding::tests::test_serialize_deserialize_shake192s ... ok
test tests::test_sign_verify_shake128f ... ok
test tests::test_sign_verify_shake192f ... ok
test tests::test_sign_verify_sha2_256s ... ok
test tests::test_sign_verify_sha2_192s ... ok
test tests::test_sign_verify_shake256f ... ok
test tests::test_sign_verify_shake_128f_fail_on_modified_message ... ok
test tests::test_sign_verify_wrong_context ... ok
test tests::test_successive_signatures_not_equal ... ok
test util::tests::test_base_2b_14_12 ... ok
test util::tests::test_base_2b_17_14 ... ok
test util::tests::test_base_2b_22_14 ... ok
test util::tests::test_base_2b_32_4 ... ok
test util::tests::test_base_2b_33_6 ... ok
test util::tests::test_base_2b_33_8 ... ok
test util::tests::test_base_2b_35_9 ... ok
test util::tests::test_base_2b_64_4 ... ok
test verifying_key::tests::test_vk_serialize_deserialize ... ok
test wots::tests::test_pk_gen_shake128f_kat ... ok
test wots::tests::test_sign_shake128f_kat ... ok
test wots::tests::test_sign_verify_fail_sha2_128f ... ok
test wots::tests::test_sign_verify_fail_sha2_128s ... ok
test wots::tests::test_sign_verify_fail_sha2_192f ... ok
test wots::tests::test_sign_verify_fail_sha2_192s ... ok
test wots::tests::test_sign_verify_fail_sha2_256f ... ok
test wots::tests::test_sign_verify_fail_sha2_256s ... ok
test wots::tests::test_sign_verify_fail_shake128f ... ok
test wots::tests::test_sign_verify_fail_shake128s ... ok
test wots::tests::test_sign_verify_fail_shake192f ... ok
test wots::tests::test_sign_verify_fail_shake192s ... ok
test wots::tests::test_sign_verify_fail_shake256f ... ok
test wots::tests::test_sign_verify_fail_shake256s ... ok
test wots::tests::test_sign_verify_sha2_128f ... ok
test wots::tests::test_sign_verify_sha2_128s ... ok
test wots::tests::test_sign_verify_sha2_192f ... ok
test wots::tests::test_sign_verify_sha2_192s ... ok
test wots::tests::test_sign_verify_sha2_256f ... ok
test wots::tests::test_sign_verify_sha2_256s ... ok
test wots::tests::test_sign_verify_shake128f ... ok
test wots::tests::test_sign_verify_shake128s ... ok
test wots::tests::test_sign_verify_shake192f ... ok
test wots::tests::test_sign_verify_shake192s ... ok
test wots::tests::test_sign_verify_shake256f ... ok
test wots::tests::test_sign_verify_shake256s ... ok
test xmss::tests::test_sign_shake128f_kat ... ok
test xmss::tests::test_sign_verify_fail_sha2_128f ... ok
test xmss::tests::test_sign_verify_fail_sha2_128s ... ok
test xmss::tests::test_sign_verify_fail_sha2_192f ... ok
test xmss::tests::test_sign_verify_fail_sha2_192s ... ok
test xmss::tests::test_sign_verify_fail_sha2_256f ... ok
test xmss::tests::test_sign_verify_fail_sha2_256s ... ok
test xmss::tests::test_sign_verify_fail_shake128f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_shake256s ... ok
test xmss::tests::test_sign_verify_fail_shake192f ... ok
test xmss::tests::test_sign_verify_fail_shake128s ... ok
test xmss::tests::test_sign_verify_fail_shake256f ... ok
test signature_encoding::tests::test_serialize_deserialize_vec_shake192s ... ok
test xmss::tests::test_sign_verify_sha2_128f ... ok
test xmss::tests::test_sign_verify_sha2_128s ... ok
test xmss::tests::test_sign_verify_sha2_192f ... ok
test xmss::tests::test_sign_verify_fail_shake256s ... ok
test xmss::tests::test_sign_verify_sha2_256f ... ok
test xmss::tests::test_sign_verify_sha2_192s ... ok
test xmss::tests::test_sign_verify_shake128f ... ok
test xmss::tests::test_sign_verify_sha2_256s ... ok
test xmss::tests::test_sign_verify_shake192f ... ok
test xmss::tests::test_sign_verify_fail_shake192s ... ok
test xmss::tests::test_sign_verify_shake256f ... ok
test xmss::tests::test_sign_verify_shake128s ... ok
test xmss::tests::test_xmss_node_shake128f_kat ... ok
test xmss::tests::test_sign_verify_shake256s ... ok
test tests::test_sign_verify_shake128s ... ok
test xmss::tests::test_sign_verify_shake192s ... ok
test tests::test_sign_verify_shake256s ... ok
test tests::test_sign_verify_shake192s ... ok
test result: ok. 184 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.60s
     Running tests/acvp_keygen.rs (target/release/deps/acvp_keygen-5283a1249d8df9d8)
test test_keygen_cvp ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.19s
     Running tests/acvp_sig.rs (target/release/deps/acvp_sig-59b5e11a2a43554b)
test test_sign_cvp ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 27.75s
     Running tests/acvp_ver.rs (target/release/deps/acvp_ver-5d8f21cce723ab20)
test test_verify_cvp ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.08s
     Running tests/known_answer_tests.rs (target/release/deps/known_answer_tests-4788658c5e0b22a8)
running 11 tests
test test_kat_sha2_128f ... ok
test test_kat_sha2_192f ... ok
test test_kat_shake_128f ... ok
test test_kat_sha2_256f ... ok
test test_kat_shake_192f ... ok
test test_kat_shake_256f ... ok
test test_kat_sha2_256s ... ok
test test_kat_sha2_192s ... ok
test test_kat_shake_128s ... ok
test test_kat_shake_256s ... ok
test test_kat_shake_192s ... ok
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 22.80s
     Running tests/pkcs8.rs (target/release/deps/pkcs8-a6354ddef35f62fd)
test pkcs8_output ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test slh-dsa/src/lib.rs - (line 110) ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.08s

### ml-kem ml-kem/v0.3.8 (commit 9bcd024f0d18641e967ce1e05e86acad31b4ddaf)
     Running unittests src/lib.rs (target/release/deps/ml_kem-f036704a2ec6a20e)
running 37 tests
test algebra::montgomery::tests::centered_boundaries ... ok
test algebra::montgomery::tests::constants ... ok
test algebra::montgomery::tests::multiply_accumulate_extremes ... ok
test algebra::montgomery::neon::tests::reduce_every_input ... ok
test algebra::montgomery::tests::barrett_reduce_exhaustive ... ok
test algebra::montgomery::tests::ntt_matches_the_kernel ... ok
test algebra::parallel::tests::sample_poly_vec_cbd_matches_single_instances ... ok
test algebra::parallel::tests::sample_poly_cbd_batch_matches_single_instances ... ok
test algebra::montgomery::tests::dispatch_matches_portable ... ok
test algebra::test::matrix_transpose_multiply ... ok
test algebra::parallel::tests::matrix_sample_ntt_matches_single_instances ... ok
test algebra::test::byte_decode_12_of_every_value ... ok
test algebra::test::ntt_matrix ... ok
test algebra::test::ntt ... ok
test algebra::test::ntt_vector ... ok
test algebra::test::polynomial_ops ... ok
test algebra::test::sample_poly_cbd ... ok
test algebra::test::sample_poly_cbd_matches_definition ... ok
test algebra::test::sample_uniform ... ok
test algebra::test::montgomery_kernels_match_reference ... ok
test compress::tests::compress_constant_time_matches_reference ... ok
test algebra::parallel::tests::sample_ntt_batch_matches_single_instances ... ok
test crypto::test::g ... ok
test crypto::test::h ... ok
test crypto::test::j ... ok
test crypto::test::prf ... ok
test crypto::test::xof ... ok
test pke::test::codec ... ok
test pke::test::encryption_key_debug ... ok
test decapsulation_key::tests::equality_compares_all_key_components ... ok
test pke::test::encryption_key_equality ... ok
test pke::test::key_inequality ... ok
test compress::tests::decompress_compress ... ok
test pke::test::reject_invalid_encryption_keys ... ok
test pke::test::round_trip ... ok
test algebra::test::sample_ntt_matches_reference ... ok
test algebra::montgomery::neon::tests::multiply_every_input_by_every_factor ... ok
test result: ok. 37 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s
     Running tests/accumulated.rs (target/release/deps/accumulated-621cbcb7997fe898)
running 9 tests
test accumulated_1024_10k ... ignored, long-running
test accumulated_1024_1m ... ignored, long-running
test accumulated_512_10k ... ignored, long-running
test accumulated_512_1m ... ignored, long-running
test accumulated_768_10k ... ignored, long-running
test accumulated_768_1m ... ignored, long-running
test accumulated_512_100 ... ok
test accumulated_768_100 ... ok
test accumulated_1024_100 ... ok
test result: ok. 3 passed; 0 failed; 6 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/custom_params.rs (target/release/deps/custom_params-ff4c3726de9ab1af)
test round_trip_with_15_bit_compression ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/debug.rs (target/release/deps/debug-52dfc471b267bb11)
test debug_redaction ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/encap-decap.rs (target/release/deps/encap_decap-1048badc94192e36)
test acvp_encap_decap ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/key-gen.rs (target/release/deps/key_gen-553139f6748229af)
test acvp_key_gen ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/pkcs8.rs (target/release/deps/pkcs8-2bdfe02d54032a67)
running 0 tests
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/wycheproof.rs (target/release/deps/wycheproof-be6e312faa632c50)
running 12 tests
test mlkem_1024_semi_expanded_decaps_test ... ok
test mlkem_512_semi_expanded_decaps_test ... ok
test mlkem_512_keygen_seed_test ... ok
test mlkem_512_encaps_test ... ok
test mlkem_512_test ... ok
test mlkem_768_semi_expanded_decaps_test ... ok
test mlkem_1024_keygen_seed_test ... ok
test mlkem_1024_test ... ok
test mlkem_1024_encaps_test ... ok
test mlkem_768_keygen_seed_test ... ok
test mlkem_768_encaps_test ... ok
test mlkem_768_test ... ok
test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.82s
test ml-kem/src/lib.rs - (line 156) ... ignored
test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s

### k256 k256/v0.14.0 (commit 788867b46f04f58304a07316ebcc8c5a0e05fce3)
     Running unittests src/lib.rs (target/release/deps/k256-9b7d34c9e5429f85)
running 84 tests
test arithmetic::affine::tests::affine_negation ... ok
test arithmetic::affine::tests::identity_encoding ... ok
test arithmetic::affine::tests::compressed_to_uncompressed ... ok
test arithmetic::affine::tests::compressed_round_trip ... ok
test arithmetic::affine::tests::uncompressed_to_compressed ... ok
test arithmetic::affine::tests::uncompressed_round_trip ... ok
test arithmetic::field::field_5x52::tests::overflow_check_after_weak_normalize ... ok
test arithmetic::field::field_5x52::tests::u256_roundtrip ... ok
test arithmetic::field::tests::delta_constant ... ok
test arithmetic::field::tests::from_bytes ... ok
test arithmetic::field::tests::invert ... ok
test arithmetic::field::tests::invert_vartime ... ok
test arithmetic::field::tests::negate ... ok
test arithmetic::field::tests::negation ... ok
test arithmetic::field::tests::one_is_multiplicative_identity ... ok
test arithmetic::field::tests::repeated_add ... ok
test arithmetic::field::tests::repeated_double ... ok
test arithmetic::field::tests::repeated_mul ... ok
test arithmetic::field::tests::root_of_unity_constant ... ok
test arithmetic::field::tests::root_of_unity_inv_constant ... ok
test arithmetic::field::tests::sqrt ... ok
test arithmetic::field::tests::batch_invert_in_place ... ok
test arithmetic::field::tests::batch_invert_in_place_vartime ... ok
test arithmetic::field::tests::add ... ok
test arithmetic::field::tests::invert_proptest ... ok
test arithmetic::field::tests::two_inv_constant ... ok
test arithmetic::field::tests::unnormalized_is_odd ... ok
test arithmetic::field::tests::zero_is_additive_identity ... ok
test arithmetic::mul::tests::test_lincomb ... ok
test arithmetic::mul::tests::test_lincomb_slice ... ok
test arithmetic::mul::tests::test_mul_by_generator ... ok
test arithmetic::field::tests::mul ... ok
test arithmetic::projective::tests::affine_to_projective ... ok
test arithmetic::projective::tests::batch_normalize_array ... ok
test arithmetic::mul::tests::test_mul_vartime ... ok
test arithmetic::projective::tests::projective_add_and_sub ... ok
test arithmetic::projective::tests::batch_normalize_slice ... ok
test arithmetic::projective::tests::projective_add_vs_double ... ok
test arithmetic::projective::tests::projective_double_and_sub ... ok
test arithmetic::projective::tests::projective_equality ... ok
test arithmetic::projective::tests::projective_identity_addition ... ok
test arithmetic::projective::tests::projective_mixed_addition ... ok
test arithmetic::projective::tests::test_vector_add_mixed_identity ... ok
test arithmetic::projective::tests::test_vector_double_generator ... ok
test arithmetic::projective::tests::test_vector_repeated_add ... ok
test arithmetic::projective::tests::test_vector_repeated_add_mixed ... ok
test arithmetic::scalar::tests::add_result_within_256_bits ... ok
test arithmetic::scalar::tests::delta_constant ... ok
test arithmetic::scalar::tests::from_bytes_reduced ... ok
test arithmetic::scalar::tests::from_wide_bytes_reduced ... ok
test arithmetic::projective::tests::test_vector_scalar_mult ... ok
test arithmetic::field::tests::square ... ok
test arithmetic::field::tests::to_bytes ... ok
test arithmetic::scalar::tests::fuzzy_from_wide_bytes_reduced ... ok
test arithmetic::scalar::tests::fuzzy_add ... ok
test arithmetic::scalar::tests::fuzzy_invert_vartime ... ok
test arithmetic::scalar::tests::fuzzy_mul ... ok
test arithmetic::scalar::tests::fuzzy_invert ... ok
test arithmetic::field::tests::sqrt_proptest ... ok
test arithmetic::scalar::tests::fuzzy_roundtrip_to_bytes ... ok
test arithmetic::scalar::tests::fuzzy_neg ... ok
test arithmetic::scalar::tests::fuzzy_roundtrip_to_bytes_unchecked ... ok
test arithmetic::scalar::tests::fuzzy_rshift ... ok
test arithmetic::scalar::tests::invert ... ok
test arithmetic::scalar::tests::root_of_unity_inv_constant ... ok
test arithmetic::scalar::tests::sqrt ... ok
test arithmetic::scalar::tests::try_generate_biased_from_rng ... ok
test arithmetic::scalar::tests::try_generate_from_rng ... ok
test arithmetic::scalar::tests::two_inv_constant ... ok
test arithmetic::scalar::tests::invert_vartime ... ok
test arithmetic::scalar::tests::is_high ... ok
test arithmetic::tests::verify_constants ... ok
test arithmetic::scalar::tests::negate ... ok
test arithmetic::scalar::tests::root_of_unity_constant ... ok
test ecdsa::tests::normalize::s_high ... ok
test ecdsa::tests::normalize::s_low ... ok
test ecdsa::tests::recovery::ethereum_end_to_end_example ... ok
test ecdsa::tests::recovery::public_key_recovery ... ok
test arithmetic::scalar::tests::fuzzy_sub ... ok
test schnorr::tests::bip340_ext_sign_vectors ... ok
test schnorr::tests::bip340_sign_vectors ... ok
test schnorr::tests::bip340_verify_vectors ... ok
test schnorr::tests::try_from ... ok
test ecdsa::tests::wycheproof::wycheproof ... ok
test result: ok. 84 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.08s
     Running tests/projective.rs (target/release/deps/projective-135b373f486326af)
running 9 tests
test batch_normalize_alloc ... ok
test batch_normalize ... ok
test batch_normalize_vartime ... ok
test mul_by_generator ... ok
test mul_by_generator_vartime ... ok
test mul_vartime ... ok
test lincomb_vartime ... ok
test lincomb_alloc ... ok
test lincomb ... ok
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.23s
running 4 tests
test k256/src/lib.rs - (line 115) ... ok
test k256/src/ecdsa.rs - ecdsa (line 57) ... ok
test k256/src/schnorr.rs - schnorr (line 31) ... ok
test k256/src/ecdsa.rs - ecdsa (line 19) ... ok
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
```

## Appendix B: exploratory run (same evening, quieter machine, earlier sequential harness)

Timing lines of the first full run, before the harness interleaved operations; `[PASS]` lines
omitted (the same checks passed). Kept to show how much the machine's state moves absolute numbers.

```text
## Timings (single thread, per call)
  ECDSA secp256k1 (libsecp256k1 0.29.1)  keygen (secret + compressed public key)              n=5000   median      10.79 µs | mean      10.87 | p10       9.62 | p90      11.50
  ECDSA secp256k1 (libsecp256k1 0.29.1)  sign tx_hash (RFC 6979, recoverable, low-s)          n=5000   median      14.46 µs | mean      15.15 | p10      12.96 | p90      15.71
  ECDSA secp256k1 (libsecp256k1 0.29.1)  verify (public key known)                            n=5000   median      13.71 µs | mean      14.49 | p10      12.58 | p90      16.04
  ECDSA secp256k1 (libsecp256k1 0.29.1)  recover public key                                   n=5000   median      16.92 µs | mean      17.91 | p10      16.17 | p90      18.88
  ECDSA secp256k1 (libsecp256k1 0.29.1)  node path: recover_address_from_signature()          n=5000   median      18.83 µs | mean      19.00 | p10      16.88 | p90      20.12
  ECDSA secp256k1 (k256 0.14.0)          keygen (secret + compressed public key)              n=5000   median      14.79 µs | mean      17.98 | p10      12.71 | p90      29.58
  ECDSA secp256k1 (k256 0.14.0)          sign tx_hash (RFC 6979, recoverable, low-s)          n=5000   median      21.29 µs | mean      25.95 | p10      18.38 | p90      55.62
  ECDSA secp256k1 (k256 0.14.0)          verify (public key known)                            n=5000   median      30.92 µs | mean      32.31 | p10      26.92 | p90      33.75
  ECDSA secp256k1 (k256 0.14.0)          recover public key                                   n=5000   median      36.79 µs | mean      45.03 | p10      32.42 | p90      53.33
  ML-DSA-44 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=2000   median      48.33 µs | mean      51.60 | p10      45.38 | p90      55.54
  ML-DSA-44 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=2000   median     131.42 µs | mean     171.55 | p10      55.58 | p90     340.88
  ML-DSA-44 (ml-dsa 0.1.3)               verify (parsed key)                                  n=2000   median      19.54 µs | mean      20.23 | p10      17.75 | p90      22.46
  ML-DSA-44 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=2000   median      44.08 µs | mean      45.09 | p10      40.00 | p90      49.21
  ML-DSA-65 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=2000   median      81.04 µs | mean      87.32 | p10      79.83 | p90     102.00
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=2000   median     212.92 µs | mean     275.15 | p10      77.54 | p90     548.04
  ML-DSA-65 (ml-dsa 0.1.3)               sign tx_hash (deterministic, ctx)                    n=2000   median     206.44 µs | mean     244.54 | p10      74.50 | p90     482.33
  ML-DSA-65 (ml-dsa 0.1.3)               verify (parsed key)                                  n=2000   median      26.12 µs | mean      25.83 | p10      21.88 | p90      28.50
  ML-DSA-65 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=2000   median      70.08 µs | mean      73.36 | p10      62.08 | p90      80.25
  ML-DSA-87 (ml-dsa 0.1.3)               keygen (seed -> key pair, encode public key)         n=2000   median     121.12 µs | mean     129.54 | p10     110.83 | p90     140.46
  ML-DSA-87 (ml-dsa 0.1.3)               sign tx_hash (hedged, ctx)                           n=2000   median     225.40 µs | mean     295.25 | p10     104.71 | p90     578.88
  ML-DSA-87 (ml-dsa 0.1.3)               verify (parsed key)                                  n=2000   median      36.08 µs | mean      36.89 | p10      31.79 | p90      41.00
  ML-DSA-87 (ml-dsa 0.1.3)               verify from bytes (decode key+sig, verify)           n=2000   median     104.79 µs | mean     109.50 | p10      98.62 | p90     120.79
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      keygen                                               n=400    median     266.77 µs | mean     291.72 | p10     229.54 | p90     332.88
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=200    median    5041.65 µs | mean    5634.56 | p10    4524.88 | p90    7196.79
  SLH-DSA-SHA2-128f (slh-dsa 0.2.0)      verify                                               n=2000   median     298.62 µs | mean     322.80 | p10     260.08 | p90     405.25
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      keygen                                               n=40     median   17355.54 µs | mean   17996.14 | p10   14636.25 | p90   21309.83
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      sign tx_hash (hedged, ctx)                           n=20     median   96430.75 µs | mean  103698.73 | p10   90989.58 | p90  120578.42
  SLH-DSA-SHA2-128s (slh-dsa 0.2.0)      verify                                               n=2000   median     112.17 µs | mean     165.40 | p10      95.29 | p90     176.42
  ML-KEM-768 (ml-kem 0.3.8)              keygen (encode encapsulation key)                    n=5000   median      13.12 µs | mean      13.34 | p10      11.21 | p90      14.79
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate (parsed key)                             n=5000   median       5.21 µs | mean       5.39 | p10       5.12 | p90       5.83
  ML-KEM-768 (ml-kem 0.3.8)              encapsulate from bytes (decode key, encapsulate)     n=5000   median      13.17 µs | mean      13.96 | p10      12.12 | p90      20.38
  ML-KEM-768 (ml-kem 0.3.8)              decapsulate                                          n=5000   median       8.21 µs | mean       8.37 | p10       7.58 | p90       8.29
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     keygen                                               n=5000   median      16.12 µs | mean      16.37 | p10      14.88 | p90      17.04
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     encapsulate from bytes                               n=5000   median      14.12 µs | mean      23.08 | p10      12.92 | p90      24.96
  ML-KEM-768 (libcrux-ml-kem 0.0.13)     decapsulate                                          n=5000   median      26.88 µs | mean      83.05 | p10      15.42 | p90      31.12
  SHA-256 (sha2 0.10)                    hash a 1,952-byte ML-DSA-65 public key (address v2)  n=2000   median       5.19 µs | mean       5.54 | p10       4.71 | p90       6.30
  Hybrid ECDSA + ML-DSA-65               verify both from bytes (node ECDSA path + ML-DSA)    n=2000   median     122.29 µs | mean     130.62 | p10     112.12 | p90     141.79
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      keygen                                               n=2000   median      75.08 µs | mean      86.07 | p10      68.08 | p90     112.67
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      sign tx_hash (hedged, ctx)                           n=2000   median     242.69 µs | mean     357.00 | p10      96.33 | p90     679.08
  ML-DSA-65 (libcrux-ml-dsa 0.0.13)      verify from bytes                                    n=2000   median      66.12 µs | mean      72.31 | p10      58.83 | p90     106.58

## Verification throughput (6 hardware threads available)
  ECDSA node path (recover + address)      1 thread:     16004 /s   6 threads:     86068 /s
  ML-DSA-65 verify from bytes              1 thread:      9298 /s   6 threads:     30648 /s
  Hybrid ECDSA + ML-DSA-65 verify          1 thread:      6589 /s   6 threads:     14291 /s
  SLH-DSA-SHA2-128f verify from bytes      1 thread:      2508 /s   6 threads:     11844 /s
  SLH-DSA-SHA2-128s verify from bytes      1 thread:      7783 /s   6 threads:     23248 /s
```

## Appendix C: ML-KEM-768 accumulated vectors (`ml-kem` v0.3.8, long-running tests)

```text
$ cargo test --release --locked -p ml-kem --test accumulated -- --ignored accumulated_768
    Finished `release` profile [optimized] target(s) in 0.68s
     Running tests/accumulated.rs (target/release/deps/accumulated-621cbcb7997fe898)
running 2 tests
test accumulated_768_10k ... ok
test accumulated_768_1m has been running for over 60 seconds
test accumulated_768_1m ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 212.34s
real	3m33.310s
user	1m6.942s
sys	0m2.079s
```
