# L1 Real Liquidity Launch

## Current verdict

Do not add funds to the existing `ANET-USDC` pool.

The production pool was created at block `44` with the
`Genesis: Bootstrap DEX Pool` event. Its `10 ANET` and `10,000 USDC` reserves
were generated directly by the admin bootstrap path. They were not debited
from a treasury wallet, and the paired `USDC` asset is absent from the live
ANRC-20 registry.

The activated ANET supply is not automatically treasury inventory. Most live
L1 supply is held by bridge recipients and is backed by their own BSC deposits.
Those user balances cannot be reassigned to protocol liquidity.

## Declared treasury and market boundary

The declared external reserve treasury for the L1 market is:

`0x9C7C1058fdc9b710f688ECb7562924D9AE771417`

This address is on BNB Smart Chain and provides public reserve custody and
proof-of-funds for the L1 market. Native L1 pool actions must be signed by the
corresponding configured `ANET_L1_TREASURY_ADDRESS`; the EVM address itself
cannot sign native ANET L1 actions.

L2 is a separate market. L2 balances, liquidity, LP positions, and prices do
not count toward L1 liquidity and must not be used to advertise or calculate
the L1 market depth or starting price.

## Bitcoin-inspired L1 boundary

The L1 is a fixed-function settlement network. Signed transfers, mining,
ANRC-20 accounting, the native DEX, and bridge commitments are implemented as
consensus modules. They are not arbitrary user-deployed smart contracts.

EVM execution remains on the separate external EVM network. A bridge record on
L1 proves movement between markets; it does not execute EVM bytecode on L1 or
merge market liquidity.

General smart contracts cannot be opened with an administrator environment
flag. A future runtime requires a versioned consensus upgrade at a published
block height after its deterministic specification, replay tests, resource
limits, independent audits, and public testnet activation are complete. The
current status is published by `GET /network/capabilities`.

### Optional Bitcoin reserve

A separate Bitcoin mainnet treasury can be declared with
`ANET_L1_BITCOIN_TREASURY_ADDRESS`. Use a dedicated native BTC address, ideally
controlled by offline or multisignature signers. The node and audit process
need only the public address; never provide a seed phrase, descriptor private
key, or wallet private key.

Publish a confirmed control-proof transaction with
`ANET_L1_BITCOIN_PROOF_TXID`. The transaction must spend an input owned by the
declared treasury address. A balance without this control proof is not accepted
as treasury liquidity because anyone could claim an unrelated funded address.

Confirmed BTC at that address may back only a transparent `ANET/BTC`
reserve-backed market. It does not back `ANET/USDC`, does not count as
stablecoin liquidity, and does not merge the L1 and L2 markets. Native BTC
cannot execute inside this L1 directly, so the paired L1 asset must be clearly
identified as a reserve-backed Bitcoin receipt rather than canonical BTC or
WBTC. The default receipt symbol is `BTC_BTC`, configurable through
`ANET_L1_BITCOIN_ASSET_SYMBOL`.

## Capital that counts

A production pool may use only:

1. Native ANET in the configured `ANET_L1_TREASURY_ADDRESS`, controlled by the
   liquidity signer.
2. Stablecoin in the declared external reserve treasury
   `0x9C7C1058fdc9b710f688ECb7562924D9AE771417`.
3. Amounts whose deposit transactions and current reserve balances are public.
4. Funds that are not already backing bridge credits, withdrawals, refunds,
   user balances, or another pool.
5. For a Bitcoin-backed pair, confirmed unspent BTC in the separately declared
   Bitcoin treasury. Unconfirmed BTC and BTC pledged elsewhere do not count.

The AnetSwap contract balance does not satisfy item 4. It contains bridge
liabilities and pending/refund inventory, so reusing it would double-pledge
assets.

## Required sequence

1. Run `node scripts/liquidity-audit.mjs` and retain the JSON snapshot.
2. Pause any relayer flow that quotes the old L1 pool.
3. Deploy code where `/dex/pools` and swap/liquidity routes expose only
   confirmed wallet-debited pools whose ANRC-20 pool escrow matches reserves.
4. Confirm `GET /dex/pools/USDC/audit` says `bootstrap_not_real`, with unchanged
   reserves and no post-creation swap or top-up. The legacy pool must be absent
   from `GET /dex/pools`.
5. Set `ANET_L1_TREASURY_ADDRESS` to the native L1 wallet controlled by the
   same treasury authority and publish `GET /network/treasury`.
6. Fund the declared external reserve treasury from a real external
   transaction.
7. Register a distinct reserve-backed asset. Do not label an operator-minted
   receipt as canonical `USDC`; use a transparent symbol such as `USDC_BSC`
   until native reserve-proof verification is implemented.
8. Move only treasury-owned native ANET into the L1 execution wallet.
9. Create the new pool through the signed wallet route
   `POST /dex/pools/create`. Do not use an admin mint or admin top-up route.
10. Publish the L1 creation block, provider wallet, LP supply, external reserve
    address, deposit transaction hashes, and starting price calculation.

For an `ANET/BTC` market, also publish the Bitcoin address, confirmed deposit
transaction IDs, control-proof transaction, confirmation policy, receipt
issuance rules, and redemption procedure.

## Legacy bootstrap snapshot

The production snapshot observed on June 14, 2026 was:

```json
{
  "token_symbol": "USDC",
  "expected_anet_reserve_ants": 1000000000,
  "expected_token_reserve_units": 10000000000,
  "expected_total_lp_units": "3162277660"
}
```

Re-read the audit immediately before launch. This pool is retained only as
historical evidence and is excluded from public market listings, quotes, swaps,
and liquidity changes. Do not add funds to it or quote it as L1 price discovery.

## Hard launch rule

`total supply` is not `available liquidity`. Launch size is the smaller of:

- treasury ANET that the signer can actually spend; and
- dedicated stablecoin reserve available at the published starting price.

Start with the exact auditable amounts available. Do not create either side of
the pair to make the ratio look larger.
