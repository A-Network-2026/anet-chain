# Protocol amendment 5.2 — value range (the lesson of Bitcoin block 74,638)

Node release: **0.5.1** · Chain: `anet-private-mainnet-1` · Applies to every block. It is a soft
fork: it only narrows the rules, and the whole history already satisfies it.

Approved by the owner on 2026-12-06 as a logged feature-freeze exception (`FREEZE.md`). Supply,
issuance, fees, balances and every existing rule are unchanged.

## 1. Bitcoin block 74,638

On 15 August 2010, Bitcoin block 74,638 contained a transaction with two outputs of
92,233,720,368.54277039 BTC each (CVE-2010-5139). Their sum overflowed a signed 64-bit integer, so
the check "outputs do not exceed inputs" passed and 184,467,440,737.09551616 BTC were created.
Within five hours Bitcoin 0.3.10 shipped a soft fork, `MoneyRange`: every output and the total of
the outputs must lie between 0 and 21,000,000 BTC. The chain without the bad transaction overtook
the other at block 74,691.

## 2. What ANET already does

- Amounts are unsigned 64-bit integers of ANTS. Every debit, credit, fee total and supply total uses
  checked arithmetic, so an overflow rejects the block instead of wrapping.
- Every node replays each block and rejects one that pushes native ANET above 21,000,000 or creates
  ANET outside sealed mining activation (`src/ledger.rs`).

## 3. The rule

For every transaction, at mempool admission and in every block, old or new:

```
amount_ants + fee_ants <= 2,100,000,000,000,000 ANTS (21,000,000 ANET)
```

so the amount and the fee are each within the supply as well. `Transaction::validate_basic` enforces
it, and the producer, followers and the standalone verifier all call it. `GET /network/consensus`
publishes it as `block.value_range` and the verification check `transaction_values_within_max_supply`.
The follower's supply-report counters now also use checked arithmetic.

## 4. Compatibility

- All 45,392 production blocks (tip height 45,384, hash `e8f2b83d…44ed5e`) were replayed under 0.5.1
  with `sync::tests::verify_downloaded_history`, including the producer's startup validation. No
  block is affected.
- A soft fork: every block 0.5.1 accepts, 0.5.0 accepts too, so older followers keep following.
  Upgrade to enforce the rule yourself.
- No client changes.

Test: `transaction::tests::rejects_values_outside_the_supply_like_bitcoin_block_74638` uses the
74,638 output value.
