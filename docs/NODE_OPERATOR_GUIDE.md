# A Network Node Operator Guide

This guide covers running an independent **follower node** on your own computer. A follower downloads the canonical A Network chain, verifies every block, keeps a local copy and can serve that copy to other computers.

A follower never produces blocks and has no code path that creates ANET. Running one adds verification and replication; it does not earn mining rewards.

## 1. Node types

| Type | Who runs it | What it does | Produces blocks | Can credit ANET |
|---|---|---|---|---|
| Producer | Network operator (one node today) | Orders transactions, seals blocks, credits mining activation from the Web2 ledger | Yes | Only sealed mining activation, verified by followers |
| Follower | Anyone | Verifies and stores the chain, serves read-only RPC | No | No |
| Verifier | Anyone | One-shot audit of a peer's full history | No | No |
| Validator seat | Wallets with ≥ 1,000 completed sessions (top 2,100) | Receives a share of transaction fees | No | No (fees are transfers, not issuance) |

Validator seats do not sign or vote on blocks yet. Block production is centralized in the operator's producer. Followers make that producer **auditable**, not replaceable. See `docs/AUDIT_2026-11-13.md`.

## 2. What a follower verifies

For every block, in order:

1. Block structure, hash (canonical v4), `state_root` and `proof_root`, link to the previous block, and epoch ordering.
2. On mainnet, block 0 is the published genesis block, and every block from height 44,677 (chain position 44,684) carries the signature of the A Network producer `ANET42B8FE58FF57D3F095B5C26294DCD785C2B0` (amendment 5.3). This rule is built in: no setting is needed, and a peer cannot strip signatures or add blocks of its own.
3. Every signed transaction's secp256k1 signature, bound to the chain ID.
4. Ledger replay using the producer's own replay rules, then:
   - native ANET (account balances + DEX pool reserves + WANET) never exceeds 21,000,000 ANET;
   - after the issuance checkpoint (mainnet: block position 4777, hash `26d0863f…5ae7`), native ANET grows only through sealed `SessionActivation` credits, and burns cannot hide a mint;
   - every activation credit goes to a wallet with ≥ 1,000 sessions and never exceeds 4,882,812 ANTS per session;
   - ANRC-20 tokens keep their identity, balances sum to supply, supply changes only through create/mint events, and every balance change matches a token event;
   - once the producer seals signed authorizations, every token operation must carry a valid, non-replayed holder signature.

A block that fails any check is rejected. The peer that served it is marked `rejected`, and the node keeps its verified chain.

Before the checkpoint, native ANET that did not come from mining activation is accepted but itemized in `/node/status` under `legacy_issuance`. On mainnet this covers pre-policy bridge credits, an operator bootstrap DEX reserve, and test transfers.

## 3. Requirements

| Platform | Needs |
|---|---|
| macOS 13+ (Apple silicon or Intel) | Xcode Command Line Tools |
| Linux (x86_64/arm64) | `build-essential`, `pkg-config`, `libssl-dev` |
| Windows 10/11 | Visual Studio Build Tools (C++ workload) |

