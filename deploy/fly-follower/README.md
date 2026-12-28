# Read-only mainnet follower on Fly.io

The files here run A Network's external follower, `https://follower.a-network.net` (Fly.io app
`anet-mainnet-follower`). Anyone can run the same follower, on Fly.io or anywhere else, without permission, keys, ANET
or an A Network account.

A follower verifies every block itself and serves only sealed data. Like the other public nodes, it bootstraps from
the chain archive on GitHub and then follows the public nodes. It never writes to the chain and never produces
blocks: it is **not** decentralized block production. Mainnet still has one block producer, operated by A Network.

| | |
|---|---|
| Software | ANET Core release `v0.12.1` (`Dockerfile`, pinned by its `SHA256SUMS` line). It needs Ubuntu 24.04 (glibc 2.39). The release carries AIP-5 and AIP-7 at block 60,000 and AIP-8 at block 66,000; 0.12.2 and 0.12.3 changed only producer policy |
| Machine | `shared-cpu-1x`, 1 GB, region `iad`, always on, restarts on exit (`fly.toml`). Sizing evidence (28 Dec 2026): a full fresh sync of 53,095 blocks peaked at 253 MB RSS and left a 227 MB store |
| Storage | 10 GB volume `anet_follower_data` at `/data`. Fly takes daily snapshots; the monitor alerts at 70% full |
| Cost | About US$8.27 a month: $6.70 machine, $1.57 volume. Shared IPv4 and IPv6 and the certificate are free |
| Exposure | nginx on 8080 forwards to the node, which listens on `127.0.0.1:9090` only. Only GET, HEAD and OPTIONS are allowed (others get 403); requests are capped at 1 KB; each client gets 20 requests/s (burst 60, 20 connections), then 429. `/infra.json` reports disk, memory and load for the monitor |
| Privileges | The node runs as the unprivileged user `anet`, with no capabilities. No secrets are set: none are needed |
| Logs | stdout only, kept and rotated by Fly.io (`fly logs`); nothing grows on the volume |

## Deploy your own

1. `fly apps create <name>`
2. `fly volumes create anet_follower_data --region iad --size 10`
3. `fly deploy --ha=false` (edit `app` in `fly.toml` first)
4. `fly ips allocate-v6` and `fly ips allocate-v4 --shared`
5. Optional: `fly certs add <your domain>`, then point the A and AAAA records at the addresses it prints.
6. Check it with `./acceptance.sh https://<your app>.fly.dev`: identity, sync, block hashes against the producer,
   HTLC answers, refused writes, CORS, activation support and the rate limit.

To follow a different set of public nodes, set `ANET_FOLLOW_PEERS`, a comma-separated list. To upgrade, change
`ANET_VERSION` and `ANET_SHA256` to the new release's values and deploy again. The store on the volume is kept.

## Operations (A Network)

- **Health:** `curl https://follower.a-network.net/health` and `/sync/head`. The GitHub Actions chain monitor
  checks it every 15 minutes, alongside the producer and the standby (`docs/MONITORING.md`).
- **Restart:** `fly machine restart <id> -a anet-mainnet-follower`. The store survives, and the node re-verifies it
  on start (about 30 s).
- **Grow the volume:** `fly volumes extend <volume id> --size 15 -a anet-mainnet-follower`. Each GB adds $0.15 a
  month; the approved budget is $10 a month.
