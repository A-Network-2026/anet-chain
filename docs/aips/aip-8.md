# AIP-8: Retired bootstrap seats, native burns and a burn-proof issuance cap

| Field | Value |
|---|---|
| Kind | Consensus: who receives the bootstrap seats' fee shares; a one-time retirement of the seats' balances, each burned or moved to its key's owner as that owner authorized; a signed record that burns ANET; a 21,000,000 ANET cap on cumulative issuance, which burns never lower. Not a soft fork: every node must upgrade before block 66,000 (§3) |
| Status | **Approved by the owner on 20 Dec 2026; activates at block 66,000** (ANET Core 0.11.0) |
| Addresses | The two bootstrap seats of AIP-3 §2.1, which can never sign, keep earning fee shares and cannot be emptied once AIP-4 retires wallet migrations; the owner's instruction that bootstrap seat fees go to the account of info@a-network.net; the owner's requirements to verify ownership before burning and never to compromise a user's assets; a way for any wallet to burn its own ANET; burned ANET must never return to circulation nor make room for new issuance |
| Activation | Mainnet (`anet-private-mainnet-1`): block 66,000 (`ACTIVATIONS` in `src/burn.rs`). Devnets: `ANET_TEST_AIP8_HEIGHT` with `ANET_TEST_AIP8_PAYOUT` and `ANET_TEST_AIP8_MOVES` (§4) |
| Changes to supply, issuance, fees or vesting | No issuance and no fee change. At block 66,000 the owner's seat `ANETE53B…C923` is burned (26,000 ANTS after block 50,162, 1,000 of them still vesting) and the other seat `ANET0F4B…CA44` is moved, not burned, to its owner's signing wallet `ANET6944…6CC1` (27,000 ANTS); later, whatever a wallet burns. From block 66,000 followers cap cumulative issuance, so a burn never makes room for new issuance (R5) |
| Implementation | `src/burn.rs` (rules, compiled tables, records, burn index, cap); hooks in `src/state.rs` (producer: fee split, retirement, cap, supply ledger), `src/attribution.rs` (AIP-4), `src/vesting.rs` (AIP-2), `src/ledger.rs` (followers, `/supply`), `src/fee.rs` (fee route), `src/rpc.rs` (`POST /native/burn`, `GET /supply`, `GET /burns`, AnetScan), `src/follower.rs` and `src/dashboard.html` (follower `GET /burns` and dashboard); devnet `scripts/devnet/aip8-test.sh` |

## 1. Motivation

### 1.1 The bootstrap seats

AIP-3 compiles the chain's bootstrap seats *B* into the release (`validator_set::bootstrap_seats`,
`BOOTSTRAP_SEATS`). On mainnet, after block 50,162 (20 December 2026; unchanged at 50,165, where the
producer and a 0.10.0 follower agree):

| Seat | ANTS | Still vesting |
|---|---|---|
| `ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44` | 27,000 | none |
| `ANETE53B24FD164529753D5B2CEA1251D616C923` | 26,000 | 1,000: 500 unlock on 2027-12-09, 500 on 2028-03-08 |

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

### 1.2 Who owns each seat

A seat's coins belong to whoever holds the key it was derived from. The evidence:

- **On-chain re-sweeps.** Before the issuance checkpoint, admin `migration_sweep` transactions with
  the memo `migration:resweep:<legacy>` moved each legacy address's coins to the signing wallet of the
  same key, so each records one legacy/signing pair:
  - height 4,768 (position 4,775, block `148fc00ae49b2c831b123f4045f8a920dcf332ae2246adeac8a82752a76b8ef0`):
    `ANET0F4B…CA44` → `ANET6944C13C29BAD50748B19D83E7B79CB06CC1`, 1,000 ANTS;
  - height 4,769 (position 4,776, `697a805103485631bd0bddf5b687c43307f282fccd0520c9fc378c76dd01d5fc`):
    `ANETBE12…B14F` → `ANETCCDA…640B` (not a seat);
  - height 4,770 (position 4,777, the issuance checkpoint,
    `26d0863f29afd71991193dbebfd929de4608f73803b6c83058d9dd00012d5ae7`): `ANETE53B…C923` →
    `ANET467DB4EEB1513402D5ACA10A3177FD669CAA`, 10,230,799,007 ANTS (and `ANETDD3E…D54C` →
    `ANETB7D2…C508`).
