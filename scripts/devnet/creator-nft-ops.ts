// Drives Creator NFTs (docs/CREATOR_NFT_SPEC.md) against a devnet producer whose
// ANET_TEST_CREATOR_NFT_HEIGHT is a few blocks ahead.
// Usage: node scripts/devnet/creator-nft-ops.ts <producer-url> <chain-id> <claim|pre|market>
// `claim` prints C's NFT Identity claim for the issuance queue; `market` prints the token id last.
import { AnetClient, AnetError, FIXED_NETWORK_FEE_ANTS, addressFromPrivateKey, signAction } from "../../sdk/typescript/src/index.ts";
import { createHash } from "node:crypto";

const [url = "http://127.0.0.1:18080", chainId = "anet-devnet-1", phase = "pre"] = process.argv.slice(2);
const client = new AnetClient(url, chainId);
const KEY_A = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6"; // 1,000 sessions, no NFT Identity
const KEY_B = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1"; // 999 sessions, no ANET
const KEY_C = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2"; // 1,200 sessions, creator
const KEY_D = "3e3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3"; // 1,500 sessions
const A = addressFromPrivateKey(KEY_A);
const B = addressFromPrivateKey(KEY_B);
const C = addressFromPrivateKey(KEY_C);
const D = addressFromPrivateKey(KEY_D);
const FEE = FIXED_NETWORK_FEE_ANTS;

