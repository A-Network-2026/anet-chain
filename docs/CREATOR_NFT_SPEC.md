# Creator NFTs — `anet-creator-nft-v1`

Node release: **0.5.0** · Protocol amendment: **5.1** (whitepaper Version 5.1) · Chain: `anet-private-mainnet-1` ·
Activation: block height **`45,000`** (`src/creator_nft.rs`, `CREATOR_NFT_ACTIVATION_HEIGHT`).

Creator NFTs are native 1/1 artworks on A-Network Layer 1. Owners of a sealed NFT Identity publish
them; anyone eligible can buy them for native ANET. The module is a fixed-function rule engine
built like `.ant` names (`src/domain.rs`): the producer runs `CreatorNftRegistry::prepare` when it
accepts a signed action, and every node re-runs it on each sealed `CreatorNft` event and requires
the identical result. There is no admin path: no operator can mint, move, freeze or burn a token.

## 1. Activation

Below block 45,000 the producer refuses every Creator NFT action ("Creator NFTs activate at block
45000") and every node rejects a block that seals a `CreatorNft` event. The whole earlier history
stays valid. Devnets may move the height with `ANET_TEST_CREATOR_NFT_HEIGHT`; the variable is
ignored on `anet-private-mainnet-1`.

## 2. Token

| Field | Rule |
|---|---|
| `token_id` | `ACN-` + first 20 uppercase hex characters of `sha256("anet-creator-nft-v1|" + CREATOR + "|" + content_hash)` |
| `creator` | the wallet that signed the mint; never changes |
| `owner` | the creator at mint; changes only by transfer or sale |
| `content_hash` | SHA-256 (64 lowercase hex) of the artwork file; unique across all Creator NFTs, so the same file can be published once |
| `metadata_hash` | SHA-256 of the canonical metadata JSON (name, description, image, creator, royalty) |
| `royalty_bps` | 0–1,000 (0–10 %), chosen by the creator at mint; never changes |
| `listing` | none, or one fixed-price listing `{price_ants, listed_height, listed_at}` |
| `last_sale_ants`, `sales_count` | sale history |
| `minted_height`, `minted_at` | the sealing block and its event time |

Edition size is always 1. Files are stored off-chain and bound by their hashes (§9).

## 3. Who may do what

| Operation | Signer | Rule |
|---|---|---|
| Publish (`cnft_mint`) | creator | owns an NFT Identity sealed in an **earlier** block; no session requirement |
| Transfer (`cnft_transfer`) | owner | to any other valid ANET wallet; removes an active listing |
| List (`cnft_list`) | owner | creates or replaces the fixed-price listing |
| Cancel (`cnft_cancel`) | owner | the token must be listed |
| Buy (`cnft_buy`) | buyer | not the owner; the **same eligibility as buying a `.ant` name**: at least 1,000 verified mining sessions and a sealed Layer 1 settlement (whitepaper v4.8, part N); operator bootstrap seats cannot buy |

Every operation also needs the signer to pay the network fee (§7).

## 5. Signed operations

Every operation is an `action-v1` envelope (`auth`) on chain `anet-private-mainnet-1`. The signed
payload contains exactly `route`, the fields below and, while the network fee applies,
`"network_fee_ants": 25000`. The node rebuilds the payload from the request body and requires it to
equal the signed payload, and each `(wallet, action)` nonce must be strictly increasing, so an
envelope can be used once.

| Route | `POST` | Signed fields |
|---|---|---|
| `cnft_mint` | `/creator-nft/mint` | `content_hash`, `metadata_hash`, `royalty_bps` |
| `cnft_transfer` | `/creator-nft/transfer` | `token_id`, `to` |
| `cnft_list` | `/creator-nft/list` | `token_id`, `price_ants` (10,000 – 2^53−1 ANTS) |
| `cnft_cancel` | `/creator-nft/cancel` | `token_id` |
| `cnft_buy` | `/creator-nft/buy` | `token_id`, `price_ants` (must equal the listing price) |

Request body: `{ "auth": <envelope>, ...the signed fields }`. Numbers may be JSON integers or
decimal strings; the body must use the representation that was signed. A purchase signs the exact
price, so a seller who changes the listing cannot charge more than the buyer approved.

A sale is atomic under the producer's state lock: the buyer pays `price_ants`; the creator receives
`royalty = floor(price_ants × royalty_bps / 10,000)`; the seller receives the rest; ownership moves to
the buyer and the listing is removed. If any check fails, nothing moves and no fee is charged. The
buyer's spendable balance (balance minus queued transfers) must cover the price plus the network
fee. Native transfers are not subject to the mined-coin vesting schedule, and neither is a purchase.

## 6. Reads

Served by the producer and by every follower from its own verified registry:

- `GET /creator-nft/config` — `standard`, `activation_height`, `next_block_height`, `active`,
  `max_royalty_bps`, `min_price_ants`, `max_price_ants`, `signed_actions`
- `GET /creator-nft/token/:token_id`
- `GET /creator-nft/owner/:wallet`, `GET /creator-nft/creator/:wallet` — newest mint first
- `GET /creator-nft/listings` — active listings, most recently listed first

Lists take `limit` (1–100, default 100) and `offset`. A listing view shows `royalty_ants` and
`seller_ants` for its price. On the producer, `pending: true` marks a token whose accepted operation
is not sealed yet.

## 7. Network fee

All five routes are network-fee routes of amendment v4.9: each accepted operation pays exactly
25,000 ANTS (0.00025 ANET) from its signer, sealed as a `NetworkFee` record next to the `CreatorNft`
event and distributed like every other network fee. There is **no platform fee** and no marketplace
commission; the royalty goes to the creator.

## 8. Verification by every node

For every block at or above the activation height, followers and `--verify-peer` check each
`CreatorNft` event: the signature on this chain, the nonce, the exact payload, the rules of §3 and
§5 against their own registry (the creator's NFT Identity sealed in an earlier block, the buyer's
eligibility on the state before the block), that the event attributes equal the replayed result,
and that a matching `NetworkFee` record exists. Native supply is conserved: a sale or fee moves
ANET and never creates it. Nodes rebuild the registry from sealed blocks at start-up.

## 9. Files (off-chain)

The A Network backend stores artwork and metadata by hash:

- `POST https://api.a-network.net/creator-nft/artwork` (signed-in NFT Identity holders): PNG, JPEG or
  WebP up to 5 MB, re-encoded to a square WebP without metadata; returns the `cnft_mint` payload.
  Up to 50 uploads per day.
- `GET https://api.a-network.net/creator-nft/artwork/:content_hash.webp`
- `GET https://api.a-network.net/creator-nft/metadata/:metadata_hash` — canonical JSON whose SHA-256
  is the `metadata_hash`

Artwork that breaks the creator rules can be hidden by the backend (HTTP 410). This removes the file
from A Network websites; it cannot change the token on Layer 1.
