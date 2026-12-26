# Multi-validator consensus: transition proposal and security analysis

| Field | Value |
|---|---|
| Status | Proposal, 2026-12-08. **Not implemented.** The public testnet `anet-testnet-1` now runs with a single producer, like mainnet; none of the phases below runs on it |
| Requires before any activation | An isolated testnet with Byzantine fault tests, an independent security review, an AIP with an activation height, owner approval and community review |
| Changes to supply, issuance, fees or vesting | None |

## 1. Where the network is today

| Function | Today | Verified by others? |
|---|---|---|
| Ordering and sealing blocks | One producer run by the founders, key `ANET42B8…B0`; a published successor key, kept offline, gains authority only through a recovery release (amendment 5.3) | Followers verify every block, signature, balance and the supply cap |
| Accepting transactions | Only the producer (`POST /transactions`); followers are read-only | — |
| Fork choice and finality | None: one signed chain; a conflicting block is reported as `divergent`, never adopted | Yes |
| Validator seats | Wallets with ≥ 1,000 sessions (top 2,100) receive equal fee shares. They do not sign or vote; every block's `validator_votes` is empty | — |
| Mining issuance inputs | Session counts from the founders' Web2 backend, sealed as activation receipts | Receipts and caps yes; the sessions themselves no |
| Eligibility and vesting at admission | Producer policy | No (see AIP-2) |
| Peer discovery | Configured peers plus `/network/seeds`; all public seeds are founder-operated | — |

Independent physical nodes (a MacBook and a Windows PC) re-verified the full chain, stayed in sync
through each other's outages, and bootstrapped a new node with every founder endpoint unreachable.
That proves independent **verification**, not independent **block production**: if the producer
stops, the chain stops until the founders or the successor key bring it back.

## 2. Goals

1. Blocks keep coming if any single operator, including the founders, disappears.
2. No two conflicting blocks are ever final.
3. No single party can censor transactions.
4. Mining stays Time-Based Proof-of-Work: issuance only through sealed activation of completed
   sessions, under the same caps.

## 3. Proposed path

### Phase 0: no consensus change (can start now)

- Source and CI-built release binaries with SHA-256 checksums are public (since 2026-12-08); still to do: code-signed, reproducible builds.
- More independent followers and seeds run by people other than the founders, on different
  networks and continents. The first seed outside founder hosting is the owner's Windows node,
  `https://anet-i5.tailaadc35.ts.net` (Tailscale Funnel, read-only).
- Followers that relay `POST /transactions` to the producer, so wallets do not depend on one
  founder endpoint to submit.

### Phase 1: finality attestations (soft fork, testnet first)

A committee of independent operators, each with a follower and an attestation key, signs
`(chain_id, position, block_hash)` for every block it verified. Followers show a block as
*attested* when *k* of *N* signatures exist. This detects a producer that signs two different blocks
at one position, but does not keep the chain alive without the producer.

### Phase 2: BFT block production (hard fork, testnet only until reviewed)

- A published validator set of *n* ≥ 4 operators (target 7), each identified by a secp256k1 key
  sealed on-chain. The set changes only through a sealed transaction signed by 2*f*+1 current
  validators, effective after a delay of at least one day.
- Proposers rotate by position. Two voting rounds (prevote, precommit) as in Tendermint; a block is
  final with precommits from 2*f*+1 validators, where *n* ≥ 3*f*+1.
- Followers verify the quorum certificate on every block, in addition to all current checks.
- Fees keep going to all 1,000-session miners as today; consensus seats are a separate, small set.

### Phase 3: decentralized issuance inputs (research)

Even with many validators, activation depends on session counts from one backend. Options: device-
signed session receipts aggregated into the per-block `SessionProgressRoot`, and several
independent attesters that must agree (*k* of *m*) before a receipt counts. Until this exists, the
issuance input remains a founder dependency and must be described as one.

## 4. Why not all 1,000-session miners as validators

- **Sybil resistance.** The 1,000-session rule and one-device-one-account checks are enforced by the
  Web2 backend, not by cryptography; consensus weight cannot rest on them.
- **Scale.** BFT with thousands of voters needs aggregate signatures and a gossip network that do
  not exist yet.
- **Availability.** Miners use phones, which cannot run always-on validators.

## 5. Security analysis (Phase 2)

| Threat | Analysis |
|---|---|
| Up to *f* Byzantine validators | Safety and liveness hold when *n* ≥ 3*f*+1 (4 validators tolerate 1, 7 tolerate 2) |
| More than *f* Byzantine | Safety can fail; mitigated by operator independence (jurisdiction, hosting, people) and Phase 1 attestations as an alarm |
| Network partition | The minority side halts instead of forking; liveness returns when > 2/3 can communicate |
| Equivocation (two blocks at one position) | Two signatures are self-contained evidence; sealed evidence removes the validator. ANET has no staking, so there is nothing to slash; whether to add a bond is an open question |
| Long-range rewrite with old keys | New nodes check the genesis hash and the sealed validator-set history; releases publish checkpoints |
| Key compromise | Keys in HSMs or offline signers; rotation by sealed transaction; up to *f* compromised keys are tolerated |
| Proposer censorship | Proposers rotate every position; a transaction refused by one is included by the next |
| Eclipse of a follower | Each follower should use at least three peers run by different operators; quorum certificates cannot be forged by an eclipsing peer |
| Denial of service | Validators talk to each other directly; public RPC runs on separate followers with rate limits |
| Migration (hard fork) | Activation at a published height after a release; the current producer's last block becomes the BFT genesis checkpoint |

## 6. Testnet plan and acceptance criteria

1. Four validators on separate machines and networks (for example the MacBook, the Windows PC, a
   cloud host and a community volunteer), plus two followers.
2. Tests: one validator crashed; one equivocating; a 2–2 partition and its healing; message delays
   up to 30 s; validator-set rotation; replay of the full mainnet history before the switch.
3. Pass criteria: no conflicting final blocks in any test; finality within 3 rounds without
   faults; followers reject blocks without a valid quorum certificate; an independent reviewer signs
   off.

## 7. What would still be centralized after Phase 2

- Session counts behind issuance (Phase 3).
- The mining app and its backend.
- Choosing validators, until a community governance process exists.

Bitcoin-equivalent founder independence should not be claimed until Phases 2 and 3 are live and
evidence shows the network continuing without any founder-operated service.
