# Chain monitor

`.github/workflows/chain-monitor.yml` checks the public network from GitHub's servers, outside
the project's own machines (Render and Fly.io): it keeps running when either is down. It runs every
15 minutes (minutes 8, 23, 38 and 53 UTC) and on demand (Actions → Chain monitor → Run workflow). It is
read-only on the chain: the job token can read the repository and its attestations and open an alert issue,
it uses no secrets, it does not check out the code, and the only program
it runs is the published release binary.

## What it checks

| Step | Fails when |
|---|---|
| Downloads the latest release's `anet-core-<tag>-linux-x86_64.tar.gz` and `SHA256SUMS`, checks the hash and starts the binary | the hash does not match, a file is missing, or the binary does not start |
| For releases that carry an SBOM, checks the build provenance of the archive and `SHA256SUMS` with `gh attestation verify`, requiring `node-ci.yml` and the release tag (older releases get a notice) | the provenance is missing or does not match |
| Runs `anet-private-mainnet --verify-peer https://explorer.a-network.net --expect-chain-id anet-private-mainnet-1 --verify-once`, which downloads the producer's whole history and re-verifies every block: hash chain, producer signatures, transaction signatures, ledger and supply rules | any block or the reported tip fails verification |
| Reads the producer's tip from `/sync/head`, fetches that block from `/blocks/<hash>` and checks its `epoch_end` | the newest block ended more than 2 hours ago (`MAX_TIP_AGE_SECONDS`) |
| Compares https://explorer.a-network.net (reference), https://anet-private-mainnet.onrender.com (standby, Render), https://follower.a-network.net (external follower, Fly.io) and https://anet-i5.tailaadc35.ts.net: chain id, genesis block, and the block hash at the newest chain position both nodes have | two nodes have different blocks at the same position, or a node reports another chain or genesis; also when one of the first three does not answer |
| Reads https://follower.a-network.net/infra.json (written every minute by the follower) and its TLS certificate | the report is more than 5 minutes old, the volume is more than 70% full, less than 15% memory is available, the certificate expires within 14 days, or the machine is sized above the approved US$10 a month (estimated from its memory and volume at Fly.io's prices); a load above 2× its CPUs is a warning |
| On a failed scheduled run, opens an issue titled "Chain monitor alert" (or comments on the open one) | — |

Warnings, which do not fail the run: anet-i5 (a home computer) does not answer, or a node is
more than 10 blocks behind the reference (`MAX_LAG_BLOCKS`).

Each check runs even when an earlier one failed, except the two that need the downloaded
release. The full verification runs every 6 hours on schedule (`FULL_VERIFY_EVERY_HOURS: 6`, the first run of
those hours) and on every manual run; the other checks run every 15 minutes (see Bandwidth below).

## How alerts reach the owner

A failed run turns the workflow red on the Actions tab. GitHub emails the result of scheduled
runs to the user who created the workflow; if someone else later changes the `cron` line,
that user receives them instead, and after a scheduled workflow is disabled and re-enabled,
the user who re-enabled it does. Manual runs notify whoever started them.

For the owner to get the emails:

1. The commit that adds this workflow (or changes its `cron`) is pushed to `main` by the
   @A-Network-2026 account.
2. In that account's GitHub settings, Notifications → System → Actions: email on, and
   "Only notify for failed workflows" checked.

A failed scheduled run also opens (or comments on) the issue "Chain monitor alert" in this repository;
GitHub notifies the repository owner of new issues by email and in the GitHub mobile app. Neither path depends on
Render, Fly.io or the website. Close the issue once a run passes again.

Warnings do not send email; they appear on the run's summary page.

## Limits

- **Best effort timing.** GitHub may start scheduled runs late or skip them when it is busy.
  This is not a pager: expect detection within 15 to 30 minutes, sometimes later.
- **Automatic disabling.** GitHub disables scheduled workflows in a public repository after
  60 days without activity in the repository. Re-enable it on the Actions tab; notifications
  then go to whoever re-enabled it.
- **Default branch only.** Scheduled runs use the workflow file on `main`.
- **Quiet network.** The producer seals a block only when there is work. Today that is every
  3 to 6 minutes, but the chain has paused for 7.8 and 10.7 days before
  (`docs/AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md`). A long quiet spell also fails the
  2-hour check: it means "look at the producer", not "the chain is broken".
- **Public view only.** The monitor cannot see the producer's database, the Web2 ledger, its
  keys or pending transactions. Like any follower, it cannot check activation credits against
  the Web2 data, only against the published caps.
- **Same rules as the release.** The verification uses the latest release's rules; a bug in
  that release is a bug in the monitor. Followers on other machines keep verifying every
  block between runs; the monitor adds an outside view, run on GitHub.
- **Bandwidth.** The full verification downloads the whole chain from the producer: about
  100 MB on 2026-12-08 (46,040 blocks; 2.5 minutes in a test over a home connection), growing
  with the chain. Hourly that would be about 2.5 GB a day of outbound traffic from the Render
  producer, which Render bills beyond the plan's allowance, so the workflow sets
  `FULL_VERIFY_EVERY_HOURS: 6`: four scheduled full verifications a day (about 12 GB a month);
  manual runs always verify.

## Checking by hand

```bash
curl -s https://explorer.a-network.net/sync/head
curl -s https://anet-i5.tailaadc35.ts.net/sync/head
anet-private-mainnet --verify-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 --verify-once
```

Node operators can also watch their own follower: `docs/NODE_OPERATOR_GUIDE.md`, section 8.

The external follower (Fly.io, `deploy/fly-follower`):

```bash
curl -s https://follower.a-network.net/health
curl -s https://follower.a-network.net/infra.json   # disk, memory, load
deploy/fly-follower/acceptance.sh                  # the full acceptance checks
fly status -a anet-mainnet-follower                # machine state (Fly.io login)
```

Monthly cost: Fly.io dashboard → Billing (organization A-Network). The monitor fails if the machine is resized above
the approved US$10 a month.

## P2P keeper gas (29 Dec 2026)

Every run also reads the BNB Smart Chain balance of the P2P keeper `0x6e4429608626ed21d84bf968e530e235a379a780`, which pays the gas of settlements and refunds, and prints how many settlements it covers at the current gas price (62,764 gas each). Below 0.002 BNB the run fails, which emails the owner and opens an issue. If the BNB Smart Chain RPC does not answer, the check only warns.

## P2P marketplace (30 Dec 2026)

Every run reads `https://api.a-network.net/p2p/offers` and the producer's height. The run fails, which emails the owner and opens an issue, if the market reports open before block 60,000, if it is still closed 10 blocks after block 60,000 while its readiness switch (`P2P_TRADING_LAUNCHED`) is on, or if the API stops answering after block 60,000. A suspension of new trades, or block 60,000 passing with the switch off, only warns. Divergence at the activation heights (AIP-4 at 58,000, AIP-5 and AIP-7 at 60,000) is caught by the tip comparison below.
