# AIP-3: Followers derive the fee-recipient validator set

| Field | Value |
|---|---|
| Kind | Consensus (who receives network fees); soft fork for followers |
| Status | Owner answers to §8 recorded on 2026-12-11; activation height set on 2026-12-15. Active from block 53,000 on mainnet (ANET Core 0.9.0, §9) |
| Addresses | Finding H4 of `docs/SECURITY_MODEL.md` (§6, §7) |
| Activation | Mainnet (`anet-private-mainnet-1`): block 53,000, about 28 December 2026, about 14 days after AIP-2 (block 48,000) (§4) |
| Changes to supply, issuance, the fee or vesting | None. Who is paid stays today's published rule (§2.2), read from sealed blocks (§8, answers 1 and 2) |

## 1. Motivation

### 1.1 Who is paid today

Every fee in a block goes to the block's `miners` list. Each listed wallet gets `fee_per_miner` =
⌊`total_fees_ants` / *n*⌋ ANTS. The fee reserve (`__tpow_fee_reserve__`) gets the remainder, or every
fee when the list is empty (`distribute_fees`, `src/state.rs`). Since amendment 4.9 (height 44,650)
this is the only payment to validators: the bridge no longer pays a validator fee of its own
(`NodeState::bridge_burn_anet`). Under AIP-2 the order of the list also decides who gets the rounding
of locked fee shares (`vesting::Ledger::share_locked_fees`).

The producer copies its cached `eligible_miners` into each block (`NodeState::create_block`). The
cache comes from `compute_active_validator_set` (`src/state.rs`): wallets with at least 1,000
sessions, organic wallets first (sessions descending, then address), then the operator's bootstrap
seats until 21 organic validators exist, at most 2,100 in all. `GET /network/consensus` publishes this
rule (`deterministic_sessions_desc_then_address_asc`, `get_network_consensus`, `src/rpc.rs`). But the
result is the producer's alone:

- The seat list is the environment variable `ANET_BOOTSTRAP_VALIDATORS`, read again on every Web2
  sync (`parse_bootstrap_validators`, `src/main.rs`). It is not on chain (`docs/ANT_DOMAINS_SPEC.md`
  §8 notes the same for `.ant`).
- The cache is refreshed by Web2 syncs, oracle snapshots and seeding (`sync_activated_accounts`,
  `replace_validators`, `apply_session_oracle`, `seed_bootstrap_validators`). After a restart it is
  computed before the seat list is loaded (`NodeState::from_genesis`), and seeding refreshes it only
  when it raises a count, so until the next successful sync the seats rank as organic wallets. A
  legacy wallet migration moves session counts without refreshing it (`migrate_legacy_to_secp`).
- The producer's accounts also hold its genesis configuration, which no block contains.

### 1.2 What followers check

- `total_fees_ants` equals the transfer fees plus the `NetworkFee` records; `fee_per_miner` equals
  ⌊total / *n*⌋, or 0 without miners; every miner is a valid ANET wallet; none is listed twice
  (`Block::validate_structure`, `src/block.rs`).
- Replay credits the listed miners and the reserve (`replay_block_incremental`, `distribute_fees`),
  and native supply must be conserved (`LedgerVerifier::apply`, `src/ledger.rs`).

Nothing compares the list with a validator set. A block that pays its whole fee to a wallet that never
had a session is accepted (reproduced with a unit test against `LedgerVerifier::apply`, 0.7.1). So a
dishonest or compromised producer can pay fees to wallets of its choice.

### 1.3 What is on chain

| Input | Source | Seen by followers? |
|---|---|---|
| Session counts of eligible wallets | Web2 database, through the producer's sync (only wallets with at least 1,000 sessions, not deleted or banned: `db::load_genesis_accounts`) or a signed oracle snapshot (`apply_session_oracle`; none in §1.4) | Yes. Every block carries the full post-state of each account it changes, `sessions` included (`account_state_changes`, `NodeState::create_block`), and a `SessionActivation` receipt when a sync or oracle snapshot raises a count |
| Progress below 1,000 sessions | Web2 database | Only as a Merkle root and capped milestone events (`commit_session_progress`) |
| Bootstrap seats | `ANET_BOOTSTRAP_VALIDATORS` on the producer | No. Only their seeded counts of exactly 1,000 (`seed_bootstrap_validators`) |
| Validator heartbeats | Signed `validator_heartbeat` actions (`post_validator_heartbeat`, `src/rpc.rs`) | No. The producer keeps them in memory (`record_validator_heartbeat`) with a nonce in its database, only to show who is online (`validator_heartbeat_views`, `validator_directory`) |
| Validator votes, TPoW proofs | Block fields `validator_votes`, `tpow_proofs` | The fields exist, but `create_block` always leaves `validator_votes` empty and no block in §1.4 holds a proof |