let failures = 0;
function check(name: string, ok: boolean, detail: unknown = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail === "" ? "" : ` :: ${JSON.stringify(detail)}`}`);
  if (!ok) failures += 1;
}
async function refused(name: string, status: number, text: string, action: () => Promise<unknown>) {
  try {
    await action();
    check(name, false, "request was accepted");
  } catch (error) {
    const ok = error instanceof AnetError && error.status === status && error.message.includes(text);
    check(name, ok, error instanceof AnetError ? `${error.status} ${error.message}` : String(error));
  }
}
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const balance = async (address: string) => Number((await client.account(address)).ants_balance);
/** Signed app activity from A, an existing L1 account: fee-exempt work that makes the producer seal a block. */
let activityNonce = Date.now();
function activity(action: string) {
  const payload = { route: "app_activity", source: "web", action, wallet: A, screen: null, status: null, client_version: null, detail: null };
  activityNonce += 1;
  return client.post("/app/activity", { source: "web", action, wallet: A, auth: signAction(KEY_A, "app_activity", payload, { chainId, nonce: activityNonce }) });
}
const tick = () => activity("devnet_tick");

const ROUTES: Record<string, string> = { mint: "cnft_mint", transfer: "cnft_transfer", list: "cnft_list", cancel: "cnft_cancel", buy: "cnft_buy" };
let lastNonce = Date.now();
/** Signs `fields` for `op` exactly as a wallet does and returns the request body. */
function request(key: string, op: string, fields: Record<string, string | number>) {
  const action = ROUTES[op];
  const payload = { route: action, ...fields, network_fee_ants: FEE };
  lastNonce += 1;
  return { auth: signAction(key, action, payload, { chainId, nonce: lastNonce }), ...fields };
}
const send = <T = Record<string, unknown>>(op: string, body: unknown) => client.post<T>(`/creator-nft/${op}`, body);
type Token = { token_id: string; creator: string; owner: string; royalty_bps: number; listing: { price_ants: number; royalty_ants: number; seller_ants: number } | null; last_sale_ants: number | null; sales_count: number };
const token = (id: string) => client.get<Token>(`/creator-nft/token/${id}`);
type Block = { events: Array<{ event_type: string; attributes: Record<string, string> }> };

/** Wait for the producer to go idle, then return the blocks sealed since `fromCount`. */
async function sealedSince(fromCount: number): Promise<Block[]> {
  let head = await client.syncHead();
  for (let i = 0; i < 40; i += 1) {
    await sleep(2_500);
    const again = await client.syncHead();
    if (again.block_count === head.block_count && again.block_count > fromCount) break;
    head = again;
  }
  return (await client.blocks(fromCount, head.block_count - 1)) as Block[];
}

const art = (byte: string) => ({ content_hash: byte.repeat(32), metadata_hash: "ee".repeat(32), royalty_bps: 1_000 });

if (phase === "claim") {
  // C's NFT Identity claim, queued by the test script like the backend does after payment.
  const digest = createHash("sha256").update(`anet-nft-identity-v1|${C}`).digest("hex");
  const identity_id = `ANID-${digest.slice(0, 20).toUpperCase()}`;
  const payload = { route: "nft_identity_claim", identity_id, owner: C, metadata_hash: "ab".repeat(32), artwork_hash: "cd".repeat(32) };
  console.log(JSON.stringify({ identity_id, owner: C, claim: signAction(KEY_C, "nft_identity_claim", payload, { chainId, nonce: Date.now() }) }));
} else if (phase === "pre") {
  const config = await client.get<{ activation_height: number; active: boolean }>("/creator-nft/config");
  check("GET /creator-nft/config publishes the activation height", config.activation_height === Number(process.env.ANET_TEST_CREATOR_NFT_HEIGHT) && !config.active, config);
  await refused("below the activation height a mint is refused", 400, "Creator NFTs activate at block", () => send("mint", request(KEY_C, "mint", art("0a"))));
  for (let i = 0; i < 40 && !(await client.get<{ active: boolean }>("/creator-nft/config")).active; i += 1) {
    await tick();
    await sleep(2_500);
  }
  const active = await client.get<{ active: boolean }>("/creator-nft/config");
  check("Creator NFTs activate at the published height", active.active, active);
} else if (phase === "market") {
  const start = (await client.syncHead()).block_count;
  await refused("a wallet without an NFT Identity cannot publish", 400, "must own a sealed NFT Identity", () => send("mint", request(KEY_A, "mint", art("0b"))));
  const minted = await send<Token>("mint", request(KEY_C, "mint", art("01")));
  const id = minted.token_id;
  const expected = `ACN-${createHash("sha256").update(`anet-creator-nft-v1|${C}|${"01".repeat(32)}`).digest("hex").slice(0, 20).toUpperCase()}`;
  check("an NFT Identity holder publishes; the id follows the spec", id === expected && minted.owner === C && minted.creator === C, minted);
  await refused("the same artwork cannot be published twice", 400, "already published", () => send("mint", request(KEY_C, "mint", art("01"))));
  await refused("only the owner can list", 400, "only the owner", () => send("list", request(KEY_A, "list", { token_id: id, price_ants: 500_000 })));
  await refused("a price below 10,000 ANTS is refused", 400, "at least 10000", () => send("list", request(KEY_C, "list", { token_id: id, price_ants: 9_999 })));
  await send("list", request(KEY_C, "list", { token_id: id, price_ants: 500_000 }));
  await refused("the owner cannot buy their own NFT", 400, "cannot buy their own", () => send("buy", request(KEY_C, "buy", { token_id: id, price_ants: 500_000 })));
  await refused("a purchase must sign the exact listing price", 400, "listing price", () => send("buy", request(KEY_A, "buy", { token_id: id, price_ants: 400_000 })));

  const before = { a: await balance(A), c: await balance(C) };
  const sale = request(KEY_A, "buy", { token_id: id, price_ants: 500_000 });
  const sold = await send<Token>("buy", sale);
  check("an eligible buyer buys; ownership moves at once", sold.owner === A && sold.listing === null && sold.sales_count === 1, sold);
  const after = { a: await balance(A), c: await balance(C) };
  check("the buyer pays price + fee; the creator-seller receives the price (450,000 + 50,000 royalty)", before.a - after.a === 500_000 + FEE && after.c - before.c === 500_000, { before, after });
  await refused("a replayed purchase is refused", 409, "", () => send("buy", sale));

  await send("list", request(KEY_A, "list", { token_id: id, price_ants: 600_000 }));
  // B has 999 sessions, so no ANET either: it is refused before anything moves.
  await refused("a wallet below 1,000 sessions cannot buy", 400, "", () => send("buy", request(KEY_B, "buy", { token_id: id, price_ants: 600_000 })));
  const resale = { a: await balance(A), c: await balance(C), d: await balance(D) };
  await send("buy", request(KEY_D, "buy", { token_id: id, price_ants: 600_000 }));
  const paid = { a: await balance(A), c: await balance(C), d: await balance(D) };
  check("a resale pays the creator 10% (60,000) and the seller the rest (540,000)", paid.c - resale.c === 60_000 && paid.a - resale.a === 540_000 && resale.d - paid.d === 600_000 + FEE, { resale, paid });

  await send("list", request(KEY_D, "list", { token_id: id, price_ants: 700_000 }));
  await send("transfer", request(KEY_D, "transfer", { token_id: id, to: B }));
  const final = await token(id);
  check("a transfer moves the NFT to any wallet and removes its listing", final.owner === B && final.listing === null && final.sales_count === 2 && final.last_sale_ants === 600_000, final);
  const listings = await client.get<{ total: number }>("/creator-nft/listings");
  check("no listing remains", listings.total === 0, listings);

  const blocks = await sealedSince(start);
  const ops = blocks.flatMap((b) => b.events.filter((e) => e.event_type === "CreatorNft").map((e) => e.attributes.op));
  const fees = blocks.flatMap((b) => b.events.filter((e) => e.event_type === "NetworkFee" && e.attributes.route.startsWith("cnft_")));
  check("every accepted operation is sealed with its own network fee", ops.join(",") === "mint,list,buy,list,buy,list,transfer" && fees.length === ops.length, { ops, fees: fees.length });
  console.log(id);
}

process.exit(failures === 0 ? 0 : 1);
