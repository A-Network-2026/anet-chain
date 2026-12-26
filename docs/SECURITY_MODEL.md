# Security model: double spending, replay, cloning and finality

What protects ANET balances today, who is trusted for what, and what an exchange or node operator
should rely on. Status: release 0.9.0. Release 0.7.0 added the follower hardening H1 and H2
(deployed 10 December 2026); 0.7.1 retires the unsigned system transactions of H3 and publishes the
AIP-2 activation height (48,000), active since 13 December 2026. AIP-3 (H4) and AIP-4 (H5) were
released inactive in 0.7.3; release 0.9.0 sets their mainnet heights, 53,000 and 58,000. Rules that
are implemented but not yet active on mainnet are marked. Later releases (0.10.0 to 0.11.1) add AIP-5,
AIP-7 and AIP-8 ([aips/](aips/)), which this document does not yet cover.

## 1. Who does what

- **One producer**, run by the founders, orders transactions and seals and signs every block
  (signature required on mainnet from height 44,677; `docs/AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md`).
- **Followers** (`--follow-peer`) and the one-shot verifier (`--verify-peer`) re-verify every block
  from the published genesis and keep their own copy. They never accept a block that breaks the
  rules below, whoever produced it.
- Followers do not order transactions and do not accept new transactions: settlement needs the
  producer. That is the main remaining centralization (`docs/CONSENSUS_TRANSITION_PROPOSAL.md`).

## 2. Double spending

| Protection | Producer (admission and sealing) | Every follower |
|---|---|---|
| Signature by the sender's key over the whole transfer (sender, recipient, amount, fee, nonce, time, chain id, payload) | yes | yes |
| Nonce: each sender's transfers carry 1, 2, 3, … with no gaps or repeats | yes, under one state lock, counting queued transfers | yes (H1, 8 Dec 2026) |
| Balance covers amount plus fee, counting the sender's queued transfers | yes | yes (ledger replay rejects any overdraft) |
| No amount plus fee above 21,000,000 ANET (amendment 5.2) | yes | yes |
| Vesting: coins still locked move only as AIP-2 allows (active since height 48,000) | yes | yes |
| Supply: native ANET grows only through sealed mining activation, never above 21,000,000 ANET | yes | yes |

Concurrency: the producer admits transfers one at a time under a single write lock and counts
the debits already queued, so two transfers that together overspend cannot both enter. A queued
transfer whose funds were spent by another operation before sealing is dropped, never sealed. One
that only a credit of the same block funds (an activation credit, swap proceeds, a sale) stays
queued and is sealed in the next block, because followers apply a block's transfers to the
balances before it (unreleased fix; 0.7.2 seals it and followers reject the block,
[AIP-4](aips/aip-4.md) §3).

Every wallet gets the same protection, whatever its session count: the 1,000-session rule decides
who may receive mined coins, not whether a signature or a nonce is valid.

## 3. Replay

- **Same chain:** a transfer is valid once. Its nonce must be the sender's next one; resending
  the same signed transfer fails at the producer, and a block that includes it twice, or skips or
  reuses a nonce, is rejected by followers (H1).
- **Other chains:** the chain id is part of what the sender signs, and both the producer and every
  follower reject a transaction whose chain id is not their own (`validate_signed_for_chain`). A
  transfer signed on a devnet or testnet cannot be replayed on mainnet, or the reverse.
- **Signed actions** (DEX, ANRC-20, `.ant`, Creator NFTs, NFT Identity): each has its own nonce per
  wallet and action, checked by the producer and by followers (DEX, wrap, unwrap and export requests:
  by followers from block 58,000, AIP-4; before that, by the producer only).
- **Signature malleability:** a transaction's id is the hash of what was signed, not of the
  signature, and the nonce is single-use, so a re-encoded signature cannot create a second valid
  transfer.

## 4. Copied chains (cloning)

Anyone may copy and verify the chain; that is the point. A copy cannot create ANET on mainnet:

- the genesis block must be the published one (hash `24f8723f…9d49b`), and followers start only from
  it (`--expect-chain-id anet-private-mainnet-1`, the default);
- every block from height 44,677 must carry the producer's signature; a copy extended by anyone
  else fails at its first new block;
- every transaction is bound to the chain id;
- supply is recomputed by each follower from the blocks themselves.

A fork or imitation network with copied history is a different chain. Wallets and exchanges must
identify mainnet by chain id and genesis hash, not by the ticker or the name.

## 5. Finality and conflicting histories

- There are no reorganizations. A follower extends only its own verified tip. A peer that serves a
  different block at a position the follower already has is reported as `divergent` and ignored.