Followers already hold every sealed count: `LedgerVerifier` keeps each account's last sealed state
(`replay_block_incremental` applies the post-states), and AIP-2 derives its 1,000-session eligibility
from the same counts (`vesting::Ledger::finish_block`). Only the seat list is missing.

### 1.4 Mainnet history

From a copy of the public chain archive (45,708 blocks, tip height 45,700, 7 December 2026):

- Heights 0 to 84 list no miners. From height 85 (27 May 2026) the producer listed the two
  founder-operated bootstrap seats, `ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44` and
  `ANETE53B24FD164529753D5B2CEA1251D616C923`, and at heights 169 to 762 a third wallet, before any of
  them had a session count in any block.
- The seats' counts, exactly 1,000 each, were sealed in block 1,861 (13 June 2026, block event
  `Consensus: Bootstrap Validators`). No other account in any block has a count above zero, no
  `SessionActivation` receipt exists yet, and no count ever decreased. The producer's genesis
  configuration (SHA-256 `9ca1f341…31d8`, `src/authority.rs`) has no account above 81 sessions.
- Every block from height 1,862 to the tip lists exactly the two seats in address order: the set
  §2.2 derives. The 1,777 earlier blocks that list miners would fail the rule.
- Fees: 9 blocks carried 10,000 ANTS, all at heights up to 4,770 (legacy fees): 4,000 ANTS to each
  seat and 2,000 to the reserve. No network fee was paid from height 44,650 to the tip.

There is no exposure yet. It starts with the first Genesis Unlock (expected 19 December 2026,
`docs/aips/aip-2-activation.md` §1): wallets begin to transfer, each transfer pays 25,000 ANTS, and
organic validators join until the seats retire at 21.

## 2. Specification

### 2.1 Definitions

- **Sealed count** *s*(*w*) for the block at height *N*: the `sessions` of wallet *w* in the
  `account_state_changes` of the latest earlier block that changes *w*, or 0 if none does. Only
  blocks count, not the producer's genesis configuration. These are the counts AIP-2 uses for locked
  transfers.
- **Bootstrap seats** *B*: a fixed list per chain, compiled into the release, as AIP-1 does for
  `EXCLUDED_WALLETS` and amendment 5.3 for the producer key (`src/authority.rs`). Mainnet: the two
  seats of §1.4. Chains without a published list (devnets) may use `ANET_BOOTSTRAP_VALIDATORS`;
  published chains ignore it. Changing a published list needs a new AIP. This is the only new data,
  and it is not a block record.
- ***H***: the activation height.

### 2.2 The validator set

For the block at height *N* ≥ *H*, *V*(*N*) is computed from the sealed counts before *N*:

1. Eligible: valid ANET wallets (`is_valid_anet_wallet`) with *s*(*w*) ≥ 1,000.
2. Organic: eligible wallets not in *B*, sorted by *s*(*w*) descending, then address ascending.
3. With at least 21 organic wallets, *V*(*N*) is the first 2,100 of them.
4. Otherwise *V*(*N*) is the organic wallets followed by the eligible seats of *B*, sorted the same
   way, at most 2,100 in all.

This is today's `compute_active_validator_set` applied to the sealed counts and *B*. Step 1 also
keeps out addresses that `Block::validate_structure` would reject.

### 2.3 Follower rules (from *H*)

- **R1. Miners.** `block.miners` must equal *V*(*N*): the same wallets in the same order, in every
  block, with or without fees.
- **R2. No silent removal.** No entry of `account_state_changes` may lower a wallet's sealed count,
  except to 0 for the `legacy` wallet of a `WalletMigration` sealed in the same block (its count
  moves to the `secp` wallet, `migrate_legacy_to_secp`; migration is disabled in production by
  `validate_production_safety_flags`, `src/main.rs`). Today no other code lowers a count: syncs,
  oracle snapshots and seeding only raise them.
- **Empty set.** If *V*(*N*) is empty, `miners` is empty, `fee_per_miner` is 0 and every fee goes to
  the fee reserve, as today. No code in 0.7.1 spends the reserve: its only debit, the Pi settlement
  top-up, was retired with H3. On mainnet *V* cannot become empty after *H*: the seats hold 1,000
  sealed sessions, which R2 keeps, and they leave only when 21 organic wallets exist.
