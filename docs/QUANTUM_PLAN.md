# A Network post-quantum plan

Status: adopted by the owner on 2026-12-06; revised on 2026-12-26 and 2026-12-27 ([PQC_CHANGELOG.md](PQC_CHANGELOG.md)).
This plan is a commitment about process: each phase ships as its own protocol amendment, tested on
devnets and the public testnet, replayed against the whole mainnet history, independently reviewed and
described in a white-paper version sealed on Layer 1 before it activates. **The dates are engineering
targets, not commitments.** Nothing post-quantum is live on mainnet. Phase 1 is implemented (ANET Core
0.12.0, [AIP-9](aips/aip-9.md)) and has run on the public testnet since 27 December 2026, from position
110; its mainnet activation waits for an independent review and a height announced in advance. Live
status: https://a-network.net/post-quantum-roadmap/.

## 1. Facts

- **What a quantum computer would break.** Every Layer 1 signature today is secp256k1 ECDSA, as in
  Bitcoin and Ethereum: transactions, signed actions and block-producer signatures. Validator
  heartbeats are signed the same way off-chain; the TPoW proof format is implemented but not used on
  mainnet. Shor's algorithm on a large, fault-tolerant quantum computer would
  recover a private key from its public key. No such computer exists today.
- **What it would not break.** Hashes. Grover's algorithm only halves the security of a hash, so
  SHA-256 keeps about 128-bit strength. Block hashes, the hash chain, Merkle commitments (the state
  root is a single double-SHA-256 commitment) and the published archive stay sound.
- **Which keys are exposed.** An address is `ANET` + the first 18 bytes of RIPEMD-160 of the
  compressed public key (144 bits, about 72-bit security against a quantum preimage search), so an
  address that has never signed reveals only a hash. Signatures are recoverable: once an account signs
  anything, its public key is public. Most active accounts have signed, so the plan does not rely on
  hidden public keys. Legacy (pre-secp256k1) addresses can move only by revealing their private key,
  and that path closes at block 58,000 (AIP-4); AIP-9 must state what happens to balances left there.
- **The deadline.** NIST published post-quantum signature standards in August 2024: FIPS 204
  (ML-DSA, lattice-based) and FIPS 205 (SLH-DSA, hash-based). Under NIST standards, NIST IR 8547
  (final, October 2026) deprecates quantum-vulnerable signatures such as ECDSA after 2030 and
  disallows them after 2035. A Network targets finishing the migration before 2030.
- **The principle.** Satoshi Nakamoto, BitcoinTalk, 14 June 2010: "If the hash breakdown came
  gradually, we could transition to a new hash in an orderly way. The software would be programmed
  to start using a new hash after a certain block number. Everyone would have to upgrade by that
  time." A Network already changes rules this way: a published activation height, a release every
  node runs before it, and a record sealed on Layer 1.

## 2. Phases

| Phase | When | What |
|---|---|---|
| 0 | December 2026 | This plan is published and sealed. Every block must carry the producer's signature (amendment 5.3), a designated successor key is published for a lost or stolen key, and the daily public archive keeps an independent copy of history. |
| 1 | Q1 2027 (target); public testnet since 27 Dec 2026 | Hybrid block signatures: every block carries the ECDSA producer signature **and** an SLH-DSA (FIPS 205) signature from a new producer key, and so does the succession key. Nodes require both from an activation height, so a block stays authentic if either scheme holds. |
| 2 | 2027 (target) | Post-quantum accounts: a new 256-bit address type derived with SHA-256 from the account's public keys. The first type is hybrid ECDSA + ML-DSA-65 (FIPS 204), both signatures required. The app, ANET Core Wallet and the SDK create them, and one signed `KeyMigration` moves a balance, vesting, sessions, names and NFTs from an ECDSA account ([PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md)). Same network fee. |
| 3 | 2028–2029 | Migration window: wallets move users automatically; the explorer shows how much ANET still sits in exposed ECDSA accounts. |
| 4 | Before 2030 | A height after which new ECDSA signatures are no longer accepted, announced at least 24 months ahead. What happens to unmigrated balances is decided openly with the community before that height is set, and sealed on Layer 1. |

Why these algorithms: SLH-DSA's security rests only on the hash function, the most conservative
assumption available. Its 7,856-byte signature (SLH-DSA-SHA2-128s) is acceptable once per block.
For accounts, ML-DSA-65 (3,309-byte signatures, NIST category 3) was chosen over the ML-DSA-44 named
in the first version of this plan, for margin on keys that may guard balances for decades (owner
decision, December 2026); it verifies in about 80 µs ([PQC_BENCHMARKS.md](PQC_BENCHMARKS.md)). The
design is in [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md).

## 3. Objections and answers

1. **"A quantum computer will steal everything."** Only a large, fault-tolerant machine could, and
   none exists. ANET moves to post-quantum keys before NIST's 2030 deadline; hashes and history are
   not at risk.
2. **"Blockchains cannot change their cryptography."** Satoshi described exactly how: a new
   algorithm from a set block number, with everyone upgraded by then. A Network changed its rules
   this way in amendments 4.9 and 5.1 (activated at published heights), 5.2 and 5.3; amendment 5.3
   was replayed against all 45,402 production blocks before its release.
3. **"A quantum attacker could rewrite history."** Forging a signature does not change a hash.
   History is hash-chained, held by every node, and published daily as a public archive; a
   rewritten block would not match it. A quantum attacker could only sign new transactions for
   exposed keys, which is why balances move to post-quantum accounts first.
4. **"Post-quantum signatures are too big."** One SLH-DSA signature per block is about 2.6 MB a day
   at today's ~335 blocks a day (3.5 MB as base64). A hybrid ECDSA + ML-DSA-65 transaction carries
   about 5.3 KB of signatures and public key the first time, 3.4 KB once the key is registered,
   instead of 65 bytes, which is well within the network's capacity.
5. **"Then why not switch everything today?"** A rushed change is the bigger risk. New algorithms
   are deployed alongside ECDSA first (hybrid), tested on devnets, replayed against history, then
   required. Running both means a block stays authentic if either scheme holds.
6. **"The single producer key is a single point of failure."** It is the first key to become
   hybrid (phase 1). Amendment 5.3 publishes a successor key: if the producer key is lost or
   stolen, a recovery release pins the last valid block and the chain continues from it.
7. **"What if SHA-256 itself breaks?"** Satoshi's answer applies: agree on the honest chain before
   the trouble started, lock it in and continue with a new hash. The sealed whitepaper versions and
   the daily archive make "the honest chain before the trouble" a public, checkable fact.

## 4. Related documents

[PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md), [AIP-9](aips/aip-9.md),
[PQC_THREAT_MODEL.md](PQC_THREAT_MODEL.md), [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md),
[PQC_READINESS_MATRIX.md](PQC_READINESS_MATRIX.md), [PQC_TEST_REPORT.md](PQC_TEST_REPORT.md),
[PQC_BENCHMARKS.md](PQC_BENCHMARKS.md), [PQC_CHANGELOG.md](PQC_CHANGELOG.md).