- With one producer, a block is final once the producer has signed it and your follower has
  verified it, **unless** the producer signs two different blocks at the same height
  (equivocation, e.g. after its key is stolen). Followers that saw different blocks would then
  disagree, and recovery is a release that pins the last valid block and hands signing to the
  published successor key (amendment 5.3). No confirmation count changes this.
- Detection: the chain monitor (`docs/MONITORING.md`) compares the tips of the public nodes every
  hour and fails on conflicting blocks; each node operator can compare with other nodes too.

## 6. What followers cannot check (the producer is trusted for these)

Followers check these records against published caps and rules, but cannot see the data behind
them. A dishonest or compromised producer could misuse them within those caps.

| Record | What followers check | What they must trust |
|---|---|---|
| Mining activation credits (`SessionActivation`) | 1,000 sessions claimed, credit ≤ sessions × reward, supply cap, one schedule | the session counts from the Web2 database (a session Merkle root is published at `/sessions/root`) |
| Activation clawbacks | the coins leave supply; once AIP-4 is active, only from a wallet below 1,000 sessions and exactly its activated ANTS | that the wallet really lost eligibility |
| NFT Identity records | one per wallet, owner-signed claim | that the off-chain payment happened |
| Fee recipients (`miners`) | amounts and split; from the AIP-3 height (53,000), that the list is exactly the set derived from the session counts sealed in earlier blocks and the compiled bootstrap seats | until that height, that the list is the real validator set (H4); after it, only the session counts (first row) |
| Per-account balances (`account_state_changes`) | every signed payment is authorized for its exact amount, no signed transfer overdraws, escrow is backed, supply is conserved; once AIP-4 is active, every change of a balance, a DEX pool, WANET or a pooled token is the effect of one of the block's records, recomputed by the follower (H5) | that every other balance change comes from an operation, until AIP-4 is active (height 58,000); then only what the other rows list, since DEX, wrap, unwrap and export records also carry the wallet's signed request, which followers check (`docs/aips/aip-4.md` R6) |
| Migration sweeps (`migration_sweep`, unsigned, admin-gated) | balance and supply | that the legacy and new wallets belong to the same person. Retired in 0.7.1 (H3): refused from height 48,000 |
| Pi settlement markers (`pi_settlement`, 1 ANTS + fee, unsigned) | balance and supply | that a Pi payment happened. Retired in 0.7.1 (H3): refused from height 48,000 |
| Bridge credits | rejected after the issuance checkpoint (H2): the bridge is one-way | — |

Mainnet history (46,046 blocks on 8 December 2026) contains no bridge credit or Pi settlement, and
its only unsigned transfers are before the issuance checkpoint (block position 4,777).

## 7. Hardening: done and proposed

| Id | Rule | Status |
|---|---|---|
| H1 | Followers require sequential transfer nonces (the producer's own rule) | in 0.7.0 (deployed 10 Dec 2026); every mainnet block passes |
| H2 | Followers reject bridge credits after the issuance checkpoint (one-way bridge) | in 0.7.0 (deployed 10 Dec 2026); no mainnet block affected |
| H3 | Migration sweeps and Pi settlement markers: retire them | in 0.7.1: the producer no longer creates them (both routes answer 410); followers refuse them from height 48,000. History: 4 sweeps (heights 4,768 to 4,770), no Pi settlement |
| H4 | Followers derive the validator set from on-chain session counts and check `miners` against it | [AIP-3](aips/aip-3.md), released inactive in 0.7.3; active from height 53,000 (release 0.9.0). Every mainnet block passes; rehearsals from heights 1,862 and 48,000 pass |
| H5 | Followers attribute every balance change in `account_state_changes` to an operation (transfer, fee share, activation, DEX, escrow) and reject any other | [AIP-4](aips/aip-4.md), released inactive in 0.7.3; active from height 58,000 (release 0.9.0), DEX, wrap, unwrap and export records carrying the wallet's signed request (R6). Mainnet rehearsal (14 December 2026): every block from height 48,405 passes; the 17 earlier blocks that fail are legacy issuance, DEX records without amounts or signed requests and unsigned token records |
| T1 | AIP-2 blocks dated more than 2 hours ahead of a follower's clock wait until the clock catches up | active with AIP-2 (from height 48,000) |

## 8. For exchanges

Run your own follower, credit deposits only from blocks it has verified (never from a mempool,
the producer's API or a block explorer alone), and for large amounts check that at least one other
independent node reports the same block at that height. Integration details:
`docs/EXCHANGE_INTEGRATION_KIT.md`.
