# AIP-9: Post-quantum block authentication (hybrid ECDSA + SLH-DSA)

| Field | Value |
|---|---|
| Kind | Consensus (block validity). Phase 1 of `docs/QUANTUM_PLAN.md` |
| Node | ANET Core 0.12.0 |
| Status | **Active on the public testnet `anet-testnet-1`** from the position in `scripts/testnet/testnet.env` (`ANET_TEST_PQ_BLOCK_POSITION`). **Mainnet: no activation position.** Mainnet needs a release that compiles one in, after the independent review of section 8 |
| Approval | Owner, 26 December 2026 (post-quantum and consensus changes, item B8, with ML-DSA-65 chosen for accounts) |
| Specification | `docs/PQC_ARCHITECTURE.md` (sections 3, 4 and 6); code `src/pq.rs` |

## 1. Motivation

Every block is signed by one producer key with secp256k1 ECDSA (amendment 5.3). A cryptographically
relevant quantum computer could derive that key from its public key, which more than 7,500 block
signatures have published, and sign blocks that followers would accept. SLH-DSA (NIST FIPS 205)
rests only on the security of SHA-256, which quantum computers do not break.

## 2. Rule

From the activation position `P` of a chain, a block is valid only if **both** hold:

1. its ECDSA producer signature (`producer_signature`, amendment 5.3) is present and valid; on the
   testnet it must be by `ANET_PRODUCER_ADDRESS`, as followers already require;
2. its `producer_pq_signature` is a valid SLH-DSA-SHA2-128s signature by the chain's pinned
   post-quantum public key (`ANET_TEST_PQ_BLOCK_KEY` on devnets and the testnet).

There is no fallback: a block missing either signature, or with either one invalid, is refused.
Blocks before `P` keep the rules of their time, and no block hash changes: neither signature is part
of the block hash.

## 3. Signature

| Item | Value |
|---|---|
| Scheme | SLH-DSA-SHA2-128s (FIPS 205), pure (not pre-hash), hedged signing |
| Scheme id of the pair | `0x0302` (ECDSA + SLH-DSA-SHA2-128s), from the registry in `docs/PQC_ARCHITECTURE.md` |
| Signed message | `anet-block-v2\|0302\|{chain_id}\|{block_height}\|{block_hash}` (UTF-8) |
| FIPS 205 context | `anet/{chain_id}/block/v2` |
| Block field | `producer_pq_signature`: unpadded base64url of the 7,856-byte signature (10,475 characters). The field is absent before a chain's producer has a post-quantum key |
| Public key | 32 bytes (PK.seed ‖ PK.root), published in `GET /network/consensus` → `post_quantum.block_authentication` |

The chain id is both in the message and in the context, so a signature for one chain never verifies
for another; the scheme id is in the message, so a signature cannot be presented as another scheme.
The length is checked before any decoding, so an oversized field costs nothing to refuse.

## 4. Producer

- The key is created on the producer's own disk with `anet-private-mainnet --new-pq-block-key <file>`
  (owner read/write only; the command never overwrites a key and prints only the public key) and
  named by `ANET_BLOCK_PQ_SIGNING_KEY_FILE`. It never leaves the machine. `ANET_BLOCK_PQ_SIGNING_KEY`
  (128 hex characters) is also accepted for devnets.
- `anet-private-mainnet --print-pq-block-key` prints the configured key's public key.
- The producer refuses to seal a block at or after `P` without the key whose public key is pinned,
  so it never seals a block every node would refuse.
- Cost: one SLH-DSA-SHA2-128s signature per block, about 0.1 s on an Apple A18 Pro core
  (`docs/PQC_BENCHMARKS.md`); 10.5 KB more per block.

## 5. Verification

The rule is part of `authority::check`, which the producer runs on its stored history at start, and
which followers, `--verify-peer` and `--restore-from` run on every block. Verification takes about
95 µs per block.

## 6. Compatibility

- **Mainnet:** unchanged. `src/pq.rs` has no mainnet activation position and ignores the
  `ANET_TEST_*` settings on mainnet, and the mainnet producer adds no post-quantum signature.
- **Testnet:** the producer and anyone following with `scripts/testnet/follow.sh` read `P` and the
  public key from `testnet.env`. A follower on 0.11.x ignores the new field: it keeps following, but
  does not enforce the rule. Both settings must be set together and well formed: otherwise a node
  refuses every block and the producer every seal (a follower refuses to start and keeps its store),
  instead of running without the rule.

## 7. Tests

- `src/pq.rs`: a signed block verifies; another hash, height, chain id or key, one flipped bit and
  malformed encodings are refused; both signatures are required from `P` and nothing before it; the
  signature changes no block hash and survives JSON; mainnet has no rule; generated keys round-trip.
- Every validation path at `P` (test chain with the rule compiled into test builds): the follower
  ledger, the producer's startup check, `--restore-from`, `--verify-peer`, a follower syncing live and
  one catching up (same chain and ledger), the chain archive and a follower restart accept the last
  block before `P` without an SLH-DSA signature and refuse the block at `P` without either signature,
  with one bit flipped or with another block's signature. Mainnet neither needs nor takes the rule;
  `tests/pq_testnet_settings.rs` checks the settings as a node reads them from its environment.
- Cross-implementation known answer: fixed seeds and a fixed randomizer give the same public key and
  the same signature in ANET Core (RustCrypto `slh-dsa` 0.2.0) and in an independent FIPS 205
  implementation (`fips205` 0.4.1), `research/pq-verify`.
- Live: `research/pq-verify <node>` re-verifies every testnet block from `P` with `fips205` and checks
  that each signature fails with one bit flipped or another height. Results: `docs/PQC_TEST_REPORT.md`.

## 8. Before any mainnet activation

1. An independent review of this specification and of `src/pq.rs`, with the report published.
2. A post-quantum key for the designated successor (amendment 5.3), so recovery stays post-quantum.
3. A mainnet release that compiles in the position, published at least one day before it (`docs/AIP.md`),
   and a full replay of the mainnet history with that release.

## 9. Not in this AIP

Post-quantum account and transaction signatures (phase 2, ML-DSA-65, `docs/PQC_MIGRATION_SPEC.md`).
