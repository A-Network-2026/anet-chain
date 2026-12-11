# Contributing

ANET Core is open source under the MIT License (`LICENSE`). By contributing you agree that
your work is licensed under MIT; there is no CLA.

Before you start:

- **Security problems** are reported privately (`SECURITY.md`), never in issues or pull
  requests.
- **Consensus changes**, which change what blocks or transactions are valid, need an accepted
  ANET Improvement Proposal before they are merged (`docs/AIP.md`).
- **The feature freeze in `FREEZE.md` is active.** Accepted without an exception: bug fixes,
  security and reliability hardening, and chores (dependencies, CI, monitoring, docs).
  Anything else needs the owner's written approval, logged in `FREEZE.md`.
- Everyone follows `CODE_OF_CONDUCT.md`.

## Build and test

You need Rust through rustup (`rust-toolchain.toml` pins the compiler), Node.js 22.18 or
later for the TypeScript SDK, and Python 3.9 or later with `coincurve` for the Python
reference.

```bash
cargo build --release --locked
cargo test --release --locked
(cd sdk/typescript && npm ci && npm test && npm run build)
python3 -m unittest discover -s sdk/python
```

Before you push, run `cargo fmt` and `cargo clippy --release --locked --all-targets -- -D warnings`:
CI's lint job fails on any formatting difference or clippy warning.

The devnet tests in `scripts/devnet/` run a producer on a throwaway PostgreSQL and follower
nodes on localhost. They need cargo, Node.js 22.18+, python3, `psql`, and the PostgreSQL
server binaries (`initdb`, `pg_ctl`, `postgres`) on `PATH` or in `$PG_BIN`.

| Script | Covers |
|---|---|
| `multinode-test.sh` | A producer and three followers, signed native and ANRC-20 operations, outages, failover, hostile peers; with `ANET_TEST_AIP4_HEIGHT=0`, under AIP-4 from genesis |
| `unlock-boundary-test.sh` | Genesis Unlock at exactly 1,000 sessions, database outage, producer restart |
| `aip2-test.sh` | AIP-2 across its activation height, including its soft-fork behaviour; with `DEVNET_AIP4=1`, AIP-4 from that height too |
| `aip3-test.sh` | AIP-3 across its activation height: seats filling in and retiring, a producer restart without the Web2 database, a rogue fee recipient, soft-fork behaviour |
| `sealing-test.sh` | The producer seals a transfer only a credit of the same block funds in the next block, and lists an account whose fee share repays its own fee; an older release follows (`DEVNET_OLD_NODE`) |
| `exchange-sim-test.sh` | The exchange integration kit, end to end |
| `slow-db-test.sh` | A slow production database |

Run the ones your change touches, and all of them for a consensus change. A consensus change
also needs the full-history replay, which checks every mainnet block under the new code:

```bash
ANET_VERIFY_DIR=<unpacked chain-archive> cargo test --release -- --ignored verify_downloaded_history
```

The archive is published daily at
https://github.com/A-Network-2026/A-Network-2026/releases/tag/chain-archive.

CI also runs `cargo audit` and a secret scan. To run the scan yourself:
`gitleaks git --config .gitleaks.toml --redact .`

## How consensus changes are activated

1. The AIP is accepted and the owner's approval is logged in `FREEZE.md`.
2. The new rule only applies from an activation height listed in a published table, such as
   `AMENDMENTS` in `src/fee.rs` or `ACTIVATIONS` in `src/vesting.rs`. Without a mainnet entry
   the rule stays inactive on mainnet. Devnets set `ANET_TEST_*` variables, which mainnet
   ignores.
3. Unit tests, the devnet tests and the full-history replay pass.
4. The release that adds the mainnet height ships at least one day before that height and
   says which nodes must upgrade and by when. `GET /network/consensus` reports the rule, and
   the specification is sealed on Layer 1 with a `ProtocolUpdate` record.

A rule may cover the whole history only if every past block already satisfies it (amendment
5.2). Nothing may change the 21,000,000 ANET cap, the issuance schedule or existing balances.

## Commits and pull requests

- One logical change per pull request, with tests. Fill in the pull request template.
- Commit messages: a short summary line, then a body that explains why. During the freeze,
  start the summary with the `FREEZE.md` type (`fix:`, `security:`, `hardening:`,
  `chore:`). Release commits read `Release X.Y.Z: <summary>`.
- **`[skip render]`.** A push to `main` deploys the production producer on Render unless the
  commit message contains `[skip render]`. Put it in every commit that must not deploy:
  documentation, CI, packaging, and code that is not released yet.
- A `v*` tag publishes an ANET Core release from CI. Release asset names never change,
  because installers download them by name.
- No secrets, keys or personal data in code, fixtures, logs or history. A test key must be a
  public test fixture, allowlisted by exact value in `.gitleaks.toml` with the reason.
- Give a reason for every new dependency.
- Refactors of consensus code must not change behaviour.

## Review

One maintainer reviews and merges today; two-person review is not possible yet
(`GOVERNANCE.md`). Expect questions about consensus impact, tests and activation.
