# Production Deploy Checklist – anet-chain (Rust L1)
## DO NOT SKIP ANY STEP

---

## Pre-Deploy (5 min)
- [ ] No uncommitted changes: `git status --short`
- [ ] Note current commit hash for rollback: `git rev-parse HEAD`
- [ ] Confirm `Cargo.toml` version bump is intentional
- [ ] Run `cargo check` locally — zero errors
- [ ] Confirm `subtle = "2"` present in Cargo.toml (constant-time key comparison)
- [ ] Confirm CORS in `src/rpc.rs`: credentialed routes allow only `https://a-network.net` and `https://www.a-network.net` (`site_origins`); only the `GET` routes of `public_read_routes` answer other origins, with `*` and no credentials (`docs/API.md`, CORS)
- [ ] Confirm all admin key comparisons use `constant_time_key_eq()` in `src/rpc.rs`

## Deploy
- [ ] Push to main (triggers Render auto-deploy)
- [ ] Open Render dashboard → confirm new deploy triggered
- [ ] Wait for build to complete (Rust compile ~3-5 min)
- [ ] Check deploy logs: zero panic / ICE errors

## Post-Deploy Health (5 min)
- [ ] `curl https://explorer.a-network.net/health` → `"status":"ok"` and a rising `latest_block_height` (producer)
- [ ] `curl https://explorer.a-network.net/dex/pools` → HTTP 200, valid JSON
- [ ] `curl https://anet-private-mainnet.onrender.com/sync/head` → same `tip_hash` as the producer's `/sync/head` (standby follower)
- [ ] Check Render logs: zero ERROR lines in first 60 seconds

## Standby node (anet-private-mainnet)
- Runs as a read-only follower: it re-verifies every block and serves `/health`, `/sync/head`, `/blocks?from=&to=`, accounts, tokens, domains and NFTs. It cannot produce blocks or accept writes.
- `/health` answers 503 (`"status":"syncing"`) until its first sync reaches the network tip, so during a deploy Render keeps traffic on the old instance instead of serving a half-downloaded chain. After that it stays 200 (`degraded` if peers are unreachable) and keeps serving its verified chain.
- Render → Settings → Docker Command: `anet-private-mainnet --follow-peer https://explorer.a-network.net --follower-store /var/data/anet/follower-store --rpc-bind 0.0.0.0:8080`
- Environment: `ANET_PRODUCER_ADDRESS` = the `block_producer` in `/network/consensus` (blocks signed by anyone else are rejected). Since 0.6.0 the mainnet producer is also built into the node.
- Failover to producer: follow "Recovery" below on this service.

## Recovery: rebuilding the producer
Keep an offline backup of the only thing that is not public: `ANET_BLOCK_SIGNING_KEY` (Render → anet-chain → Environment); its address is `ANET42B8FE58FF57D3F095B5C26294DCD785C2B0`.

Everything else is public. The `chain-archive` release of `A-Network-2026/A-Network-2026`, refreshed daily, holds every block and the producer's genesis configuration (`producer-genesis.json`, 817,636 bytes, SHA-256 `9ca1f3412c684aaacc5f130cac0377be6ba59e01de02613a53e19e08668531d8`; the producer serves it at `/genesis/producer-config.json`).

1. Stop the old producer. Two producers must never run at once.
2. Database: if the producer's PostgreSQL still works, use its `DATABASE_URL`. Otherwise create an empty one, download and unpack the archive (check `SHA256SUMS`), and run `anet-private-mainnet --restore-from <unpacked dir>`. It verifies the genesis configuration and every block, writes the whole history in one transaction, then installs the archived genesis configuration at `ANET_GENESIS_PATH` if none is there; it refuses a database that already holds a chain.
3. Set `ANET_BLOCK_SIGNING_KEY`; `anet-private-mainnet --print-producer-address` must print the address above.
4. Start `--bootstrap --start-node` (on the standby: clear the Docker Command and set `ANET_ENABLE_CONSENSUS=true`), then point `explorer.a-network.net` at it.

Safeguards: a mainnet node refuses to start a new chain on an empty database or to generate a new genesis configuration, a mainnet producer refuses to start from any genesis configuration other than the pinned one (0.8.5; it is never rewritten, since a restart replays every block from it), and a producer without the authorized key refuses to seal blocks. If the key itself is lost or stolen, the chain continues only through a recovery release that hands authority to the designated successor (`docs/AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md`).

## Testnet
The public testnet (`anet-testnet-1`) has its own Blueprint, `render.testnet.yaml`, and shares nothing with
the services above: its own node, disk, database and producer key. Steps: `scripts/testnet/README.md`.

## Rollback
```bash
git revert <HASH>
git push origin main
# Or: Render dashboard → Manual Deploy → select previous deploy
```

## Approval
Date: ______ | Approver: ______ | Commit: ______
