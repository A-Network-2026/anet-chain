import assert from "node:assert/strict";
import { test } from "node:test";

import { sha256 } from "@noble/hashes/sha2.js";
import { utf8ToBytes } from "@noble/hashes/utils.js";

import {
  addressFromPrivateKey,
  canonicalJson,
  createTokenRequest,
  htlcLockRequest,
  normalizeHex32,
  domainRequest,
  formatAnet,
  isDomainName,
  isValidAddress,
  normalizeDomain,
  normalizeSymbol,
  parseAnet,
  signAction,
  signTransfer,
  tokenMoveRequest,
  verifyAction,
  withNetworkFee,
  FIXED_NETWORK_FEE_ANTS,
  MIN_FEE_ANTS,
} from "../src/index.ts";

// Shared with the Rust test `signatures_match_the_typescript_sdk_test_vector`.
const KEY = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
const CHAIN = "anet-private-mainnet-1";
const TO = "ANETFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";
const AT = new Date("2026-11-13T00:00:00.000Z");

test("canonical JSON sorts keys recursively and keeps exact integers", () => {
  assert.equal(
    canonicalJson({ b: 1, a: { d: [true, null, "x"], c: 18446744073709551615n } }),
    '{"a":{"c":18446744073709551615,"d":[true,null,"x"]},"b":1}',
  );
  assert.throws(() => canonicalJson(2 ** 53));
});

test("signatures match the node's test vector byte for byte", () => {
  assert.equal(addressFromPrivateKey(KEY), "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C");
  const action = signAction(KEY, "anrc20_transfer", { route: "anrc20_transfer", to: TO, symbol: "TKN", amount: "400" }, { chainId: CHAIN, nonce: 7, timestamp: AT });
  assert.equal(action.action_hash, "1fee74658248d60195dc0727ee015290038fb1c29dc9d494f7fcb285c728e931");
  assert.equal(action.signature, "1af9b8bca5a10ffd3f6c4ad70cd9ffe5aaa0579605f30fd83dbaca0659b81398007b14ae530fc9e3b18db7b7c02ddb4ffe586ca4510f922732137e581f7578be00");
  const tx = signTransfer(KEY, { to: TO, amountAnts: 1000, nonce: 1, memo: "vector" }, { chainId: CHAIN, timestamp: AT });
  assert.equal(tx.tx_hash, "6d67a01224553f1c57e4eb04ddafe4ec6537ef97d6b24ec5f48524772e485ebe");
});

test("recovery phrases give the same addresses as the app, the browser and the CLI wallet", () => {
  // Shared with `addresses_match_the_app_browser_and_sdks` (src/wallet.rs): a phrase's key is
  // SHA-256 of its text without surrounding whitespace; capitals and inner spaces count.
  const fromPhrase = (phrase: string) => addressFromPrivateKey(sha256(utf8ToBytes(phrase.trim())));
  const legal = "legal winner thank year wave sausage worth useful legal winner thank yellow";
  assert.equal(fromPhrase(legal), "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7");
  assert.equal(fromPhrase(` \t${legal} \n`), "ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7");
  assert.equal(fromPhrase(`L${legal.slice(1)}`), "ANET2150DFCED29CF446CB8D480A1011BB50A7F7");
  assert.equal(fromPhrase(legal.replace("legal winner thank yellow", "legal  winner thank yellow")), "ANETC0D13EA1A034E1061A571C537EE4841BAD8B");
  assert.equal(fromPhrase("my old ant wallet 2026"), "ANET2F94BB240D9626CF9445E553638530C48108");
  assert.equal(fromPhrase("ñandú café 🐜"), "ANET144D4A2E164A33FC5BE7D3323F04DE12E40E");
});

