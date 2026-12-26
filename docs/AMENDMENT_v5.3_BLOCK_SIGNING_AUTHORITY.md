# Protocol amendment 5.3 — block signing authority and the designated successor

Node release: **0.6.0** · Chain: `anet-private-mainnet-1` · Applies to the whole history: every
block already satisfies it, so it is a soft fork.

Approved by the owner on 2026-12-06 ("Fix all issues", after an independent review of the first
design) as a logged feature-freeze exception (`FREEZE.md`). Supply, issuance, fees and balances are
unchanged. Here "independent review" means a separate internal review, partly with AI tools, not an
external security audit; no external audit of ANET Core has been completed (`SECURITY.md`).

## 1. Problems fixed

| Problem | Before 0.6.0 |
|---|---|
| Nodes checked who signed a block only when `ANET_PRODUCER_ADDRESS` was set, and the operator guide did not set it | A peer could extend a community node's chain with blocks of its own |
| A block signature is not part of the block hash | A peer could strip the signatures, so even a pinned node accepted unsigned blocks during its first sync |
| The standalone verifier and the producer's startup never checked signatures | A forged chain could pass an audit |
| A producer started on an empty database created a new genesis block | A lost database meant a new, different chain |
| No tested way to rebuild a lost producer, and no plan for a lost key | The chain could stop for good |

## 2. The rule

| Chain position | Rule |
|---|---|
| 0 | The block is the mainnet genesis block `24f8723f…d49b` |
| 1 to 44,683 | Unsigned, or signed by the producer |
| From 44,684 (block height 44,677, the first signed block) | Signed by the producer `ANET42B8FE58FF57D3F095B5C26294DCD785C2B0` |

The rule is built into the node (`src/authority.rs`): the producer checks its stored chain at
startup and refuses to seal a block without the authorized key; followers check every block during
the first sync and on every restart; the standalone verifier and `--restore-from` check it too.
Nodes follow mainnet unless `--expect-chain-id` names another chain.

The rule uses chain positions (the number of blocks before a block), not the `block_height`
labels: in early history the labels fell behind the positions (today by 7), and a label can be
chosen freely, a position cannot.

## 3. The designated successor

`ANET6B2ADC37F70C51AB3943CBDEF2BB85E31D8E` is published as the successor key. Its private key is
kept offline. It has **no authority** today: no node accepts a block it signs.

If the producer key is lost or stolen:

1. The owner, or the successor key's holder, publishes a recovery release that adds one entry to
   the signer list: from position P, the position after the last valid producer block, blocks must
   be signed by the successor.
2. Node operators review that one-line change and upgrade. The successor rebuilds the producer
   from the public archive (`docs/DEPLOY.md`, "Recovery") and continues the chain from P. Its first
   block carries a `ProtocolUpdate` record of the release.

This is the procedure Satoshi Nakamoto described for a broken hash function: "come to some
agreement about what the honest block chain was before the trouble started, lock that in and
continue from there" (BitcoinTalk, 14 June 2010). The pinned position decides; clocks do not.

**Why not an automatic take-over after some days of silence.** It was the first design and an
independent review rejected it. A node cannot tell a dead producer from a quiet one (blocks are
made only when there is work; past pauses lasted 7.8 and 10.7 days) or from one it cannot reach. A
timer also depends on block times, which the producer chooses, and on each node's clock. Either
way two chains could form, and nodes never reorganise. A coordinated release cannot split upgraded
nodes, and it also handles a stolen key, which a timer cannot.

## 4. Rebuilding a lost producer

`anet-private-mainnet --restore-from <dir>` reads the archive layout (`head.json`, `page-*.json`),
checks that the producer's genesis configuration belongs to the chain (mainnet: SHA-256
`9ca1f341…31d8`, and its time equals block 0), verifies every block with the follower rules and
the producer's startup checks, then writes the whole history into an empty PostgreSQL database in
one transaction. It refuses a database that already holds a chain. The genesis configuration is
taken from `ANET_GENESIS_PATH` or, when none is there, from the archive: since 0.6.1 the producer
publishes it at `/genesis/producer-config.json` and the daily archive includes it, so the signing
key is the only part of a rebuild that is not public. Steps:
`docs/DEPLOY.md`, "Recovery". Mining activation also needs the A Network backend database; transfers,
the DEX, names and NFTs need only the producer.

## 5. Compatibility and checks

- All 45,402 production blocks were replayed under 0.6.0 (`sync::tests::verify_downloaded_history`),
  including the producer's startup validation. Stripping the signatures from the real history is
  rejected at position 44,684.
- A fresh follower with no settings verified the live chain (45,407 blocks) under the built-in rule.
- `scripts/devnet/multinode-test.sh` rebuilds a second producer from a downloaded history and
  checks that it serves the same chain.
- Older followers keep following: every block 0.6.0 accepts, 0.5.x accepts.
- `GET /network/consensus` publishes `verification.signatures_required_from_position` and
  `verification.designated_successor`.
