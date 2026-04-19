# ANET Layer 1 Testnet

Rust-based ANET Layer 1 testnet node for A-Network. It performs Genesis Activation from the Web2 Ant Ledger into `config/genesis.json`, keeps ledger accounting in ANTS, displays balances in ANET, and runs a fee-only Time-Based Proof-of-Work (TPoW) chain on 6-hour epochs.

## Design rules

- `1 completed session = 4,882,812 ANTS`
- `100,000,000 ANTS = 1 ANET`
- No new ANET minting exists on this testnet
- The Ant Ledger becomes the chain at Genesis Activation
- Validators are wallet addresses with at least one completed, non-flagged mining session and no ban flag

## Commands

```bash
cargo run -- --init-genesis
cargo run -- --bootstrap
cargo run -- --start-node
cargo run -- --bootstrap --start-node
```

If Rust is not installed locally, you can still build the node through Docker or GitHub Actions.

## Environment

Use `.env.example` as the template for PostgreSQL and runtime settings.

## API

- `GET /health`
- `GET /ready`
- `GET /blocks`
- `GET /blocks/:id`
- `GET /blocks/height/:height`
- `GET /accounts/:address`
- `POST /transactions`
- `GET /web2/account/:address`
- `GET /account/full/:address`

## Explorer

- `/explorer` dashboard
- `/explorer/blocks`
- `/explorer/blocks/:height`
- `/explorer/accounts/:address`
- dashboard includes a Colony Transfer form that posts to `/transactions`

Example transaction payload:

```json
{
  "from": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "to": "ANETFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
  "amount_ants": 1000,
  "fee_ants": 10,
  "sender_seed": "your 12 word ANET wallet seed phrase"
}
```

The current testnet keeps compatibility with the existing Web2 ANET wallet model, so transfer authorization is seed-based for now. Do not reuse production seeds in public demos. The long-term next step is a proper public-key signature migration.

## GitHub fork + Render quick start

If you want to run this from your fork of `https://github.com/A-Network-2026/anet-chain`, use this order:

1. Fork the repository into your own GitHub account.
2. In the fork settings, keep the default branch as `main`.
3. In Render, create a new `Web Service` from that forked repository.
4. Set the Root Directory to `A Network/anet-testnet` if Render asks for a subdirectory.
5. Render can use the included `render.yaml`, or you can enter the same values manually.

Manual Render values:

```text
Environment: Rust
Build Command: cargo build --release
Start Command: ./target/release/anet-testnet --bootstrap --start-node
Health Check Path: /health
```

Required environment variables:

```text
DATABASE_URL=postgres://USER:PASSWORD@HOST:5432/DBNAME
PGSSLMODE=require
RUST_LOG=info
PORT=10000
ANET_EPOCH_SECONDS=21600
```

Notes:

- `DATABASE_URL` must point to the same PostgreSQL instance that holds your A-Network `users` table.
- `PGSSLMODE=require` is the right setting for hosted PostgreSQL on Render or most managed providers.
- `ANET_EPOCH_SECONDS=21600` keeps the default 6-hour worker epoch. For testing only, you can temporarily lower it.
- Render will inject its own `PORT`; if so, that runtime value overrides the example above.

## Run locally

```bash
cp .env.example .env
cargo run -- --bootstrap --start-node
```

Then open:

- `http://127.0.0.1:8080/health`
- `http://127.0.0.1:8080/ready`
- `http://127.0.0.1:8080/explorer`

## Render

The included `render.yaml` builds the Rust service and starts it with `--bootstrap --start-node`. Render will inject `PORT`, and the node binds to `0.0.0.0:$PORT` automatically when `--bind` is not set. Local development defaults to port `8080`.

## Docker

Build the container:

```bash
docker build -t anet-testnet .
```

Run the node with PostgreSQL settings:

```bash
docker run --rm -p 8080:8080 --env-file .env anet-testnet
```

The container starts the node with `--bootstrap --start-node` and persists chain data under `/app/data` inside the container.

## CI

GitHub Actions workflow `.github/workflows/anet-testnet-ci.yml` runs on testnet changes and performs:

- `cargo fmt --check`
- `cargo clippy -D warnings`
- `cargo build --release`
- upload of the Linux release binary as a workflow artifact
- `docker build`

## Releases and GHCR

GitHub Actions workflow `.github/workflows/anet-testnet-release.yml` publishes deployable outputs:

- on `main`, it builds and pushes the container image to `ghcr.io/<owner>/anet-testnet`
- on version tags like `v1.0.0`, it also publishes `anet-testnet-linux-amd64.tar.gz` as a GitHub release asset
- every release workflow run uploads the bundled binary plus config as a workflow artifact

Pull the published container image:

```bash
docker pull ghcr.io/<owner>/anet-testnet:latest
```

## Production notes

- `ANET_EPOCH_SECONDS` can override the default 6-hour TPoW epoch for controlled test environments.
- Chain persistence is atomically written to `data/chain.json` and validated against `chain_id`, `genesis_time`, hash linkage, and epoch ordering on startup.
- `/health` is a lightweight liveness endpoint; `/ready` reports service readiness and PostgreSQL reachability.