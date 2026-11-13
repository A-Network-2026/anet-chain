# A Network Production Report — 2026-11-13

**Classification: BLOCKED — ACTION REQUIRED**

Release 0.2.0 is built, tested and verified against the full production history. It is not deployed. Deployment requires owner approval. Before mainnet activation can be called production-ready, three items are outstanding:

1. a protocol decision on the activation amount (§2);
2. the first Linux and Windows CI runs;
3. the independent review required by §14 of the command (no external audit has been done).

## 1. Development status

| Component | Status |
|---|---|
| Ledger verification for followers (`src/ledger.rs`) | Implemented and verified (unit tests, production replay, devnet) |
| Follower node: multi-peer sync, discovery, divergence detection, crash-safe store, read-only RPC (`src/follower.rs`) | Implemented and verified (macOS) |
| `--verify-peer` with ledger checks and retry | Implemented and verified against production |
| Producer seals signed ANRC-20 authorizations, `NativeBurned` and full-digest `ProtocolUpdate` | Implemented and verified on devnet; not deployed |
| Bridge-burn rollback race fix | Implemented and tested (build and logic); not deployed |
| TypeScript SDK 0.1.0 (`sdk/typescript`) | Implemented and verified (cross-language vector, devnet) |
| Devnet multi-node test (`scripts/devnet`) | Implemented; 20/20 checks in each run |
| CI for Linux, macOS and Windows (`.github/workflows/node-ci.yml`) | Configured; not yet run |
| Docs: audit, ANRC-20 spec, node operator guide, developer guide | Written |
| Dependency updates (`cargo audit` 14 → 0) | Done |

## 2. Blockchain integrity

- **Chain:** `anet-private-mainnet-1`.
- **Genesis:** block 0 `24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b` (2026-04-21), preserved. No new genesis was created.
- **History:** every block verified from scratch, most recently 39,613 blocks at tip height 39,605 with the final binary: hash chain, state and proof roots, signatures, and ledger rules. A second, independent Python implementation reproduced all 37,731 v4 block hashes.
- **Native supply:** 251.89021715 ANET (accounts 239.59021715, DEX reserves 11.30, WANET 1.00), well below the cap. The producer's reported 239.59021715 matches the follower replay exactly.
- **Mining reconciliation:** 0 ANET has been issued through mining activation. All current native ANET is legacy issuance before block position 4,777 (pre-policy bridge credits 241.89, operator bootstrap pool reserve 10.00, test transfers 0.00002), now itemized publicly by followers. 0 wallets are eligible; the highest organic session count is 739; Web2 has 23.9 million sessions and 86,266 ANET accumulated off-chain.
- **Open decision:** activation credits `max(stored, sessions × 4,882,812)`. That over-credits sessions paid at 262,144 by up to 18.6×, as reproduced on the devnet. The first organic activation is expected in about two months. A decision is required before then.

## 3. ANRC-20 status

- **Live on mainnet:** create (1,000-session creators, not bootstrap seats), owner-only mint, transfer; signed actions with nonce replay protection; `WANET` reserved; no fees. Three user tokens exist (`CJ`, `CJC`, `DG`).
- **Release 0.2.0:** every operation seals its signed authorization, and followers verify signer, payload, nonce, supply, identity and balance deltas.
- **Tests:** 7 ledger tests (forgery, replay, unsigned after activation, supply, identity, balances); devnet checks 2–9 and 15.
- **Deployment:** not deployed.

## 4. Computer node status

- **Platforms:** macOS (Apple silicon) built and run. Linux and Windows are covered by CI that has not yet run.
- **Tested configuration:** one producer and three followers (chain, fan-out and multi-peer topologies), plus nodes facing hostile peers.
- **Synchronization:** initial download, restart catch-up, failover and corruption recovery all pass. Mainnet initial download takes about 4–5 minutes, and a restart re-verifies the local store in about 1 second.
- **Network effect:** adding followers adds no issuance (enforced and tested).

## 5. Security results

- **Tests:** 106 Rust tests and 6 SDK tests pass. Clippy reports no new findings; the 27 pre-existing style lints are in unchanged code.
- **Fixed:** 14 Rust dependency vulnerabilities; the bridge-burn rollback race (an ANET re-credit path); inaccurate published verification claims; the non-atomic follower tip record; the missing state-root check in followers; the unused `bincode` dependency.
- **Prepared, not deployed:** `rmp-site` non-breaking lockfile fix that removes a critical `proxy-addr` advisory (8 → 4 advisories; 63/63 tests pass). Committed locally.
- **Outstanding:**
  - 4 `rmp-site` advisories that need major upgrades (Fastify 5, Nodemailer);
  - 12 `pi-backend` advisories (2 critical);
  - `fxhash` and `instant` are unmaintained (via `sled`);
  - single-producer trust for ordering and liveness;
  - Web2 session records cannot be verified on-chain;
  - no external audit.

## 6. Production status

**BLOCKED — ACTION REQUIRED.** See the items at the top and in §8.

## 7. Whitepaper status

- **Version:** v4.7 DRAFT, following the latest official version, v4.6 of November 1, 2026.
- **Files:**
  - `A-Network-2026/whitepaper-v4.7-draft.html` and `whitepaper-v4.7-architecture.svg`;
  - `A-Network-2026/whitepaper-v4.7-draft/` (Markdown, PDF, changelog, verification appendix, consistency report);
  - `anet-chain/docs` (ANRC-20 spec, node operator guide, developer guide).
- **Review:** editorial, legal (Section 15) and owner review not done.
- **Publication:** not published. The files are untracked in the website repository.
- **Verification evidence:** consistency report and appendix (hashes, commands, results). Not attested on-chain; the procedure is documented.

## 8. Outstanding work

1. Owner approval to deploy release 0.2.0 (pushing `main` redeploys both Render services), followed by post-deploy verification.
2. Owner approval to deploy the `rmp-site` lockfile fix.
3. Protocol decision on the activation amount.
4. Editorial decision on Web3/Web4 terminology.
5. First CI run on Linux and Windows.
6. External security review.
7. Publication approval for v4.7 after deployment, then on-chain attestation.
8. Remaining Web2 and Pi backend dependency upgrades.
9. Stale seed node and unresolvable default seed.
10. Multi-producer consensus (deferred by `FREEZE.md`).
11. The two unpushed commits in `A-Network-2026` (`ee4ff71`, `e5574a5`), which predate this work: their owner decides whether to push them.
