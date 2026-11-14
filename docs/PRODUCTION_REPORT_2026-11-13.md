# A Network Production Report — 2026-11-13 (updated 2026-11-14)

**Classification: BLOCKED — ACTION REQUIRED** (for the "verified production" designation)

The owner approved deployment on 2026-11-13.

- **Release 0.2.0** went live at 17:27 UTC after about 7 minutes of restart downtime. The chain resumed from the same tip (`de6e4657…`, 39,615 blocks). A post-deploy audit of the full production history passed.
- **Release 0.2.1** implements the owner's activation decision. It went live at 17:41 UTC after about 6 minutes of restart downtime; the chain resumed from the same tip (`72d7913c…`) and a post-deploy audit passed.
- **Releases 0.2.2–0.2.4** fix database-connection problems found while re-verifying production (§9). They change no blocks, ledger rules, tokenomics or consensus. 0.2.4 went live on 2026-11-14 at 03:02 UTC, and a post-deploy audit passed.
- **Whitepaper v4.7** is published at a-network.net (website commit `0684a3f`, 2026-11-13 18:19 UTC). The served file's SHA-256 is `3b2ea5f9368dc052eb61676017bf6c8e840c36f73e02532ed3e85a8b0b16f1ba`, as recorded in the published verification appendix.
- **Web2 backend (`rmp-site`):** the fixes are live; the public leaderboard no longer returns email addresses (checked 2026-11-13 18:20 UTC).
- **CI** passed on Linux, macOS and Windows for every release from 0.2.0 to 0.2.4.

The remaining gates are external to the code:

1. an independent security review;
2. sealing the whitepaper v4.7 digest on-chain, which needs the operator's admin key;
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
| Devnet multi-node test (`scripts/devnet`) | Implemented; 21/21 checks with 0.2.1 to 0.2.4 (20/20 in 4 runs with 0.2.0) |
| Slow-database regression test (`scripts/devnet/slow-db-test.sh`) | Implemented; fails on 0.2.1 and 0.2.3 as expected, passes on 0.2.4 |
| Activation credits the Web2 ledger balance (owner decision) | Implemented in 0.2.1; devnet-verified |
| CI for Linux, macOS and Windows (`.github/workflows/node-ci.yml`) | Passed for 0.2.0 to 0.2.4 on all three platforms and the SDK |
| Docs: audit, ANRC-20 spec, node operator guide, developer guide | Written |
| Dependency updates (`cargo audit` 14 → 0) | Done |

## 2. Blockchain integrity

- **Chain:** `anet-private-mainnet-1`.
- **Genesis:** block 0 `24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b` (2026-04-21), preserved. No new genesis was created.
- **History:** every block verified from scratch, most recently 39,714 blocks at tip height 39,706 after 0.2.4 went live: hash chain, state and proof roots, signatures, and ledger rules. A second, independent Python implementation reproduced all 37,731 v4 block hashes.
- **Native supply:** 251.89021715 ANET (accounts 239.59021715, DEX reserves 11.30, WANET 1.00), well below the cap. The producer's reported 239.59021715 matches the follower replay exactly.
- **Mining reconciliation:** 0 ANET has been issued through mining activation. All current native ANET is legacy issuance before block position 4,777 (pre-policy bridge credits 241.89, operator bootstrap pool reserve 10.00, test transfers 0.00002), now itemized publicly by followers. 0 wallets are eligible; the highest organic session count is 739; Web2 has 23.9 million sessions and 86,266 ANET accumulated off-chain.
- **Activation decision (resolved):** activation used to credit `max(stored, sessions × 4,882,812)`, which over-credited sessions paid at 262,144 by up to 18.6× (reproduced on the devnet). The owner decided that activation credits the Web2 ledger balance; this is implemented in 0.2.1. No wallet had been activated, so no balance changes.

## 3. ANRC-20 status

- **Live on mainnet:** create (1,000-session creators, not bootstrap seats), owner-only mint, transfer; signed actions with nonce replay protection; `WANET` reserved; no fees. Three user tokens exist (`CJ`, `CJC`, `DG`).
- **Release 0.2.0:** every operation seals its signed authorization, and followers verify signer, payload, nonce, supply, identity and balance deltas.
- **Tests:** 7 ledger tests (forgery, replay, unsigned after activation, supply, identity, balances); devnet checks 2–9 and 15.
- **Deployment:** sealing is live since 0.2.0 (17:27 UTC). It takes effect for followers at the first token operation after deployment.
- **Production probes** (SDK, new unfunded key, after 0.2.4): 18/18. Registry reads match (`CJ`, `CJC`, `DG` and the internal `WANET` entry). Refused as specified: an altered payload, another chain ID and a forged signer (401); an ineligible creator, a mint of a non-mintable token, an overdraft and creating `WANET` (400); a replayed authorization (409). Signed requests complete in 0.7–1.9 s (2–46 s before 0.2.4, §9).

## 4. Computer node status

