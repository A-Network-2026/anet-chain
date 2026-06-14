# A-Network Whitepaper Update

## Decentralization, Phase 0 + Phase 2 — June 7, 2026

**Version**: v3.2 (supersedes v3.1 of 2026-06-05)
**Effective Date**: June 7, 2026
**Status**: PRODUCTION (code) — auditable sync surface live; signed session
oracle shipped and dormant until an oracle address is configured

> This update documents the first concrete steps toward making the L1
> independently verifiable and toward making the Web2 → consensus boundary
> auditable instead of implicitly trusted. It introduces a read-only chain
> verifier (Phase 0) and a signed Web2 session oracle (Phase 2). No monetary
> or staking mechanics are introduced — price discovery remains an L2 concern,
> consistent with the deferred-economics plan. All protocol constants below
> are quoted directly from the running source.

---

## Executive Summary

Since v3.1, the focus has been **auditability and consistency**: letting any
third party independently verify the chain's history, and replacing the blind
trust of raw Web2 session counts with a signed, replayable snapshot that the
chain verifies cryptographically.

- ✅ **Auditable sync surface**: `GET /sync/head` + paginated `GET /blocks?from=&to=`
- ✅ **Standalone chain verifier**: read-only, no database — re-checks the
  hash-chain, block structure, and every transaction signature against a peer
- ✅ **Single eligibility rule**: one source-of-truth predicate
  (`is_session_eligible`) shared by validator computation and the oracle
- ✅ **Signed Web2 session oracle**: `SignedSessionSnapshot` + verification
  (chain-id, signer identity, freshness, secp256k1 recovery)
- ✅ **Monotonic application**: verified session counts can only ever rise, so
  a replayed or stale snapshot is a no-op, never a demotion
- ✅ **Opt-in by design**: the oracle ingestion endpoint is disabled (HTTP 503)
  until `ANET_WEB2_ORACLE_ADDRESS` is set — fully backward-compatible

---

## Protocol Constants (source of truth)

| Constant | Value | Source |
|----------|-------|--------|
| ANTS per session | 4,882,812 | `activation.rs` `ANTS_PER_SESSION` |
| Min sessions for L1 activation | 1,000 | `activation.rs` `MIN_SESSIONS_FOR_ANET` |
| Max validators | 2,100 | `activation.rs` `MAX_VALIDATORS` |
| Eligibility predicate | `sessions >= 1,000` | `activation.rs` `is_session_eligible` |
| Block sync page max | 256 blocks | `rpc.rs` `BLOCK_SYNC_PAGE_MAX` |
| Verifier page size | 256 blocks | `sync.rs` `VERIFY_PAGE` |
| Oracle snapshot max age (default) | 900 s | `rpc.rs` `oracle_max_age_seconds` (env `ANET_ORACLE_MAX_AGE_SECONDS`) |
| Verifier poll interval (default) | 60 s | `main.rs` `verify_interval_seconds` (env `ANET_VERIFY_INTERVAL_SECONDS`) |

---

## 1. Auditable Sync Surface (Phase 0)

**Status**: ✅ PRODUCTION
**Code**: `rpc.rs` (`/sync/head`, `/blocks?from=&to=`), `state.rs`
(`sync_head`, `blocks_in_range`)

The chain now exposes the minimum surface required for an outside party to pull
and verify history without privileged access:

- **`GET /sync/head`** returns a compact `SyncHead`:
  `{ chain_id, genesis_hash, tip_height, tip_hash, block_count }`.
- **`GET /blocks?from=<h>&to=<h>`** returns a height-bounded range of blocks,
  capped at `BLOCK_SYNC_PAGE_MAX` (256) per request so a follower can paginate
  the full chain deterministically.

These endpoints are **additive and read-only**; existing routes are unchanged.

---

## 2. Standalone Chain Verifier (Phase 0)

**Status**: ✅ PRODUCTION
**Code**: `sync.rs` (`verify_against_peer`, `run_verifier`),
`main.rs` (`--verify-peer` CLI)

A new module runs as a **database-free, read-only auditor**. Pointed at any
peer, it:

1. Pulls `/sync/head` and confirms the advertised `chain_id` matches expectation.
2. Paginates `/blocks?from=&to=` across the whole chain (256 at a time).
3. For each block, re-checks:
   - **hash-chain linkage** — every block's `previous_hash` matches the prior
     block's hash;
   - **block hash validity** — the recomputed canonical hash matches;
   - **structural validity** — block shape and invariants;
   - **per-transaction signatures** — each signed transaction recovers to its
     claimed sender for this chain.

Run it once or as a periodic watcher:

```
anet-private-mainnet --verify-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 [--verify-once]
```

CLI flags are handled **before** node startup, so the verifier needs no genesis
file, no database, and no keys. `ANET_VERIFY_INTERVAL_SECONDS` (default 60)
controls the polling cadence when not run with `--verify-once`.

---

## 3. One Eligibility Rule (Consistency)

**Status**: ✅ PRODUCTION
**Code**: `activation.rs` `is_session_eligible`

Eligibility for the validator set is now expressed in exactly **one** predicate:

