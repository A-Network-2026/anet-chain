# FEATURE FREEZE — DECENTRALIZATION CHECKPOINT

**Start:** 2026-06-16
**Status:** ACTIVE
**Checkpoint:** Sound-money + verifiability core complete

## What is frozen at this checkpoint

The L1 "works like Bitcoin: just rules, no admin" substrate is complete and live:

- Capped issuance, no admin mint path (21,000,000 ANET enforced on-chain)
- Self-verifying TPoW proofs sealed in every block (Phase B)
- Block-derived mining ledger, rebuilt from history with no DB/oracle/admin
- Account state committed to the v4 block hash and replayable
- Standalone read-only verifier (`--verify-peer`) — verified live (1,920 blocks)
- Published, ungovernable consensus rules at `GET /network/consensus`
- Backed-only bridge (native ANET 1:1)

State at freeze: `cargo clippy --all-targets -- -D warnings` clean; `cargo test`
44/44 pass; backend live at https://explorer.a-network.net.

## Policy
Only the following commit types are permitted during the freeze window:
- `fix:` — bug fixes reducing measurable risk
- `security:` — security hardening (timing-safe comparisons, input validation, etc.)
- `hardening:` — reliability improvements (error handling, idempotency)
- `chore:` — dependency pinning, CI/CD, monitoring, docs

## Rejected During Freeze (require explicit, logged approval)
- New chain features (new tx types, new consensus-affecting RPC endpoints)
- Governance or tokenomics changes
- The issuance cutover (one-way door — see ROADMAP "Deferred" section)
- Phase 4 (smart contracts) / Phase 5 (identity/governance/AI) — audit-gated, 2027+

## Deferred Work (intentionally NOT in this freeze)
- **Issuance cutover** — irreversible; on-chain ledger becomes the sole mining
  issuance source and the Web2 mint is retired. Design-gated; needs explicit
  sign-off and a production proof-out of the on-chain ledger first.
- **Multi-validator P2P + fork choice** — single producer today.
- **Phase 4 / Phase 5** — require independent security audits.

## Freeze Owner
Any exception to this policy requires explicit approval and must be logged here.

## Exception Log