- The existing checks (fee totals, `fee_per_miner`, valid distinct wallets, supply, AIP-2 locked
  shares) are unchanged.

A follower rejects a block that breaks R1 or R2 and stops at the last valid block, as for any other
rule.

### 2.4 Producer

When it seals a block, the producer derives `miners` from the sealed counts and *B* with the same
function, instead of using the cache, and checks R1 and R2 before signing, as it already does for
AIP-2 (`NodeState::create_block`: never seal a block followers reject). It checks them on its startup
replay too. `eligible_miners`, shown at `/validators` and `/network/discovery` and used to admit
heartbeats and TPoW proofs, becomes the same list. `/node/status` reports `ledger.aip3_height`.
Devnets set *H* with `ANET_TEST_AIP3_HEIGHT`.

### 2.5 Constants

| Constant | Value | Rationale |
|---|---|---|
| `MIN_SESSIONS_FOR_ANET` | 1,000 | Existing eligibility rule (`src/activation.rs`) |
| `MAX_VALIDATORS` | 2,100 | Existing cap (`src/activation.rs`); far above the 916 activations projected by 1 February 2027 |
| `BOOTSTRAP_SUNSET_ORGANIC_QUORUM` | 21 | Existing retirement of the seats (`src/state.rs`) |
| *B* (mainnet) | the two seats of §1.4 | Takes an environment variable out of consensus |
| *H* | mainnet: 53,000 | §4 |

No new parameter: no heartbeat window and no new cap, so the rule pays the same wallets as today.

## 3. Compatibility

**Soft fork.** R1 and R2 only narrow what followers accept. Older followers accept any list of
distinct valid wallets, so every block valid under AIP-3 is valid for them and they keep following.
No block field, event or RPC response changes, except the new `aip3_height` in `/node/status`.

AIP-3 cannot apply to the whole history (`docs/AIP.md`): 1,777 blocks before height 1,862 list
miners without sealed counts.

- **Must upgrade before *H*: the producer and the standby.** A 0.7.x producer pays a wallet in the
  same block that seals its 1,000th session, which R1 rejects (it uses counts before the block), and
  it still reads the seats from its environment.
- **Followers:** release 0.9.0 asks every follower to upgrade before block 53,000, so it enforces
  AIP-3 (and AIP-4 from 58,000). Older followers keep following but do not enforce the rule.

## 4. Activation

- **Mainnet: *H* = 53,000**, about 28 December 2026 (owner decision of 15 December 2026), compiled
  into ANET Core 0.9.0 (`ACTIVATIONS`, `src/validator_set.rs`) after the full-history replay and the
  rehearsal from 48,000 passed (§9). The same release sets AIP-4's height, 58,000.
- *H* is chosen when the owner approves, written into the implementing release, and at least one day
  after that release is live (`docs/AIP.md`).
- Not before AIP-2 (height 48,000) has been active and stable. Proposed: at least 14 days of blocks
  past 48,000, with no block rejected by an upgraded follower and no AIP-2 correction pending. One
  consensus change at a time keeps a failure easy to trace.
- The specification is sealed on Layer 1 with a `ProtocolUpdate` record.

## 5. Security

| Attack | Result |
|---|---|
| The producer pays wallets of its choice | Rejected (R1) |
| It leaves out a validator, or reorders the list to steer AIP-2 rounding | Rejected (R1) |
| It lowers a validator's sealed count to drop it | Rejected (R2) |
| It adds or swaps a bootstrap seat | Rejected: the seats are compiled into the release |
| It seals a false count of 1,000 or more for its own wallet | Not prevented: session counts come from the Web2 database and are trusted (`docs/SECURITY_MODEL.md` §6). The false seat becomes a permanent public record and shares fees equally with every validator. With fewer than 2,100 validators it removes no organic validator; above 2,100, high false counts could push real ones past the cap (§8, question 2) |
| Sybil wallets with 1,000 real sessions | Not prevented: the 1,000-session and one-device rules are enforced by the backend, not by cryptography (`docs/CONSENSUS_TRANSITION_PROPOSAL.md` §4). Each costs 1,000 six-hour sessions and earns one equal share |
| It delays sealing a wallet's 1,000th session | Not prevented: the producer runs the Web2 sync. Visible to the owner of the wallet, whose app shows 1,000 sessions while the explorer shows no seat |
| It ignores heartbeats | No effect: the rule uses no heartbeats (§7) |
| It writes post-states that credit a fee share to another account | Not prevented. Followers take each account's balance from `account_state_changes` and check that supply is conserved; they do not attribute every balance change to an operation (`docs/ANT_DOMAINS_SPEC.md` §8, `replay_block_incremental`). This gap is wider than fees (§8, question 5) |
| A stale cache or a restart makes an honest producer list the wrong set | Prevented: the producer derives the list when it seals and checks R1 first, so the chain does not stall |