- **Signatures on chain.** `ANET6944…6CC1` signed an NFT Identity claim sealed at height 44,702
  (`1e954c2a87439ae65c8ca7907c88dd076d5298a3db7337a8a3c5cb137443d93e`), so it is a signing wallet.
  `ANET467D…9CAA` signed an NFT Identity at height 44,650 and the network fees at 48,404 and 49,397.
- **The operator's derivations (20 December 2026).** From the phrases stored for the two accounts, the
  operator derived both seats: `ANETE53B…C923` is the legacy address of the phrase of user 1,
  info@a-network.net (the owner), whose signing wallet is `ANET467D…9CAA`; `ANET0F4B…CA44` is the
  legacy address of the phrase of user 28799, whose signing wallet is `ANET6944…6CC1`. No phrase or
  key appears in this document, the release or any record.

The owner's decisions (20 December 2026), under his requirement to verify ownership before burning
and never to compromise a user's assets:

- the seats' fee shares from *H8* go to the owner's account, info@a-network.net, whose signing wallet
  is `ANET467DB4EEB1513402D5ACA10A3177FD669CAA` (R1);
- `ANETE53B…C923`, the seat of the owner's own key, is **burned**, its 1,000 ANTS still vesting
  included ("retire, not move");
- `ANET0F4B…CA44` is the seat of another user's key, which the owner does not hold and has no
  authorization to burn: its whole balance is **moved** to that user's signing wallet `ANET6944…6CC1`,
  coins still vesting (none today) keeping their unlock dates;
- activation at block 66,000, in ANET Core 0.11.0.

### 1.3 Native burns

Today native ANET leaves supply only through sealed exports (`NativeBurned`: bridge burns and portal
locks, which release wANET on BNB Chain) and activation clawbacks. A holder who wants to destroy its
own ANET for good has no way to do so on Layer 1 that every node can verify.

### 1.4 Supply accounting and the cap

A follower's `GET /supply` reports issuance, `burned_ants`, `outstanding_ants` and `locked_ants`,
with `reconciles` = (issued − burned = outstanding) (AIP-7 R4). `burned_ants` counts the sealed
records that destroy ANET (`recorded_destruction`, `src/ledger.rs`). Any new way to destroy ANET must
be such a record, or `reconciles` turns false.

The cap had a gap that burns would open: the producer computed the room for new activation as
21,000,000 ANET minus the ANET in wallets (`sync_activated_accounts`), and followers checked only that
the ANET outstanding stays below 21,000,000 ANET. A burn lowers both, so every burned ANT would have
become room for new issuance. The owner's requirement: burned coins must never return to circulation
or increase the remaining mining issuance capacity.

## 2. Specification

### 2.1 Definitions

- ***H8***: the activation height, 66,000 on mainnet. The rules apply to the block at height *N* ≥
  *H8* (for R2, the first such block).
- ***B***: the bootstrap seats of AIP-3 §2.1, in their compiled order (devnets:
  `ANET_BOOTSTRAP_VALIDATORS`). AIP-8 does not change *B*.
- ***P***: the payout wallet, compiled per published chain (`PAYOUTS`, `src/burn.rs`). Mainnet:
  `ANET467DB4EEB1513402D5ACA10A3177FD669CAA`. It must be a valid wallet and not a seat.
- ***D***: the disposition of each seat, compiled per published chain (`RETIREMENTS`,
  `src/burn.rs`): `burn`, or `move` to a wallet that is valid and not a seat. Every seat must be
  listed. Mainnet: `ANET0F4BD255A4B665F4E702DA3508AB2C0FCA44` → move to
  `ANET6944C13C29BAD50748B19D83E7B79CB06CC1`; `ANETE53B24FD164529753D5B2CEA1251D616C923` → burn.
  A seat is burned only when the owner of its key authorized it. A chain without a valid *P* or *D*
  keeps AIP-8 inactive; changing a published *P* or *D* needs a new AIP.
