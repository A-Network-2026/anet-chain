# AIP-8: Retired bootstrap seats and native burns

| Field | Value |
|---|---|
| Kind | Consensus: who receives the bootstrap seats' fee shares, a one-time burn of their balances and a new signed record that burns ANET. Not a soft fork: every node must upgrade before *H8* (§3) |
| Status | **Draft — awaiting owner approval; mainnet height not assigned.** The owner approved building it (20 December 2026). Implemented and tested; inactive on mainnet |
| Addresses | The two bootstrap seats of AIP-3 §2.1, which can never sign, keep earning fee shares and cannot be emptied since AIP-4 retired wallet migrations; the owner's instruction that bootstrap seat fees go to the account of info@a-network.net; a way for any wallet to burn its own ANET |
| Activation | Mainnet (`anet-private-mainnet-1`): none (`ACTIVATIONS` in `src/burn.rs` has no entry). Devnets: `ANET_TEST_AIP8_HEIGHT` with `ANET_TEST_AIP8_PAYOUT` (§4) |
| Changes to supply, issuance, fees or vesting | No issuance and no fee change. Burned ANTS leave native supply: at block *H8* the seats' balances (53,000 ANTS at block 50,150, §5), later any amount a wallet burns |
| Implementation | `src/burn.rs` (rules, records, activation, payout wallet); hooks in `src/state.rs` (producer, fee split), `src/attribution.rs` (AIP-4), `src/vesting.rs` (AIP-2), `src/ledger.rs` (followers, supply), `src/fee.rs` (fee route) and `src/rpc.rs` (`POST /native/burn`); devnet `scripts/devnet/aip8-test.sh` |

## 1. Motivation

### 1.1 The bootstrap seats

AIP-3 compiles the chain's bootstrap seats *B* into the release (`validator_set::bootstrap_seats`,
`BOOTSTRAP_SEATS`). On mainnet:

| Seat | ANTS at block 50,150 | Still vesting |
|---|---|---|
| `ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44` | 27,000 | none |
| `ANETE53B24FD164529753D5B2CEA1251D616C923` | 26,000 | 1,000: 500 unlock on 2027-12-09, 500 on 2028-03-08 |

(Verified on 20 December 2026 on the producer and on a 0.10.0 follower, which agree; the follower
replayed all 50,158 blocks.)

- **They can never sign.** Both are legacy addresses: RIPEMD-160 of the SHA-256 of the private key's
  hex text, not of a public key. No signature recovers to them, so no transfer, burn or other signed
  action can ever spend their coins.
- **They keep earning.** Until 21 organic validators exist, AIP-3 lists both seats in every block's
  `miners`, and each earns `fee_per_miner` of every fee (and, under AIP-2, its part of fees paid with
  coins still vesting). Since the first Genesis Unlock every transfer pays 25,000 ANTS, so these
  stranded balances grow with every fee-bearing block.
- **Nothing can empty them.** AIP-4 (block 58,000) retires `WalletMigration`, the only operation that
  moved a legacy wallet's balance. Even a migration would not stop the payouts: the producer seeds the
  seats back to 1,000 sessions on every Web2 sync (`seed_bootstrap_validators`, `src/main.rs`), so they
  stay in the validator set.

The owner's decisions (20 December 2026): the seats' fee shares go to the owner's account
(info@a-network.net), whose signing wallet is `ANET467DB4EEB1513402D5ACA10A3177FD669CAA`
(1,960,231 ANTS, 0 sessions at block 50,150); the seats' existing coins are **retired** (burned), not
moved.

### 1.2 Native burns

Today native ANET leaves supply only through sealed exports (`NativeBurned`, bridge burns and portal
locks, which release wANET on BNB Chain) and activation clawbacks. A holder who wants to destroy its
own ANET for good has no way to do so on Layer 1 that every node can verify.

### 1.3 Supply accounting

