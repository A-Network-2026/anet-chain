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
- `GET /supply` (ANET Core followers, 0.10.0) — native supply as the node verified it: activation and legacy issuance, burned, outstanding, locked, spendable, remaining (`docs/aips/aip-7.md`); any website may read it. From the AIP-8 height `burned_ants` also counts retired bootstrap seats and native burns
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

Native burns API (AIP-8, draft: no mainnet height yet, see `docs/aips/aip-8.md` §2.4):

- `POST /native/burn` — signed (`native_burn`, pays the network fee): `{"wallet", "amount_ants", "auth"}` burns that much of the wallet's unlocked ANET for good (sealed as `AnetBurned`; never an export, so no wANET is released). Coins still vesting cannot be burned. Before the AIP-8 height it answers that AIP-8 is not active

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
