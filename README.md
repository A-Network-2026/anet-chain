# ANET Core

ANET Core is the full node and wallet of A Network's Layer 1. It downloads every block, verifies
it independently and keeps its own copy of the chain, and its command-line wallet signs
transactions on your own computer. Native ANET has a maximum supply of 21,000,000 ANET
(1 ANET = 100,000,000 ANTS), enforced by every node. It is distributed by mining: there is no
founder or team allocation, no premine and no administrative mint path.

- Website: https://a-network.net
- Whitepaper: https://a-network.net/whitepaper.html
- Releases: https://github.com/A-Network-2026/anet-chain/releases

## What is ANET Core?

A follower node downloads the chain from its peers and checks every block: hash and link, the
producer's signature, every transaction signature and the ledger rules, including the supply cap.
It serves its verified copy over a read-only RPC and has no code path that creates ANET. Mining
happens in the A Network app; completed sessions are credited on Layer 1 by sealed activation
records whose limits every follower checks, and after the issuance checkpoint native ANET grows
only through them. The 251.89 ANET issued otherwise before the checkpoint is itemized by every
follower as `legacy_issuance` ([details](docs/EXCHANGE_INTEGRATION_KIT.md#12-native-anet-and-wanet)).

Blocks are ordered and sealed today by a single producer operated by A Network. Followers make
it auditable, not replaceable: see the [security model](docs/SECURITY_MODEL.md) and the
[multi-validator proposal](docs/CONSENSUS_TRANSITION_PROPOSAL.md). The same binary runs the
producer ([docs/PRODUCER.md](docs/PRODUCER.md)).

Further documentation is indexed in [docs/README.md](docs/README.md).

## License

ANET Core is released under the terms of the MIT license. See [LICENSE](LICENSE).

## Development process

The `main` branch is built and tested by CI on every push and pull request. A `v*` tag publishes
an ANET Core release built by CI; only the latest release is supported. A push to `main` also
deploys the production producer unless the commit message contains `[skip render]`.

A consensus change needs an accepted ANET Improvement Proposal ([docs/AIP.md](docs/AIP.md)),
tests including a replay of the full mainnet history, a published activation height and the
owner's approval. The feature freeze in [FREEZE.md](FREEZE.md) is active. Roles and decisions:
[GOVERNANCE.md](GOVERNANCE.md) and [MAINTAINERS.md](MAINTAINERS.md).

Continuous integration:

- [`.github/workflows/node-ci.yml`](.github/workflows/node-ci.yml) builds and tests the node on Linux, macOS and Windows (`cargo build/test --release --locked`), uploads the per-platform binaries as workflow artifacts, and tests, builds and audits the TypeScript SDK.
- [`.github/workflows/validate-ui-activity-schema.yml`](.github/workflows/validate-ui-activity-schema.yml) validates the UI activity schema fixtures ([details](docs/API.md#ci-automation)).
- [`.github/workflows/security.yml`](.github/workflows/security.yml) — `cargo audit`, secret scan and dependency review.
- [`.github/workflows/chain-monitor.yml`](.github/workflows/chain-monitor.yml) — see [docs/MONITORING.md](docs/MONITORING.md).

## Building and running

Install Rust with [rustup](https://rustup.rs) (`rust-toolchain.toml` pins the compiler) and the
[build tools for your platform](docs/NODE_OPERATOR_GUIDE.md#3-requirements). The build produces
`target/release/anet-private-mainnet`.

```bash
git clone https://github.com/A-Network-2026/anet-chain.git
cd anet-chain
cargo build --release --locked
cargo test --release --locked

# Independent computer node (no database): verify, store and serve the chain
cargo run --release -- --follow-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 --rpc-bind 127.0.0.1:9090

# One-shot audit of a peer's full history and ledger invariants
cargo run --release -- --verify-peer https://explorer.a-network.net \
  --expect-chain-id anet-private-mainnet-1 --verify-once
```

Running the producer (PostgreSQL, Web2 sync, environment, Render, Docker):
[docs/PRODUCER.md](docs/PRODUCER.md). Deploy checklist and recovery:
[docs/DEPLOY.md](docs/DEPLOY.md). HTTP API: [docs/API.md](docs/API.md).

## Running a node

[docs/NODE_OPERATOR_GUIDE.md](docs/NODE_OPERATOR_GUIDE.md) covers release binaries, running a
follower on macOS, Linux, Windows or an Android phone (Termux), installing it as a service
(`packaging/`), peers, monitoring and recovery.

## Command-line wallet

The node binary includes a wallet: create and restore wallets, check balances and vesting, send,
sign offline and watch addresses. See [docs/CLI_WALLET.md](docs/CLI_WALLET.md) (Filipino:
[docs/CLI_WALLET.fil.md](docs/CLI_WALLET.fil.md)).

## Verifying releases

Every release publishes `SHA256SUMS`; releases after v0.6.8 also have signed build provenance.
How to check a download: [docs/RELEASE_VERIFICATION.md](docs/RELEASE_VERIFICATION.md).

## Security

Report vulnerabilities privately, never in a public issue: see [SECURITY.md](SECURITY.md). What
nodes check and what they cannot: [docs/SECURITY_MODEL.md](docs/SECURITY_MODEL.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). To build
wallets, explorers or exchange integrations, start with
[docs/DEVELOPER_GUIDE.md](docs/DEVELOPER_GUIDE.md) and
[docs/EXCHANGE_INTEGRATION_KIT.md](docs/EXCHANGE_INTEGRATION_KIT.md).