## 6. Test plan

- **Unit tests** (`src/ledger.rs`, `src/state.rs`): R1 accepts *V* and rejects an extra, missing or
  reordered miner from *H*, but not below it; the block of §1.2 that pays a wallet without sessions is
  rejected; ties; the 2,100 cap; seats filling in below 21 organic wallets and retiring at 21; a seat
  below 1,000 sealed sessions does not count; an empty set pays the reserve; R2 rejects a lowered
  count and accepts a `WalletMigration`; the producer's list equals the follower's after a restart
  without the Web2 database and after a migration; its pre-seal check refuses a wrong list; random
  sealed histories give the same list on the producer and on followers.
- **Full-history replay** with the release (`docs/AIP.md`): every block passes. Rehearsals: with
  *H* = 1,862 every later mainnet block passes (§1.4 predicts it); with *H* = 85 the replay fails at
  height 85.
- **Devnet:** `scripts/devnet/multinode-test.sh`, `scripts/devnet/aip2-test.sh`, and a new
  `scripts/devnet/aip3-test.sh` in which wallets reach 1,000 sessions one by one past 21 (the seats
  fill in, then retire), the producer restarts with the Web2 database down, and a self-consistent
  rogue chain that pays a wallet of its choice (a new mode of `scripts/devnet/rogue-peer.py`) is
  rejected by an upgraded follower and accepted by a 0.7.1 follower.

## 7. Alternatives considered

- **Pay only validators with a recent signed heartbeat.** Heartbeats are not on chain. This needs a
  new sealed record, for example a `ValidatorHeartbeat` event that carries the wallet's signed
  `validator_heartbeat` authorization (wallet, nonce, chain id, signature), and the rule "eligible,
  with a heartbeat sealed in the last *W* blocks". Not proposed: the single producer chooses which
  heartbeats to seal, so it could drop any validator by ignoring it, and no follower could tell; it
  changes who is paid (today every 1,000-session wallet, mostly phones that cannot run a node,
  `docs/CONSENSUS_TRANSITION_PROPOSAL.md` §4); blocks come only when there is work (pauses of 7.8 and
  10.7 days, amendment 5.3), so *W* blocks is no fixed time; and a heartbeat every 30 seconds
  (`VALIDATOR_DEPLOYMENT_GUIDE.md` §4) from 2,100 wallets is 6 million records a day. Worth
  revisiting with rotating producers (phase 2, `docs/CONSENSUS_TRANSITION_PROPOSAL.md` §3).
- **Count `SessionActivation` receipts instead of post-states.** Same result for organic wallets, but
  the seats have no receipt, so it would retire them at *H* (§8, question 1).
- **Seal the derived list in a new block field.** Adds nothing: followers already hold the inputs.
- **Let the producer seal the seat list on chain.** It could then add seats. A compiled list changes
  only through a release and an AIP.
- **Keep the producer's choice and only monitor it.** Leaves H4 open.

## 8. Questions for the owner, and answers

The owner answered on 2026-12-11; the implementation (§9) follows the answers.

1. **Bootstrap seats.** Keep today's rule (proposed: the two founder seats share fees until 21
   organic validators exist), or retire them at *H*, so fees go only to organic validators, and to
   the fee reserve while there are none?
   *Answer: keep today's rule.* The two compiled mainnet seats share fees until 21 organic
   validators exist.
