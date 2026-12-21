# ANET Core HTTP API

Routes, signed payloads and explorer pages of the node started with `--bootstrap --start-node`
(the producer; see [PRODUCER.md](PRODUCER.md)). Follower nodes serve the read-only subset listed in
[NODE_OPERATOR_GUIDE.md](NODE_OPERATOR_GUIDE.md#7-read-only-rpc). How wallets, explorers and
applications use the RPC, with the TypeScript SDK: [DEVELOPER_GUIDE.md](DEVELOPER_GUIDE.md).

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
- `GET /network/treasury`
- `GET /network/capabilities`
- `GET /network/fee` — fixed network fee rules and whether they apply to the next block
- `GET /supply` (ANET Core followers since 0.10.0, the producer too from 0.11.0) — native supply as the node verified it from every block: issuance, burned, outstanding, locked, spendable, remaining (`docs/aips/aip-7.md`, `docs/aips/aip-8.md`); any website may read it ([CORS](#cors-0111)). Fields: [Supply and burn reports](#supply-and-burn-reports-0110)
- `GET /burns?limit=50&offset=0` (0.11.0, every node) — every sealed record that burned native ANET, newest first, with the retired bootstrap seats' moves; the burned total equals `/supply`'s `burned_ants`. Fields: [Supply and burn reports](#supply-and-burn-reports-0110)
- `GET /transactions/:hash` (0.11.1, every node) — a transaction or signed action by its hash: the record, its block, its index in the block and its status. Fields: [Explorer reads](#explorer-reads-0111)
- `GET /accounts/top?limit=50&offset=0` (0.11.1, every node) — every verified account by total balance, system addresses included, with the total count. Fields: [Explorer reads](#explorer-reads-0111)
- `GET /stats/daily?days=30` (0.11.1, every node) — blocks, transactions, events, fees and new accounts per UTC day, and how many of those days are complete. Fields: [Explorer reads](#explorer-reads-0111)
- `GET /identity/nft/id/:identity_id`, `GET /identity/nft/owner/:wallet` — native NFT Identity records

Native DEX API (Layer 1):

- `GET /dex/pools`
- `GET /dex/pools/:symbol`
- `GET /dex/pools/:symbol/audit`
- `POST /dex/wrap`
- `POST /dex/unwrap`
- `POST /dex/pools/create`
- `POST /dex/pools/add-liquidity`
- `POST /dex/pools/remove-liquidity`
- `POST /dex/swap/quote`
- `POST /dex/swap/execute`

ANRC-20 API (Layer 1 token foundation):

- `GET /tokens/anrc20`
- `GET /tokens/anrc20/:symbol`
- `POST /tokens/anrc20/create`
- `POST /tokens/anrc20/mint`
- `POST /tokens/anrc20/transfer`
- `POST /app/activity` (and `POST /ui/activity` alias)

`.ant` names API (native naming module, see `docs/ANT_DOMAINS_SPEC.md`):

- `GET /domains/name/:name`, `GET /domains/name/:name/history`
- `GET /domains/reverse/:address`, `GET /domains/owner/:address`, `GET /domains/market`
- `POST /domains/register`, `/domains/transfer`, `/domains/resolver`, `/domains/primary`
- `POST /domains/market/list`, `/domains/market/cancel`, `/domains/market/buy`, `/domains/market/bid`, `/domains/market/settle`

Hash time-locked transfers API (AIP-5, from block 60,000 on mainnet, see `docs/aips/aip-5.md` §2.6):

- `POST /htlc/lock` — signed (`htlc_lock`, pays the network fee): lock ANET for `recipient` under `hashlock` until `expiry_height`
- `POST /htlc/claim` — unsigned, from anyone: `{"id", "preimage"}`, the 32-byte secret as 64 hex characters
- `POST /htlc/refund` — unsigned, from anyone: `{"id"}`, from the expiry height
- `GET /htlc/:id`, `GET /htlc?wallet=&status=` — locks, with `"pending": true` for an operation not yet sealed
- `GET /accounts/eligible?offset=&limit=` — wallets with 1,000 sealed sessions (the sellers), at every height

Native burns API (AIP-8, from block 66,000 on mainnet, see `docs/aips/aip-8.md` §2.4):

- `POST /native/burn` — signed (`native_burn`, pays the network fee): `{"wallet", "amount_ants", "auth"}` burns that much of the wallet's unlocked ANET for good (sealed as `AnetBurned`; never an export, so no wANET is released). Payload: `{"route": "native_burn", "wallet", "amount_ants", "network_fee_ants": 25000}`. Answer: `{"wallet", "amount_ants", "ants_balance", "anet_balance", "block_height", "pending": true}`. Coins still vesting cannot be burned (400), nor more than the wallet's unlocked ANTS after the fee and its queued transfers (400); a replayed or stale nonce is 409. Before the AIP-8 height it answers 400 "AIP-8 (native burns) is not active yet: it activates at block 66000"

### Supply and burn reports (0.11.0)

`GET /supply` (unchanged fields kept; new fields marked *0.11.0*):

| Field | Meaning |
|---|---|
| `chain_id`, `height`, `block_time` | The chain and the last verified block |
| `max_supply_ants` | 21,000,000 ANET in ANTS |
| `activation_issued_ants` | ANTS credited by sealed mining activation |
| `legacy_issuance_ants` | ANTS issued before the issuance checkpoint (position 4,777), itemized |
| `issued_ants` *0.11.0* | Cumulative issuance: `activation_issued_ants` + `legacy_issuance_ants`. Burns never lower it |
| `burned_ants` | Every ANT a sealed record destroyed: exports (`NativeBurned`), activation clawbacks, and from AIP-8 native burns (`AnetBurned`) and the burned bootstrap seat (`SeatRetired`, `disposition: burn`) |
| `burned_by_kind` *0.11.0* | `burned_ants` by record kind (`export`, `activation_clawback`, `native_burn`, `seat_burn`) |
| `burn_records` *0.11.0* | Records `GET /burns` lists (seat moves included) |
| `seat_moved_ants` *0.11.0* | ANTS the retirement block moved from a seat to its owner's wallet (not burned) |
| `outstanding_ants` | Native ANET that exists: wallets, DEX pool reserves and the ANET backing WANET |
| `locked_ants`, `spendable_ants` | AIP-2: still vesting; the rest of `outstanding_ants` |
| `remaining_ants` | `max_supply_ants` − `issued_ants`: what mining may still issue. Burned ANET never makes room for new issuance (from 0.11.0; before, max − activation − legacy, the same value) |
| `remaining_basis` *0.11.0* | How `remaining_ants` is computed, in words |
| `reconciles` | `issued_ants` − `burned_ants` = `outstanding_ants` |
| `source` | The node that verified it: a follower, or the producer's own follower ledger over its sealed blocks |

`GET /burns?limit=&offset=`: `limit` 50 by default, 1 to 500; `offset` 0 by default; 400 if either is
not a whole number; 503 until the node's ledger is verified.

```json
{"chain_id": "anet-private-mainnet-1", "height": 66000, "count": 2,
 "burned_ants_total": 26000, "moved_ants_total": 27000,
 "burned_by_kind": {"seat_burn": 26000}, "offset": 0, "limit": 50,
 "records": [
  {"height": 66000, "block_hash": "…", "kind": "seat_burn",
   "wallet_or_seat": "ANETE53B24FD164529753D5B2CEA1251D616C923", "ants": 26000,
   "to": null, "request_id": null, "bridge_burn_id": null, "sealed_at": "2027-…Z"},
  {"height": 66000, "block_hash": "…", "kind": "seat_move",
   "wallet_or_seat": "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44", "ants": 27000,
   "to": "ANET6944C13C29BAD50748B19D83E7B79CB06CC1", "request_id": null,
   "bridge_burn_id": null, "sealed_at": "2027-…Z"}]}
```

(Amounts as of block 50,150; the real ones include the seats' fee shares until block 65,999.)
`kind`: `export` (`NativeBurned`; `bridge_burn_id` is its `burn_id`), `activation_clawback`
(`SessionActivationClawback`), `native_burn` (`AnetBurned`; `request_id` is the signed request's
`action_hash`), `seat_burn` and `seat_move` (`SeatRetired`). Every kind but `seat_move` is a burn;
`count` and `burned_ants_total` cover all records, not only the page.

Records (AIP-8, from block 66,000):

- `SeatRetired`: `address` (the seat), `disposition` (`burn` or `move`), `to` (a move's destination),
  `amount_ants` (the seat's whole balance), `locked_ants` and `installments` (`[{"ants", "unlock_ms"}]`,
  its coins still vesting; a move keeps their dates at the destination). Only in the first block at or
  above the AIP-8 height, one per bootstrap seat, first in the block.
- `AnetBurned`: `address`, `amount_ants`, `auth` (the signed `native_burn` request), with its
  `NetworkFee` record.

### Explorer reads (0.11.1)

The producer and every follower answer these from the blocks they verified, in the same JSON. A
node keeps a read index of its blocks (`src/chain_index.rs`): built at startup and updated as each
block is applied, after the node's follower ledger accepted the block, so it never changes what the
node accepts. It holds one entry per sealed transaction or signed action (the 32-byte hash and a
chain position, about 60 bytes with the table's spare capacity) and one per UTC day; the records
themselves are read from their block. Mainnet at block 50,724: 1,388 hashes and 216 days, about
0.1 MB; rebuilding it added no measurable time to a follower's 2.3–2.9 s startup re-verification.

`GET /transactions/{hash}`: `hash` is 64 hex digits, either case, `0x` optional. It finds a block
transaction by its id (its `tx_hash`; for an unsigned system transfer, the SHA-256 of its JSON), and
a signed action recorded as an event by the hash an event carries: its `tx_hash`, the `action_hash`
of the signed request it seals (`auth`: ANRC-20, `.ant`, Creator NFT, NFT Identity, HTLC lock,
native burn, bridge export, and from AIP-4 the DEX records), or the `action_hash` of a `NetworkFee`
record (before AIP-4 a DEX swap is identified only there).

| Field | Meaning |
|---|---|
| `hash` | The hash asked for, in lowercase |
| `kind` | `transaction` (in the block's `transactions`) or `action` (in its `events` only) |
| `status` | `confirmed`; the producer also answers `pending` for a transfer or action it accepted for its next block |
| `block_height`, `block_position`, `block_hash`, `block_time` | The first block that seals it: `block_position` is its chain position (`/blocks?from=&to=&position=true`; early mainnet heights repeat), `block_time` its `epoch_end`. `null` while pending |
| `index` | Its position in the block's `transactions` (`transaction`) or `events` (`action`: the first event that carries the hash); `null` while pending |
| `confirmations` | Blocks from that block to the node's tip, both included; 0 while pending |
| `transaction` | The transaction as sealed, or `null` |
| `events` | Every event of that block that carries the hash, each with its `index` |

An unknown hash is 404 `{"error": "transaction … not found in the … blocks this node verified"}`, a
malformed one 400. Mainnet, block 165 (a bridge credit) and a DEX swap at block 48,404:

```json
{"block_hash": "119bd86b9fffc88622611da5704861317e429bc83b3ddb4fe6918c9818e1a154", "block_height": 165,
 "block_position": 169, "block_time": "2026-05-31T12:36:28Z", "confirmations": 50564,
 "events": [{"attributes": {"amount": "986056", "from": "ANET000000000000000000000000000000000000",
   "symbol": "ANET", "to": "ANETBE1255DB10D0E65B8EF5AA7B606D5177B14F"}, "event_type": "TokenTransferred",
   "index": 1, "timestamp": "2026-05-31T12:36:26.228510608Z",
   "tx_hash": "457d2b18ba59615cd4844c4e94fa7c9ae5f3718425132c5663443dde3b254498"}],
 "hash": "457d2b18ba59615cd4844c4e94fa7c9ae5f3718425132c5663443dde3b254498", "index": 0,
 "kind": "transaction", "status": "confirmed",
 "transaction": {"amount_ants": 986056, "chain_id": "anet-private-mainnet-1", "fee_ants": 1000,
   "from": "ANET000000000000000000000000000000000000",
   "memo": "bridge:evm:0x403a4feea774e772affbee9c8d9a4d724f537313eda2bb166650f7d481452b03", "nonce": 0,
   "payload": {}, "timestamp": "2026-05-31T12:36:26.179579869Z",
   "to": "ANETBE1255DB10D0E65B8EF5AA7B606D5177B14F", "tx_type": "transfer"}}
```

```json
{"block_hash": "646c61fa5d3ef36ee08553fefc827f32b0bc1cea96a83cf323157cd34fbea298", "block_height": 48404,
 "block_position": 48411, "block_time": "2026-12-14T20:39:36Z", "confirmations": 2322,
 "events": [{"attributes": {"action_hash": "fe2d58fac7772f0f322746407ccdc6d0129ca081771e69af1efee822c765a109",
   "fee_ants": "25000", "nonce": "1797280771036", "payer": "ANET467DB4EEB1513402D5ACA10A3177FD669CAA",
   "route": "dex_swap"}, "event_type": "NetworkFee", "index": 1, "timestamp": "2026-12-14T20:39:34.234988161Z"}],
 "hash": "fe2d58fac7772f0f322746407ccdc6d0129ca081771e69af1efee822c765a109", "index": 1,
 "kind": "action", "status": "confirmed", "transaction": null}
```

`GET /accounts/top?limit=&offset=`: every account the node's ledger verified, by total balance, then
address. `limit` 50 by default, 1 to 100; `offset` 0 by default; 400 if either is not a whole number;
503 until the ledger is verified. `total` counts every account, not only the page. Nothing is left
out: addresses no key controls are listed with their `kind`.

| Field | Meaning |
|---|---|
| `rank` | 1 for the largest balance |
| `kind` | `wallet`, `bootstrap_seat` (one of the chain's compiled bootstrap validator seats), or a system address: `fee_reserve` (`__tpow_fee_reserve__`), `htlc_escrow` (`__htlc_escrow__`), `ant_market_escrow` (`__ant_market_escrow__`), `bridge_treasury` (`ANET000…000`, the sender of bridge credits, which nets to zero); `other` for any other name |
| `ants_balance` | Total native balance in ANTS, locked coins included |
| `locked_ants`, `spendable_ants` | AIP-2: coins still vesting at the time of the request, and the rest of the balance, as `/supply` counts them (queued transfers are not subtracted) |
| `sessions` | Sealed session count |
| `validator` | The address is a fee recipient (`miners`) of the node's last block |

```json
{"accounts": [
  {"address": "ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44", "ants_balance": 27000, "kind": "bootstrap_seat",
   "locked_ants": 0, "rank": 5, "sessions": 1000, "spendable_ants": 27000, "validator": true},
  {"address": "ANETE53B24FD164529753D5B2CEA1251D616C923", "ants_balance": 26000, "kind": "bootstrap_seat",
   "locked_ants": 1000, "rank": 6, "sessions": 1000, "spendable_ants": 25000, "validator": true},
  {"address": "__tpow_fee_reserve__", "ants_balance": 2000, "kind": "fee_reserve", "locked_ants": 0,
   "rank": 7, "sessions": 0, "spendable_ants": 2000, "validator": false}],
 "chain_id": "anet-private-mainnet-1", "height": 50725, "limit": 3, "offset": 4, "total": 13}
```

`GET /stats/daily?days=`: the last `days` UTC days (30 by default, 1 to 90; 400 if not a whole
number) up to the day of the node's last block, oldest first, from the first block's day on; a day
without a block is listed with zeros. Per day, by each block's `epoch_end`: `blocks`, `transactions`
(the blocks' `transactions`), `events`, `fees_ants` (their `total_fees_ants`) and `new_accounts`
(accounts the ledger first saw in those blocks). A day is `complete` once the node holds a block of a
later day: blocks never go back in time, so its totals are final. Only the last day can be
incomplete; `complete_days` counts the others. `block_time` is the `epoch_end` of the last block.

```json
{"block_time": "2026-12-21T14:00:04Z", "chain_id": "anet-private-mainnet-1", "complete_days": 2,
 "days": [
  {"blocks": 347, "complete": true, "date": "2026-12-19", "events": 86469, "fees_ants": 0, "new_accounts": 1, "transactions": 0},
  {"blocks": 382, "complete": true, "date": "2026-12-20", "events": 789, "fees_ants": 0, "new_accounts": 0, "transactions": 0},
  {"blocks": 184, "complete": false, "date": "2026-12-21", "events": 399, "fees_ants": 0, "new_accounts": 0, "transactions": 0}],
 "height": 50725}
```

### CORS (0.11.1)

- **Public read routes**, on the producer: the chain, ledger and network reads that use no cookie and
  no admin key (`public_read_routes` in `src/rpc.rs`: `/health`, `/ready`, `/sync/head`, `/blocks…`,
  `/accounts/…` except the Web2 views, `/transactions/{hash}`, `/stats/daily`, `/supply`, `/burns`,
  `/network/…`, `/tokens/anrc20…`, `/dex/pools…`, `/htlc…`, `/domains/…`, `/creator-nft/…`,
  `/identity/nft/…`, `/sessions/…`, `/validators…` and the `/genesis/…` files); on a follower, every
  route. Any website may read them: `GET`, `HEAD` and their preflights get
  `access-control-allow-origin: *`, methods `GET` and `HEAD`, headers `accept` and `content-type`, and
  never `access-control-allow-credentials`, so a browser sends no cookie through them.
- **Everything else** keeps the credentialed policy of earlier releases: only `https://a-network.net`
  and `https://www.a-network.net` (plus the local development origins of `CORS_ALLOW_LOCALHOST=true`),
  with cookies. That covers every `POST` (a `POST` from another origin gets no
  `access-control-allow-origin`), the admin-key, bridge and wallet-migration routes, the Web2 views
  (`/web2/…`, `/account/full/…`, `/stats/investor`) and the explorer pages with their sign-in.
- The website's own origins keep the credentialed answer on the public read routes too: the DEX reads
  them with `credentials: 'include'`, which a `*` answer would make browsers refuse.

Notes:

- Transfer, DEX, ANRC-20 and `.ant` mutation routes use signed payload authorization.
- Each ANRC-20 operation seals its signed authorization in the block (`TokenTransferred` event, `op` and `auth` attributes), and every bridge export records a `NativeBurned` event, so follower nodes can verify token operations and native supply independently (see `docs/ANRC20_SPEC.md`).
- A bridge burn (`POST /bridge/burn`) seals its release in its `NativeBurned` export record (from 0.8.2): `burn_id`, `bsc_recipient`, `token_symbol`, `release_deadline` and `auth`, the wallet's signed request. Each vault signer reads the record from its own node and checks the wallet's signature before it signs the BSC release, so it never relies on the producer's database.
- Each `.ant` operation is sealed as an `AntDomain` event with its signed authorization; followers replay it with the same rules and check that the market escrow equals the open bids.
- Seed phrase / private key transport is disabled for transaction authorization.
- Explorer auth lifecycle actions now emit on-chain `AppActivity` events (`explorer_login_success`, `explorer_logout`, and consistent `explorer_login_rejected_*` outcomes) and are finalized in blocks as audit metadata.
- Web and mobile UI telemetry can be posted to `POST /app/activity` (`source`: `web` or `inapp`, `action`: `[a-z0-9_]+`). Backend records these as on-chain `AppActivity` with `ui_` action prefix.
- Shared integration contract for UI teams: `docs/archive/UI_ACTIVITY_CONTRACT_2026-05-10.md`.
- Versioned JSON Schema for UI activity payload CI validation: `schemas/ui-activity/v1.schema.json`.
- Wallet must have at least `1,000` completed sessions to use DEX routes.
- DEX pools are native to this Layer 1 node and use ANET (ANTS units) against an additional network asset symbol (example: `USDA`).
- `WANET` is the 1:1 wrapped ANET symbol for internal routing. It is not a price-discovery pair by itself.
- `POST /dex/wrap` debits native ANET and credits `WANET` 1:1 inside the same eligible wallet.
- `POST /dex/unwrap` burns `WANET` and credits native ANET 1:1 back to the same eligible wallet.
- Primary market pools should use clearly labeled reserve assets such as `USDC_BSC`, `USDT_BSC`, or `BTC_BTC` until a reserve-proof module verifies external backing on L1. Do not label an operator-issued receipt as canonical `USDC`, `USDT`, or `BTC`.
- Native ANET issuance remains mining-only in production. Admin native-mint and admin DEX liquidity routes are not exposed by the node.
- A pool's public audit endpoint distinguishes wallet-debited liquidity from
  admin-generated bootstrap reserves. `/dex/pools` and swap/liquidity routes
  expose only confirmed wallet-debited pools whose ANRC-20 pool escrow matches
  the reserve ledger.
- The declared L1 external reserve treasury is
  `0x9C7C1058fdc9b710f688ECb7562924D9AE771417` on BNB Smart Chain. Native pool
  actions use the separately configured `ANET_L1_TREASURY_ADDRESS`.
- An optional native Bitcoin reserve is configured with
  `ANET_L1_BITCOIN_TREASURY_ADDRESS`, with control proven by
  `ANET_L1_BITCOIN_PROOF_TXID`. Confirmed BTC can back only a separately audited
  `ANET/BTC` reserve-backed market, never the stablecoin pool.
- L2 is a separate market. Its balances, liquidity, and pricing are never
  counted as L1 liquidity or price discovery.
- L1 follows a Bitcoin-inspired fixed-function model. Its current DEX and token
  features are native consensus modules, not user-deployed smart contracts.
- General smart contracts and an L1 EVM are unavailable. They cannot be enabled
  by an operator flag; activation requires an audited, versioned consensus
  upgrade at a publicly announced block height.
- Production launch requirements and the bootstrap-exclusion flow are
  documented in `docs/archive/LIQUIDITY_LAUNCH.md`.

Signed transaction payload example (`POST /transactions`):

```json
{
  "tx_type": "transfer",
  "from": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "to": "ANETFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
  "amount_ants": 1000,
  "fee_ants": 1000,
  "nonce": 1,
  "timestamp": "2026-05-10T08:00:00Z",
  "chain_id": "anet-mainnet",
  "payload": {
    "memo": "signed transfer"
  },
  "signature": "<65-byte-recoverable-signature-hex>",
  "tx_hash": "<sha256-canonical-hash-hex>"
}
```

Signed action authorization envelope (used by DEX and ANRC-20 mutation routes):

```json
{
  "auth": {
    "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
    "nonce": 9,
    "timestamp": "2026-05-10T08:01:00Z",
    "chain_id": "anet-mainnet",
    "payload": {
      "route": "dex_swap"
    },
    "signature": "<65-byte-recoverable-signature-hex>",
    "action_hash": "<sha256-canonical-action-hash-hex>"
  }
}
```

For every mutation route, `auth.payload` must exactly match the normalized
request fields documented by that route. The node rejects route-only
signatures, altered amounts/recipients, and stale or replayed action nonces.

Wrap payload example (`POST /dex/wrap`):

```json
{
  "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "auth": {
    "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
    "nonce": 10,
    "timestamp": "2026-05-10T08:02:00Z",
    "chain_id": "anet-mainnet",
    "payload": {
      "route": "dex_wrap",
      "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
      "amount_ants": 500000000
    },
    "signature": "<65-byte-recoverable-signature-hex>",
    "action_hash": "<sha256-canonical-action-hash-hex>"
  },
  "amount_ants": 500000000
}
```

Unwrap payload example (`POST /dex/unwrap`):

```json
{
  "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "auth": {
    "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
    "nonce": 11,
    "timestamp": "2026-05-10T08:03:00Z",
    "chain_id": "anet-mainnet",
    "payload": {
      "route": "dex_unwrap",
      "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
      "amount_units": 500000000
    },
    "signature": "<65-byte-recoverable-signature-hex>",
    "action_hash": "<sha256-canonical-action-hash-hex>"
  },
  "amount_units": 500000000
}
```

Create pool payload example (`POST /dex/pools/create`):

```json
{
  "provider": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "auth": {
    "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
    "nonce": 12,
    "timestamp": "2026-05-10T08:04:00Z",
    "chain_id": "anet-mainnet",
    "payload": {
      "route": "dex_create_pool",
      "provider": "ANET1234567890ABCDEF1234567890ABCDEF1234",
      "token_symbol": "WANET",
      "anet_amount_ants": 500000000,
      "token_amount_units": 500000000,
      "fee_bps": 5
    },
    "signature": "<65-byte-recoverable-signature-hex>",
    "action_hash": "<sha256-canonical-action-hash-hex>"
  },
  "token_symbol": "WANET",
  "anet_amount_ants": 500000000,
  "token_amount_units": 500000000,
  "fee_bps": 5
}
```

Stable pool bootstrap example (`POST /dex/pools/create`):

```json
{
  "provider": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "auth": {
    "wallet": "ANET1234567890ABCDEF1234567890ABCDEF1234",
    "nonce": 13,
    "timestamp": "2026-05-10T08:05:00Z",
    "chain_id": "anet-mainnet",
    "payload": {
      "route": "dex_create_pool",
      "provider": "ANET1234567890ABCDEF1234567890ABCDEF1234",
      "token_symbol": "USDT",
      "anet_amount_ants": 500000000,
      "token_amount_units": 500000000,
      "fee_bps": 30
    },
    "signature": "<65-byte-recoverable-signature-hex>",
    "action_hash": "<sha256-canonical-action-hash-hex>"
  },
  "token_symbol": "USDT",
  "anet_amount_ants": 500000000,
  "token_amount_units": 500000000,
  "fee_bps": 30
}
```

Swap quote payload example:

```json
{
  "token_symbol": "USDA",
  "amount_in": 10000000,
  "anet_to_token": true
}
```

## Explorer

- `/explorer` dashboard
- `/explorer/blocks`
- `/explorer/blocks/:height`
- `/explorer/accounts/:address`
- dashboard includes a Colony Transfer form that posts to `/transactions`

Example transaction payload:

```json
{
  "tx_type": "transfer",
  "from": "ANET1234567890ABCDEF1234567890ABCDEF1234",
  "to": "ANETFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
  "amount_ants": 1000,
  "fee_ants": 1000,
  "nonce": 1,
  "timestamp": "2026-05-10T08:00:00Z",
  "chain_id": "anet-mainnet",
  "payload": {
    "memo": "signed transfer"
  },
  "signature": "<65-byte-recoverable-signature-hex>",
  "tx_hash": "<sha256-canonical-hash-hex>"
}
```

This ANTS Mainnet now uses signed payload validation and nonce-based replay protection for production transaction authorization.

## Migration notes: sender_seed -> signed payloads

If your client previously submitted `sender_seed`, migrate to local-signing flow.

Required migration steps:

1. Build canonical payload locally on the client.
2. Hash locally using SHA256.
3. Sign locally using wallet private key (secp256k1 recoverable signature).
4. Submit only signed payload fields to node routes.
5. Track wallet nonce and increment monotonically per action.

Transaction route migration (`POST /transactions`):

- Old: `from`, `to`, `amount_ants`, `fee_ants`, `sender_seed`
- New: `tx_type`, `from`, `to`, `amount_ants`, `fee_ants`, `nonce`, `timestamp`, `chain_id`, `payload`, `signature`, `tx_hash`

DEX mutation route migration (`POST /dex/*`):

- Old: route params + `sender_seed`
- New: route params + `auth` object

`auth` object fields:

- `wallet`
- `nonce`
- `timestamp`
- `chain_id`
- `payload`
- `signature`
- `action_hash`

Replay and safety requirements:

- Nonce must be strictly increasing per wallet.
- Node rejects stale nonce, duplicate nonce, invalid chain_id, malformed signatures, and hash mismatch.
- For swap execution, include `min_amount_out` and `deadline_block` for slippage/deadline protection.

Production issuance policy:

- Native ANET remains mining-only in production.
- Do not deploy admin native-mint or admin-generated liquidity endpoints.

## CI Automation

GitHub Actions workflow validates UI activity payload schemas on every PR and merge to `main`.

**Workflow file:** `.github/workflows/validate-ui-activity-schema.yml`

**Validation jobs:**

1. **Schema validation**: Runs ajv-cli against all test fixtures
   - Validates that `valid/` fixtures pass schema validation
   - Ensures `invalid/` fixtures are correctly rejected
   - Verifies schema syntax and required properties

2. **Linting**: Checks schema integrity
   - Validates JSON Schema file syntax
   - Verifies `$id` versioning format
   - Confirms all required schema sections present

3. **Backend tests** (optional): Runs cargo test suite to catch handler regressions

**Test fixtures directory:** `test-fixtures/ui-activity/`

- `valid/`: Payloads that must pass validation
  - `web-login-minimal.json`: Minimal valid payload
  - `inapp-transaction-with-auth.json`: With signed authorization
  - `web-complex-with-detail.json`: With optional detail object
  - `inapp-logout.json`: Logout action

- `invalid/`: Payloads that must be rejected
  - `missing-source.json`: Required field validation
  - `missing-action.json`: Required field validation
  - `invalid-source-enum.json`: Enum boundary checking
  - `invalid-action-uppercase.json`: Action pattern enforcement
  - `invalid-action-with-special-chars.json`: Special character rejection
  - `action-too-long.json`: Length limit enforcement

**Manual validation (local development):**

```bash
# Install ajv-cli
npm install -g ajv-cli

# Validate valid fixtures
ajv validate -s schemas/ui-activity/v1.schema.json -d test-fixtures/ui-activity/valid/*.json

# Check that invalid fixtures are rejected
ajv validate -s schemas/ui-activity/v1.schema.json -d test-fixtures/ui-activity/invalid/*.json
```

**Adding new fixtures:**

When adding new UI activities to the backend:

1. Create a valid example fixture in `test-fixtures/ui-activity/valid/` with the format `{source}_{action}.json`
2. If introducing edge cases, add corresponding invalid examples in `test-fixtures/ui-activity/invalid/`
3. Commit both valid and invalid examples so CI validates the contract
4. Push PR; CI will automatically validate all fixtures

See `test-fixtures/ui-activity/README.md` for fixture documentation and `schemas/ui-activity/v1.schema.json` for the canonical schema definition.
