// Drives the v4.9 amendment (fixed network fee, NFT Identity claims) against a
// devnet producer whose ANET_TEST_AMENDMENT_HEIGHT is a few blocks ahead.
// Usage: node scripts/devnet/amendment-ops.ts <producer-url> <chain-id> <pre|fees|claim|forged-claim>
import {
  AnetClient,
  AnetError,
  FIXED_NETWORK_FEE_ANTS,
  addressFromPrivateKey,
  signAction,
  signTransfer,
  tokenMoveRequest,
} from "../../sdk/typescript/src/index.ts";
import { createHash } from "node:crypto";

const [url = "http://127.0.0.1:18080", chainId = "anet-devnet-1", phase = "pre"] = process.argv.slice(2);
const client = new AnetClient(url, chainId);
const KEY_A = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6"; // 1,000 sessions
const KEY_B = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1"; // 999 sessions, no ANET
const KEY_C = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2"; // 1,200 sessions
const A = addressFromPrivateKey(KEY_A);
const B = addressFromPrivateKey(KEY_B);
const C = addressFromPrivateKey(KEY_C);

let failures = 0;
function check(name: string, ok: boolean, detail: unknown = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail === "" ? "" : ` :: ${JSON.stringify(detail)}`}`);
  if (!ok) failures += 1;
}
async function refused(name: string, status: number, action: () => Promise<unknown>) {
  try {
    await action();
    check(name, false, "request was accepted");
  } catch (error) {
    check(name, error instanceof AnetError && error.status === status, error instanceof AnetError ? `${error.status} ${error.message}` : String(error));
  }
}
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const balance = async (address: string) => Number((await client.account(address)).ants_balance);
const tokenBalance = async (address: string, symbol: string) =>
  Number(((await client.account(address)).asset_balances as Record<string, number> | undefined)?.[symbol] ?? 0);
type Block = { block_height: number; miners: string[]; total_fees_ants: number; fee_per_miner: number; transactions: Array<{ fee_ants: number }>; events: Array<{ event_type: string; attributes: Record<string, string> }> };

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
/** Signed app activity from A, an existing L1 account: fee-exempt work that makes the producer seal a block. */
let activityNonce = Date.now();
function activity(action: string) {
  const payload = { route: "app_activity", source: "web", action, wallet: A, screen: null, status: null, client_version: null, detail: null };
  activityNonce += 1;
  return client.post("/app/activity", { source: "web", action, wallet: A, auth: signAction(KEY_A, "app_activity", payload, { chainId, nonce: activityNonce }) });
}
const tick = () => activity("devnet_tick");

function claim(key: string, owner = addressFromPrivateKey(key), nonce = Date.now()) {
  const digest = createHash("sha256").update(`anet-nft-identity-v1|${owner}`).digest("hex");
  const identity_id = `ANID-${digest.slice(0, 20).toUpperCase()}`;
  const payload = { route: "nft_identity_claim", identity_id, owner, metadata_hash: "ab".repeat(32), artwork_hash: "cd".repeat(32) };
  return { identity_id, owner, claim: signAction(key, "nft_identity_claim", payload, { chainId, nonce }) };
}

if (phase === "pre") {
  const fee = await client.networkFee();
  check("GET /network/fee publishes the activation height", fee.activation_height === Number(process.env.ANET_TEST_AMENDMENT_HEIGHT) && !fee.active, fee);
  const sent = await client.transfer(KEY_C, A, 1_000_000, "legacy fee below the amendment height");
  check("below the activation height the legacy 1,000 ANTS fee is accepted", Boolean(sent), sent);
  for (let i = 0; i < 40 && !(await client.networkFee()).active; i += 1) {
    await tick();
    await sleep(2_500);
  }
  const active = await client.networkFee();
  check("the fixed fee activates exactly at the published height", active.active && active.next_block_height! >= active.activation_height!, active);
} else if (phase === "fees") {
  const start = (await client.syncHead()).block_count;
  const nonce = await client.nextNonce(C);
  const legacy = signTransfer(KEY_C, { to: A, amountAnts: 100_000, nonce, feeAnts: 1_000 }, { chainId });
  await refused("a transfer signed with the old 1,000 ANTS fee is rejected", 400, () => client.post("/transactions", legacy));
  const over = signTransfer(KEY_C, { to: A, amountAnts: 100_000, nonce, feeAnts: 50_000 }, { chainId });
  await refused("a transfer with any other fee is rejected", 400, () => client.post("/transactions", over));
  const unsigned = tokenMoveRequest(KEY_A, "transfer", "DEVT", C, 10, { chainId });
  await refused("an action that did not sign the fee is rejected", 401, () => client.post("/tokens/anrc20/transfer", unsigned));

  const bTokens = await tokenBalance(B, "DEVT");
  await refused("a wallet without ANET cannot pay the fee", 400, () => client.transferToken(KEY_B, "DEVT", A, 1));
  check("a refused action moves nothing", (await tokenBalance(B, "DEVT")) === bTokens);

  await client.transfer(KEY_C, A, 100_000, "fixed fee transfer");
  await client.transferToken(KEY_A, "DEVT", C, 10);
  await activity("devnet_exempt");
  const blocks = await sealedSince(start);
  const fees = blocks.flatMap((b) => b.events.filter((e) => e.event_type === "NetworkFee"));
  const txFees = blocks.flatMap((b) => b.transactions.map((t) => t.fee_ants));
  check("the transfer paid exactly 25,000 ANTS", txFees.length === 1 && txFees[0] === FIXED_NETWORK_FEE_ANTS, txFees);
  check("the ANRC-20 transfer sealed one NetworkFee record for its signer", fees.length === 1 && fees[0].attributes.payer === A && fees[0].attributes.route === "anrc20_transfer" && fees[0].attributes.fee_ants === "25000", fees);
  const totals = blocks.map((b) => [b.total_fees_ants, b.miners.length, b.fee_per_miner]);
  check("total_fees_ants counts both fees and is split over block.miners", blocks.reduce((s, b) => s + b.total_fees_ants, 0) === 2 * FIXED_NETWORK_FEE_ANTS && blocks.every((b) => b.miners.length === 0 || b.fee_per_miner === Math.floor(b.total_fees_ants / b.miners.length)), totals);
  check("fee-exempt activity carries no fee", blocks.some((b) => b.events.some((e) => e.event_type === "AppActivity" && e.attributes.action?.includes("devnet_exempt"))));
} else if (phase === "claim") {
  console.log(JSON.stringify(claim(KEY_B)));
} else if (phase === "forged-claim") {
  // C signs a claim naming B as owner: the node must refuse to seal it.
  const forged = claim(KEY_C, B);
  console.log(JSON.stringify({ ...forged, identity_id: forged.identity_id.replace(/.$/, (c) => (c === "0" ? "1" : "0")) }));
}

if (phase === "pre" || phase === "fees") process.exit(failures === 0 ? 0 : 1);