test("verifyAction recovers the signer and rejects tampering", () => {
  const action = signAction(KEY, "anrc20_mint", { route: "anrc20_mint", to: TO, symbol: "TKN", amount: "5" }, { chainId: CHAIN });
  assert.equal(verifyAction(action, "anrc20_mint"), addressFromPrivateKey(KEY));
  assert.throws(() => verifyAction({ ...action, payload: { route: "anrc20_mint", to: TO, symbol: "TKN", amount: "6" } }, "anrc20_mint"), /action_hash/);
  assert.throws(() => verifyAction(action, "anrc20_transfer"), /action_hash/);
  const wrongSigner = signAction("1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1", "anrc20_mint", action.payload, { chainId: CHAIN });
  assert.throws(() => verifyAction({ ...wrongSigner, wallet: action.wallet }, "anrc20_mint"));
});

test("ANRC-20 request bodies are normalized exactly like the node", () => {
  const create = createTokenRequest(KEY, { symbol: " tkn ", name: " Token ", decimals: 8, initialSupply: 18446744073709551615n, mintable: true }, { chainId: CHAIN });
  assert.equal(create.symbol, "TKN");
  assert.deepEqual(create.auth.payload, { route: "anrc20_create", symbol: "TKN", name: "Token", decimals: 8, initial_supply: "18446744073709551615", mintable: true });
  const move = tokenMoveRequest(KEY, "transfer", "tkn", TO.toLowerCase(), 400, { chainId: CHAIN });
  assert.deepEqual(move.auth.payload, { route: "anrc20_transfer", symbol: "TKN", to: TO, amount: "400" });
  assert.throws(() => normalizeSymbol("anet"));
  assert.throws(() => normalizeSymbol("bad symbol"));
  assert.throws(() => tokenMoveRequest(KEY, "mint", "TKN", TO, -1n, { chainId: CHAIN }));
});

test("successive actions get strictly increasing nonces", () => {
  const first = signAction(KEY, "anrc20_transfer", {}, { chainId: CHAIN });
  const second = signAction(KEY, "anrc20_transfer", {}, { chainId: CHAIN });
  assert.ok(second.nonce > first.nonce);
});

test("ANET amounts convert exactly and addresses validate", () => {
  assert.equal(formatAnet(2_100_000_000_000_000n), "21000000.00000000");
  assert.equal(parseAnet("239.59021715"), 23_959_021_715n);
  assert.equal(formatAnet(parseAnet("0.00001")), "0.00001000");
  assert.ok(isValidAddress(TO));
  assert.ok(!isValidAddress(TO.toLowerCase()));
});

test(".ant names normalize like the node and reject look-alikes", () => {
  assert.equal(normalizeDomain(" DigitalGold "), "digitalgold.ant");
  assert.equal(normalizeDomain("a-1.ANT"), "a-1.ant");
  assert.equal(normalizeDomain("x".repeat(62)).length, 66);
  for (const bad of ["", ".ant", "a.b.ant", "-a", "a-", "xn--80ak6aa92e", "a b", "dіgitalgold", "ａnet", "a_b", "x".repeat(63)]) {
    assert.throws(() => normalizeDomain(bad), undefined, bad);
  }
  assert.ok(isDomainName(" Gold.ANT "));
  assert.ok(!isDomainName(TO));
});

test(".ant request bodies sign exactly the payload the node rebuilds", () => {
  const listing = domainRequest(KEY, "ant_list", "Gold", { kind: "domain-auction", priceAnts: 10_000, durationHours: 24 }, { chainId: CHAIN });
  assert.deepEqual(listing.auth.payload, { route: "ant_list", name: "gold.ant", kind: "domain-auction", price_ants: "10000", duration_hours: 24 });
  assert.equal(verifyAction(listing.auth, "ant_list"), addressFromPrivateKey(KEY));
  const bid = domainRequest(KEY, "ant_bid", "gold.ant", { listingId: 3, amountAnts: 12_000n }, { chainId: CHAIN });
  assert.deepEqual(bid.auth.payload, { route: "ant_bid", name: "gold.ant", listing_id: "3", amount_ants: "12000" });
  const transfer = domainRequest(KEY, "ant_transfer", "gold", { to: TO.toLowerCase() }, { chainId: CHAIN });
  assert.equal(transfer.to, TO);
  assert.deepEqual(domainRequest(KEY, "ant_set_primary", "", {}, { chainId: CHAIN }).auth.payload, { route: "ant_set_primary", name: "" });
  assert.throws(() => domainRequest(KEY, "ant_buy", "gold", { listingId: 1 }, { chainId: CHAIN }), /priceAnts/);
});