| Date | Change | Category | Status |
|---|---|---|---|
| 2026-11-13 | Release 0.2.0: producer seals signed ANRC-20 authorizations and `NativeBurned` export records in block events (no change to block format, tokenomics or consensus rules); bridge-burn rollback race fixed; follower nodes verify ledger invariants, sync from multiple peers and serve read-only RPC; dependency security updates (`cargo audit`: 14 → 0 vulnerabilities). | security / hardening | Approved by owner 2026-11-13; deployed 17:27 UTC |
| 2026-11-13 | Release 0.2.1: activation credits the wallet's Web2 ledger balance (which follows the session halving schedule) instead of `max(balance, sessions × 4,882,812)`. No wallet had been activated, so no existing balance changes. | protocol decision (issuance) | Approved by owner 2026-11-13 |
| 2026-11-13 | Release 0.2.2: dashboard metrics (`/stats/investor`, explorer territory and colony pages) are refreshed by one background query per node on its own connection, and requests are answered from the last result while it runs. Fixes the 503 responses after the 0.2.0/0.2.1 restarts, when the aggregation exceeded the 8-second request budget and abandoned copies queued on the shared connection. No change to blocks, ledger, tokenomics or consensus. | operational fix (read-only API) | Approved by owner 2026-11-13 ("make sure no error and everything is working") |
| 2026-11-13 | Release 0.2.3: the explorer home page skips its fallback snapshot queries (network stats, community) when dashboard metrics are available, since it shows them only without metrics. Those queries outlived their 5-second budget on every page load and queued on the shared connection, delaying other queries. No change to blocks, ledger, tokenomics or consensus. | operational fix (read-only API) | Approved by owner 2026-11-13 ("make sure no error and everything is working") |
| 2026-11-14 | Release 0.2.4: the producer's periodic Web2 sync (activation accounts, validators, session progress) uses its own connection. Its ledger queries scan every mining session and held the shared connection for most of each minute, so signed actions (ANRC-20, DEX), block storage and account lookups waited behind them (signed ANRC-20 requests took up to 46 s). Same queries and results; no change to blocks, ledger, tokenomics or consensus. | operational fix (database connections) | Approved by owner 2026-11-13 ("make sure no error and everything is working") |
| 2026-11-16 | Release 0.3.0: native `.ant` naming module (`docs/ANT_DOMAINS_SPEC.md`). Signed register, transfer, resolver, primary-name and domain-marketplace operations (fixed price, auction, domain-auction with escrowed bids) are sealed as `AntDomain` events; follower nodes replay every operation with the same rules and check that the market escrow equals the open bids. Adds an event type and RPC routes only: no change to the block format or hash, tokenomics, issuance or existing rules, and no fees. Eligibility: at least 1,000 sessions plus a sealed Layer 1 settlement. Security fixes from the pre-release review: the producer re-checks each signed action's nonce under its state lock, so concurrent ANRC-20 or `.ant` requests can never be sealed out of order (followers would have rejected that block forever); a domain payment may not spend ANET committed to queued transfers (that would have made the next block unbuildable); no-op name operations are rejected. Also escapes the explorer search page, which reflected the query unescaped (XSS). | new chain feature (exception) | Approved by owner 2026-11-16: freeze exception, lifecycle eligibility, no registration fee or commission, permanent ownership, reserved `anet` and `wanet`, deploy and publish after devnet and CI pass |
| 2026-12-02 | Release 0.4.0, protocol amendment v4.9 (`docs/AMENDMENT_v4.9_NETWORK_FEE_AND_NFT_IDENTITY.md`): from block 44,650 every signed native transfer pays exactly 25,000 ANTS (0.00025 ANET) and every signed DEX, bridge, ANRC-20 and `.ant` action pays the same fee from its signer, sealed as a `NetworkFee` record, counted in `total_fees_ants` and split over `block.miners` with the existing fee reserve (replaces the fee-free ANRC-20 and `.ant` rule and the 1,000 ANTS bridge validator fee; rejected actions pay nothing). Native, non-transferable NFT Identity records (`NftIdentity`, one per wallet, owner-signed claim, mint-neutral, no network fee) sealed after the backend verifies the one-time service payment. Activation now also skips banned and flagged accounts, as the README and whitepaper already state. Followers enforce every rule; historical blocks are unchanged (all 44,345 production blocks re-verified under 0.4.0). | new economic and consensus rule, new chain feature (exception) | Approved by owner 2026-12-02: fixed 25,000 ANTS fee, activation at a published height about one day after deployment and before the first Genesis Unlock, native L1 NFT Identity, banned and flagged accounts excluded from activation |
| 2026-12-03 | Release 0.5.0, protocol amendment 5.1 (`docs/AMENDMENT_v5.1_CREATOR_NFTS.md`, `docs/CREATOR_NFT_SPEC.md`): from block 45,000, native Creator NFTs (`anet-creator-nft-v1`, `CreatorNft` events). Owners of a sealed NFT Identity publish 1/1 artworks with a fixed 0–10 % creator royalty; owners transfer, list (fixed price in ANTS), re-price and cancel; buyers with the `.ant` eligibility (1,000 sessions and a sealed settlement) buy at the exact signed price, settled atomically on Layer 1 (seller proceeds and royalty). Every operation pays the v4.9 network fee; no platform fee. Followers replay every operation and its fee record; no change to supply, issuance, vesting, the bridge, NFT Identity or existing rules. | new chain feature (exception) | Approved by owner 2026-12-03: launch now so the market is ready before the first miners reach 1,000 sessions; buyers need 1,000 sessions, owners can always publish and list; activation about one day after deployment; unit tests, devnet and CI pass first |
| 2026-12-06 | Release 0.5.1, protocol amendment 5.2 (`docs/AMENDMENT_v5.2_VALUE_RANGE.md`): soft fork after Bitcoin block 74,638 (CVE-2010-5139). Every transaction's amount plus fee must be at most 21,000,000 ANET, at mempool admission and in every block; published at `GET /network/consensus`. The follower's supply-report counters use checked arithmetic. All 45,392 production blocks replayed under 0.5.1, producer startup validation included; none affected. No change to supply, issuance, fees or balances. | consensus hardening (soft fork) | Approved by owner 2026-12-06 ("check also the Bitcoin Block 74,638 … if this is good and strong let's implement it or do a soft fork also that will be recorded in our blockchain") |
| 2026-12-06 | Release 0.6.0, protocol amendment 5.3 (`docs/AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md`): every mainnet block from height 44,677 (chain position 44,684) must carry the producer's signature, and block 0 must be the published genesis. The rule is built into the producer (startup check; refuses to seal without the authorized key), followers, the standalone verifier and the new `--restore-from` command, so a peer can no longer strip signatures or extend a node's chain. Nodes follow mainnet unless `--expect-chain-id` names another chain. A mainnet producer refuses an empty database or a regenerated genesis configuration; `--restore-from` rebuilds a producer from the public archive in one transaction; `--print-producer-address` checks a key. Designated successor `ANET6B2ADC37F70C51AB3943CBDEF2BB85E31D8E` published with no authority: it takes over only through a recovery release that pins the last valid block. The first design, a take-over after 7 days of silence, was rejected after an independent review (it could split the chain). Also: post-quantum plan (`docs/QUANTUM_PLAN.md`), ANET Improvement Proposals (`docs/AIP.md`), ANET Core release binaries on version tags. All 45,402 production blocks replayed under 0.6.0, producer startup validation included; the devnet multinode test passes. | consensus hardening (soft fork), recovery tooling | Approved by owner 2026-12-06 ("do what is your recommended as long as we are safe", then "Fix all issues") |
| 2026-12-06 | Release 0.6.1: the producer publishes its genesis configuration (the 5,371 accounts it starts from, the same kind of data as the published genesis) at `GET /genesis/producer-config.json`; the daily chain archive includes it, and `--restore-from` installs it when the genesis path is empty, so a producer can be rebuilt from public data plus its signing key. Read-only route; no change to blocks, ledger or consensus. | operations (recovery) | Approved by owner 2026-12-06 (chose "Publish it in the daily public archive") |
| 2026-12-06 | Release 0.6.2: the explorer pages use the website's app bar (with the Marketplace link and a phone menu), the website's footer and its heading weights, and the stylesheet URL carries the node version so a release is not shown with a cached stylesheet. HTML and CSS only; no change to blocks, ledger, consensus or API data. The release binaries also carry 0.6.1's recovery changes, which had no tagged release. | UI (read-only pages) | Approved by owner 2026-12-06 ("make sure we use the same consistent UI/UX in all website") |