- **State before block *N***: what every follower holds after block *N* − 1 (AIP-4 §2.1).
- **Cumulative issuance *I***: everything ever issued: `activation_issued_ants` +
  `legacy_issuance_ants`, which equals `outstanding_ants` + `burned_ants`. No record lowers it.

### 2.2 Records

| Record | Attributes | Effect |
|---|---|---|
| `SeatRetired` | `address` (a seat), `disposition` (`burn` or `move`), `to` (a move's destination), `amount_ants` (the seat's ANTS in the state before the block), `locked_ants` and `installments` (those of them still vesting at the block's `epoch_end`, AIP-2, as canonical JSON `[{"ants":…,"unlock_ms":…}]`, earliest first; 0 and `[]` without AIP-2) | `amount_ants` debited from the seat (activated ANTS first, as every debit; total activated ANTS and sessions unchanged) and its AIP-2 installments removed. `burn`: the ANTS leave native supply. `move`: the ANTS are credited to `to`, and the installments join `to`'s with the same unlock dates |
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
  existing AIP-2 rules apply to *P* as the recipient. AIP-4 replays the split this way, so a block that
  still pays a seat from *H8*, or pays *P* below it, is rejected.
- **R2. Seat retirement, once.** The first block at or above *H8* (block *H8*: heights are contiguous)
  starts with exactly one `SeatRetired` record per seat of *B*, in *B*'s order, with the seat's
  disposition from *D* (and `to` for a move), `amount_ants` the seat's whole balance in the state
  before the block (coins still vesting included), and `locked_ants` and `installments` the part still
  vesting at the block's time (`vesting::Ledger::unlocks`, at most the balance). Every follower
  rebuilds these records from its own state and its compiled *D* and requires them, attribute for
  attribute, as the block's first records; a record with another disposition, destination, amount or
  installment is rejected. No other block may contain a `SeatRetired` record. A seat with 0 ANTS still
  gets its record, so the retirement happens exactly once whatever the balances. A moved seat's coins
  still vesting keep their unlock dates at the destination (AIP-2 applies to them there); a burned
  seat's leave supply with them.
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
- **R5. Issuance cap.** A block may not raise cumulative issuance *I* above 21,000,000 ANET
  (`burn::Rule::check_issuance`, after the block's activation and any legacy issuance). The existing
  check that the ANET outstanding stays below 21,000,000 ANET is kept at every height. Below *H8* only
  that existing check applies, so no past block's validity changes (the full mainnet replay passes, §6).
- **Supply.** Followers count `AnetBurned` and burned `SeatRetired` amounts in `burned_ants`, never a
  move; `reconciles` keeps holding. A record cannot hide a mint: the follower's supply check counts
  recorded destruction as gross creation (`created = after + destroyed − before`), so a record whose
  ANTS did not leave a balance fails as "creates ANTS outside sealed mining activation", and AIP-4
  attributes every debit and credit, a move's included.
- **Below *H8*:** any block with a `SeatRetired` or `AnetBurned` record, or a `NetworkFee` record for
  `native_burn`, is rejected ("block *N* seals … before AIP-8 activates"), and `POST /native/burn`
  answers "AIP-8 (native burns) is not active yet: it activates at block 66000".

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
  sealed state (`persisted_accounts`), its compiled *D* and the vesting ledger prepared for the block,
  puts them first, applies them (`burn::apply_retirement`: debit, and for a move the credit to the
  destination) and checks the block as followers do (`burn::Ledger::check_retirement`) before signing;
  its startup replay checks every stored block the same way. Followers replay the records before the
  block's other operations, so the debit spends only the activated ANTS the seat held after *H8* − 1:
  a Web2 credit still pending for a seat when block *H8* is sealed stays in the seat, and the block
  seals. The block is labeled "AIP-8: Bootstrap
  Seats Retired" when nothing else labels it. A block is sealed only when there is work, so block *H8*
  is whichever block comes next after *H8* − 1.
- **R3.** `POST /native/burn` checks the height, the signature (`verify_bound_action`, which also
  records the nonce), the nonce under the state lock (`SealedActionNonces`), debits the fee
  (`with_network_fee`, restored if the burn is refused), then requires the amount to fit the wallet's
  unlocked ANTS beyond its queued transfers after the fee (`ensure_spendable`, as for DEX actions and
  exports) and seals `AnetBurned` with the fee record. The producer is stricter than followers: it never
  pays a burn's fee from coins still vesting when the burn needs all the unlocked ones.
- **R5 (policy, every height).** `sync_activated_accounts` credits activation only within
  21,000,000 ANET minus the producer's cumulative issuance: the native ANET outstanding (wallets, DEX
  pool reserves and the ANET backing WANET) plus every ANT that a sealed record or a pending operation
  destroyed (`state::cumulative_issuance`). A burn moves ANTS from the first term to the second, so the
  room never grows. Before, the room was 21,000,000 ANET minus wallet balances only, which is never
  tighter than this.
- **R6 (policy, from *H8*).** `sync_activated_accounts` credits no new activation to a retired seat
  (`burn::Rule::takes_activation_credit`): its key cannot sign, so the coins would strand. The Web2 row
  stays pending; nothing is minted for it. Followers do not check this: it only withholds credits.
- **Supply ledger.** The producer runs the follower ledger over its own blocks (at startup, about 2
  seconds for mainnet's history, then on each block it seals) and serves `GET /supply` and `GET /burns`
  from it, so the producer and every follower report the same figures. If that ledger ever rejected a
  block, the producer logs it and answers 503 on those routes; block production is unaffected.

### 2.6 Reports and AnetScan

- `GET /supply` (followers and the producer): unchanged fields, plus `issued_ants` (*I*),
  `burned_by_kind`, `burn_records`, `seat_moved_ants` and `remaining_basis`. `remaining_ants` is
  21,000,000 ANET − *I* (the same value as before, now stated as cumulative issuance).
- `GET /burns?limit=50&offset=0` (every node; followers answer any website): every burn record, newest
  first: exports (`NativeBurned`), activation clawbacks, native burns (`AnetBurned`), the burned seat,
  and the moved seat (typed `seat_move`, not counted as burned), each with `height`, `block_hash`,
  `kind`, `wallet_or_seat`, `ants`, `to`, `request_id` (a signed request's `action_hash`),
  `bridge_burn_id` (an export's) and `sealed_at`; with totals `count`, `burned_ants_total` (=
  `/supply`'s `burned_ants`), `moved_ants_total` and `burned_by_kind`. Format: `docs/API.md`.
- `/node/status`: `ledger.aip8_height` (66,000) and `ledger.burns`.
- AnetScan (the producer's explorer): a "Supply and Burns" section on the dashboard (outstanding,
  cumulative burned, cumulative issued, remaining capacity, reconciliation, record count); burn and
  seat-retirement records in block and wallet views; labels that called wallet balances "activated
  supply" corrected (`docs/AIP.md`; audit of 20 December 2026). The follower dashboard shows the same
  supply figures.

### 2.7 Constants

| Constant | Value |
|---|---|
| Route | `native_burn` (network fee: 25,000 ANTS, unchanged) |
| Records | `SeatRetired`, `AnetBurned` |
| *B* (mainnet) | AIP-3's two seats (unchanged) |
| *P* (mainnet) | `ANET467DB4EEB1513402D5ACA10A3177FD669CAA` |
| *D* (mainnet) | `ANET0F4B…CA44` → move to `ANET6944C13C29BAD50748B19D83E7B79CB06CC1`; `ANETE53B…C923` → burn |
| *H8* (mainnet) | 66,000 |
| Cap | 21,000,000 ANET of cumulative issuance (`MAX_SUPPLY_ANTS`) |

## 3. Compatibility

**Not a soft fork.** R1 and R2 change balances in a way older nodes do not know, and R3 adds a record
and a fee route:

| Node | Below 66,000 | Block 66,000 and later |
|---|---|---|
| ANET Core 0.10.x and older: producer, standby, Mac and Windows followers, the phone node in the app | Follows; nothing changes | **Rejects block 66,000** and stops at 65,999: the seats' balances fall and *P*'s and `ANET6944…6CC1`'s rise without a record it attributes (AIP-4, from 58,000), and the burned seat loses coins still vesting outside a transfer (AIP-2). A later native burn would also fail. It keeps serving its verified chain and resumes once upgraded |
| A build of the AIP-8 draft (no mainnet height; commit `e4cca07`) | Follows | Rejects block 66,000 ("seals a seat retirement before AIP-8 activates") |
| A build with another *D*, *P* or height | Follows | Rejects block 66,000 ("its record 1 must retire …") or the first block where the rules differ |
| ANET Core 0.11.0 | Follows; blocks unchanged; responses only gain fields and routes | Follows and checks R1 to R3 and R5 |

- **Every node must run 0.11.0 before block 66,000:** the producer and the standby (an old producer
  keeps paying the seats and seals no retirement, which upgraded followers reject), every public
  follower and the mobile node (the phone library in `mobile/` builds on this crate, so the app needs a
  release with the new phone node).
- Before 66,000 blocks are unchanged. Responses change only by `ledger.aip8_height: 66000` and
  `ledger.burns` in `/node/status`, the new `/supply` fields, `GET /burns`, `native_burn` in
  `/network/fee`'s `fee_routes`, `POST /native/burn` (which refuses until 66,000), the producer's
  `GET /supply`, and the explorer's wording and supply section.
- Followers judge every rule on the block's height and their own state, never on a clock.

## 4. Activation

- **Mainnet: block 66,000**, approved by the owner on 20 December 2026, compiled into `ACTIVATIONS`
  (`src/burn.rs`) in ANET Core 0.11.0, at least one day after that release is live (`docs/AIP.md`).
  At the recent rate (about 14 to 16 blocks an hour, blocks 47,865 to 50,162) block 66,000 comes
  about six weeks after 20 December 2026, around the end of January or early February 2027, after AIP-4
  (58,000) and AIP-5 (60,000), so AIP-4 attributes every AIP-8 change from its first block.
- **Devnets:** `ANET_TEST_AIP8_HEIGHT` (at least 1: block 0 is the genesis block),
  `ANET_TEST_AIP8_PAYOUT`, and optionally `ANET_TEST_AIP8_MOVES` (`SEAT=WALLET,…`; the other seats are
  burned; a malformed entry, an unknown seat or a destination that is a seat keeps AIP-8 inactive).
  Every node of the devnet needs the same settings and the seats in `ANET_BOOTSTRAP_VALIDATORS`.
  Mainnet and every chain with a published amendment, height, payout or disposition table ignore them.
- The specification is sealed on Layer 1 with a `ProtocolUpdate` record, with the White Paper text
  that describes it.

## 5. Supply effects

- **At block 66,000:** `burned_ants` rises by the burned seat's balance after block 65,999 and
  `outstanding_ants` falls by as much; `locked_ants` falls by that seat's coins still vesting; the
  moved seat's ANTS change wallet but stay in supply (`seat_moved_ants`). Issuance and
  `remaining_ants` do not change. Rehearsed on mainnet's state after block 50,162: the block that would
  retire the seats there, built as the producer builds it and verified by the follower ledger with
  every rule but the producer's signature (`burn::tests::rehearse_aip8_on_downloaded_history`, §6):

  | Value | Before | After |
  |---|---|---|
  | `ANETE53B…C923` | 26,000 (1,000 still vesting) | 0: burned |
  | `ANET0F4B…CA44` | 27,000 | 0: moved |
  | `ANET6944…6CC1` | 1,000 | 28,000 |
  | `burned_ants` | 0 | 26,000 |
  | `seat_moved_ants` | 0 | 27,000 |
  | `outstanding_ants` | 25,885,770,678 | 25,885,744,678 |
  | `locked_ants` | 696,749,963 | 696,748,963 |
  | `issued_ants` | 25,885,770,678 | 25,885,770,678 |
  | `remaining_ants` | 2,099,974,114,229,322 | 2,099,974,114,229,322 |
  | `reconciles` | true | true |

  The real amounts are larger by the fee shares the seats earn until block 65,999.
- **From *H8*:** the seats' fee shares (two of every `fee_per_miner` while the seats are in `miners`)
  go to *P*; no ANET is created or destroyed by R1. The seats' balances stay at 0 unless someone sends
  them ANET (§9).
- **Native burns:** each raises `burned_ants` by its amount; its 25,000 ANTS fee is split as every fee.
- **The cap (R5):** 21,000,000 ANET minus *I*, never minus outstanding. The emission and halving
  schedule are unchanged. Burned ANTS are never re-issued: the room never grows with a burn, and the
  Web2 sync credits only what exceeds a wallet's total activated ANTS, which a burn leaves unchanged.

## 6. Test plan and results

- **Unit tests** (`src/burn.rs`: the producer's block building without the database and a
  `LedgerVerifier` with AIP-2, AIP-4 and AIP-8 on every block):
  - `seat_fee_shares_go_to_the_payout_wallet_from_the_aip8_height`: below *H8* each seat earns its
    share (and locked shares); a block paying *P* below *H8* is rejected; from *H8* *P* gets both seats'
    shares, locked parts with their unlock times, the seats stay in `miners` with 1,000 sessions; a
    block still paying the seats is rejected.
  - `the_aip8_block_burns_or_moves_each_seat_once_as_its_table_says`: a retirement below *H8* is
    rejected; block *H8* without the records, with a wrong amount, the moved seat burned or moved
    elsewhere, other unlock dates, the burned seat moved, other installments, the seats reversed, a
    third record, or the records after another record is rejected; the honest block moves the first
    seat with its unlock dates and burns the second; `burned_ants` rises by the burned seat only,
    outstanding falls by as much, `locked_ants` by the burned seat's vesting coins; issuance, total
    activated and sessions stay; `/burns` lists the move and the burn; a later retirement is rejected.
  - `wallets_burn_only_their_unlocked_anet_once_per_signed_request`: a burn below *H8* is rejected;
    an unlocked burn passes, moves `burned_ants` and is listed with its request id; a replayed request,
    coins still vesting, more than the balance, a missing fee, another amount and another wallet's
    signature are rejected.
  - `burned_anet_never_makes_room_for_new_issuance` (R5): below *H8* only the old check; from *H8*,
    with the chain 8 ANET under the cap after a 2 ANET seat burn, an activation that fits under the
    outstanding cap but would issue 2 ANET more than 21,000,000 ANET in all is rejected, one up to
    exactly 21,000,000 ANET passes (`remaining_ants` 0) and 1 ANTS more is rejected; the producer's
    cumulative issuance equals the followers' and its room stays the same through pending burns,
    a seat burn, an export and a seat move.
  - `burns_lists_every_burn_record_newest_first_with_the_supply_totals`: every record kind, order,
    pagination, limits (1 to 500, default 50), errors, request and bridge ids, totals.
  - `devnets_move_the_seats_they_name_and_burn_the_others`, and
    `mainnet_activates_aip8_at_66000_with_its_compiled_tables`: height 66,000, *P*, *B*, *D*, the fee
    split at 65,999 and 66,000, the cap from 66,000.
  - `rehearse_aip8_on_downloaded_history` (ignored; `ANET_VERIFY_DIR`): §5.
  - `the_aip8_block_seals_with_a_web2_credit_pending_for_a_seat`: both seats credited in block *H8*
    (holding fee shares they never activated) keep exactly those credits, the block seals, and from
    *H8* the producer credits a retired seat nothing more (R6).
  - `follower::tests::any_website_may_read_the_verified_supply_and_burns`: `/supply` and `/burns` over
    HTTP with CORS, totals consistent, 400 for a bad limit.
- **Full suite** (ANET Core 0.11.0): `cargo test --workspace` 254 + 2 + 2 tests pass;
  `cargo clippy --release --locked --workspace --all-targets -- -D warnings` and `cargo fmt --all
  --check` are clean.
- **Full-history replay** (`verify_downloaded_history`): all 50,170 mainnet blocks (tip height 50,162,
  20 December 2026) pass with *H8* = 66,000 compiled in, `burned_ants` 0, `aip8_height` 66,000.
- **Devnet:** `scripts/devnet/aip8-test.sh`: a producer, a follower of this build (F1) and the deployed
  ANET Core 0.10.0 binary as the old follower (F0, `DEVNET_OLD_NODE`) cross AIP-2 to AIP-5 live in
  mainnet order, then AIP-8 at *H8* = 18; two seats, the first moved to a wallet without sessions and
  holding coins still vesting from a fee paid with vesting coins, the second burned with its own mined
  coins still vesting. **90 of 90 checks passed** (20 December 2026):
  - blocks 16 and 17 paid each seat its 5,000 ANTS share and *P* nothing; a burn for block 16 was
    refused ("not active yet") without a fee;
  - block 18 started with `SeatRetired` for both seats, in seat order: 10,000 ANTS (4,000 still
    vesting) moved to the first seat's owner wallet, where the 4,000 kept their unlock date, and
    262,154,000 ANTS (262,148,000 still vesting) burned; *P* received both shares; the seats stayed in
    `miners` at 1,000 sessions with 0 ANTS; `burned_ants` rose by exactly 262,154,000 and outstanding
    fell by as much, issuance and `remaining_ants` unchanged, `/supply` reconciling; `/burns` listed
    the burn and the move; the chain holds exactly 2 `SeatRetired` records, both in block 18;
  - a burn of 0.5 ANET of unlocked coins was sealed with its fee and listed with its request id,
    issuance and `remaining_ants` unchanged; burns of coins still vesting, above the balance, of
    0 ANTS and a replayed signed request (409) were refused without a fee or a block;
  - the producer's `/supply` and `/burns` equalled F1's at every comparison; `/burns` summed to
    `burned_ants`;
  - a wallet without sessions wrapped 0.001 ANET into WANET and unwrapped it (AIP-7), no export
    record, WANET and native supply unchanged;
  - AnetScan showed the supply section, the retirement in block 18 and the seats' and destination's
    pages, and the native burn on the burner's page;
  - F1 agreed with the producer on every balance, locked balance and session count, without error;
    F0 (0.10.0) stopped at block 17 ("block at position 18 breaks the AIP-4 attribution rule: block
    18: ANET…5EA1 ends the block with 0 ANTS, but the block's operations leave it 15000") and kept
    serving, its `/supply` reconciling; a fresh follower of this build verified the whole chain; one
    without the AIP-8 settings stopped at block 18 ("seals a seat retirement before AIP-8
    activates"); one whose table burns both seats stopped at block 18 ("its record 1 must retire …,
    burning them"); the producer restarted after 18 (its startup replay checks the retirement) and
    its next fee block paid *P*.
- **Regression:** devnet `DEVNET_AIP5=1 aip2-test.sh` and the AIP-5 boundary suite (§10).

## 7. Security

| Attack or risk | Result |
|---|---|
| The producer burns a seat whose owner did not authorize it, moves a seat elsewhere, burns or moves another amount, changes unlock dates, leaves out a seat, reorders them, or retires a seat twice or at another height | Rejected (R2: followers rebuild each record from *D* and their state) |
| It keeps paying a seat, or pays *P* before *H8*, or pays anyone else | Rejected (R1, AIP-4; AIP-3 fixes `miners`) |
| It burns a wallet's coins without its signature, for another amount, or replays a signed burn | Rejected (R3: signature, payload, nonce) |
| It burns coins still vesting | Refused and rejected (AIP-2) |
| It seals a burn record to hide a mint | Rejected (supply check and AIP-4, §2.3) |
| It re-issues burned ANET as new activation | Refused by its own cap and rejected by followers from *H8* once cumulative issuance would pass 21,000,000 ANET (R5) |
| A bridge relayer or vault signer treats a burn as an export | Not possible: they act only on `NativeBurned` with `reason: export` (`anet-vault-signer`), and burns are `AnetBurned` or `SeatRetired` |
| A wallet burns by mistake | Irreversible by design; the request names the amount and is signed by the wallet. Wallets should confirm |
| Someone sends ANET to a retired seat after *H8*, or the Web2 sync credits a seat new rewards | Transfers are not prevented (R4): those coins are stranded like any coins sent to an address without a key. The producer credits a retired seat no new activation (§2.5 R6), and the seats' total activated ANTS stay, so the retired rewards are never credited again (§9) |
| The producer's and the followers' views of a seat differ | The chain would stop at *H8*: followers would reject the producer's records. Checked on 20 December 2026 (§1.1, §5); re-check before block 66,000 (§8) |
| *P*'s or `ANET6944…6CC1`'s key is lost or stolen | Affects only the redirected fee shares, or the moved seat's coins, as for any wallet; changing *P* or *D* needs a new AIP |
| An old node at *H8* | It stops (§3); it cannot produce blocks, so it stalls rather than forks |

## 8. Rollout and rollback

**Rollout:**

1. On the latest chain archive: the full-history replay, `rehearse_aip8_on_downloaded_history`, and
   the producer's `/accounts/<seat>` compared with a follower's for both seats (§7).
2. Release 0.11.0: tag, SHA256SUMS, SBOM and build provenance (CI). Publish the app with the new phone
   node.
3. Deploy the standby follower, then the producer, then the public followers (Windows, Mac), at least
   one day before block 66,000 and as early as possible; post the node-page notice "Update to ANET
   Core 0.11.0 before block 66,000" and the guide's upgrade steps; seal the `ProtocolUpdate` record.
4. Watch block 66,000: two `SeatRetired` records first (the move of `ANET0F4B…CA44` to
   `ANET6944…6CC1`, the burn of `ANETE53B…C923`), amounts equal to the seats' balances after 65,999;
   every follower's `/node/status` without `last_error`; `/supply`: `burned_ants` up by the burned
   seat's balance, `seat_moved_ants` the moved seat's, `issued_ants` unchanged, `reconciles: true`;
   `/burns` listing both; *P* credited the seats' shares.

**Rollback:**

- Before 66,000: every node may return to 0.10.x, or a release may move *H8* later or remove it, as
  long as every node runs it before 66,000: a node with a different *H8* stops at the first block
  where the two differ.
- From block 66,000: never roll back across it; fix forward. Burned ANTS cannot be restored without a
  new AIP that would amount to issuance; the moved coins belong to their owner's wallet.

## 9. Decisions and open questions

Decided by the owner on 20 December 2026: AIP-8 approved; *H8* = 66,000; *P* =
`ANET467DB4EEB1513402D5ACA10A3177FD669CAA`; *D* as in §2.1 (burn the owner's seat, move the other
user's seat to that user's signing wallet); the cap counts burns; `/supply` itemizes burns
(`burned_by_kind`, `GET /burns`).

Decided on 20 December 2026, after the code review: from *H8* the producer credits a retired seat no new
activation (§2.5 R6), and a credit pending for a seat when block *H8* is sealed stays in the seat (§2.5
R2), so the block always seals.

Open:

1. **Transfers to the seats.** Should the producer refuse transfers to a seat after *H8* (policy), or
   should wallets only warn?
2. **Notice to user 28799** that the seat's balance moves to that account's signing wallet at block
   66,000.

## 10. Implementation status

ANET Core 0.11.0 compiles *H8* = 66,000 (`FREEZE.md`). Until then every block is unchanged; the
interface changes are listed in §3. Tests and results: §6; regression on the final build: devnet
`DEVNET_AIP5=1 aip2-test.sh` and the AIP-5 boundary suite, as recorded in `FREEZE.md`.

Not done here (the owner's): the release, tag and deployment, the app's phone node, the White Paper
text and the `ProtocolUpdate` record (§8).