A follower's `GET /supply` reports `activation_issued_ants`, `legacy_issuance_ants`, `burned_ants`,
`outstanding_ants` and `locked_ants`, with `reconciles` = (issued − burned = outstanding)
(AIP-7 R4). `burned_ants` counts the sealed records that destroy ANET (`recorded_destruction`,
`src/ledger.rs`): today exports and clawbacks. Any new way to destroy ANET must be such a record, or
`reconciles` turns false.

## 2. Specification

### 2.1 Definitions

- ***H8***: the activation height. The rules apply to the block at height *N* ≥ *H8* (for R2, the
  first such block).
- ***B***: the bootstrap seats of AIP-3 §2.1, in their compiled order (devnets:
  `ANET_BOOTSTRAP_VALIDATORS`). AIP-8 does not change *B*.
- ***P***: the payout wallet, compiled per published chain (`PAYOUTS`, `src/burn.rs`). Mainnet:
  `ANET467DB4EEB1513402D5ACA10A3177FD669CAA`. It must be a valid wallet and not a seat; a devnet
  without such a wallet (`ANET_TEST_AIP8_PAYOUT`) keeps AIP-8 inactive. Changing a published *P* needs
  a new AIP.
- **State before block *N***: what every follower holds after block *N* − 1 (AIP-4 §2.1).

### 2.2 Records

| Record | Attributes | Effect |
|---|---|---|
| `SeatRetired` | `address` (a seat), `amount_ants` (its ANTS in the state before the block), `locked_ants` (how many of them still vest at the block's `epoch_end`, AIP-2; 0 without AIP-2) | `amount_ants` debited from the seat (activated ANTS first, as every debit; total activated ANTS unchanged); the seat's AIP-2 installments are removed; the ANTS leave native supply |
| `AnetBurned` | `address` (the wallet), `amount_ants`, `auth` (the signed request, canonical JSON, as AIP-4 R6 records seal it) | `amount_ants` debited from the wallet; the ANTS leave native supply; plus its `NetworkFee` record (route `native_burn`) |

Attribute values are strings, as in every record. Neither record is an export: bridge relayers and
vault signers act only on `NativeBurned` records with `reason: export`, so no wANET is ever released
for them.

### 2.3 Rules

From *H8*, the producer before it seals a block and every follower on every block reject a block that
breaks:

- **R1. Seat fee shares.** In the fee split, the share `fee_per_miner` of each miner that is a seat of
  *B* is credited to *P* instead of the seat; every other miner and the fee reserve are paid as before.
  `miners` itself is unchanged (AIP-3 R1: the seats stay in it while fewer than 21 organic validators
  exist), as are sealed session counts and the producer's seeding. Under AIP-2 the part of a seat's
  share paid with coins still vesting goes to *P* with its unlock times (`share_locked_fees`): the
  existing AIP-2 rules apply to *P* as the recipient (it holds them locked until they unlock, and may
  move them before only by transfer to a wallet with 1,000 sessions). AIP-4 replays the split this
  way, so a block that still pays a seat from *H8*, or pays *P* below it, is rejected.
- **R2. Seat retirement, once.** The first block at or above *H8* (block *H8*: heights are contiguous)
  starts with exactly one `SeatRetired` record per seat of *B*, in *B*'s order, whose `amount_ants` is
  the seat's whole ANTS balance in the state before the block (coins still vesting included) and whose
  `locked_ants` is the part still vesting at the block's time (`vesting::Ledger::unlocks`, at most the
  balance). Every follower rebuilds these records from its own state and requires them, attribute for
  attribute, as the block's first records. No other block may contain a `SeatRetired` record. A seat
  with 0 ANTS still gets its record (`amount_ants` 0), so the retirement happens exactly once whatever
  the balances.
- **R3. Native burns.** A wallet burns its own unlocked ANET with the signed `native_burn` request.
  An `AnetBurned` record must carry a valid `native_burn` signature for this chain by `address`, whose
  payload names the route, the wallet and exactly `amount_ants` (> 0), declares the network fee while it
  applies, and has a nonce above the last one sealed for (wallet, `native_burn`); and its `NetworkFee`
  record (AIP-4 R4, v4.9). The coins burned must be unlocked: AIP-2's rule that every debit other than a
  transfer or the network fee uses only unlocked coins applies to the burn, and the network fee may still
  use locked coins (AIP-2, AIP-7 §9). A burn above the balance is an overdraft (AIP-4 R1).
