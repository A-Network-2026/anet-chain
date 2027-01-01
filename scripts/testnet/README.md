# A Network testnet (`anet-testnet-1`)

A public Layer 1 where developers build and test with free **test ANET** before they touch mainnet. It runs
the same node as mainnet with every mainnet rule active from block 1, on its own chain. Test ANET has no
value, is never sold or bridged, and the testnet may be reset at any time.

| | |
|---|---|
| Chain id | `anet-testnet-1` |
| Node | `https://testnet.a-network.net` (producer; public read API, `POST /transactions` and the signed-action routes) |
| Producer | `ANETA9B52E93ECECAD447CB748E71D8F9773406D`: followers accept only blocks it signed |
| Faucet | `POST https://api.a-network.net/faucet/testnet` `{"address":"ANET…"}`: 1 test ANET (100,000,000 test ANTS), once per address per 365 days, from the faucet wallet `ANETAFE0A34FC29BEBD5B7D46724A1D2BEF60AC6` |
| Rules | From block 1: the fixed 25,000 ANTS fee (v4.9), Creator NFTs (v5.1), AIP-2 vesting, AIP-3, AIP-4, AIP-5 hash time-locked transfers with AIP-7, and AIP-8 native burns. Settings in [testnet.env](testnet.env) |
| Differences from mainnet | A vesting month lasts one minute (a credit unlocks in quarters 6, 9, 12 and 15 minutes after it). No bootstrap seats. No bridge to BNB Chain. Its own Web2 ledger, which only the operator funds |

## Separate from mainnet

- **Its own everything**: chain id, genesis block, producer key, PostgreSQL database and disk. Nothing is
  shared with the mainnet services, and no node code changed: the testnet uses the devnet settings
  (`ANET_TEST_*`), which a mainnet node ignores because mainnet's heights are compiled in.
- **No replay between the chains.** A wallet signs its chain id: transfers sign
  `v1|transfer|from|to|amount|fee|nonce|timestamp|chain_id|payload` and signed actions
  `action-v1|type|wallet|nonce|timestamp|chain_id|payload` (`src/transaction.rs`, the TypeScript SDK and the
  browser extension use the same strings). A node refuses any other chain id (`transaction chain_id does not
  match this node`, `action chain_id does not match this node`), and rewriting the field breaks the hash and
  the signature (`tx_hash mismatch`). Block signatures also cover the chain id. Checked on 21 December 2026:
  payloads signed for mainnet are refused by a testnet node, and payloads signed for the testnet are refused
  by a node running the mainnet chain id and history (restored from the public archive, never connected).
- **Keys.** Scripts and servers use a new test key, never a mainnet key. The A Network app signs for mainnet
  only. ANET Core Wallet 1.7.0 and later signs on the testnet too once Settings → Show test networks is on,
  with the same account: every signature names its chain id, so nothing can be replayed between the chains.

## Files

| File | What it does |
|---|---|
| `testnet.env` | The consensus settings every testnet node needs (public, no secrets) |
| `new-keys.sh DIR` | Generates the producer and faucet keys into `DIR` (700, keys 600), outside the repository |
| `ledger.sh` | The testnet's Web2 ledger: `init` (an empty database only), `fund ADDRESS ANET`, `show`, `has-chain` |
| `entrypoint.sh` | Starts the producer: checks its key, creates the ledger and the genesis block, funds the faucet |
| `Dockerfile` | The producer image for Render (`render.testnet.yaml` at the repository root) |
| `run-local.sh` | The whole testnet on this computer, in one command |
| `follow.sh` | Follows the public testnet with ANET Core |

Test ANET is created the devnet way: `ledger.sh fund` records completed sessions with rewards for the faucet
wallet in the testnet's own ledger (at most 4,882,812 ANTS a session, at least 1,000 sessions), the producer
credits them on its next sync, and every follower verifies the `SessionActivation` record. The ledger
refuses any database that already holds another ledger or chain, such as the A Network backend's.

## Run it on your computer

```bash
PG_BIN=/path/to/postgresql/bin scripts/testnet/run-local.sh
```

It needs cargo, curl, openssl, python3, psql and the PostgreSQL server binaries. It starts a throwaway
PostgreSQL, the producer on `http://127.0.0.1:18780` (through `entrypoint.sh`, as on Render) and a follower
on `http://127.0.0.1:18781`, and funds the faucet wallet with 1,000 test ANET (`TESTNET_FUND_ANET`). Without
`TESTNET_SECRETS=DIR` a throwaway key signs the blocks; `TESTNET_FAUCET_ADDRESS=ANET…` funds your own wallet
instead. Control-C stops it (`TESTNET_KEEP=1` keeps `target/testnet-local`).

