# Post-quantum architecture (specification)

| Field | Value |
|---|---|
| Status | **Approved specification** (owner approval of 26 December 2026, item B8). Phase 1, hybrid block authentication, is implemented in ANET Core 0.12.0 as [AIP-9](aips/aip-9.md) and active on the public testnet `anet-testnet-1` from position 110 (27 December 2026). No mainnet activation height |
| Becomes a rule | On mainnet only through an activation height set under [§8](#8-activation) ([AIP.md](AIP.md)): AIP-9 for block authentication, a later amendment for accounts (Phase 2) |
| Scope | Layer 1 authorization in ANET Core: accounts, signed actions and producer block signatures |
| Out of scope | Consensus decentralization ([CONSENSUS_TRANSITION_PROPOSAL.md](CONSENSUS_TRANSITION_PROPOSAL.md)); BNB Chain and Ethereum contracts, which depend on those chains |
| Related | [QUANTUM_PLAN.md](QUANTUM_PLAN.md) (phases), [PQC_THREAT_MODEL.md](PQC_THREAT_MODEL.md), [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md), [PQC_BENCHMARKS.md](PQC_BENCHMARKS.md), [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md) |

Nothing post-quantum is live on mainnet: every mainnet signature is secp256k1 ECDSA ([§1](#1-today)).
On the public testnet, every block from position 110 also carries an SLH-DSA signature
([AIP-9](aips/aip-9.md)). This document fixes the design, so that wallets, nodes and reviewers can work
from one description.

## 1. Today

| Item | Rule today | Code |
|---|---|---|
| Transfer authorization | ECDSA (RFC 6979, recoverable 65 bytes, low-s) over SHA-256 of `v1\|tx_type\|FROM\|TO\|amount\|fee\|nonce\|timestamp_ms\|chain_id\|canonical_json(payload)` | `src/transaction.rs` |
| Signed actions (DEX, ANRC-20, `.ant`, NFTs, HTLC lock, burn) | ECDSA over SHA-256 of `action-v1\|action_type\|WALLET\|nonce\|ts\|chain_id\|payload` | `src/transaction.rs` |
| Producer block signature | ECDSA over SHA-256 of `anet-block-v1\|chain_id\|height\|hash`, required from position 44,684 ([Amendment 5.3](AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md)) | `src/block.rs` |
| Address | `ANET` + first 18 bytes (36 hex) of RIPEMD-160 of the compressed public key: 144 bits | `src/transaction.rs` (`derive_address_from_public_key`) |
| Block hash | SHA-256 of the canonical block, hash version 4 | `src/block.rs` |

The chain id is inside every signed message, and the verifier rejects high-s signatures, recovers the
public key and compares the derived address.

## 2. Algorithms

| Use | Choice | Why |
|---|---|---|
| Accounts and signed actions | **ML-DSA-65** (FIPS 204), pure ML-DSA with a context string, hedged signing | NIST category 3. 1,952-byte key, 3,309-byte signature; 79.9 µs to verify from bytes ([PQC_BENCHMARKS.md](PQC_BENCHMARKS.md)). Chosen over ML-DSA-44 (owner decision B8) for margin on keys that may guard balances for decades |
| Second producer block signature | **SLH-DSA-SHA2-128s** (FIPS 205) | Security rests only on SHA-256. 32-byte key, 7,856-byte signature, about 106 ms to sign and 95 µs to verify: acceptable once per block. As stated in the sealed plan and the white paper |
| Key establishment | ML-KEM-768 (FIPS 203), **not used by the protocol** | Layer 1 establishes no keys. Hosting edges already offer hybrid `X25519MLKEM768` TLS to capable clients |
| Hashing | SHA-256 (unchanged) | About 128-bit preimage security under Grover |

Considered and not chosen: ML-DSA-44 (smaller, less margin), ML-DSA-65 as the second block signature
(cheaper per block, but lattice-only), FN-DSA (not yet a final standard) and XMSS/LMS (stateful: a
reused state forges, unsuitable for wallets).

## 3. Scheme registry

Every version-2 authorization names its scheme with a 16-bit identifier, and the identifier is inside
the signed bytes, so no signature can be re-interpreted under another scheme.

| Id | Scheme | Use |
|---|---|---|
| `0x0001` | secp256k1 ECDSA, recoverable (today's format) | Existing accounts until the sunset amendment |
| `0x0101` | ML-DSA-44 | Reserved |
| `0x0102` | ML-DSA-65 | Pure post-quantum accounts, allowed after the hybrid stage |
| `0x0103` | ML-DSA-87 | Reserved |
| `0x0201` | SLH-DSA-SHA2-128s | Successor and recovery keys, governance |
| `0x0202` | SLH-DSA-SHA2-128f | Reserved |
| `0x0301` | Hybrid ECDSA + ML-DSA-65, both required | **The first post-quantum account type** |
| `0x0302` | Hybrid ECDSA + SLH-DSA-SHA2-128s, both required | Producer block signature (Phase 1) |

Nodes will publish the accepted identifiers and their activation heights in `/network/consensus`.
An unknown identifier is refused before any signature is checked.

## 4. Version-2 records

- **Preimages.** `v2|…`, `action-v2|…`, `proof-v2|…` and `anet-block-v2|…` add the scheme id and keep
  every field version 1 binds (type, sender, recipient, amounts, fee, nonce, time, chain id,
  canonical payload). Version-1 formats stay valid for version-1 addresses until the sunset amendment.
- **Context string.** Post-quantum signatures use the FIPS 204/205 context `anet/<chain_id>/<record>/v2`,
  so a signature for one chain or record type never verifies for another. ML-DSA also binds the public
  key into its message digest, which prevents key substitution.
- **Transaction id.** Stays SHA-256 of the preimage, never of the signature.
- **Authorization field.** `{scheme, public_key | key_ref, signature}`. ML-DSA and SLH-DSA have no key
  recovery, so an account's key travels with its first version-2 record; nodes store it in account
  state and later records may use `key_ref`. Key rotation is a signed record.
- **Encoding and limits.** Post-quantum fields are base64url (hex would double them). Before any
  version-2 record is accepted the protocol needs a maximum authorization size, a block byte cap
  (today only the 10,000-transaction mempool cap exists) and a per-block verification budget. Oversized
  or malformed fields are refused before verification.

| Authorization | Signature | Key carried | Total bytes |
|---|---:|---:|---:|
| ECDSA today (key recovered) | 65 | 0 | 65 |
| Hybrid ECDSA + ML-DSA-65, key in the record | 3,374 | 1,952 | 5,326 |
| Hybrid ECDSA + ML-DSA-65, key registered | 3,374 | 0 | 3,374 |
| ML-DSA-65, key registered | 3,309 | 0 | 3,309 |
| SLH-DSA-SHA2-128s block signature (key pinned in the node) | 7,856 | 0 | 7,856 |

## 5. Address version 2

- Commitment `H = SHA-256("anet-addr-v2" ‖ scheme_id ‖ public_key)`. For a hybrid scheme the key field
  is the concatenation of both keys, so the address commits to both. 256 bits (version 1 keeps 144).
- Text form with a checksum, for example bech32m with the prefix `anet` (`anet1…`). It cannot pass the
  version-1 check (`ANET` + 36 uppercase hex) and no version-1 address passes the version-2 check.
- The public key stays hidden until the first signature, as today.

## 6. Hybrid policy

**Blocks (Phase 1).** From the activation height, a block is valid only if both the ECDSA and the
SLH-DSA-SHA2-128s producer signatures over `anet-block-v2|chain_id|height|hash|scheme` verify. The
SLH-DSA public keys of the producer and of the designated successor are pinned in the release, like
today's producer address. There is no fallback to one signature. Blocks before the height keep the
rules of their time. Cost: 7,856 bytes per block, about 2.6 MB a day raw (3.5 MB as base64) at
today's ~335 blocks a day; one SLH-DSA verification (about 95 µs) per block for followers.

**Accounts (Phase 2).** The first post-quantum account type is hybrid (`0x0301`): one preimage carries
the hybrid scheme id and is signed by both keys, and it is valid only if both signatures verify. It
stays unforgeable while either scheme holds: protection today against a bug in young post-quantum
code, later against Shor. Pure ML-DSA-65 accounts (`0x0102`) may be allowed later by amendment.

**Downgrade.** The scheme id is inside both signed messages and the version-2 address commits to both
keys, so a hybrid record stripped to one signature is refused. Version-1 verification never accepts a
version-2 address. A migrated version-1 address accepts no further signature
([PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md)).

**Replay.** Transfers keep sequential nonces and signed actions keep per-wallet, per-action nonces;
the chain id and context string bind each signature to one chain and one record type; a version-2
signature never verifies over a version-1 message.

**Determinism.** Verification uses fixed algorithms, fixed encodings and fixed limits, so every node
reaches the same verdict on the same bytes. Signing randomness (hedged ML-DSA) never affects
verification.

## 7. Key derivation in wallets

- The post-quantum seed is derived from a validated BIP-39 phrase with domain separation, for example
  `HKDF-SHA-256(BIP-39 seed, info "anet/ml-dsa-65/v1/account/<n>")`. It is never derived from the
  secp256k1 private key, which a quantum attacker could recover from the public key.
- Today's ANET key is SHA-256 of the phrase text, with no salt or stretching; version 2 requires real
  BIP-39 entropy or a fresh 256-bit seed.
- A phrase that has ever left its device (hosted app wallets, server backups, the legacy migration)
  gets **fresh** entropy for its post-quantum key ([PQC_THREAT_MODEL.md](PQC_THREAT_MODEL.md) §4).
- ANET Core Wallet's added accounts already use BIP-44 paths; the version-2 derivation covers both
  rules.

## 8. Activation

AIP-9 will be a hard fork: every node upgrades before its height. The height is set in a published
ANET Core release at least one day before it is reached ([AIP.md](AIP.md)), only after:

1. the specification is approved;
2. the implementation passes NIST ACVP and Wycheproof vectors, cross-implementation tests (as in
   `research/pq-bench`), fuzzing of every decoder and a full-history replay;
3. it runs on the public testnet `anet-testnet-1` with mixed version-1 and version-2 traffic;
4. an independent review of the specification and the code is published, with its fixes re-reviewed.

Status for Phase 1 (block authentication) on 27 December 2026: (1) done; (2) in part: ANET Core's
pinned known answers match an independent FIPS 205 implementation and 0.12.0 replays the whole
mainnet history unchanged, fuzzing is not yet done; (3) done on `anet-testnet-1` from position 110;
(4) not started ([PQC_TEST_REPORT.md](PQC_TEST_REPORT.md)). No mainnet activation height is set.

## 9. Open questions for AIP-9

- Key in every record versus on-chain key registration.
- bech32m versus another checksummed text form for version-2 addresses.
- The exact block byte cap and per-block verification budget, measured on the producer's and
  followers' hardware and on low-end phones.
- Whether and when pure ML-DSA-65 accounts are allowed.
- The JavaScript or WASM implementation for ANET Core Wallet, which has no independently audited
  JavaScript library today.