2. **Ranking above 2,100.** Keep sessions descending (published today), or rank by seniority (the
   block in which a wallet's sealed count first reached 1,000)? Seniority stops false high counts from
   pushing real validators out. It matters only above 2,100 validators.
   *Answer: keep sessions descending*, then address ascending.
3. **Permanent seats.** With R2 no block can lower a count, so a wallet banned after reaching 1,000
   sessions keeps its seat, as today (no code lowers a count). Acceptable, or should a later AIP add
   an explicit, sealed removal?
   *Answer: acceptable.* This AIP removes no seat.
4. **Timing.** Should *H* come before the 21st organic validator (projected between 1 and 15 January
   2027, `docs/aips/aip-2-activation.md` §1), so that followers enforce the retirement of the seats?
   *Answer: no activation height now.* Per §4, *H* comes at least 14 days after AIP-2 (height
   48,000) is active and stable, so the implementing release sets none and AIP-3 stays inactive on
   mainnet, as AIP-2 was in 0.6.9. Devnets set it with `ANET_TEST_AIP3_HEIGHT`; `/node/status`
   reports `ledger.aip3_height`, `null` while no height is set.
   *Height set on 2026-12-15:* block 53,000, about 28 December 2026, in ANET Core 0.9.0, after the
   full mainnet-history replay passed (§9).
5. **Balance attribution.** Should a separate AIP make followers attribute every balance change to an
   operation (§5)? Without it, AIP-3 fixes who must be paid, not who is credited.
   *Answer: yes, as a separate AIP* (AIP-4, finding H5), not part of AIP-3.

## 9. Implementation status

Implemented in ANET Core behind an activation height, released inactive in 0.7.3. ANET Core 0.9.0
sets mainnet's height, 53,000 (`ACTIVATIONS`): until that block every block, response and page is
unchanged, except `aip3_height` (53000) in a follower's `/node/status`. A devnet enables it with
`ANET_TEST_AIP3_HEIGHT`, which mainnet ignores. Code: `src/validator_set.rs` (the set, R1, R2, the
compiled seats and the activation height), with narrow hooks in `src/ledger.rs` (followers,
`--restore-from`), `src/state.rs` (producer) and `src/main.rs` (seat list).

- **Seats.** *B* is compiled per chain (`BOOTSTRAP_SEATS`); mainnet's is the two seats of §1.4. A
  chain with a compiled list, an AIP-3 height or a published amendment ignores
  `ANET_BOOTSTRAP_VALIDATORS` from this release on, before *H* too: the producer reads its seats from
  the release. On mainnet this changes nothing: the compiled list is the producer's current setting
  (`/validators` labels both seats bootstrap) and the list every block since 1,862 carries. On a
  devnet every node reads `ANET_BOOTSTRAP_VALIDATORS`, followers included, and they must agree.
- **From *H*.** The first block at or above *H* turns the rules on for every later block, whatever
  height it is labeled with (heights are labels; mainnet's early history has out-of-order ones), as
  AIP-2 does. R2 lets an entry fall only to exactly 0, and only for a wallet named `legacy` by a
  `WalletMigration` event of the same block; that event is sealed whenever AIP-2 or AIP-3 governs
  the next block (before, only with AIP-2). It is unsigned, like the migration itself, so the
  producer is trusted for it (the route is disabled in production).
- **Producer.** From *H*, `create_block` takes `miners` from the sealed counts (never from the cache)
  and checks R1 and R2 before signing; startup replays every stored block through the same checks;
  `eligible_miners` (`/validators`, `/network/discovery`, heartbeat and TPoW admission) is the set of
  the next block. Below *H* nothing changes.
- **Tests.** Unit tests in `src/validator_set.rs`: R1 from *H* and not below (extra, missing and
  reordered miners), the block of §1.2, ties, the 2,100 cap, seats filling in and retiring, a seat
  below 1,000, the empty set and the reserve, R2 and the migration exception, the producer's list
  after a restart without the Web2 database and after a migration, the pre-seal check and the startup
  replay, random sealed histories on the producer and on followers, mainnet's compiled seats and
  height. `scripts/devnet/aip3-test.sh` runs the devnet of §6 (`rogue-peer.py pay` serves the
  rogue chain) and passes 11/11, also with the 0.7.1 release binary as the old-rules follower;
  `multinode-test.sh` passes 97/97 and `aip2-test.sh` 35/35.
- **Full-history replay** of the public archive (46,943 blocks, tip height 46,935): every block
  passes with AIP-3 inactive. Rehearsals with a test-only height (`ANET_REHEARSE_AIP3_HEIGHT`, read
  only by the replay test): with *H* = 1,862 every later block passes; with *H* = 85 the replay
  stops at height 85 (position 87), whose miners are the two seats before any count was sealed.
- **0.9.0, with mainnet's height** (the chain up to 14 December 2026, 23:12 UTC: 48,439 blocks, tip
  height 48,431):
  every block passes with AIP-3 at 53,000 and AIP-4 at 58,000, and so does the rehearsal from
  48,000, AIP-2's height.

Not done: the `ProtocolUpdate` record (§4).
