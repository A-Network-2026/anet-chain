# Support A Network: tests

The 20 tests required by the specification, with their evidence and the commands that reproduce
them. Evidence from 11 December 2026.

## Commands

| Where | Command | Result |
|---|---|---|
| ANET Core (this repository) | `cargo test --release --locked` | 203 passed, 1 ignored (11 for `support`) |
| ANET Core | `scripts/devnet/cli-wallet-test.sh` (PostgreSQL; see the script) | 27/27 |
| Payment service (A Network backend) | `npm test` in `backend/` | 171 passed, 1 skipped |
| Payment service, PostgreSQL | `PG_BIN=/Library/PostgreSQL/18/bin scripts/test_support_pg.sh` | 35/35 |
| Payment service, Bitcoin Core regtest | `scripts/support_regtest/run.sh` (Bitcoin Core 32.1, real transactions, blocks and reorganizations) | 16/16; report in `scripts/support_regtest/evidence/` |
| Website | `node --test tests/frontend/fund.test.mjs tests/frontend/transparency.test.mjs tests/frontend/site-chrome.test.mjs` | all pass |
| Website, browser | headless browser against a mock service (not committed) | supporter flow, restore, receipts, address checks: below |

The regtest sandbox runs the payment service's own code against Bitcoin Core in regtest mode,
behind a small Esplora-compatible server that plays the block explorers (so that one can lag, fork,
fail or disagree on purpose).

## The 20 tests

| # | Test | Evidence |
|---|---|---|
| 1 | Free installation without payment | ANET Core has no payment check anywhere; the full test suite and the CLI wallet devnet test run without a payment service. The website's other pages do not load the support code |
| 2 | Free operation during payment-service outages | ANET Core test `an_unreachable_service_fails_on_one_line_and_saves_nothing`: only `become`, `status` and `claim` need the service. The website's donation card and QR code work with the service down (browser check). Nothing in the node depends on it |
| 3 | Successful $1 supporter payment | Regtest T3 and POLLER (pending, confirming, confirmed at 3 confirmations; credential verifies); PostgreSQL test `an exact $1 payment confirms after 3 confirmations and issues a credential`; ANET Core `become_then_status_saves_the_issued_credential`; browser flow: request, payment screen, confirmations, certificate |
| 4 | Failed payment | Regtest T4: an unpaid request expires; a late exact payment is not matched; a claim works within 24 hours and is refused after |
| 5 | Duplicate payment | Regtest T5: one credential, each output recorded once, cycles idempotent |
| 6 | Underpayment | Regtest T6: not matched automatically; claimed; `underpaid`, no credential; the rest claimed, then confirmed |
| 7 | Overpayment | Regtest T7: claimed, confirmed with a credential; the extra counts as a donation |
| 8 | Invalid Bitcoin address | Payment service: BIP 173/350 test vectors and invalid addresses refused (`btcSupport.test.js`); website and ANET Core refuse a quote whose address is not the official one |
| 9 | Incorrect Bitcoin network | A mainnet address on a test network, or a test address on mainnet, disables the service (`a replaced mainnet address or a wrong network disables the service`); credentials name their network and are checked |
| 10 | Payment confirmation | Regtest T10: the service's confirmations equal Bitcoin Core's at every block; `final` at 6 |
| 11 | Bitcoin transaction reorganization | Regtest T11a (invalidated block: confirmations drop, no credential; reconsidered: credited), T11c (competing branch followed), T11b (double spend after a reorganization: payment dropped, never credited) |
| 12 | Supporter restoration | Website tests (codes and files; forged code refused) and browser check; ANET Core `restore_saves_only_a_valid_supporter_credential`, `the_code_form_round_trips` |
| 13 | Anonymous donation | Regtest T13/T14: a donation without any request; signed receipt only after 3 confirmations (409 before) |
| 14 | Custom donation amount | Website `toSats` tests (USD, sats, BTC; dust and invalid input refused); ANET Core `donate --sats/--btc` parsing; regtest receipt for an arbitrary amount |
| 15 | QR-code verification | The website's QR code decoded with an independent decoder (jsQR) to the exact BIP 21 URI; ANET Core's terminal QR code decoded to the exact URI |
| 16 | Unauthorized donation address replacement | Payment service: the mainnet address is compiled in and configuration cannot replace it; website: a different address from the service pauses supporter payments, and a quote for another address is refused (browser checks); ANET Core `a_quote_for_another_address_is_refused_and_nothing_is_saved` |
| 17 | Forged payment notifications | Regtest T17: forged and random txids refused; nothing credited while one explorer lags, forks, misses the transaction or is down, unless two others agree. No webhooks. Forged and high-S credentials refused by all three verifiers |
| 18 | Cross-platform supporter recognition | One set of test vectors (`test-fixtures/support/credentials.json`) verified by the payment service, the website and ANET Core; the code form is identical in all three |
| 19 | Offline node operation | `anet-node support`, `donate` and `restore` need no network; node and wallet tests run without the service |
| 20 | Preservation of mining and wallet functionality | Full ANET Core suite and the CLI wallet devnet test pass; the support code touches no mining, ledger, vesting or consensus code; the payment service's other routes pass their tests |

Additional regtest scenarios: address history beyond one page (PAGES), more than 50 unconfirmed
payments (FLOOD), treasury change never matched, claimed or receipted (CHANGE), and transparency
totals equal to Bitcoin Core's (TRANSPARENCY).
