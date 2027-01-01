# Post-quantum changelog

Every change to A Network's post-quantum status, plan or evidence. The live status is
https://a-network.net/post-quantum-roadmap/, generated from
[`security/pqc-status.json`](https://a-network.net/security/pqc-status.json), whose SHA-256 is sealed on
Layer 1 ([`security/pqc-seal.json`](https://a-network.net/security/pqc-seal.json)).

## 2027-01-01: Phase 1 hardening and evidence on every validation path (not released)

Owner approval of 1 January 2027: post-quantum consensus work stays on the testnet (directive of
29 December 2026). The hybrid block rule requested as "AIP-10" is AIP-9 in this repository
([aips/aip-9.md](aips/aip-9.md)); `docs/aips/aip-10.md` is a different draft (the AIP-5 claim deadline).
Not committed, released or deployed.

- Fixed: a testnet or devnet node with a malformed `ANET_TEST_PQ_BLOCK_POSITION` or
  `ANET_TEST_PQ_BLOCK_KEY`, or only one of them, silently ran **without** the rule (a 0.12.3 `--verify-peer`
  with a truncated key passes the testnet without checking any SLH-DSA signature). Such settings are now
  an error: every block and every seal is refused, a follower refuses to start and keeps its store, and
  `/network/consensus` reports the error.
- Fixed: the check pinned `ANET_PRODUCER_ADDRESS` as typed, while the follower pins it in upper case; a
  lower-case setting would have stopped a testnet follower at the activation position.
- Tests on every path at the activation position: the follower ledger, the producer's startup check,
  `--restore-from`, `--verify-peer`, a follower syncing live and one catching up (same chain and
  ledger), the chain archive and a follower restart; mainnet neither needs nor takes the rule.
- Mainnet unchanged: all 54,454 archived mainnet blocks (tip height 54,446) replay to the same ledger
  report, and the producer restart replay to the same state digest, as with 0.12.3.
- Measured in ANET Core: SLH-DSA signing about 99 ms, verification about 0.1 ms per block; 10,502 bytes
  more per block as JSON ([PQC_TEST_REPORT.md](PQC_TEST_REPORT.md)).

## 2026-12-27: Phase 1 on the public testnet (ANET Core 0.12.0)

- Implemented hybrid block authentication, [AIP-9](aips/aip-9.md) (`src/pq.rs`): from a chain's activation
  position every block needs the ECDSA producer signature and an SLH-DSA-SHA2-128s (FIPS 205) signature
  over `anet-block-v2|0302|chain_id|height|hash`, context `anet/{chain_id}/block/v2`. No fallback.
  Mainnet has no activation position.
- Activated on the public testnet `anet-testnet-1` from position 110, with a key created on the producer's
  disk (public key `9960a87f…0337`). Verified by an ANET Core follower, `--verify-peer` (115 blocks), the
  independent `fips205` verifier in `research/pq-verify`, and a modifying proxy: blocks without, or with
  a changed, SLH-DSA signature are refused ([PQC_TEST_REPORT.md](PQC_TEST_REPORT.md)).
- ANET Core 0.12.0 re-verified all 52,564 mainnet blocks unchanged.
- Specifications approved: [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md) and
  [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md) are no longer drafts (owner approval of 26 December 2026,
  item B8). [QUANTUM_PLAN.md](QUANTUM_PLAN.md): Phase 1 is no longer at risk of not starting; its
  mainnet activation waits for an independent review and an announced height.
- Verified in transit: a-network.net (GitHub's edge) and explorer, testnet and the app API (Cloudflare in
  front of Render) negotiate the hybrid post-quantum key exchange X25519MLKEM768 in TLS 1.3 when the
  client offers it. This is the hosting providers' feature, not ANET Core code; it protects traffic, not
  on-chain signatures.
- Published manifest 1.1.0 and the updated roadmap page (our own diagrams; statuses from this evidence) and
  sealed it on Layer 1: SHA-256 `6b72c3c3f13d8b4f65d1f28583898f20c77671ba9c5b6b2146ca24be877f20ab`,
  `ProtocolUpdate` event `PQ-roadmap-1.1.0` in block 52,563
  (`7562d8b6f1a4d195b9e4b3bcbaf29865bf2dfc7715a139d5072d6ac377891e07`), 04:33:09 UTC. A document seal only.
  [PQC_READINESS_MATRIX.md](PQC_READINESS_MATRIX.md) and [PQC_CERTIK_SUBMISSION.md](PQC_CERTIK_SUBMISSION.md)
  regenerated from it.
- Status: nothing post-quantum is active on mainnet; no mainnet activation height; no independent audit.

## 2026-12-26: public roadmap and manifest 1.0.0

- Published the Post-Quantum Security & Migration Roadmap page and the machine-readable manifest
  `security/pqc-status.json` 1.0.0, verified against the public nodes and this repository at
  `c95d673` (node source identical to release v0.11.1).
- Published drafts for review: [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md),
  [PQC_MIGRATION_SPEC.md](PQC_MIGRATION_SPEC.md); and [PQC_THREAT_MODEL.md](PQC_THREAT_MODEL.md),
  [PQC_READINESS_MATRIX.md](PQC_READINESS_MATRIX.md), [PQC_CERTIK_SUBMISSION.md](PQC_CERTIK_SUBMISSION.md).
- Re-ran the benchmark and test harness: 30/30 self-checks, 417 upstream tests passed, 0 failed
  ([PQC_TEST_REPORT.md](PQC_TEST_REPORT.md), [PQC_BENCHMARKS.md](PQC_BENCHMARKS.md)); `cargo audit`
  0 vulnerabilities; 50,327 block hashes and 7,511 producer signatures re-verified, 0 failures.
- [QUANTUM_PLAN.md](QUANTUM_PLAN.md) revised:
  - accounts target **ML-DSA-65** instead of ML-DSA-44 (owner decision), and the first post-quantum
    account type is hybrid ECDSA + ML-DSA-65;
  - Phase 1 (Q1 2027) marked **at risk**: implementation has not started;
  - "a commitment about process and timing" corrected: the process is the commitment, the dates are
    targets;
  - SLH-DSA cost corrected from "about 2 MB a day" to about 2.6 MB a day raw at ~335 blocks a day;
  - "every A Network signature" narrowed to every Layer 1 signature; TPoW proofs and validator
    heartbeats described accurately; the state root described as a single double-SHA-256 commitment;
  - NIST IR 8547 cited as final, with "under NIST standards";
  - legacy addresses added (they close at block 58,000).
- Stale statements corrected: `research/pq-bench/RESULTS.md` ("not committed"),
  [CONSENSUS_TRANSITION_PROPOSAL.md](CONSENSUS_TRANSITION_PROPOSAL.md) ("no testnet exists"),
  [SECURITY_MODEL.md](SECURITY_MODEL.md) (follower checks of DEX and export requests from block 58,000).
- Sealed manifest 1.0.0 on Layer 1: SHA-256 `7609ee9e91d12283a6653e316a77e201d5712ddcbb3ed19aaa5ec2288f22bbc3`,
  `ProtocolUpdate` event `PQ-roadmap-1.0.0` in block 52,447
  (`6e1f0fd76b0ef12fc9bf4f76568a86d56316743bff77b140824d4b24b6dafa7b`), 19:27:38 UTC. A document
  seal only: no protocol rule, balance or activation height changed.
- Status: nothing post-quantum is live; no activation height is set; no independent audit.

## 2026-12-21: benchmark harness

- `research/pq-bench` committed (`7306c65`): ML-DSA-44/65/87, SLH-DSA-SHA2-128s/128f and ML-KEM-768
  against the node's secp256k1 path, with cross-implementation checks against libcrux.

## 2026-12-06: plan adopted

- [QUANTUM_PLAN.md](QUANTUM_PLAN.md) adopted by the owner, published with release 0.6.0 and
  [Amendment 5.3](AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md) (mandatory producer signatures and a
  designated successor key).