test("the fixed network fee is signed only on fee routes and only once active", () => {
  const payload = { route: "anrc20_transfer", symbol: "TKN" };
  assert.deepEqual(withNetworkFee("anrc20_transfer", payload, false), payload);
  assert.deepEqual(withNetworkFee("anrc20_transfer", payload, true), { ...payload, network_fee_ants: 25_000 });
  assert.deepEqual(withNetworkFee("anrc20_transfer", { ...payload, network_fee_ants: 1 }, false), payload);
  assert.deepEqual(withNetworkFee("app_activity", { route: "app_activity" }, true), { route: "app_activity" });

  const legacy = tokenMoveRequest(KEY, "transfer", "tkn", TO, 5, { chainId: CHAIN, nonce: 1, timestamp: AT });
  const active = tokenMoveRequest(KEY, "transfer", "tkn", TO, 5, { chainId: CHAIN, nonce: 1, timestamp: AT, networkFeeActive: true });
  assert.equal((legacy.auth.payload as Record<string, unknown>).network_fee_ants, undefined);
  assert.equal((active.auth.payload as Record<string, unknown>).network_fee_ants, FIXED_NETWORK_FEE_ANTS);
  assert.equal(verifyAction(active.auth, "anrc20_transfer"), addressFromPrivateKey(KEY));
  const domain = domainRequest(KEY, "ant_register", "fee", {}, { chainId: CHAIN, nonce: 2, timestamp: AT, networkFeeActive: true });
  assert.equal((domain.auth.payload as Record<string, unknown>).network_fee_ants, FIXED_NETWORK_FEE_ANTS);

  const transfer = (networkFeeActive: boolean) =>
    signTransfer(KEY, { to: TO, amountAnts: 100, nonce: 1 }, { chainId: CHAIN, timestamp: AT, networkFeeActive });
  assert.equal(transfer(false).fee_ants, MIN_FEE_ANTS);
  assert.equal(transfer(true).fee_ants, FIXED_NETWORK_FEE_ANTS);
});

test("an AIP-5 lock request is signed as the node checks it, with the network fee once active", () => {
  const key = "11".repeat(32);
  const body = htlcLockRequest(key, { recipient: " anetaFE0A34FC29BEBD5B7D46724A1D2BEF60AC6 ", amountAnts: 50_000_000, hashlock: "0x" + "AB".repeat(32), expiryHeight: 60_100, deadline: "2027-01-20T00:00:00Z" },
    { chainId: "anet-private-mainnet-1", networkFeeActive: true, nonce: 7, timestamp: new Date(0) });
  assert.equal(verifyAction(body.auth, "htlc_lock"), body.wallet);
  assert.deepEqual(body.auth.payload, { route: "htlc_lock", wallet: body.wallet, recipient: "ANETAFE0A34FC29BEBD5B7D46724A1D2BEF60AC6", amount_ants: "50000000", hashlock: "ab".repeat(32), expiry_height: 60_100, deadline: "2027-01-20T00:00:00Z", counter: null, network_fee_ants: 25_000 });
  assert.equal(body.amount_ants, "50000000");
  assert.equal(normalizeHex32("0X" + "CD".repeat(32)), "cd".repeat(32));
  assert.throws(() => normalizeHex32("ab".repeat(31)), /64 hex/);
});
