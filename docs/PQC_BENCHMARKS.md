# Post-quantum benchmarks

Measured: 26 December 2026, 18:22 UTC, with [`research/pq-bench`](../research/pq-bench) at
`c95d67382f89421665444fa7f96823a984ba489c`. Same machine and conditions as [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md):
Apple A18 Pro (the iPhone 16 Pro chip, here in a Mac), single thread, release build, median of three run
medians. **Nothing here runs on the live network**; these numbers inform the choice of parameter sets.

## Signing and verification (single thread, per call)

| Scheme (crate) | Sign | Verify, key parsed | Verify from bytes | Verifications per second per core (from bytes) |
|---|---:|---:|---:|---:|
| ECDSA secp256k1 (libsecp256k1 0.29.1), node path: recover + address | 19.6 µs | 18.6 µs | 24.5 µs | 40,883 |
| ML-DSA-44 (ml-dsa 0.1.3) | – | – | 52.9 µs | 18,896 |
| **ML-DSA-65** (ml-dsa 0.1.3), hedged, context `anet-tx-v2` | 278.1 µs | 30.6 µs | 79.9 µs | 12,519 |
| ML-DSA-65 (libcrux-ml-dsa 0.0.13) | 175.3 µs | – | 49.7 µs | 20,117 |
| ML-DSA-87 (ml-dsa 0.1.3) | – | – | 131.7 µs | 7,595 |
| **SLH-DSA-SHA2-128s** (slh-dsa 0.2.0) | 106.0 ms | 94.9 µs | – | 10,537 (parsed) |
| SLH-DSA-SHA2-128f (slh-dsa 0.2.0) | 4.60 ms | 283.8 µs | – | 3,524 (parsed) |
| Hybrid ECDSA + ML-DSA-65, both verified from bytes | – | – | 107.0 µs | 9,342 |
| ML-KEM-768 (ml-kem 0.3.8): encapsulate from bytes / decapsulate | – | – | 10.0 µs / 7.04 µs | – |

Key generation: ML-DSA-65 is a 32-byte seed expanded on demand; SLH-DSA-SHA2-128s key generation took 12.9 ms.

What the numbers mean for ANET:

- **Block authentication (Phase 1).** The producer signs each block once. Blocks are produced on events
  (about 335 per day in December 2026, 52,400 since genesis on 26 April 2026), with at most one block per
  2-second window. SLH-DSA-SHA2-128s signing at about 106 ms per block is affordable on a server even at that
  ceiling; verification at about 95 µs per block is negligible for followers and phone nodes. 128s is
  preferred over 128f: 7,856-byte instead of 17,088-byte signatures, faster verification, slower signing
  (only the producer signs).
- **Accounts and transactions (Phase 2).** ML-DSA-65 verification from bytes (about 80 µs) is about
  3.3× the current ECDSA node path (about 25 µs); a hybrid check is about 107 µs. At today's volume this
  is far below one core; capacity planning uses the per-byte cost below rather than CPU.

## Sizes (bytes, measured from the encodings)

| Scheme | Public key | Signature / ciphertext | Secret key (seed) |
|---|---:|---:|---:|
| ECDSA secp256k1 (today) | 33 compressed (recovered, not sent) | 65 (r‖s‖v) | 32 |
| ML-DSA-44 | 1,312 | 2,420 | 32 |
| **ML-DSA-65** | 1,952 | 3,309 | 32 |
| ML-DSA-87 | 2,592 | 4,627 | 32 |
| **SLH-DSA-SHA2-128s** | 32 | 7,856 | 64 |
| SLH-DSA-SHA2-128f | 32 | 17,088 | 64 |
| ML-KEM-768 | 1,184 (encapsulation key) | 1,088 (ciphertext) | 64 |

## Bytes per authorization (derived)

| Authorization | Bytes | Hex in today's JSON | vs today |
|---|---:|---:|---:|
| ECDSA recoverable (today) | 65 | 130 | 1× |
| ML-DSA-65, key registered once on chain | 3,309 | 6,618 | 51× |
| ML-DSA-65, key in every transaction | 5,261 | 10,522 | 81× |
| Hybrid ECDSA + ML-DSA-65, key registered once | 3,374 | 6,748 | 52× |
| SLH-DSA-SHA2-128s per block (Phase 1) | 7,856 | 15,712 | one per block |

Storage implication for Phase 1: about 7.9 KB more per block. At the December 2026 rate (about 335 blocks a
day, about 122,000 a year) that is about 0.96 GB a year (about 1.9 GB as hex in today's JSON encoding); at
the theoretical ceiling of one block every 2 seconds it would be about 124 GB a year. To be measured on the
public testnet before any activation.

## Not yet measured

Mobile CPU, memory and battery on real phones; block propagation and bandwidth with real blocks; verification
under denial-of-service load. See [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md).
