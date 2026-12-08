# A Network Validator Deployment Guide

> **Status, December 2026.** Section 0 (follower node) is current. The later sections describe running a block *producer*, which needs the operator's database and signing key; A Network has one producer and validator seats do not sign blocks. Their scripts (`bootstrap-validator.sh`, `recover-node.sh`, `docker-compose.decentralized.yml`) were removed. To run an independent node, follow `docs/NODE_OPERATOR_GUIDE.md` and the install packages in `packaging/`. Multi-validator consensus is a proposal (`docs/CONSENSUS_TRANSITION_PROPOSAL.md`), not live.

## 0. Run a Follower Node (anyone, including phone via Termux)

A **follower node** is the simplest way to participate: it performs Bitcoin-style
Initial Block Download — syncing the chain from block 0, re-verifying every block
with the same rules the producer uses, and storing the verified chain in a local
embedded database. It needs **no PostgreSQL and no genesis seed**, so the same
binary runs on a server, a laptop, or a phone under **Termux**.

A follower **only verifies and follows** the one canonical chain — it never
produces blocks, so it cannot fork or split the chain. Running more followers
simply replicates the chain's data to more devices and makes it more
independently verified. If the device goes offline the follower pauses and
resumes from its last verified height when connectivity returns (like Bitcoin).

```bash
# Continuously follow the live chain into a local replica:
anet-private-mainnet \
  --follow-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 \
  --follower-store ~/.anet/follower

# Single sync pass then exit (e.g. a cron job):
anet-private-mainnet --follow-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 \
  --follower-store ~/.anet/follower --follow-once
```

The poll interval is `ANET_VERIFY_INTERVAL_SECONDS` (default 60). The store path
may also be set with `ANET_FOLLOWER_STORE`. The follower resumes from its
persisted tip on restart, so it never re-downloads history it already verified.

**On a phone (Termux):** follow "Android phone (Termux)" in `docs/NODE_OPERATOR_GUIDE.md`:
one command installs the release binary, checks its SHA-256 and starts the node. The
verified chain is stored on the device and catches up by itself after the phone was offline. (Block production / peer-to-peer gossip is a later
phase; this follower is the read-only replication + verification foundation.)

> Eligibility note: anyone may run a *follower* to replicate and verify the
> chain. Producing blocks is restricted to wallets that have completed the
> session threshold (`MIN_SESSIONS_FOR_ANET`, 1,000) and is part of the future
> multi-producer phase — not enabled by follower mode.

## 1. Prerequisites
- Docker Engine 24+
- Public HTTPS endpoint for RPC
- Domain name for your validator
- Firewall rule: allow inbound 8080 and outbound 443

## 2. Configure Environment
1. Copy `.env.example` to `.env`.
2. Set production values:
   - `ANET_ENV=production`
   - `ANET_CHAIN_ID=anet-mainnet`
   - `ANET_WEB2_SYNC_SECONDS=0`
   - `ANET_SEED_NODES` to at least three independent endpoints
   - `ANET_PUBLIC_RPC_ENDPOINTS` to your public endpoint plus community peers

## 3. Bootstrap Validator
Run:

```bash
./scripts/bootstrap-validator.sh
```

Health checks:

```bash
curl -fsS http://127.0.0.1:8080/health
curl -fsS http://127.0.0.1:8080/network/discovery
curl -fsS http://127.0.0.1:8080/validators/heartbeats
```

## 4. Validator Heartbeat API
Validators should send signed heartbeat payloads every 30 seconds:

- Endpoint: `POST /validators/heartbeat`
- Required fields:
  - `wallet`
  - `auth` signed action (`validator_heartbeat`)
  - optional `node_endpoint`
  - optional `client_version`

## 4.1 Mining Proof Submission (Phase 5)
Miners submit decentralized proof-of-work proofs to the chain:

- Endpoint: `POST /mining/submit-proof`
- Network target: proof difficulty must be **at least 12 leading zero bits**
  (`MIN_TPOW_DIFFICULTY_BITS`). Stronger proofs are accepted; easier
  client-selected targets are rejected.
