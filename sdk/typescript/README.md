# @a-network/anet-sdk

TypeScript SDK for the A Network Layer 1: native ANET transfers, ANRC-20 tokens, `.ant` names and read access to producer and follower nodes. Signing happens locally and matches the node byte for byte.

## Install

```bash
npm i @a-network/anet-sdk
```

Node.js 22.18 or newer. Until the first npm release, build it from this repository (see Develop) and install the file that `npm pack` writes.

## Use

```js
import { AnetClient, formatAnet } from "@a-network/anet-sdk";

const client = new AnetClient(); // https://explorer.a-network.net, anet-private-mainnet-1
const account = await client.account("ANETB7D253831AFBB32891FB29F9A18860F5C508");
console.log(formatAnet(account.ants_balance), "ANET");
```

Documentation: [a-network.net/developers](https://a-network.net/developers/sdk.html), the [Developer Guide](https://github.com/A-Network-2026/anet-chain/blob/main/docs/DEVELOPER_GUIDE.md), the [ANRC-20 specification](https://github.com/A-Network-2026/anet-chain/blob/main/docs/ANRC20_SPEC.md) and the [`.ant` names specification](https://github.com/A-Network-2026/anet-chain/blob/main/docs/ANT_DOMAINS_SPEC.md).

## Develop

```bash
npm ci
npm test           # Node.js >= 22.18
npm run build      # emits dist/ with type declarations
npm pack           # builds and writes a-network-anet-sdk-<version>.tgz
```

## Release

`.github/workflows/sdk-publish.yml` tests, builds and publishes this package to npm with provenance when a tag `sdk-v<version>` is pushed, for example `sdk-v0.3.0` for version 0.3.0 in `package.json`. It uses the repository secret `NPM_TOKEN`. Publish through the workflow: `publishConfig.provenance` has npm sign each release with the identity of the CI run that built it.
