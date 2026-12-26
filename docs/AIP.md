# ANET Improvement Proposals (AIP)

An AIP is how anyone proposes a change to A Network Layer 1, in the way Bitcoin uses BIPs. Code
that changes what a node accepts never ships without an accepted AIP.

## Kinds

| Kind | Changes | Examples |
|---|---|---|
| Consensus | Which blocks or transactions are valid | value range (5.2), block signing authority (5.3) |
| Interface | RPC routes, SDK, wallet formats | `/network/fee`, signed actions |
| Process | How the project decides | this document |

## Lifecycle

1. **Discuss.** Open an issue titled `AIP draft: <title>` describing the problem.
2. **Draft.** Open a pull request adding `docs/aips/aip-<n>.md` with the sections below. Numbers
   are assigned in order.
3. **Review.** Maintainers and node operators review it in the open. Security findings go through
   `SECURITY.md`.
4. **Accept.** The owner approves it in writing; the approval is logged in `FREEZE.md`.
5. **Implement.** The pull request includes tests, the full-history replay below and a devnet run.
6. **Activate.** A release ships before the activation height; the specification is sealed on
   Layer 1 with a `ProtocolUpdate` record.

## Required sections

- **Motivation:** the problem, with evidence.
- **Specification:** exact rules, constants and activation height.
- **Compatibility:** soft fork (only narrows the rules; older nodes keep following) or hard fork
  (older nodes stop). Soft forks are preferred.
- **Security:** attacks considered and why they fail.
- **Test plan:** unit tests, `scripts/devnet/multinode-test.sh`, and the full-history replay:

  ```bash
  ANET_VERIFY_DIR=<unpacked chain-archive> cargo test --release -- --ignored verify_downloaded_history
  ```

  The archive is published daily at
  https://github.com/A-Network-2026/A-Network-2026/releases/tag/chain-archive.

## Activation rules

- Consensus changes activate at a published block height, at least one day after the release, so
  every node can upgrade first. A change that every past block already satisfies may apply to the
  whole history (amendment 5.2).
- Nothing may change the 21,000,000 ANET cap, the issuance schedule or existing balances.
- Every release states which nodes must upgrade and by when.

## Record

| Amendment | Title | Node | Kind | Activation |
|---|---|---|---|---|
| 4.9 | Fixed network fee and NFT Identity | 0.4.0 | Consensus | height 44,650 |
| 5.1 | Creator NFTs | 0.5.0 | Consensus | height 45,000 |
| 5.2 | Value range (Bitcoin block 74,638) | 0.5.1 | Consensus, soft fork | whole history |
| 5.3 | Block signing authority and designated successor | 0.6.0 | Consensus, soft fork | whole history |
| AIP-2 | Vesting follows the coins | 0.7.1 | Consensus, soft fork | height 48,000 |
| AIP-3 | Followers derive the fee-recipient validator set | 0.9.0 | Consensus, soft fork | height 53,000 |
| AIP-4 | Followers attribute every balance change; signed DEX and export records | 0.9.0 | Consensus, soft fork | height 58,000 |
| AIP-5 | Hash time-locked transfers for P2P atomic swaps | 0.10.0 | Consensus, every node upgrades | height 60,000 |
| AIP-6 | Reversible bridge for miners (White Paper v6.0) | draft | Consensus | none yet |
| AIP-7 | White Paper v6.0: circulating ANET for every wallet (DEX and atomic swaps), supply report | 0.10.0 | Consensus policy and interface | height 60,000 (with AIP-5) |
| AIP-8 | Retired bootstrap seats (their fee shares to the owner's wallet; their balances burned or moved to their owners once), native burns, and an issuance cap that burns never reopen | 0.11.0 | Consensus, every node upgrades | height 66,000 |
| AIP-9 | Post-quantum block authentication: ECDSA and SLH-DSA (FIPS 205) producer signatures, both required | 0.12.0 | Consensus | public testnet only; mainnet: none yet |

The texts are in `docs/AMENDMENT_v*.md` and `docs/aips/`; the post-quantum roadmap is
`docs/QUANTUM_PLAN.md`.