- Request format:
  ```json
  {
    "miner": "ANET1abc...",
    "nonce": 1,
    "timestamp": "2026-05-14T10:30:00Z",
    "chain_id": "anet-private-mainnet-1",
    "proof_hash": "000012ab...",
    "difficulty": 12,
    "signature": "0x1a2b3c..."
  }
  ```
- Response (200):
  ```json
  {
    "status": "ok",
    "miner": "ANET1abc...",
    "proof_hash": "000012ab...",
    "difficulty": 12
  }
  ```

### Proof Verification Steps
1. **Validate wallet format**: Must be valid ANET address
2. **Check nonce**: Must be > 0, not previously used by this miner
3. **Verify signature**: Recover signer with secp256k1, must match miner wallet
4. **Verify difficulty**: proof_hash must have >= declared N leading zero bits,
   and N must be at least the network target (`12`)
5. **Check chain_id**: Must match node's configured chain_id
6. **Store nonce**: Persistent DB record prevents replay attacks

### Proof Inclusion in Blocks
- Accepted proofs stored in-memory buffer
- Every epoch (~2 seconds), proofs <5 minutes old included in next block
- Proofs appear in `Block.tpow_proofs` array as JSON objects
- After block creation, proofs cleared from buffer

## 4.2 Bitcoin-Compatible Consensus Primitives

The Rust L1 now includes tested Bitcoin-compatible primitives for the staged
block-format upgrade:

- 80-byte block-header serialization
- double-SHA256 header hashing
- Merkle roots with Bitcoin's odd-leaf duplication rule
- compact `nBits` target decoding
- `uint256(hash) <= target` proof-of-work checks

These primitives are exposed in `/network/capabilities` under `bitcoin`. They
do not remove existing TPoW miners, session activation, the native DEX, ANRC-20
assets, or bridge flows; they are the foundation for migrating the block header
and fork-choice layer toward Bitcoin-style verification while preserving
A-Network's native modules.

### Example Proof Verification (Rust)
```rust
// In your validator RPC handler
async fn post_mining_proof(
    AxumState(context): AxumState<RpcContext>,
    Json(proof): Json<TPoWProofSubmission>,
) -> impl IntoResponse {
    let chain_id = context.state.read().await.chain_id.clone();

    // Verify signature and difficulty
    let miner_wallet = match verify_tpow_proof_submission(&proof, &chain_id) {
        Ok(wallet) => wallet,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiError { error: error.to_string() }),
            ).into_response();
        }
    };

    // Check nonce replay (persistent DB)
    let replay_recorded = match db::record_validator_heartbeat_nonce(
        chain_db.as_ref(),
        &chain_id,
        &miner_wallet,
        proof.nonce,
    ).await {
        Ok(recorded) => recorded,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiError { error: "Failed to verify proof nonce".into() }),
            ).into_response();
        }
    };

    if !replay_recorded {
        return (
            StatusCode::CONFLICT,
            Json(ApiError { error: "Replayed nonce".into() }),
        ).into_response();
    }

    // Record proof in state for block inclusion
    let mut state = context.state.write().await;
    state.record_mining_proof(
        miner_wallet.clone(),
        proof.proof_hash.clone(),
        proof.difficulty,
    );

    Json(MiningProofResponse {
        status: "ok",
        miner: miner_wallet,
        proof_hash: proof.proof_hash,
        difficulty: proof.difficulty,
    }).into_response()
}
```

## 5. Outage Recovery
If node data is corrupted or host is replaced:

```bash
./scripts/recover-node.sh /path/to/snapshot.tar.gz
```

Then validate:

```bash
curl -fsS http://127.0.0.1:8080/ready
curl -fsS http://127.0.0.1:8080/network/discovery
```

## 6. Rollback
To rollback application code:
1. Checkout previous stable git commit.
2. Rebuild and restart compose stack.
3. Verify `/health`, `/ready`, and `/network/discovery`.

## 7. Security Baseline
- Terminate TLS at edge proxy and only expose HTTPS publicly.
- Keep admin flags disabled in production.
- Restrict SSH by IP allowlist.
- Rotate host keys and secrets every 30 days.
- Monitor repeated 401/429 spikes for abuse patterns.