- **R4. Nothing else.** No issuance, no change of any other balance, fee amount or activation height
  (48,000, 53,000, 58,000, 60,000 stay), no change to vesting schedules, the validator set or the
  bridge.
- **Supply.** Followers count `SeatRetired` and `AnetBurned` amounts in `burned_ants`; `reconciles`
  keeps holding. A record cannot hide a mint: the follower's supply check counts recorded destruction
  as gross creation (`created = after + destroyed − before`), so a record whose ANTS did not leave a
  balance fails as "creates ANTS outside sealed mining activation", and AIP-4 attributes every debit.
- **Below *H8*:** any block with a `SeatRetired` or `AnetBurned` record, or a `NetworkFee` record for
  `native_burn`, is rejected ("block *N* seals … before AIP-8 activates"), and `POST /native/burn`
  answers "AIP-8 (native burns) is not active yet: it activates at block *H8*" (or "is not active on
  this chain" without a height).

### 2.4 The signed request

`native_burn` is a fee route (`fee::FEE_ROUTES`; `/network/fee` lists it). Its signed payload:

```json
{"route": "native_burn", "wallet": "ANET…", "amount_ants": "50000000", "network_fee_ants": 25000}
```

`amount_ants` is a number or a decimal string, signed as sent. `POST /native/burn` takes
`{"wallet", "amount_ants", "auth"}` and answers `{"wallet", "amount_ants", "ants_balance",
"anet_balance", "block_height", "pending": true}` (the balance after the burn and its fee; the block
that seals it). Errors are `{"error": "..."}`: 400 (rule, AIP-8 not active, coins still vesting,
insufficient balance, 0 ANTS), 401 (signature or payload), 409 (replayed or stale nonce).

### 2.5 Producer

- **R1.** `distribute_fees` credits each share to `burn::Rule::fee_recipient`; the AIP-4 and AIP-2
  checks it runs before signing use the same function.
- **R2.** When it seals the first block at or above *H8*, `create_block` builds the records from its
  sealed state (`persisted_accounts`) and the vesting ledger prepared for the block, puts them first,
  debits the seats (`burn::apply_retirement`) and checks the block as followers do
  (`burn::Ledger::check_retirement`) before signing; its startup replay checks every stored block the
  same way. The block is labeled "AIP-8: Bootstrap Seats Retired" when nothing else labels it. A block
  is sealed only when there is work, so block *H8* is whichever block comes next after *H8* − 1.
- **R3.** `POST /native/burn` checks the height, the signature (`verify_bound_action`, which also
  records the nonce), the nonce under the state lock (`SealedActionNonces`), debits the fee
  (`with_network_fee`, restored if the burn is refused), then requires the amount to fit the wallet's
  unlocked ANTS beyond its queued transfers after the fee (`ensure_spendable`, as for DEX actions and
  exports) and seals `AnetBurned` with the fee record. The producer is stricter than followers: it never
  pays a burn's fee from coins still vesting when the burn needs all the unlocked ones.
- **Reports.** A follower's `/node/status` reports `ledger.aip8_height` (`null` while no height is
  set); `GET /supply` includes the burns in `burned_ants`.

### 2.6 Constants

| Constant | Value |
|---|---|
| Route | `native_burn` (network fee: 25,000 ANTS, unchanged) |
| Records | `SeatRetired`, `AnetBurned` |
| *B* (mainnet) | AIP-3's two seats (unchanged) |
| *P* (mainnet) | `ANET467DB4EEB1513402D5ACA10A3177FD669CAA` |
| *H8* (mainnet) | none yet (§4, §9) |

## 3. Compatibility

**Not a soft fork.** R1 and R2 change balances in a way older nodes do not know, and R3 adds a record
and a fee route:

| Node | Below *H8* | Block *H8* and later |
|---|---|---|
| ANET Core 0.10.x and older: producer, standby, Mac and Windows followers, the phone node in the app (v0.10.0) | Follows; nothing changes | **Rejects block *H8*** and stops at *H8* − 1: the seats' balances fall and *P*'s rises without a record it attributes (AIP-4, from 58,000), and the vesting seat loses locked coins outside a transfer (AIP-2). A later native burn would also fail ("malformed network fee record"). It keeps serving its verified chain and resumes once upgraded |
| A build of this draft (no mainnet height) | Follows | Rejects block *H8* ("seals a seat retirement before AIP-8 activates") |
| The release that compiles *H8* | Follows | Follows and checks R1 to R3 |

- **Every node must run the release that compiles *H8* before block *H8*:** the producer and the
  standby (an old producer keeps paying the seats and seals no retirement, which upgraded followers
  reject), every public follower and the mobile node (the phone library in `mobile/` builds on this
  crate, so the app needs a release with the new phone node).
- Before *H8* blocks and responses are unchanged, except `ledger.aip8_height` in a follower's
  `/node/status`, `native_burn` in `/network/fee`'s `fee_routes` and the new route, which refuses.
- Followers judge every rule on the block's height and their own state, never on a clock.

## 4. Activation

- **Mainnet: no height.** The owner must approve AIP-8 and a height *H8* separately (§9). The height is
  then compiled into `ACTIVATIONS` (`src/burn.rs`) in a release, at least one day after that release is
  live (`docs/AIP.md`) and long enough before it for every follower and the app to upgrade (§3).
  Recommended: above 60,000, after AIP-4 (58,000) and AIP-5 (60,000) are active and stable, so AIP-4
  attributes every AIP-8 change from its first block.
- **Devnets:** `ANET_TEST_AIP8_HEIGHT` (at least 1: block 0 is the genesis block) and
  `ANET_TEST_AIP8_PAYOUT` (every node of the devnet needs both, and the seats in
  `ANET_BOOTSTRAP_VALIDATORS`). Mainnet and every chain with a published amendment, height or payout
  ignore them.
- The specification is sealed on Layer 1 with a `ProtocolUpdate` record, with the White Paper text
  that describes it.

## 5. Supply effects

- **At *H8*:** `burned_ants` rises by the seats' balances after block *H8* − 1 and `outstanding_ants`
  falls by as much; `locked_ants` falls by the seat's coins still vesting. Rehearsed on mainnet's state
  after block 50,150 (`burn::tests::rehearse_aip8_on_downloaded_history`, §6):

  | Value | Before | After |
  |---|---|---|
  | `burned_ants` | 0 | 53,000 |
  | `outstanding_ants` | 25,885,770,678 | 25,885,717,678 |
  | `locked_ants` | 696,749,963 | 696,748,963 |
  | `reconciles` | true | true |

  The real amounts are larger by the fee shares the seats earn until *H8* − 1.
- **From *H8*:** the seats' fee shares (two of every `fee_per_miner` while the seats are in `miners`)
  go to *P*; no ANET is created or destroyed by R1. The seats' balances stay at 0 unless someone sends
  them ANET (§7).
- **Native burns:** each raises `burned_ants` by its amount; its 25,000 ANTS fee is split as every fee.
- **Unchanged:** the 21,000,000 ANET cap, issuance (`activation_issued_ants`, `legacy_issuance_ants`,
  `remaining_ants`), the emission and halving schedule. Burned ANTS are not re-issued: the Web2 sync
  credits only what exceeds a wallet's total activated ANTS, which a burn leaves unchanged.

## 6. Test plan and results

