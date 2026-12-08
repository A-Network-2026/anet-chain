# Security policy

This policy covers this repository: the ANET Core node (`anet-private-mainnet`), its release
binaries, the installers in `packaging/`, the SDKs in `sdk/` and the CI workflows in
`.github/`.

## Report a vulnerability privately

Do not open a public issue, pull request or discussion about a vulnerability.

- **GitHub private vulnerability reporting:** on the repository's **Security** tab choose
  **Report a vulnerability**, or open
  https://github.com/A-Network-2026/anet-chain/security/advisories/new
- **Email:** info@a-network.net, with "Security" in the subject.

Include what is affected (file, function, endpoint, release or commit), how to reproduce it,
preferably on a local devnet (`scripts/devnet/`) or your own node, the impact you expect, and
whether and how you want to be credited.

## Scope

In scope:

- **Consensus:** block and transaction validity, the producer signature rule, activation
  heights, and any case where followers or the verifier (`--follow-peer`, `--verify-peer`)
  accept a block they should reject, or reject a valid one.
- **Supply:** anything that creates ANET beyond the 21,000,000 ANET cap
  (1 ANET = 100,000,000 ANTS) or outside the issuance and activation rules, or that changes
  existing balances.
- **Vesting:** coins that unlock earlier than the rules allow (activation vesting, AIP-2).
- **Keys and signatures:** signature verification, replay, nonces, address derivation,
  handling of the producer's signing key, and key handling in the SDKs.
- **Node RPC and explorer:** crashes or unintended behaviour from crafted requests or peer
  data, injection in explorer pages.
- **Release integrity:** CI workflows, release binaries, `SHA256SUMS`, build provenance and
  the installers.

Out of scope:

- The mobile app, the website and the Web2 mining backend, which are not in this repository.
  Report problems with them to info@a-network.net.
- Volumetric denial of service and spam.
- Findings in third-party services (GitHub, Render) that this repository does not cause.
- Vulnerable dependencies with no exploitable path through this node. Open a normal issue
  once the advisory is public.
- Social engineering and physical attacks.

## Supported versions

Security fixes go into `main` and the next release. Only the latest release,
https://github.com/A-Network-2026/anet-chain/releases/latest, is supported; node operators
should upgrade to it.

## What to expect

The project has one maintainer, so these are goals, not guarantees:

| Step | Goal |
|---|---|
| Acknowledge the report | 48 hours |
| Assess validity and severity | 5 business days |
| Fix a critical issue (consensus failure, supply or vesting bypass, forged signature, key exposure) | 14 days |
| Fix other issues | 30 days, or the next release |

We agree a disclosure date with you, normally after a fixed release is out and node operators
have had time to upgrade. A consensus fix may need a published activation height
(`docs/AIP.md`). The maintainer cannot reverse confirmed transactions (`GOVERNANCE.md`).

There is no bug bounty and no payment is promised. Reporters who want credit are named in the
advisory and the release notes.

## Good-faith research

Test against your own node, a local devnet or a copy of the public chain data. Do not attack
the production nodes or other people's nodes, do not access data or funds that are not yours,
and stop once you can show the problem. We will not pursue legal action against research that
follows these rules and is reported privately.

## Audits

No independent security audit of the node has been completed. `docs/AUDIT_2026-11-13.md` is
the project's own review.
