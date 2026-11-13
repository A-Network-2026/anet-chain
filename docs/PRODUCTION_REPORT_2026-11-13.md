# A Network Production Report — 2026-11-13

**Classification: BLOCKED — ACTION REQUIRED** (for the "verified production" designation)

The owner approved deployment on 2026-11-13.

- **Release 0.2.0** went live at 17:27 UTC after about 7 minutes of restart downtime. The chain resumed from the same tip (`de6e4657…`, 39,615 blocks). A post-deploy audit of the full production history passed.
- **Release 0.2.1** implements the owner's activation decision. It went live at 17:41 UTC after about 6 minutes of restart downtime; the chain resumed from the same tip (`72d7913c…`) and a post-deploy audit passed.
- **CI** passed on Linux, macOS and Windows for both releases.

The remaining gates are external to the code:

1. an independent security review;
2. editorial, legal and owner approval of whitepaper v4.7;
3. confirmation of PostgreSQL backups and alerting on Render (not visible from the repository).

## 1. Development status

| Component | Status |
|---|---|
| Ledger verification for followers (`src/ledger.rs`) | Implemented and verified (unit tests, production replay, devnet) |
| Follower node: multi-peer sync, discovery, divergence detection, crash-safe store, read-only RPC (`src/follower.rs`) | Implemented and verified (macOS) |
| `--verify-peer` with ledger checks and retry | Implemented and verified against production |
| Producer seals signed ANRC-20 authorizations, `NativeBurned` and full-digest `ProtocolUpdate` | Deployed (0.2.0) |
| Bridge-burn rollback race fix | Deployed (0.2.0) |
| TypeScript SDK 0.1.0 (`sdk/typescript`) | Implemented and verified (cross-language vector, devnet) |
| Devnet multi-node test (`scripts/devnet`) | Implemented; 21/21 checks with 0.2.1 (20/20 in 4 runs with 0.2.0) |
| Activation credits the Web2 ledger balance (owner decision) | Implemented in 0.2.1; devnet-verified |
| CI for Linux, macOS and Windows (`.github/workflows/node-ci.yml`) | Passed for 0.2.0 on all three platforms and the SDK |
| Docs: audit, ANRC-20 spec, node operator guide, developer guide | Written |
| Dependency updates (`cargo audit` 14 → 0) | Done |

## 2. Blockchain integrity

- **Chain:** `anet-private-mainnet-1`.
- **Genesis:** block 0 `24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b` (2026-04-21), preserved. No new genesis was created.
- **History:** every block verified from scratch, most recently 39,613 blocks at tip height 39,605 with the final binary: hash chain, state and proof roots, signatures, and ledger rules. A second, independent Python implementation reproduced all 37,731 v4 block hashes.
- **Native supply:** 251.89021715 ANET (accounts 239.59021715, DEX reserves 11.30, WANET 1.00), well below the cap. The producer's reported 239.59021715 matches the follower replay exactly.
- **Mining reconciliation:** 0 ANET has been issued through mining activation. All current native ANET is legacy issuance before block position 4,777 (pre-policy bridge credits 241.89, operator bootstrap pool reserve 10.00, test transfers 0.00002), now itemized publicly by followers. 0 wallets are eligible; the highest organic session count is 739; Web2 has 23.9 million sessions and 86,266 ANET accumulated off-chain.
- **Activation decision (resolved):** activation used to credit `max(stored, sessions × 4,882,812)`, which over-credited sessions paid at 262,144 by up to 18.6× (reproduced on the devnet). The owner decided that activation credits the Web2 ledger balance; this is implemented in 0.2.1. No wallet had been activated, so no balance changes.

## 3. ANRC-20 status

- **Live on mainnet:** create (1,000-session creators, not bootstrap seats), owner-only mint, transfer; signed actions with nonce replay protection; `WANET` reserved; no fees. Three user tokens exist (`CJ`, `CJC`, `DG`).
- **Release 0.2.0:** every operation seals its signed authorization, and followers verify signer, payload, nonce, supply, identity and balance deltas.
- **Tests:** 7 ledger tests (forgery, replay, unsigned after activation, supply, identity, balances); devnet checks 2–9 and 15.
- **Deployment:** sealing is live since 0.2.0 (17:27 UTC). It takes effect for followers at the first token operation after deployment.

## 4. Computer node status

- **Platforms:** macOS (Apple silicon) built and run locally; Linux, macOS and Windows built and tested in CI (binaries published as workflow artifacts).
- **Tested configuration:** one producer and three followers (chain, fan-out and multi-peer topologies), plus nodes facing hostile peers.
- **Synchronization:** initial download, restart catch-up, failover and corruption recovery all pass. Mainnet initial download takes about 4–5 minutes, and a restart re-verifies the local store in about 1 second.
- **Network effect:** adding followers adds no issuance (enforced and tested).

## 5. Security results

- **Tests:** 106 Rust tests and 6 SDK tests pass. Clippy reports no new findings; the 27 pre-existing style lints are in unchanged code.
- **Fixed:** 14 Rust dependency vulnerabilities; the bridge-burn rollback race (an ANET re-credit path); inaccurate published verification claims; the non-atomic follower tip record; the missing state-root check in followers; the unused `bincode` dependency.
- **Pushed to the Web2 backend (`rmp-site`) but not live:** the Render service did not auto-deploy. The commits are a non-breaking lockfile fix that removes the critical `proxy-addr` advisory (8 → 4 advisories), and a fix that stops the public `GET /leaderboard/top` from exposing users' email addresses (with a regression test; 64/64 tests pass).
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

1. **Urgent:** deploy `rmp-site` (`b732abf`, `c4c8cf0`) from the Render dashboard. Until then the public leaderboard keeps exposing users' email addresses. Review with counsel whether this past exposure triggers any notification obligation.
2. External security review.
3. Whitepaper v4.7: apply the adopted Web2/Web3/Web4 framing to the older section titles, then complete editorial and legal review, get publication approval, and attest on-chain.
4. Confirm Render PostgreSQL backups and alerting.
5. Remaining Web2 and Pi backend dependency upgrades (major versions).
6. Unresolvable default seed `node1.a-network.net`. The standby seed will lag again after this restart, because standby nodes do not reload blocks.
7. Deploys of disk-backed Render services cause about 7 minutes of RPC downtime; consider a rolling or standby strategy.
8. Multi-producer consensus (deferred by `FREEZE.md`).
9. The two unpushed commits in `A-Network-2026` (`ee4ff71`, `e5574a5`), which predate this work: their owner decides whether to push them.
