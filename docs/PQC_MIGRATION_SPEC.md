# Post-quantum migration specification

| Field | Value |
|---|---|
| Status | **Approved specification** (owner approval of 26 December 2026, item B8). Phase 2: no code and no activation height yet |
| Becomes a rule | Through its own amendment after AIP-9, with the conditions of [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md) §8 |
| Principle | An account moves only with its owner's own signatures. Nothing is confiscated, redistributed or newly issued |

## 1. Invariants

Every migration, and the whole migration programme, preserves:

- the 21,000,000 ANET maximum supply, cumulative issuance and the issuance schedule ([AIP.md](AIP.md):
  "Nothing may change the 21,000,000 ANET cap, the issuance schedule or existing balances");
- every balance, unlocked and locked, and every vesting installment with its unlock time (AIP-2);
- mining history, sealed session counts and validator eligibility (AIP-3);
- transaction history: blocks are never rewritten, and earlier blocks stay valid under the rules of
  their time;
- ownership of ANRC-20 balances, WANET, liquidity shares, `.ant` names, Creator NFTs and NFT Identity;
- the fee rules (the same network fee as any transfer) and the one-way bridge policy.

## 2. The `KeyMigration` record

```
KeyMigration {
  from:        version-1 address (ANET…)
  to:          version-2 address (anet1…)
  scheme:      0x0301 (hybrid ECDSA + ML-DSA-65) at first
  public_key:  the new key(s)
  nonce, chain_id
}
```

It is signed by **both** the account's current ECDSA key, which proves control of the account, and the
new post-quantum (hybrid) key, which proves possession of the new key and binds the destination. The
chain already has a precedent: the legacy-to-secp256k1 `WalletMigration` moves a balance and a session
count in one sealed event. Its flaw, sending the private key to the node, is not repeated: a
`KeyMigration` contains signatures only.

In one block, atomically:

| Item | Rule |
|---|---|
| Native balance | All of it, unlocked and locked |
| Vesting (AIP-2) | Every installment, unlock times unchanged |
| Sessions and validator eligibility (AIP-3) | The sealed session count and activation anchors move; the old count drops to zero in the same block |
| ANRC-20, WANET and liquidity shares | Ownership moves |
| `.ant` names, Creator NFTs, NFT Identity | Ownership moves; market listings and bids keep their terms; creator roles and royalties move |
| HTLC locks (AIP-5) | Migration is refused while the account has open locks; settle or refund them first |
| Nonces | The new account starts its own sequence |
| Old address | Frozen: it accepts no further signature of any kind; transfers to it are refused with "migrated to …" |

A `KeyMigration` can be used once per address. Nobody else can create one: there is no administrator
path, and no key is replaced without its owner.

## 3. Wallets

| Wallet | Path |
|---|---|
| ANET Core Wallet (browser extension and app), ANET Core CLI | The wallet derives the post-quantum key on the device ([PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md) §7), shows the new address and signs one `KeyMigration`. The phrase never leaves the device |
| A Network app, wallets created on the phone (app 1.0.137 and later) | Same as above |
| A Network app, hosted wallets (created earlier, or that kept a server copy) | The post-quantum key comes from a **fresh phrase created on the device**, never from the old phrase, which has been on a server. The old ECDSA key signs the `KeyMigration` once, as for any wallet |
| Exchanges and custodians | The same record, from their own signing systems; the explorer will show migration status per address |
| New users after Phase 2 | Created directly as version-2 accounts |

## 4. Legacy and inaccessible keys

- **Legacy (pre-secp256k1) addresses.** Their only path to move reveals the private key, and it closes
  at block 58,000 (AIP-4). How many balances remain there is not yet measured; AIP-9 must state what
  happens to them.
- **Unmigrated and inaccessible accounts.** The handling of accounts that have not migrated by the
  cut-off is decided openly in a separate amendment, published and sealed on Layer 1 **at least 24
  months** before the cut-off height for new ECDSA signatures. That amendment may never confiscate,
  redistribute or reissue coins. Recovering unmigrated accounts after a CRQC exists (for example by
  proving knowledge of the BIP-39 phrase with a hash-based proof) is research, not a promise.
- **Migrate early.** Once a CRQC exists, whoever recovers an old key can race its owner's migration.
  The explorer will report how much ANET still sits in exposed ECDSA accounts.

## 5. Test plan before activation

1. Unit tests for every rule in §2, including refusals (open HTLC locks, reused or replayed records,
   wrong chain id, one signature missing, migrated address signing again).
2. Property tests that total supply, issuance and the sum of all balances are unchanged by any
   sequence of migrations.
3. A full-history replay with the new release, proving that no historical block changes verdict.
4. A devnet and then the public testnet `anet-testnet-1` with mixed version-1 and version-2 traffic,
   migrations from every wallet type, and phone followers.
5. The independent review required by [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md) §8.