- **Unit tests** (`src/burn.rs`; producer block building without the database and a `LedgerVerifier`
  with AIP-2, AIP-4 and AIP-8 on every block):
  - `seat_fee_shares_go_to_the_payout_wallet_from_the_aip8_height`: below *H8* each seat earns its
    share (and locked shares); a block paying *P* below *H8* is rejected; from *H8* *P* gets both seats'
    shares, locked parts with their unlock times, the seats stay in `miners` with 1,000 sessions; a
    block still paying the seats is rejected.
  - `the_block_at_the_aip8_height_burns_each_seat_once_with_its_coins_still_vesting`: a retirement
    below *H8* is rejected; block *H8* without the records, with a wrong amount, a wrong `locked_ants`,
    the seats reversed, a third record, or the records after another record is rejected; the honest
    block burns the balances (installments too), `burned_ants` rises and outstanding falls by exactly
    that, `locked_ants` by the locked part, total activated and sessions stay, `/supply` reconciles; a
    later retirement is rejected.
  - `wallets_burn_only_their_unlocked_anet_once_per_signed_request`: a burn below *H8* is rejected;
    an unlocked burn passes and moves `burned_ants`; a replayed request, coins still vesting, more than
    the balance, a missing fee, another amount and another wallet's signature are rejected.
  - `mainnet_compiles_the_payout_wallet_and_no_activation_height`: no mainnet height; *P* and *B* as
    compiled; the rule inactive at every height; `aip8_height` null.
  - `rehearse_aip8_on_downloaded_history` (ignored; `ANET_VERIFY_DIR`): the records the next mainnet
    block would seal (§5).
- **Full suite:** `cargo test` 250 + 2 tests pass (246 + 2 before); `cargo clippy --release --locked
  --workspace --all-targets -- -D warnings` and `cargo fmt --all --check` are clean.
- **Full-history replay** (`verify_downloaded_history`): all 50,158 mainnet blocks (tip height 50,150,
  20 December 2026) pass with this code, with the same ledger report as 0.10.1 (AIP-8 inactive).
