# Protocol amendment 5.1 — Creator NFTs (whitepaper Version 5.1)

Node release: **0.5.0** · Chain: `anet-private-mainnet-1` · Activation: block height **`45,000`**
(`src/creator_nft.rs`). Blocks below that height are validated with the earlier rules, so the whole
history stays valid.

Approved by the owner on 2026-12-03 as a logged feature-freeze exception (`FREEZE.md`). Supply,
issuance, the halving schedule, the 1,000-session threshold, vesting, the one-way bridge, the
network fee and all balances are unchanged. NFT Identity stays one per wallet and non-transferable.

## What changes

A new native token type, **Creator NFTs** (`anet-creator-nft-v1`, full rules in
`docs/CREATOR_NFT_SPEC.md`):

| Item | Rule |
|---|---|
| Edition | 1/1; the same artwork file (`content_hash`) can be published once |
| Publish | only wallets owning an NFT Identity sealed in an earlier block; no session requirement |
| Royalty | 0–10 %, fixed by the creator at publication, paid to the creator on every sale |
| Market | one fixed-price listing per token, priced in ANTS (minimum 10,000); a purchase signs the exact price and settles atomically on Layer 1 |
| Buyers | the same eligibility as `.ant` purchases: at least 1,000 verified mining sessions and a sealed Layer 1 settlement |
| Owners | can always transfer, list, re-price and cancel |
| Fees | each operation pays the v4.9 network fee of 25,000 ANTS; no platform fee or commission |
| Events | `CreatorNft` (`op` = `mint`, `transfer`, `list`, `cancel`, `buy`) with the signer's `auth`, plus its `NetworkFee` record |

Every node replays each `CreatorNft` event with the same rules, requires the exact sealed result
and its fee record, and rejects any `CreatorNft` event below the activation height. A sale moves
ANET between the buyer, the seller and the creator and never creates it.

## Verification before release

- 148 unit tests, including follower replay of mint, list, sale with royalty, replay refusal,
  activation height, identity and buyer eligibility.
- Devnet (`scripts/devnet/multinode-test.sh`, `creator-nft-ops.ts`): a producer and independent
  followers cross the activation height live, run real signed operations and serve identical tokens
  from their own verified ledgers with unchanged native supply.
