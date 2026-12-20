# ANET Core documentation

An index of the documentation in this folder. Start with the [README](../README.md). Project
policies are at the top of the repository: [SECURITY.md](../SECURITY.md) (report
vulnerabilities privately), [CONTRIBUTING.md](../CONTRIBUTING.md),
[GOVERNANCE.md](../GOVERNANCE.md), [MAINTAINERS.md](../MAINTAINERS.md),
[CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md) and the feature freeze, [FREEZE.md](../FREEZE.md).

## Running ANET Core

- [NODE_OPERATOR_GUIDE.md](NODE_OPERATOR_GUIDE.md) — run a follower node on macOS, Linux, Windows or an Android phone (Termux), by hand or as a service (`packaging/`)
- [CLI_WALLET.md](CLI_WALLET.md) — command-line wallet in the node binary: create and restore wallets, balances and vesting, send, offline signing, watch-only (Filipino: [CLI_WALLET.fil.md](CLI_WALLET.fil.md))
- [RELEASE_VERIFICATION.md](RELEASE_VERIFICATION.md) — check release downloads: checksums and build provenance
- [MONITORING.md](MONITORING.md) — the hourly independent chain monitor
- [PRODUCER.md](PRODUCER.md) — run the producer node: design rules, Web2 sync, commands, environment, Render and Docker
- [DEPLOY.md](DEPLOY.md) — production deploy checklist, standby node, recovery and rollback
- [VALIDATOR_DEPLOYMENT_GUIDE.md](../VALIDATOR_DEPLOYMENT_GUIDE.md) — validator deployment guide; its section 0 (follower node) is current
- [VALIDATOR_RECRUITMENT_SPEC.md](../VALIDATOR_RECRUITMENT_SPEC.md) — validator recruitment spec; not live, kept as a historical record

## Building on A Network

- [DEVELOPER_GUIDE.md](DEVELOPER_GUIDE.md) — RPC, TypeScript SDK (`sdk/typescript`), wallet and explorer integration
- [API.md](API.md) — HTTP API of the producer: routes, signed payload examples, explorer pages, migration from `sender_seed`, UI activity schema checks
- [EXCHANGE_INTEGRATION_KIT.md](EXCHANGE_INTEGRATION_KIT.md) — native ANET for exchanges: formats, signing, deposits, withdrawals, finality, current blockers; Python reference in `sdk/python`
- [ANRC20_SPEC.md](ANRC20_SPEC.md) — the ANRC-20 native token standard
- [ANT_DOMAINS_SPEC.md](ANT_DOMAINS_SPEC.md) — `.ant` names: registry, resolution and domain marketplace
- [CREATOR_NFT_SPEC.md](CREATOR_NFT_SPEC.md) and [AMENDMENT_v5.1_CREATOR_NFTS.md](AMENDMENT_v5.1_CREATOR_NFTS.md) — Creator NFTs: 1/1 artworks with royalties and an on-chain fixed-price market (0.5.0, from block 45,000)

## Protocol changes

- [AIP.md](AIP.md) — ANET Improvement Proposals: how anyone proposes a change to Layer 1
- [aips/aip-1.md](aips/aip-1.md) — AIP-1: PI/ANET peer-to-peer market (draft)
- [aips/aip-2.md](aips/aip-2.md) — AIP-2: vesting follows the coins, unlocked ANET moves freely (approved; activation height 48,000, [activation proposal](aips/aip-2-activation.md))
- [aips/aip-3.md](aips/aip-3.md) — AIP-3: followers derive the fee-recipient validator set (owner answers recorded; activation height 53,000, release 0.9.0)
- [aips/aip-4.md](aips/aip-4.md) — AIP-4: followers attribute every balance change; DEX, wrap, unwrap and export records carry the wallet's signed request (accepted; activation height 58,000, release 0.9.0)
- [aips/aip-5.md](aips/aip-5.md) — AIP-5: hash time-locked transfers for P2P atomic swaps with BNB Chain (committed, not released; activation height 60,000)
- [aips/aip-8.md](aips/aip-8.md) — AIP-8: retired bootstrap seats, native burns and a burn-proof issuance cap (approved 20 Dec 2026; block 66,000, ANET Core 0.11.0)
- [AMENDMENT_v4.9_NETWORK_FEE_AND_NFT_IDENTITY.md](AMENDMENT_v4.9_NETWORK_FEE_AND_NFT_IDENTITY.md) — fixed 25,000 ANTS network fee and native NFT Identity records (0.4.0)
- [AMENDMENT_v5.2_VALUE_RANGE.md](AMENDMENT_v5.2_VALUE_RANGE.md) — value range: amount plus fee at most 21,000,000 ANET in every transaction (0.5.1)
- [AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md](AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md) — block signing authority and the designated successor (0.6.0)
- [CONSENSUS_TRANSITION_PROPOSAL.md](CONSENSUS_TRANSITION_PROPOSAL.md) — proposal and security analysis for multi-validator consensus (not implemented)
- [QUANTUM_PLAN.md](QUANTUM_PLAN.md) — the post-quantum plan

## Security and audits

- [SECURITY_MODEL.md](SECURITY_MODEL.md) — double spending, replay, copied chains, finality, and what followers cannot check
- [AUDIT_2026-11-13.md](AUDIT_2026-11-13.md) — repository and infrastructure audit
- [PRODUCTION_REPORT_2026-11-13.md](PRODUCTION_REPORT_2026-11-13.md) — production report of 2026-11-13 (updated 2026-11-14)

## Archive

- [archive/](archive/README.md) — historical notes from May to August 2026, kept for the record and not maintained