All platforms also need [Rust via rustup](https://rustup.rs). The repository pins Rust 1.88.0 in `rust-toolchain.toml`, and rustup installs it automatically.

The CI workflow builds and tests every platform. The release notes state which platforms were verified for each release.

Allow about 200 MB of disk for mainnet (145 MB at block 39,600) plus growth. A follower needs no database.

## 4. Build

```bash
git clone https://github.com/A-Network-2026/anet-chain.git
cd anet-chain
cargo build --release --locked
```

The binary is `target/release/anet-private-mainnet` (`.exe` on Windows). The CI workflow (`.github/workflows/node-ci.yml`) also publishes per-platform binaries as workflow artifacts.

## 5. Run

```bash
# Follow the public RPC and serve your verified copy on localhost:9090
./target/release/anet-private-mainnet \
  --follow-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 \
  --follower-store ./anet-store \
  --rpc-bind 127.0.0.1:9090
```

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--follow-peer URL[,URL...]` | — | required | Producer and/or other followers |
| `--expect-chain-id ID` | — | `anet-private-mainnet-1` | Refuse any peer on another chain; name another chain to follow it |
| `--follower-store DIR` | `ANET_FOLLOWER_STORE` | `./anet-follower-store` | Local verified chain |
| `--rpc-bind ADDR` | `ANET_FOLLOWER_RPC_BIND` | disabled | Serve read-only RPC |
| `--follow-once` | — | off | Sync once and exit (scripts, cron) |
| — | `ANET_VERIFY_INTERVAL_SECONDS` | `60` | Seconds between sync passes |
| — | `RUST_LOG` | `info` | Log level |

One-shot audit without keeping a store:

```bash
./target/release/anet-private-mainnet --verify-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 --verify-once
```

The first sync of mainnet takes about 4–5 minutes. Restarts re-verify the local store in a few seconds and then fetch only new blocks.

## 6. Peers

- List several peers with commas. Each pass checks every peer and syncs from the furthest-ahead peer whose data verifies.
- On startup the node asks each peer for `/network/seeds` and adds up to 16 peers. Followers answer with their own peer list, so discovery spreads between computers.
- Peer states in `/node/status`:

| State | Meaning |
|---|---|
| `in_sync` | Same tip as this node |
| `behind` | A prefix of this node's verified chain |
| `ahead` | Has blocks this node will try to fetch |
| `divergent` | Reports a block that differs from the verified chain |
| `incompatible` | Different chain ID or genesis |
| `unreachable` | Network error |
| `rejected` | Served data that failed verification |

To let other computers sync from you, bind the RPC to a reachable address (for example `0.0.0.0:9090`) and give them your URL.

## 7. Read-only RPC

| Endpoint | Returns |
|---|---|
| `GET /health` | `status` (`ok` or `degraded`), tip, last sync time and error |
| `GET /sync/head` | Chain ID, genesis hash, tip, block count |
| `GET /blocks?from=N&to=M` | Up to 256 blocks by chain position |
| `GET /node/status` | Role, peers, ledger report (supply, issuance, tokens) |
| `GET /accounts/{address}` | Replayed account state |
| `GET /tokens/anrc20` and `/tokens/anrc20/{symbol}` | Verified token registry |
| `GET /network/seeds` | This node's peers |

## 8. Monitoring

- Alert when `/health` reports `degraded` for longer than a few sync intervals.
- Alert on any peer in state `divergent` or `rejected`. Either means a peer served a conflicting or invalid chain and should be investigated.
- Compare `ledger.native_supply_ants` across your nodes. All honest nodes report the same value at the same tip.

## 9. Recovery

- **Crash or power loss:** restart. The store keeps only complete blocks, re-verifies them at startup, and resumes.
- **Corrupted store:** detected at startup; the bad block and everything after it are dropped and re-downloaded.
- **Start over:** stop the node and delete the store directory.
- **Backup:** stop the node and copy the store directory. Re-syncing from peers is equally valid, because every block is re-verified.

## 10. Security

- A follower holds no keys and needs no `DATABASE_URL`. Never give it wallet secrets.
- The RPC is read-only (`GET`). If you expose it publicly, put it behind a reverse proxy with TLS and rate limits.
- Nodes follow mainnet unless `--expect-chain-id` names another chain, so a misconfigured peer cannot move you to another chain.
- `ANET_PRODUCER_ADDRESS` pins the block producer of other chains (devnets). Mainnet's producer is built in.
- Run as an unprivileged user.

## 11. Local multi-node test

`scripts/devnet/multinode-test.sh` starts a producer on a temporary PostgreSQL, three followers (one following the producer, one following that follower, one following both), runs signed operations through the TypeScript SDK, and tests restart, failover, a tampered block, a self-consistent chain that mints ANET, and rebuilding a producer from a downloaded history with `--restore-from`. It needs PostgreSQL server binaries (`PG_BIN=...`), Node.js ≥ 22.18 and Python 3.
