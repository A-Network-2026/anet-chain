# Governance

How changes to ANET Core and the A Network Layer 1 rules are decided today, and what the
maintainers can and cannot do. This document changes only through a Process AIP
(`docs/AIP.md`).

## Roles

**Owner.** The GitHub account @A-Network-2026 owns this repository and its settings, runs the
production producer and holds its signing key. The owner approves AIPs and feature-freeze
exceptions (`FREEZE.md`) and appoints and removes maintainers and reviewers.

**Maintainers** review and merge changes, publish ANET Core releases and run the project's
public nodes. They control the official software and its releases, not user funds or
independent nodes:

- spending from a wallet needs its key: user transactions must be signed, and followers reject
  unsigned transactions other than the system records the rules allow;
- nobody can reverse confirmed blocks or change balances outside the rules;
- every operator decides which release to run, and followers reject blocks that break the
  rules, whoever produced them.

The producer, run by the owner, orders transactions, seals blocks and writes the system records
the rules allow, such as mining activation credits from the Web2 ledger and their clawback when
a wallet loses eligibility. Followers check these records against the published rules and caps
but cannot see the Web2 data (`docs/NODE_OPERATOR_GUIDE.md`, section 1). Keys that wallet
software holds for its users are outside this repository.

**Reviewers** review pull requests and AIPs and approve them or ask for changes. They cannot
merge or publish releases. Anyone may comment in public; appointed reviewers are listed in
`MAINTAINERS.md`.

**Node operators** run followers and verifiers, choose the software they run, review AIPs
(especially activation heights and upgrade windows) and report problems.

## Consensus changes

A change to which blocks or transactions are valid takes effect on mainnet only with all of:

1. an accepted AIP (`docs/AIP.md`);
2. tests: unit tests, the devnet tests in `scripts/devnet/`, and a replay of the full mainnet
   history showing that every past block still validates;
3. a published activation height, in a release that ships at least one day before it;
4. the owner's written approval, logged in `FREEZE.md`.

Nothing may change the 21,000,000 ANET cap, the issuance schedule or existing balances. Soft
forks are preferred.

## Emergencies

When a vulnerability or bug threatens consensus, supply, vesting or keys, maintainers may:

- publish a fix release before the AIP and the `FREEZE.md` entry are complete, and complete
  them afterwards (a consensus fix still needs an activation height, unless every past block
  already satisfies the new rule; `docs/AIP.md`);
- stop or reconfigure the project's own producer and public nodes;
- publish an advisory telling operators what to upgrade and by when.

Maintainers have no rollback authority. They cannot reverse confirmed transactions, rewrite
history that followers have verified, or change balances. If the producer key is lost or
stolen, recovery is a release that hands block signing to the published successor key from
the position after the last valid block (`docs/AMENDMENT_v5.3_BLOCK_SIGNING_AUTHORITY.md`).
Each operator decides whether to run it.

## Appointing and removing maintainers and reviewers

The owner appoints maintainers and reviewers from people with a public record of reviews or
contributions here, and removes them when they ask to step down, stop taking part, or break
`CODE_OF_CONDUCT.md` or this document. Each change is a pull request to `MAINTAINERS.md`
giving the reason, and repository access changes at the same time. A compromised account loses
access at once; the record follows.

## Current limitations

- **One maintainer.** @A-Network-2026 writes, reviews, merges and releases. Two-person review
  is not possible yet, so a consensus change can reach `main` and a release without a second
  reviewer. What partly makes up for it: CI on Linux, macOS and Windows, the devnet tests,
  the full-history replay, followers that reject invalid blocks whatever the release, build
  provenance on releases (`docs/RELEASE_VERIFICATION.md`) and the hourly chain monitor
  (`docs/MONITORING.md`).
- **No required reviews.** Since 8 December 2026 rulesets stop anyone, the owner included, from
  force-pushing or deleting `main` and from moving or deleting `v*` release tags. Reviews are
  not required: `.github/CODEOWNERS` names who should review each path but does not block
  anything yet.
- **Deploy on push.** A push to `main` deploys the production producer unless the commit
  message contains `[skip render]`.
- **No release signing key.** Releases are not signed with a maintainer-held key
  (`docs/RELEASE_VERIFICATION.md`).

## Target

- At least three reviewers besides the owner, one of them a security reviewer for the
  consensus-critical paths listed in `.github/CODEOWNERS`.
- Then a ruleset on `main` that requires pull requests, passing CI and code-owner review, with
  consensus-critical changes approved by the security reviewer and one other reviewer.