- **Devnet:** `scripts/devnet/aip8-test.sh`: a producer, a follower of this build (F1) and a follower
  of ANET Core 0.10.1 (F0, `DEVNET_OLD_NODE`) cross AIP-2 to AIP-5 live in mainnet order, then AIP-8
  at *H8*; two seats, one with mined coins still vesting. **60 of 60 checks passed** (20 December
  2026, *H8* = 17):
  - blocks *H8* − 2 and *H8* − 1 paid each seat its 6,250 ANTS share and *P* nothing; a burn for
    block *H8* − 2 was refused ("not active yet") without a fee;
  - block *H8* started with `SeatRetired` for both seats, in seat order, burning 12,500 ANTS and
    262,156,500 ANTS (262,144,000 still vesting), their balances after *H8* − 1; *P* received both
    shares; the seats stayed in `miners` at 1,000 sessions with 0 ANTS and nothing vesting;
    `burned_ants` rose by exactly 262,169,000 and `outstanding_ants` fell by as much, `/supply`
    reconciling; block *H8* + 1 paid *P*; the chain holds exactly 2 `SeatRetired` records, both in
    block *H8*;
  - a burn of 0.5 ANET of unlocked coins was sealed with its fee and raised `burned_ants` by exactly
    50,000,000; burns of coins still vesting, above the balance, of 0 ANTS and a replayed signed request
    (409) were refused without a fee or a block;
  - F1 agreed with the producer on every balance, locked balance and session count, `/supply`
    reconciling, without error; F0 (0.10.1) stopped at block *H8* − 1 ("block at position 17 breaks
    the AIP-4 attribution rule: … ends the block with 0 ANTS, but the block's operations leave it
    18750") and kept serving, its `/supply` reconciling; a fresh follower of this build verified the
    whole chain; one without the AIP-8 settings stopped at block *H8* ("seals a seat retirement before
    AIP-8 activates"); the producer restarted after *H8* (its startup replay checks the retirement) and
    its next fee block paid *P*.

## 7. Security

| Attack or risk | Result |
|---|---|
| The producer burns another amount than a seat's balance, leaves out a seat, reorders them, or burns a seat twice or at another height | Rejected (R2) |
| It keeps paying a seat, or pays *P* before *H8*, or pays anyone else | Rejected (R1, AIP-4; AIP-3 fixes `miners`) |
| It burns a wallet's coins without its signature, for another amount, or replays a signed burn | Rejected (R3: signature, payload, nonce) |
| It burns coins still vesting | Refused and rejected (AIP-2) |
| It seals a burn record to hide a mint | Rejected (supply check and AIP-4, §2.3) |
| A bridge relayer or vault signer treats a burn as an export | Not possible: they act only on `NativeBurned` with `reason: export` (`anet-vault-signer`), and burns are `AnetBurned` |
| A wallet burns by mistake | Irreversible by design; the request names the amount and is signed by the wallet. Wallets should confirm |
| Someone sends ANET to a retired seat after *H8*, or the Web2 sync credits a seat new rewards | Not prevented (R4): those coins are stranded like any coins sent to an address without a key. The seats' total activated ANTS stay, so the burned rewards are never credited again (§9, questions 3 and 4) |
| The producer's and the followers' views of a seat differ (a balance only the producer's genesis configuration holds) | The chain would stop at *H8*: followers would reject the producer's records. Checked on 20 December 2026: both seats are sealed in blocks and the producer and a follower agree (§1.1). Re-check before release (§8) |
| *P*'s key is lost or stolen | Affects only the redirected fee shares; changing *P* needs a new AIP |
| An old node at *H8* | It stops (§3); it cannot produce blocks, so it stalls rather than forks |

## 8. Rollout and rollback

**Rollout** (after the owner approves AIP-8 and *H8*):

1. On the latest chain archive: the full-history replay, `rehearse_aip8_on_downloaded_history`, and
   the producer's `/accounts/<seat>` compared with a follower's for both seats (§7).
2. Release (0.11.0): compile *H8* into `ACTIVATIONS`, log the approval in `FREEZE.md`, tag, SHA256SUMS,
   SBOM and build provenance (CI). Publish the app with the new phone node.
3. Deploy the standby follower, then the producer, then the public followers (Windows, Mac); post the
   node-page notice "Update to ANET Core 0.11.0 before block *H8*" and the guide's upgrade steps; seal
   the `ProtocolUpdate` record.
4. Watch block *H8*: two `SeatRetired` records first, amounts equal to the seats' balances after
   *H8* − 1; every follower's `/node/status` without `last_error`; `/supply`: `burned_ants` up by the
   seats' balances, `reconciles: true`; *P* credited the seats' shares.

**Rollback:**

- Before *H8*: every node may return to 0.10.x, or a release may move *H8* later or remove it, as long
  as every node runs it before the old *H8*: a node with a different *H8* stops at the first block
  where the two differ.
- From block *H8*: never roll back across it; fix forward. Burned ANTS cannot be restored without a new
  AIP that would amount to issuance.

## 9. Questions for the owner

1. **Activation height *H8*.** None is assigned. Proposed: a height above 60,000, at least 2,000 blocks
   after AIP-5, set when the release is ready and at least one day after it is live.
2. **Payout wallet.** Compiled as `ANET467DB4EEB1513402D5ACA10A3177FD669CAA`, the signing wallet of
   info@a-network.net. Confirm before release; another wallet is a one-line change before the release
   that compiles *H8*.
3. **Credits to the seats after *H8*.** Should the producer, as policy, refuse new activation credits to
   a seat (and the Web2 row of `ANETE53B…`, which has activated 2,000 ANTS, be closed), so no new coins
   strand there?
4. **Transfers to the seats.** Should the producer refuse transfers to a seat after *H8* (policy), or
   should wallets only warn?
5. **Reporting.** Should `GET /supply` itemize `burned_ants` (exports, clawbacks, retired seats, native
   burns)? Today it reports the total.

## 10. Implementation status

Implemented behind an activation height (ANET Core version unchanged at 0.10.1: drafts are committed,
not released, as AIP-3 to AIP-5 were; the release that compiles *H8* takes the next version, 0.11.0).
Mainnet has no height, so every block and response is unchanged except `ledger.aip8_height: null`,
`native_burn` in `/network/fee` and the new route, which refuses. Tests and results: §6.

Not done: the owner's approval and a mainnet height (§9), the release, the app's phone node, the
White Paper text and the `ProtocolUpdate` record (§8).
