# Support A Network: security

11 December 2026. Report vulnerabilities as described in the repository's [SECURITY.md](../../SECURITY.md).

## 1. Treasury

The official address belongs to a single-signature wallet controlled by the owner of A Network LLC.

- **Keys stay with the owner.** No server, ANET Core build, website or payment service holds the
  treasury's private key or recovery phrase. Nothing in any repository contains them.
- **Monitoring is separate from spending.** The payment service and the transparency page only read
  public blockchain data. They cannot spend.
- **Backups.** The recovery phrase is kept offline by the owner in encrypted or physically secured
  copies in more than one location. Recovery and succession procedures are kept privately.
- **Spending.** Only the owner can sign a spend. Every spend is listed with its purpose in the
  website's `data/treasury-ledger.json` (public Git history), with `sats` (amount sent plus fee) and
  `change_sats` (change returned to the address). The transparency page shows in red any spending on
  the blockchain that the ledger does not explain.
- **Ownership proof.** The owner signs the statement in [SPEC.md](SPEC.md) §1 with the address. The
  statement and signature are published in [treasury.json](treasury.json).

Recommended before the balance grows (owner decision): move the treasury to a hardware wallet, or to
a 2-of-3 multisignature wallet with keys on separate devices and in separate places. Either move
changes the address (§3).

## 2. Payment service and credential key

- The service is watch-only. It quotes amounts, reads two block explorers and signs credentials.
- Credentials are signed with a secp256k1 key derived from `SUPPORT_SIGNING_SEED`, a random value
  generated in the hosting dashboard and never displayed. This key cannot move funds or ANET.
- **If the credential key leaks:** someone could make fake supporter credentials. Recognition is the
  only effect. Response: generate a new seed, publish ANET Core and website releases that trust the
  new key and no longer trust the old one, and re-sign the credentials of confirmed requests with the
  new key (supporters get them again with `support status` or on the website).
- **Planned key change:** trust the new key in a release first, then switch the service. Keep the old
  key trusted so existing credentials stay valid.

## 3. Changing the official address

1. The owner signs a statement with the **old** address naming the new one.
2. Publish the statement and an ownership proof of the new address in `treasury.json`.
3. Release ANET Core with the new address in `OFFICIAL_BTC_ADDRESS`, then update the payment service
   and the website (`OFFICIAL` in `fund.js`, `ADDRESS` in `transparency.js`, the ledger).
4. Keep watching the old address and list it on the transparency page. Payments that still arrive
   there are recorded as donations.

## 4. Threat model

| Threat | Mitigation |
|---|---|
| Payment address replaced by a compromised service, DNS or network | The address is compiled into ANET Core, the website and the service. On mainnet the service cannot be configured with another one. The website pauses supporter payments and ANET Core refuses the quote if the service names another address. QR codes and payment links are built locally |
| Website files changed (account or hosting compromise) | Check the address in ANET Core (releases have checksums and signed build provenance) and the signed statement. The main branch is protected |
| Treasury key stolen | Keys never leave the owner's wallet. Hardware wallet or multisig recommended (§1) |
| Forged credential or receipt | ECDSA secp256k1 over SHA-256 of canonical JSON, low-S only, checked offline against compiled-in keys |
| Forged payment notification, screenshot or txid | No webhooks. Only on-chain data counts: at least two of three independent explorers must report the output in the same block, with 3 confirmations |
| One explorer lies, fails or is compromised | Two of three must agree on block hash and value; if fewer than two answer, the cycle is skipped. One source can neither cause crediting nor, while the other two answer, stall it |
| Old or change outputs claimed by someone else | Outputs in blocks older than a request, and change from treasury spends, are never matched or claimable |
| Reorganization or double spend | Credit at 3 confirmations; payments are watched to 6. An output that disappears loses its match and is never counted twice (database key `network, txid, vout`) |
| Two requests with the same amount | Amounts are unique among requests whose windows overlap (advisory lock). When all 199 tags are taken, new requests wait |
| Request token stolen | 32 random bytes, stored only as SHA-256. It reads one request's status and claims for that request; it never reveals other requests |
| Cross-site scripting | Service data is written as text only. Content-Security-Policy `script-src 'self'`; names limited to `A-Z a-z 0-9 space . _ -` |
| Abuse and denial of service | Rate limits on every route; mining, wallets and nodes do not depend on the service |
| Effect on ANET supply or consensus | None. The support code is outside consensus and has no path that creates, moves or locks ANET |

## 5. Security review

Internal review of the implementation (11 December 2026). Issues found and fixed before launch:

| Issue | Fix |
|---|---|
| ANET Core accepted high-S signatures (normalized before verifying); the website rejected them | ANET Core and the service now reject high-S, as SPEC §4 requires; regression tests in all three |
| ANET Core read status fields the service does not send | It reads the exact fields; SPEC §5 now lists every response field |
| The service published the address before the ownership proof | The address is published only while the service is switched on |
| Website requests had no timeout; one slow explorer blocked the transparency page | 10–15 second timeouts; each part of the page loads on its own |
| A receipt for an unconfirmed donation answered "does not pay the address" | It answers 409 with the confirmations so far |
| 50 newer unconfirmed transactions could push a claimed payment off the explorer's list, erasing the claim | While the list is full, a missing output only loses its confirmations |
| Treasury change returned to the address could be claimed or counted as a donation | Change (outputs of transactions spending from the address) is never matched, claimed or receipted; the ledger records it for the transparency page |
| The pre-launch payment of June 2026 was claimable once the service first saw it | Outputs in blocks older than a request are never matched or claimed |
| mempool.space outages (89% of hourly checks answered in the last 30 days) paused crediting | A third explorer, mempool.emzy.de; any two that agree decide |
| Rate limits trusted client-controlled forwarding headers and device ids | Limits use the visitor's real IP: Cloudflare's header only for requests that came through Cloudflare |

Residual risks, accepted for now:

- **Claims prove payment, not payer.** A claim shows that a transaction paid the address, not who
  sent it. Someone with an open request could claim another person's unmatched payment, for example
  an anonymous donation, within that request's window, and receive a credential. No funds move and
  the credential grants recognition only, but supporter totals would include that payment. Payers
  should send the exact amount, which is matched automatically. A stronger rule (a signature from
  the paying address) would exclude payments from exchanges.
- **Single-signature treasury** until the owner moves it (§1).
- **One operator runs the service.** A compromise can stop crediting or issue false credentials; it
  cannot redirect payments made through ANET Core or the website.
- **Reorganizations deeper than 3 blocks** could leave a credential for a payment that disappeared.
- **Multi-address treasury wallets.** The change rule recognizes spends from the official address
  only. A wallet that sends change from another of its addresses back to the official one would make
  that change look like a payment. The current wallet uses the official address alone.
- **No external audit yet.** Recommended before the treasury holds significant funds.
