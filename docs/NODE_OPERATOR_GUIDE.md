# A Network Node Operator Guide

This guide covers running an independent **follower node** on your own computer. A follower downloads the canonical A Network chain, verifies every block, keeps a local copy and can serve that copy to other computers.

A follower never produces blocks and has no code path that creates ANET. Running one adds verification and replication; it does not earn mining rewards.

## Quick start

| Where | How |
|---|---|
| Windows 10 and 11 | Download `anet-core-<tag>-windows-x86_64-setup.exe` from the [latest release](https://github.com/A-Network-2026/anet-chain/releases/latest) or [a-network.net/node](https://a-network.net/node/) and run it. It installs for your user only, without administrator rights, and adds **A Network Node** to the Start menu (optional: start when you sign in). It is not code-signed yet: on "Windows protected your PC", choose More info, then Run anyway. |
| macOS (Apple silicon) and Linux | `mkdir -p ~/anet-node && cd ~/anet-node && curl -fsSL https://github.com/A-Network-2026/anet-chain/releases/download/<tag>/anet-core-<tag>-macos-arm64.tar.gz \| tar -xz && ./anet-private-mainnet` (Linux: `-linux-x86_64`). Control-C stops it. |
| Phone | The A Network app, from version 1.0.138: ANET DAPP → Node. It runs while the app is open ([mobile/README.md](../mobile/README.md)). Termux is the advanced option (section 5). |

With no arguments the node runs a mainnet follower for the signed-in user, like `bitcoind`:

- It keeps its verified chain in the user's data folder: `%LOCALAPPDATA%\A Network\node` on Windows, `~/Library/Application Support/A Network/node` on macOS, `${XDG_DATA_HOME:-~/.local/share}/a-network/node` on Linux. `ANET_FOLLOWER_STORE` and `ANET_FOLLOWER_RPC_BIND` change the folder and the address.
- It opens its dashboard, `http://127.0.0.1:9090/`, in the browser (`ANET_NO_BROWSER=1` turns that off): status, verified blocks, latest block, peers, version, and whether a newer release exists. If another node already serves that address, it opens that node's dashboard instead.
- The first sync of an empty store downloads the public chain archive (the daily `chain-archive` release, about 12 MB) and verifies every block in it with the same checks as blocks from peers, then gets newer blocks from peers. If the archive cannot be used, the node syncs from peers.

For a node that runs all the time, install it as a service (section 5).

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

All platforms also need [Rust via rustup](https://rustup.rs). The repository pins Rust 1.88.0 in `rust-toolchain.toml`, and rustup installs it automatically. Release binaries need none of this (Quick start); the A Network app runs the node on phones, and Termux can run the Android release binary (section 5).

The CI workflow builds and tests every platform. The release notes state which platforms were verified for each release.

Allow about 200 MB of disk for mainnet (146–162 MB at chain position 45,980 in December 2026, growing about 0.7 MB a day) plus room for growth. A follower needs no database.

## 4. Build

```bash
git clone https://github.com/A-Network-2026/anet-chain.git
cd anet-chain
cargo build --release --locked
```

The binary is `target/release/anet-private-mainnet` (`.exe` on Windows). The CI workflow (`.github/workflows/node-ci.yml`) also publishes per-platform binaries as workflow artifacts.

Release binaries: each version tag publishes `anet-core-<tag>-linux-x86_64.tar.gz`, `-macos-arm64`, `-windows-x86_64` and (from 0.6.8) `-android-aarch64`, from 0.8.1 the Windows installer `-windows-x86_64-setup.exe` and the phone library (`anet-node-mobile-<tag>-android.tar.gz`, `-ios.zip`), built by CI, with a `SHA256SUMS` file. CI runs the test suite on Linux, macOS and Windows; the Android binary is built with the Android NDK and was tested in Termux on Android 14. Check a download before using it: `shasum -a 256 -c SHA256SUMS` (macOS, Linux) or `Get-FileHash <file> -Algorithm SHA256` (Windows). The binaries are not code-signed yet, so macOS may ask you to allow the file the first time.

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
| — | `ANET_FOLLOWER_ARCHIVE_URL` | the mainnet `chain-archive` | First sync of an empty mainnet store from this archive; empty: from peers only |
| — | `RUST_LOG` | `info` | Log level |

One-shot audit without keeping a store:

```bash
./target/release/anet-private-mainnet --verify-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 --verify-once
```

The first sync of mainnet takes about two minutes on a home connection (December 2026: 118 s on a MacBook, 138 s on a Windows desktop, 36 s from another node on the same network). From 0.8.1 an empty store starts from the chain archive, about 12 MB instead of about 100 MB from peers; every block in it is verified the same way. Restarts re-verify the local store in a few seconds and then fetch only new blocks.

### Run as a service

`packaging/` installs the node so it starts by itself, restarts after a crash, runs at background priority, keeps its RPC on `127.0.0.1:9090`, and runs a health check every 10 minutes (local tip against `explorer.a-network.net`, memory, CPU, store size, free disk; node logs rotate at 50 MB). Point each installer at the binary you built or downloaded.

| Platform | Install | Runs as | Logs and health |
|---|---|---|---|
| macOS | `packaging/macos/install.sh BINARY` | LaunchAgents `net.a-network.node` and `net.a-network.node-health` for the signed-in user | `~/anet-node/logs/node.log`, `health.log` |
| Linux, or WSL2 with systemd | `sudo packaging/linux/install.sh BINARY` | `anet-node.service` as the unprivileged user `anet-node`, plus `anet-node-health.timer` | `journalctl -u anet-node`, `journalctl -u anet-node-health` |
| Windows 10/11 | Elevated PowerShell: `powershell -ExecutionPolicy Bypass -File packaging\windows\install-anet-node.ps1 -Binary anet-private-mainnet.exe [-NodeHome E:\anet\node]` | Scheduled task `ANET Node` at startup as `LOCAL SERVICE` (restarts 30 s after any exit), plus `ANET Node Health` | `%ProgramData%\ANET\node\logs` |
| Docker | `docker compose -f packaging/docker/compose.follower.yml up -d --build` | Container `anet-node` as user `anet`, restarted unless stopped | `docker compose logs`, container health check |
| Android phone (Termux) | See below: one command installs the release binary | Background process started by `anet-node-start` (and at boot with Termux:Boot) | `~/anet-node/logs/node.log`, `anet-node-status` |

Each platform has an uninstall script next to its installer; uninstalling keeps the verified store. A laptop node pauses while the computer sleeps and catches up when it wakes, so it is not a 24/7 node unless the computer stays awake and online.

### Android phone (Termux)

From app version 1.0.138 the A Network app runs the node itself (ANET DAPP → Node), so most phones need no Termux. Termux remains for running the release binary yourself: it can run with the screen off and serve other devices. It runs the same node as a computer, with no root, no account and no keys.

1. Install **Termux** from [F-Droid](https://f-droid.org/packages/com.termux/) or [GitHub](https://github.com/termux/termux-app/releases) (the `arm64-v8a` APK).
2. In Termux:

   ```bash
   pkg update -y
   curl -fsSLO https://raw.githubusercontent.com/A-Network-2026/anet-chain/main/packaging/termux/install.sh
   bash install.sh
   ```

   The installer downloads the latest `android-aarch64` release, checks it against `SHA256SUMS`, starts the node, and adds three commands: `anet-node-status`, `anet-node-stop` and `anet-node-start`.
3. Run `anet-node-status`. It shows `status=SYNCING` during the first sync; `status=OK … lag=0` means the phone holds the same verified chain as the network.

**Offline.** The node keeps its verified copy and keeps answering on `127.0.0.1:9090`; `anet-node-status` shows `PEER_UNREACHABLE`. When the phone is back online, the node downloads only the blocks it missed, checks each one, and is in sync again within one check (every 5 minutes on phones). Nothing needs to be done.

**Battery, storage and data.** About 170 MB of storage and 160 MB of memory. The first sync downloads about 12 MB, the chain archive (about 100 MB from peers before 0.8.1); after that, a few MB a day. Android may pause Termux while the screen is off; the node catches up when it runs again. To keep it running with the screen off, run `termux-wake-lock` (uses more battery; best while charging). To start it when the phone boots, install the Termux:Boot app and open it once; the installer already added `~/.termux/boot/anet-node`.

**Other phones.** The release binary is for 64-bit ARM (`uname -m` prints `aarch64`), which covers almost every phone sold since 2017. On other phones the installer stops; building from source in Termux (`pkg install rust git pkg-config openssl`, then `cargo build --release`) may work but is untested and slow.

**Mining.** A node does not mine, and running one earns nothing: it checks the chain and keeps a copy. Mining stays in the A Network app. A session needs a connection only to start; it then runs for 6 hours on the network and is credited even if the phone goes offline. Mining with no connection at all is not possible: an offline phone cannot prove that 6 hours passed (its clock can be changed and phones can be emulated), so every offline claim would have to be taken on trust, and anyone could create ANET.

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

Public mainnet nodes you can follow or compare against (read-only; none needs an account):

| Node | Run by | Hosting |
|---|---|---|
| `https://explorer.a-network.net` | A Network (the block producer) | Render |
| `https://anet-private-mainnet.onrender.com` | A Network (standby follower) | Render |
| `https://follower.a-network.net` | A Network (external follower) | Fly.io; deploy your own with `deploy/fly-follower` |
| `https://anet-i5.tailaadc35.ts.net` | A home computer, online only at times | Tailscale Funnel |

A new follower downloads the chain archive from GitHub and verifies every block itself, so it trusts none of these
nodes for history. Listing several (`--follow-peer a,b,c`) keeps it syncing when one host is down. Followers never
produce blocks: mainnet has one block producer, run by A Network.

## 7. Read-only RPC

| Endpoint | Returns |
|---|---|
| `GET /health` | `status` (`ok` or `degraded`), tip, last sync time and error |
| `GET /sync/head` | Chain ID, genesis hash, tip, block count |
| `GET /blocks?from=N&to=M` | Up to 256 blocks by chain position |
| `GET /` | Dashboard: one page for a browser (from 0.8.1) |
| `GET /node/status` | Role, peers, ledger report (supply, issuance, tokens, the AIP heights such as `aip8_height`, `null` while unset); from 0.8.1 also `version` and `target_block_count` (the network's block count, for progress) |
| `GET /supply` | Native supply verified by this node: issued, burned, outstanding, locked, remaining, `reconciles` ([API](API.md#supply-and-burn-reports-0110)); any website may read it |
| `GET /burns?limit=&offset=` | From 0.11.0: every burn record (exports, clawbacks, native burns, the retired bootstrap seats' burn and move), newest first; its total equals `/supply`'s `burned_ants` |
| `GET /transactions/{hash}` | From 0.11.1: a transaction or signed action of the verified blocks, with its block, index and confirmations ([API](API.md#explorer-reads-0111)) |
| `GET /accounts/top?limit=&offset=` | From 0.11.1: every verified account by balance, system addresses included |
| `GET /stats/daily?days=` | From 0.11.1: blocks, transactions, events, fees and new accounts per UTC day |
| `GET /accounts/{address}` | Replayed account state; from the AIP-2 height also `locked_ants`, `unlocked_ants` and `unlocks` ([AIP-2](aips/aip-2.md)) |
| `GET /tokens/anrc20` and `/tokens/anrc20/{symbol}` | Verified token registry |
| `GET /htlc/{id}` and `/htlc?wallet=&status=` | Verified hash time-locked transfers, the same JSON as the producer's for sealed data ([AIP-5](aips/aip-5.md)) |
| `GET /accounts/eligible?offset=&limit=` | Wallets with 1,000 sealed sessions, by sessions: ANTS, unlocked ANTS, bootstrap seat |
| `GET /network/seeds` | This node's peers |

The three 0.11.1 routes read an index the node rebuilds from its verified blocks at every start and
extends with each new block: about 60 bytes per sealed transaction or signed action, about 0.1 MB for
mainnet today (1,388 hashes at block 50,724), with no measurable effect on the start-up time.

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

Two more devnet tests use the same setup:

- `scripts/devnet/unlock-boundary-test.sh`: the Genesis Unlock at 998, 999, 1,000 and 1,001 sessions, banned and deleted accounts, a flagged session, a wallet crossing 1,000 while a follower is offline, idle syncs, a database outage and a producer restart; every wallet is credited exactly once and a follower verifies every credit.
- `scripts/devnet/exchange-sim-test.sh`: the exchange simulator from `docs/EXCHANGE_INTEGRATION_KIT.md`. With `WINDOWS_SSH_HOST=<host>`, a second computer also verifies the resulting chain.

## 12. Testnet

The public testnet (`anet-testnet-1`) runs the same node with its own chain, producer and settings.
`scripts/testnet/follow.sh` follows it on `127.0.0.1:9091` with a separate store, so it can run next to a
mainnet node; by hand, load `scripts/testnet/testnet.env` and pass `--follow-peer https://testnet.a-network.net
--expect-chain-id anet-testnet-1`. Without those settings a node checks testnet blocks without the testnet's
rules and without its producer's signature. Details:
[scripts/testnet/README.md](../scripts/testnet/README.md).
