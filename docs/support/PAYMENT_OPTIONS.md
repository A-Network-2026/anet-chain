# Payment options and processing fees

11 December 2026. Prices and fees change; the payment pages show live values.

## Decision

Bitcoin on-chain payments to one official address, for both the $1 supporter license and donations.
No payment processor, no account and no custody by a third party. The payer pays the Bitcoin network
fee, and the page shows the current estimate before they pay. When the estimate is above $1, the
supporter card says so. Lightning and card payments are not offered now (reasons below).

## Comparison

| Method | Cost of a $1 payment | Custody and keys | Accounts and approval | Fit for $1 |
|---|---|---|---|---|
| **Bitcoin on-chain, direct** (chosen) | No processor fee. The payer's network fee is extra (see the analysis). The full amount reaches the address | Owner's wallet; the service is watch-only | None | Good when fees are low; the page warns when they are not |
| Bitcoin Lightning, self-hosted (BTCPay Server + a Lightning node) | Routing fees of a few satoshis | A Lightning node keeps spending keys online on a server | Hosting and channel liquidity to run | Excellent fees, but conflicts with "no treasury keys on servers" unless a separate, swept hot wallet is accepted |
| Bitcoin Lightning, hosted processor | Typically about 1% plus withdrawals | Processor holds the funds until withdrawal | Business account, identity checks, owner approval | Good fees, but custodial |
| Crypto payment processors (on-chain) | Typically about 1% | Often custodial | Business account, owner approval | No advantage over direct payment |
| Card processors (for example Stripe) | Stripe's standard US card price is 2.9% + $0.30, so about $0.33 of $1; minimum charge $0.50 | Processor | Merchant account, identity checks, owner approval; disputes cost far more than $1 | Poor: fees take about a third |
| In-app purchase (Apple, Google) | Store commission | Store | Required for paid digital recognition inside apps | Not used (see [App stores](#app-stores)) |

No paid account or external financial service was created.

## Network fee analysis (on-chain)

A typical payment from a single-signature SegWit wallet is about 141 vbytes (one input, two
outputs). At $47,461 per bitcoin, $1 is 2,107 sats.

| Fee rate (sat/vB) | Fee | In US dollars | Compared with $1 |
|---|---|---|---|
| 1 | 141 sats | $0.07 | 7% |
| 5 | 705 sats | $0.33 | 33% |
| 10 | 1,410 sats | $0.67 | 67% |
| 20 | 2,820 sats | $1.34 | 134% |
| 50 | 7,050 sats | $3.35 | 335% |

On 11 December 2026 the half-hour fee estimate was 1 sat/vB (141 sats, $0.07).

Other costs to know:

- **Spending the funds later.** Each $1 payment becomes one output. Spending it later adds about
  68 vbytes to the spending transaction: 68 sats at 1 sat/vB (3% of $1), 680 sats at 10 sat/vB
  (32%). The treasury consolidates outputs only when fees are low.
- **Exchanges.** Many exchanges charge a fixed withdrawal fee and have a minimum withdrawal above $1.
  A payer who cannot send the exact amount pays more and claims the payment with its transaction ID
  (the supporter page and `anet-node support claim`).
- **Dust.** Amounts are never below 546 sats.

Conclusion: at low fee rates (the common case in 2026) an on-chain $1 payment costs the payer a few
cents and reaches A Network in full. At high fee rates the network fee can exceed the license price;
the page shows the estimate and suggests waiting or donating a larger amount.

## Lightning

Lightning would make $1 payments almost free, but receiving on Lightning needs a node with spending
keys online. The treasury rules (SECURITY.md §1) keep treasury keys off servers and separate payment
monitoring from spending. Options for later, each needing owner approval:

1. A separate Lightning receiving wallet (BTCPay Server with its own node) that is swept to the
   treasury on a schedule, with a published limit on how much it may hold.
2. A hosted Lightning processor, accepting its custody and account requirements.

Recommendation: revisit when supporter volume justifies the hosting and operating cost.

## App stores

- **Apple:** paid digital content and recognition inside an app must use in-app purchase
  (App Review Guidelines 3.1.1), and collecting donations in an app is reserved for approved
  nonprofits (3.2.2 iv).
- **Google Play:** payments that grant digital content, including badges, must use Google Play
  billing. The exceptions are tax-exempt donations and tips that grant nothing, neither of which
  covers a supporter credential from a company.

The supporter license and donations are therefore offered on the website and in ANET Core only. The
mobile apps do not show or link to them.

## Sources

- Stripe pricing: https://stripe.com/pricing and minimum charge amounts:
  https://docs.stripe.com/currencies#minimum-and-maximum-charge-amounts
- Apple App Review Guidelines: https://developer.apple.com/app-store/review/guidelines/
- Google Play Payments policy: https://support.google.com/googleplay/android-developer/answer/9858738
  and https://support.google.com/googleplay/android-developer/answer/10281818
- Live fee estimate: `GET https://api.a-network.net/support/config` (`fee_estimate`), from
  mempool.space's recommended fees.
