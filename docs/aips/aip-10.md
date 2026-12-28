# AIP-10: AIP-5 claim deadline checked by every node (draft)

| Field | Value |
|---|---|
| Kind | Consensus (block validity), a tightening: it rejects only blocks that an honest ANET Core 0.12.3 producer never makes |
| Status | **Draft, not approved, not implemented.** Recommended by the final P2P security review of 28 December 2026 (`rmp-site/engineering/P2P_FINAL_READINESS_REPORT.md`, findings H1 and M1). It needs the owner's approval, a release and an activation height |
| Activation | To be decided. No AIP-5 claim exists on mainnet before block 60,000, so any height at or after it applies the rule to every claim the chain will ever seal after that height |
| Changes to supply, issuance, fees, vesting or approved heights | None |
| Interim | ANET Core 0.12.3 applies the same rule as producer policy (`htlc::LATE_CLAIM_SECONDS`) |

## 1. Motivation

An AIP-5 lock may carry a signed deadline *D*. A Network's website signs *D* = *T* − 12 h, where *T* is the timelock
of the buyer's payment on BNB Chain, so a seller whose lock is claimed has at least 12 hours to collect.

Today two parts of this are producer policy, not consensus:
- **Accepting a claim.** The producer refuses a claim at or after *D* (`htlc::check_deadline`, AIP-5 §2.5).
- **Sealing a claim.** From 0.12.3, the producer never seals a claim 300 s or more past *D*. Before that, one that
  stalled while staying up sealed accepted claims whenever it resumed.

Followers check neither rule. A claim sealed long after *D* is accepted by every node, even though it can come after
*T*. In that case the buyer can refund on BNB Chain and also receive the ANET (L1), and the seller loses. An honest
producer is bound by 0.12.3; a dishonest or compromised one is bound by nothing.

## 2. Specification

From the activation height *H*, a block at height ≥ *H* is invalid if it seals an `HtlcClaimed` event for a lock with
a deadline *D* and the block's `epoch_end` is at or after *D* + 300 s.

- Locks without a deadline are unaffected.
- `epoch_end` is the block's own signed timestamp. The rule uses nothing outside the chain, so every node, syncing
  now or years later, reaches the same verdict.
- 300 s is the grace of 0.12.3: blocks seal within seconds of a claim (2-second epochs on mainnet). A claim the
  producer accepted shortly before *D* therefore always seals in time, and no user can force a rejected block.
- The producer's policy matches the rule: a producer that would seal a late claim exits instead (0.12.3), so its
  next block, after the restart, no longer contains the claim.
- Followers that did not upgrade still accept every block that upgraded nodes accept, because the rule only removes
  blocks. They would also accept a block that upgraded nodes reject, which an honest producer never makes.

## 3. What it does not solve: backdated blocks

Nodes already require:
- `epoch_end` after `epoch_start`;
- each block to start no earlier than the previous block's `epoch_end`;
- (AIP-2) no block more than 2 hours ahead of the verifying node's clock.

There is **no lower bound against real time**, because a node syncing old blocks cannot use its clock for that.
After a stall that began before *D*, a dishonest producer could date the next block just after the previous one,
before *D* + 300 s, and seal a late claim inside it. Every node would accept it. What the rule changes:
- An honest but faulty producer can no longer seal a late claim. This also covers bugs after 0.12.3 and operators
  who resume a stalled producer.
- A dishonest producer must **backdate a block** to do it. A backdated block stays public in the chain, and a live
  follower can raise an alarm, outside consensus, when a block arrives dated far behind its own clock.

Fully binding a dishonest producer needs either:
- block production that does not depend on one operator (AIP-3 validators, more than one independent producer); or
- an external time anchor, such as committing to a recent BNB Chain block. That brings another chain into Layer 1
  validity and is not proposed here.

## 4. Implementation sketch (not written)

- `src/htlc.rs`: `ACTIVATIONS` entry for AIP-10; `check_claim_sealed_in_time(lock, block_epoch_end)` reusing
  `claim_too_late` with the block's `epoch_end`.
- `src/ledger.rs`: on each `HtlcClaimed` event of a block at or above *H*, look up the lock's deadline and reject the
  block when the check fails.
- Tests:
  - a claim sealed at *D* + 299 s passes;
  - one at *D* + 300 s is rejected;
  - a lock without a deadline is never rejected;
  - nothing changes below *H*;
  - the 0.12.3 producer never produces a rejected block (devnet drill: pause past *D* + 300 s, resume).
- Release notes must ask every follower operator to upgrade before *H*. Followers on older versions keep following
  (§2).

## 5. Alternatives considered

- **Only producer policy (0.12.3).** This is the current state. It binds an honest producer only.
- **A shorter expiry height *E*.** *E* is counted in blocks, so it binds every node, but it does not advance while
  the producer is stopped. It cannot bound the time between *D* and the seal.
- **Followers rejecting blocks dated far behind their clock.** This cannot be consensus: a node syncing later would
  reject blocks that live nodes accepted. It is useful only as a monitoring alarm (§3).

## 6. Approval checklist

1. Owner approval of this AIP and of an activation height.
2. Implementation and tests as in §4, with review.
3. A release, published with checksums; the standby and the producer upgraded first, then followers notified.
4. Public notice on a-network.net/p2p/ and in the release notes before the activation height.