```rust
pub fn is_session_eligible(sessions: u64) -> bool {
    sessions >= MIN_SESSIONS_FOR_ANET // 1,000
}
```

The validator-computation paths in `state.rs`
(`compute_validators_from_accounts`, `compute_active_validator_set`) and the
oracle module all call this single function. This removes the risk of the
chain and the Web2 backend silently drifting apart on what "eligible" means —
they must mirror the identical rule.

---

## 4. Signed Web2 Session Oracle (Phase 2)

**Status**: ✅ SHIPPED (dormant until configured)
**Code**: `oracle.rs` (`SignedSessionSnapshot`, `verify_session_snapshot`),
`state.rs::apply_session_oracle`, `rpc.rs` (`POST /oracle/session-snapshot`)

### Why it exists

Account session counts are credited from the shared Web2 backend. Historically
that edge was trusted implicitly. The oracle turns it into a **signed,
independently verifiable** statement: the Web2 backend publishes a snapshot
signed by a known key, and the chain (and anyone else) verifies it
cryptographically before it has any effect.

### The signed snapshot

```
SignedSessionSnapshot {
  chain_id,                 // must equal this chain
  as_of_ms,                 // producer timestamp (freshness)
  entries: [{ wallet, sessions }, ...],
  signer,                   // claimed oracle address
  signature                 // 65-byte recoverable secp256k1 (r||s||v) hex
}
```

The signed message is a **canonical, order-independent preimage**:

```
session-oracle-v1|<chain_id>|<as_of_ms>|<WALLET:SESSIONS,WALLET:SESSIONS,...>
```

Entries are sorted by wallet ascending before hashing, so two snapshots with
the same content but different array order produce the **same** signature
target — there is exactly one valid signature per logical snapshot.

### Verification (`verify_session_snapshot`)

The chain accepts a snapshot only if **all** hold:

1. `chain_id` matches this chain;
2. the signature recovers to the configured oracle address
   (`signer == ANET_WEB2_ORACLE_ADDRESS`);
3. the snapshot is fresh (`as_of_ms` within `ANET_ORACLE_MAX_AGE_SECONDS`,
   default 900s; set 0 to disable);
4. every wallet is a valid ANET address;
5. the secp256k1 recovery succeeds with a low-S signature.

### Application (`apply_session_oracle`)

Verified session counts are applied **monotonically** — a wallet's count is
never lowered by a snapshot. The validator set is then re-derived from on-chain
account state via the same `is_session_eligible` rule. Consequences:

- a **replayed** or **out-of-order** snapshot can only ever be a no-op;
- the Web2 backend supplies the *input*, but the **chain alone** decides
  eligibility from on-chain state.

### Ingestion endpoint

**`POST /oracle/session-snapshot`** — the signature **is** the authorization;
no admin key is required. The endpoint is gated by `ANET_WEB2_ORACLE_ADDRESS`:

- **unset** → returns HTTP 503 (oracle disabled) — this is the default, so the
  live node behaves exactly as before;
- **set** → verifies the snapshot against that address, applies it, and returns
  `{ status, accounts_updated, eligible_validators }`.

---

## 5. Security & Invariants

- **No new trust**: the oracle *reduces* trust — the Web2 → chain edge moves
  from implicit to cryptographically verified and publicly replayable.
- **Replay-safe**: monotonic application + freshness window mean stale or
  duplicated snapshots cannot demote validators or rewrite state.
- **Tamper-evident**: any change to a wallet, a session count, the chain-id, or
  the timestamp invalidates the signature.
- **Backward-compatible**: every new endpoint is additive; the oracle is
  dormant (503) until an operator explicitly publishes an oracle address.
- **Auditable**: the verifier reproduces, from outside, exactly the checks the
  node performs — chain integrity is no longer a claim, it is reproducible.

---

## 6. What's Next (Roadmap)

1. **Web2 signer**: implement the matching snapshot builder/signer in the Web2
   backend, using the identical `>= 1,000` eligibility rule, and POST signed
   snapshots to `/oracle/session-snapshot`.
2. **Configure the oracle**: publish `ANET_WEB2_ORACLE_ADDRESS` and enable the
   endpoint on the canonical node.
3. **Phase 1 — on-chain activation**: record activation/session events in
   blocks so a follower can rebuild full account state from block history alone,
   removing the remaining Web2 trust entirely.
4. **Phase 3 — multi-producer**: producer-signed blocks and a path beyond the
   single on-demand block producer.
5. **Phase 4 — economics/PoS**: deferred; price discovery stays on L2. PoS would
   later swap only the validator *weight* function and add slashing, leaving the
   eligibility/weight split intact.

---

## Changelog vs v3.1

- **Added**: `/sync/head` + `/blocks?from=&to=` range mode; standalone
  read-only chain verifier (`sync.rs`) with `--verify-peer` CLI; single
  `is_session_eligible` rule; signed session oracle (`oracle.rs`) with canonical
  order-independent preimage and full verification; monotonic
  `apply_session_oracle`; opt-in `POST /oracle/session-snapshot` endpoint.
- **Unchanged**: no monetary/staking mechanics; existing routes and behavior;
  on-demand single block production.
- **Constants**: all new figures quoted from the running source.