- **Platforms:** macOS (Apple silicon) built and run locally; Linux, macOS and Windows built and tested in CI (binaries published as workflow artifacts).
- **Tested configuration:** one producer and three followers (chain, fan-out and multi-peer topologies), plus nodes facing hostile peers.
- **Synchronization:** initial download, restart catch-up, failover and corruption recovery all pass. Mainnet initial download takes about 4–5 minutes, and a restart re-verifies the local store in about 1 second.
- **Network effect:** adding followers adds no issuance (enforced and tested).

## 5. Security results

- **Tests:** 106 Rust tests and 6 SDK tests pass. Clippy reports no new findings; the 27 pre-existing style lints are in unchanged code.
- **Fixed:** 14 Rust dependency vulnerabilities; the bridge-burn rollback race (an ANET re-credit path); inaccurate published verification claims; the non-atomic follower tip record; the missing state-root check in followers; the unused `bincode` dependency; the database-connection congestion of §9.
- **Web2 backend (`rmp-site`), deployed:** the lockfile fix removes the critical `proxy-addr` advisory (8 → 4 advisories), and the public `GET /leaderboard/top` no longer exposes users' email addresses (regression test added; 64/64 tests pass).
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

- **Version:** v4.7, published at a-network.net on 2026-11-13 on the owner's instruction (website commit `0684a3f`). It replaces v4.6 of November 1, 2026.
- **Files:** `whitepaper.html`, `whitepaper-v4.7-architecture.svg` and `whitepaper-v4.7/` (PDF, Markdown, change log, verification appendix, consistency report) in the website repository; `anet-chain/docs` (ANRC-20 spec, node operator guide, developer guide).
- **Digest:** `3b2ea5f9368dc052eb61676017bf6c8e840c36f73e02532ed3e85a8b0b16f1ba`; the served file matches.
- **Review:** no separate legal review of this revision. v4.7 introduces no sale, distribution, liquidity incentive, yield program or tokenomics change.
- **On-chain attestation:** not done; it needs the operator's admin key (procedure in the appendix, §4).

## 8. Outstanding work

1. Review with counsel whether the past exposure of email addresses through the public leaderboard (fixed 2026-11-13) triggers any notification obligation.
2. External security review.
3. Whitepaper v4.7: seal its digest on-chain (`POST /admin/protocol/update` with the admin key), and align the older section titles with the adopted framing in a later revision.
4. Confirm Render PostgreSQL backups and alerting.
5. Database cost: the ledger query (`db::build_ledger_query`) and the dashboard metrics aggregate every mining session on each run. A per-user completed-session counter, or a query the planner can serve from an index, would shorten the minute-by-minute sync (about 50 s today); until then a Web2 account lookup takes 1.5–3 s.
6. `/explorer/blocks` renders every block (9.4 MB of HTML) while holding the state lock; paginate it.
7. Remaining Web2 and Pi backend dependency upgrades (major versions).
8. Unresolvable default seed `node1.a-network.net`. The standby seed lags between restarts, because standby nodes do not reload blocks.
9. Deploys of disk-backed Render services cause about 7 minutes of RPC downtime; consider a rolling or standby strategy.
10. Multi-producer consensus (deferred by `FREEZE.md`).

## 9. Incident: database-connection congestion (2026-11-13/14)

Found while re-verifying production after the whitepaper publication. The nodes share one PostgreSQL database with the Web2 backend, and each node sent most of its queries, including block storage and signed-action nonces, over one shared connection.

| Release (live, UTC) | Symptom | Cause | Fix | Verified in production |
|---|---|---|---|---|
| 0.2.2 (11-13 18:48) | `/stats/investor` and the explorer territory and colony pages answered 503 after the 0.2.0 and 0.2.1 restarts | The dashboard aggregation exceeds its 8 s budget. After a restart no cached result existed, and every request queued another copy on the shared connection | One background refresh per node, on its own connection, with a 120 s budget; the last result is served while it runs | 200 in 0.5 s about 30 s after start; the colony snapshot job succeeded at 00:42 |
| 0.2.3 (11-14 02:26) | `/explorer` took 5.5 s; account lookups intermittently timed out | The home page always ran fallback queries and discarded their results; they outlived their 5 s budget and queued on the shared connection | Fallbacks run only while no metrics exist | `/explorer` in 0.5 s |
| 0.2.4 (11-14 03:02) | Signed ANRC-20 requests took 2–46 s; `/web2/account` mostly answered 503 after 8 s | The producer's minute-by-minute Web2 sync aggregates every mining session (about 24 million) on the shared connection, holding it about 50 s per minute | The sync uses its own connection | Signed requests in 0.7–1.9 s (8/8); `/web2/account` 10/10 answered in 1.6–2.9 s |

Each restart caused about 6.5–7 minutes of RPC downtime; the chain resumed from the same tip each time, and a full audit passed after each release. `scripts/devnet/slow-db-test.sh` reproduces all three conditions. The underlying query cost remains (item 5 of §8).