## Follow it with ANET Core

```bash
scripts/testnet/follow.sh            # this build; ANET_NODE_BIN=/path/to/anet-private-mainnet for a release
```

The node verifies every testnet block with the settings of `testnet.env` and serves the verified copy on
`http://127.0.0.1:9091` (store `~/.anet-testnet/node`), next to a mainnet node on 9090. By hand:

```bash
set -a; . ./testnet.env; set +a
./anet-private-mainnet --follow-peer https://testnet.a-network.net --expect-chain-id anet-testnet-1 \
  --follower-store ~/.anet-testnet/node --rpc-bind 127.0.0.1:9091
```

The command-line wallet then takes `--chain-id anet-testnet-1 --producer https://testnet.a-network.net
--node http://127.0.0.1:9091`. The TypeScript SDK takes the node and the chain id:
`new AnetClient("https://testnet.a-network.net", "anet-testnet-1")`.

## Deploy on Render

Nothing here touches a mainnet service. Secrets are files in `~/Downloads/anet-testnet-secrets/` (made by
`new-keys.sh`); copy their content into Render, never into the repository.

1. Merge this branch into `main`.
2. Render → New → Blueprint → repository `anet-chain`, branch `main`, Blueprint path `render.testnet.yaml`.
   It creates the database `anet-testnet-db` and the web service `anet-testnet` (Docker,
   `scripts/testnet/Dockerfile`, disk at `/var/data/anet`, auto-deploy off). When asked for
   `ANET_BLOCK_SIGNING_KEY`, paste the content of `producer.key`.
3. DNS: a CNAME record `testnet.a-network.net` → `anet-testnet.onrender.com`, then verify the domain in the
   service's settings.
4. First start: the log shows `ledger.sh: anet-testnet-1 ledger created`, the genesis block, and the faucet
   wallet credited 10,000 test ANET (`TESTNET_FAUCET_FUND_ANET`). Check:
   - `curl https://testnet.a-network.net/sync/head` shows `"chain_id":"anet-testnet-1"`;
   - `curl https://testnet.a-network.net/accounts/ANETAFE0A34FC29BEBD5B7D46724A1D2BEF60AC6` shows the credit;
     a quarter unlocks after 6 minutes, all of it after 15.
5. Backend (`rmp-site`): run `psql "$DATABASE_URL" -f backend/scripts/migration_testnet_faucet_2026_12_21.sql`
   in its shell, then set `TESTNET_NODE_URL=https://testnet.a-network.net` and `TESTNET_FAUCET_KEY` (the
   content of `faucet.key`) and deploy. `GET https://api.a-network.net/faucet/testnet` then answers
   `"enabled":true`; without both settings every faucet route answers 404.
6. Website (`A-Network-2026`): publish `developers/testnet.html`.

After the first start, keep a copy of `https://testnet.a-network.net/genesis/producer-config.json` (public,
about 100 bytes: chain id, genesis time, no accounts). If the disk is ever lost, the node refuses to start
until that file is back at `ANET_GENESIS_PATH`.

Top up the faucet: raise `TESTNET_FAUCET_FUND_ANET` (the total it has received) and restart the service.
Reset the testnet: delete the database and the disk, then deploy again; a new genesis block starts a new
chain, and followers delete their store.

### Post-quantum block authentication (AIP-9)

From chain position `ANET_TEST_PQ_BLOCK_POSITION` (110) every testnet block carries the producer's ECDSA
signature and an SLH-DSA-SHA2-128s signature by `ANET_TEST_PQ_BLOCK_KEY`, and every node with these
settings refuses a block without both (`docs/aips/aip-9.md`). A node with only one of them, or a malformed
one, refuses every block. The SLH-DSA key was created on the
service's own disk in its shell, on 27 December 2026, and never left it:

```bash
anet-private-mainnet --new-pq-block-key /var/data/anet/pq-block.key   # prints the public key
```

The producer refuses to seal a block from that position without the key. The rule pins one key, so if
the disk is ever lost the testnet is reset (see above) with a new key and position. Anyone can re-check
every signature with a second FIPS 205
implementation: `cd research/pq-verify && cargo run --release -- https://testnet.a-network.net`.

Costs (Render, December 2026): web service 0.5c-512mb $7 a month, its 1 GB disk $0.25, PostgreSQL
0.1c-256mb $6 plus 1 GB storage $0.30: about $13.55 a month.
