// Drives AIP-8 (docs/aips/aip-8.md: retired bootstrap seats and native burns)
// against a devnet producer with the TypeScript SDK, for aip8-test.sh. The
// nodes run with AIP-2 to AIP-5 active in mainnet order, two bootstrap seats
// (ANET_BOOTSTRAP_VALIDATORS), a payout wallet (ANET_TEST_AIP8_PAYOUT) and,
// from the boundary phase, an AIP-8 height (ANET_TEST_AIP8_HEIGHT).
// Usage: node scripts/devnet/aip8-ops.ts <producer> <follower> <chain-id> <state.json> <phase> [arg]
//   phases: cross <height> | fund | boundary <H8> | burns | fees <label> | compare <label> | old <old-follower-url>
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import {
  AnetClient,
  AnetError,
  addressFromPrivateKey,
  signAction,
  signTransfer,
  withNetworkFee,
  type Json,
} from "../../sdk/typescript/src/index.ts";

const [producerUrl = "", followerUrl = "", chainId = "anet-devnet-1", statePath = "", phase = "", arg = ""] = process.argv.slice(2);
const producer = new AnetClient(producerUrl, chainId);
const follower = new AnetClient(followerUrl, chainId);
// Public devnet test keys (scripts/devnet/aip2-ops.ts), not secrets.
const KEY_A = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6"; // 1,000 sessions, activated for the burns: all its coins vest
const KEY_C = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2"; // 4,000 sessions, activated first: its first quarter unlocks
const KEY_D = "3e3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3"; // 1,000 sessions, no mined coins
const A = addressFromPrivateKey(KEY_A);
const C = addressFromPrivateKey(KEY_C);
const D = addressFromPrivateKey(KEY_D);
const [S1 = "", S2 = ""] = (process.env.ANET_BOOTSTRAP_VALIDATORS ?? "").split(",");
const P = process.env.ANET_TEST_AIP8_PAYOUT ?? "";
const ANET = 100_000_000;
const FEE = 25_000;

type State = { seats?: { b1: number; b2: number; l1: number; l2: number }; payout?: number };
const state: State = existsSync(statePath) ? JSON.parse(readFileSync(statePath, "utf8")) : {};
const save = () => writeFileSync(statePath, JSON.stringify(state));

let failed = 0;
let passed = 0;
function check(name: string, ok: boolean, detail: unknown = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : ` :: ${JSON.stringify(detail)}`}`);
  if (ok) passed += 1;
  else failed += 1;
}
const describe = (error: unknown) => (error instanceof AnetError ? `${error.status} ${error.message}` : String(error));
async function refusal(send: () => Promise<unknown>): Promise<string> {
  try {
    await send();
    return "";
  } catch (error) {
    return describe(error);
  }
}
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
type View = { ants_balance?: number; locked_ants?: number; unlocked_ants?: number; sessions?: number; total_activated_ants?: number; unlocks?: unknown[] };
type Event = { event_type: string; attributes: Record<string, string> };
type Block = { block_height: number; miners: string[]; fee_per_miner: number; total_fees_ants: number; events: Event[]; transactions: { tx_hash: string }[] };
type Supply = { burned_ants: number; outstanding_ants: number; activation_issued_ants: number; locked_ants: number; reconciles: boolean };
const view = (client: AnetClient, address: string) => client.get<View>(`/accounts/${address}`).then((v) => v, () => ({}) as View);
const bal = async (address: string) => (await view(producer, address)).ants_balance ?? 0;
const tipNow = async () => (await producer.syncHead()).tip_height ?? -1;
const blockAt = (height: number) => producer.get<Block>(`/blocks/height/${height}`);
const supply = () => follower.get<Supply>("/supply");

/** Waits until the producer has sealed everything pending (its head stops moving). */
async function sealed() {
  for (let i = 0; i < 40; i += 1) {
    const head = await producer.syncHead();
    await sleep(2_500);
    if ((await producer.syncHead()).tip_hash === head.tip_hash) return;
  }
  throw new Error("the producer did not go idle");
}
/** Waits until the follower serves the producer's head. */
async function followed() {
  const want = (await producer.syncHead()).tip_hash;
  for (let i = 0; i < 40; i += 1) {
    if ((await follower.syncHead().catch(() => ({ tip_hash: "" }))).tip_hash === want) return true;
    await sleep(1_000);
  }
  return false;
}
let activityNonce = Date.now();
function tick() {
  const payload = { route: "app_activity", source: "web", action: "aip8_tick", wallet: D, screen: null, status: null, client_version: null, detail: null };
  activityNonce = Math.max(Date.now(), activityNonce + 1);
  return producer.post("/app/activity", { source: "web", action: "aip8_tick", wallet: D, auth: signAction(KEY_D, "app_activity", payload, { chainId, nonce: activityNonce }) });
}
/** Seals blocks one at a time until the tip is `target`. */
async function tickTo(target: number) {
  for (let i = 0; i < 200; i += 1) {
    const tip = await tipNow();
    if (tip >= target) return tip;
    await tick();
    for (let j = 0; j < 60 && (await tipNow()) === tip; j += 1) await sleep(250);
  }
  throw new Error(`could not reach tip ${target}`);
}
/** A signed `native_burn` request as a wallet sends it to `POST /native/burn`. */
async function burnBody(key: string, amountAnts: number | string) {
  const { active } = await producer.networkFee();
  const body: Record<string, Json> = { wallet: addressFromPrivateKey(key), amount_ants: String(amountAnts) };
  const route = "native_burn";
  return { ...body, auth: signAction(key, route, withNetworkFee(route, { route, ...body }, active), { chainId }) };
}
type BurnResponse = { wallet: string; amount_ants: number; ants_balance: number; block_height: number; pending: boolean };
const burn = async (key: string, amountAnts: number) => producer.post<BurnResponse>("/native/burn", await burnBody(key, amountAnts));
/** C pays 0.01 ANET to D in the block at `target`: the block's fee shares, and the balances of the seats and the payout wallet around it. */
async function feeBlock(target: number) {
  await tickTo(target - 1);
  const wallets = [S1, S2, P];
  const before = await Promise.all(wallets.map(bal));
  const transfer = signTransfer(KEY_C, { to: D, amountAnts: ANET / 100, nonce: await producer.nextNonce(C), feeAnts: FEE }, { chainId, networkFeeActive: true });
  await producer.post("/transactions", transfer);
  await sealed();
  const block = await blockAt(target);
  const after = await Promise.all(wallets.map(bal));
  const here = block.transactions.some((tx) => tx.tx_hash === transfer.tx_hash);
  return { block, before, after, here, share: block.fee_per_miner };
}
const retirements = (block: Block) => block.events.filter((event) => event.event_type === "SeatRetired");

if (phase === "cross") {
  const target = Number(arg);
  const tip = await tickTo(target);
  check(`the chain crossed height ${target} live (tip ${tip})`, tip >= target, tip);
}

if (phase === "fund") {
  // C's first quarter unlocks after the AIP-2 cliff (6 devnet months).
  for (let i = 0; i < 200 && ((await view(producer, C)).unlocked_ants ?? 0) < 2 * ANET; i += 1) await sleep(2_000);
  const c = await view(producer, C);
  check("C's first quarter unlocked (AIP-2 cliff passed)", (c.unlocked_ants ?? 0) >= 2 * ANET, c);
}

if (phase === "boundary") {
  const H8 = Number(arg);
  const status = (await follower.nodeStatus()) as { ledger?: { aip8_height?: number } };
  check(`the follower reports aip8_height ${H8}`, status.ledger?.aip8_height === H8, status.ledger);
  const fees = (await producer.networkFee()) as { fee_routes?: string[] };
  check("native_burn is a network-fee route", (fees.fee_routes ?? []).includes("native_burn"), fees.fee_routes);

  // R3 below H8: refused, and nothing is charged.
  await tickTo(H8 - 3);
  const c0 = await bal(C);
  const early = await refusal(() => burn(KEY_C, ANET / 10));
  check(`for block ${H8 - 2} a native burn is refused: AIP-8 activates at block ${H8}`, new RegExp(`AIP-8 \\(native burns\\) is not active yet: it activates at block ${H8}`).test(early), early);
  check("the refused burn charged no network fee", (await bal(C)) === c0, { c0, now: await bal(C) });

  // R1 below H8: each seat earns its share.
  for (const target of [H8 - 2, H8 - 1]) {
    const { block, before, after, here, share } = await feeBlock(target);
    check(`block ${target} seals C's transfer and lists both seats among its miners`, here && block.miners.includes(S1) && block.miners.includes(S2), block.miners);
    check(`block ${target} pays each seat its ${share} ANTS fee share and the payout wallet nothing`,
      share > 0 && after[0] === before[0] + share && after[1] === before[1] + share && after[2] === before[2], { before, after, share });
    check(`block ${target} retires no seat`, retirements(block).length === 0, retirements(block));
  }
  check("the follower verified block H8-1", await followed(), await follower.syncHead());
  const [v1, v2] = await Promise.all([view(follower, S1), view(follower, S2)]);
  const seats = { b1: v1.ants_balance ?? 0, b2: v2.ants_balance ?? 0, l1: v1.locked_ants ?? 0, l2: v2.locked_ants ?? 0 };
  state.seats = seats;
  save();
  check(`after block ${H8 - 1} seat 1 holds ${seats.b1} ANTS and seat 2 ${seats.b2} ANTS, ${seats.l2} of them still vesting`, seats.b1 > 0 && seats.l2 > 0 && seats.b2 > seats.l2, { v1, v2 });
  const supply0 = await supply();
  check(`the follower's /supply reconciles before block ${H8}`, supply0.reconciles === true, supply0);

  // Block H8: the seat retirement, and the seats' shares go to the payout wallet.
  const { block, before, after, here, share } = await feeBlock(H8);
  const records = block.events.slice(0, 2).map((event) => [event.event_type, event.attributes.address, Number(event.attributes.amount_ants), Number(event.attributes.locked_ants)]);
  check(`block ${H8} starts with one SeatRetired record per seat, in seat order, burning each seat's balance after block ${H8 - 1} (coins still vesting included)`,
    JSON.stringify(records) === JSON.stringify([["SeatRetired", S1, seats.b1, seats.l1], ["SeatRetired", S2, seats.b2, seats.l2]]), { records, seats });
  check(`block ${H8} has no other SeatRetired record`, retirements(block).length === 2, retirements(block).length);
  check(`block ${H8} seals C's transfer; the seats stay in its miners`, here && block.miners.includes(S1) && block.miners.includes(S2), block.miners);
  check(`block ${H8} pays both seats' shares (2 x ${share} ANTS) to the payout wallet ${P}; the seats end at 0 ANTS`,
    after[0] === 0 && after[1] === 0 && after[2] === before[2] + 2 * share, { before, after, share });
  check("the follower verified block H8", await followed(), await follower.syncHead());
  const [w1, w2] = await Promise.all([view(follower, S1), view(follower, S2)]);
  check("on the follower the seats hold 0 ANTS, none still vesting, and keep 1,000 sealed sessions",
    w1.ants_balance === 0 && w2.ants_balance === 0 && (w2.locked_ants ?? 0) === 0 && w1.sessions === 1_000 && w2.sessions === 1_000, { w1, w2 });
  const supply1 = await supply();
  const burned = seats.b1 + seats.b2;
  check(`the follower's burned_ants rises by exactly the seats' ${burned} ANTS and outstanding falls by as much; /supply reconciles`,
    supply1.burned_ants === supply0.burned_ants + burned && supply1.activation_issued_ants === supply0.activation_issued_ants
      && supply1.outstanding_ants === supply0.outstanding_ants - burned && supply1.reconciles === true, { supply0, supply1 });

  // After H8: the payout wallet keeps the seats' shares; no seat is retired again.
  const next = await feeBlock(H8 + 1);
  check(`block ${H8 + 1} pays both seats' shares to the payout wallet and leaves the seats at 0 ANTS`,
    next.here && next.after[0] === 0 && next.after[1] === 0 && next.after[2] === next.before[2] + 2 * next.share, next);
  const tip = await tipNow();
  const all: Block[] = [];
  while (all.length <= tip) all.push(...((await producer.blocks(all.length, Math.min(all.length + 199, tip))) as Block[]));
  const sealedRecords = all.flatMap((b) => retirements(b).map(() => b.block_height));
  check(`exactly 2 SeatRetired records in the chain (blocks 0 to ${tip}), both in block ${H8}`, JSON.stringify(sealedRecords) === JSON.stringify([H8, H8]), sealedRecords);
  state.payout = await bal(P);
  save();
}

if (phase === "burns") {
  // A's coins all still vest; C holds unlocked coins.
  const a0 = await view(producer, A);
  check("A's mined coins all still vest (its unlocked ANTS are only fee shares)", (a0.locked_ants ?? 0) > ANET && (a0.unlocked_ants ?? 0) < ANET / 10, a0);
  const c0 = await view(producer, C);
  const supply0 = await supply();
  const amount = ANET / 2;
  const body = await burnBody(KEY_C, amount);
  let accepted: BurnResponse | undefined;
  const first = await refusal(async () => {
    accepted = await producer.post<BurnResponse>("/native/burn", body);
  });
  check("C burns 0.5 ANET of its unlocked ANET", first === "" && accepted?.amount_ants === amount && accepted?.pending === true, first || accepted);
  await sealed();
  const height = accepted?.block_height ?? -1;
  const block = await blockAt(height);
  const record = block.events.find((event) => event.event_type === "AnetBurned");
  const fee = block.events.find((event) => event.event_type === "NetworkFee" && event.attributes.route === "native_burn");
  check(`block ${height} seals the AnetBurned record with C's signed request and its native_burn network fee`,
    record?.attributes.address === C && Number(record?.attributes.amount_ants) === amount && JSON.parse(record?.attributes.auth ?? "{}").wallet === C && fee?.attributes.payer === C, block.events);
  const c1 = await view(producer, C);
  const share = block.miners.includes(C) ? block.fee_per_miner : 0;
  check(`C's balance falls by the burn and its fee (C earns ${share} ANTS of it back as a validator)`, c1.ants_balance === (c0.ants_balance ?? 0) - amount - FEE + share, { c0, c1, share });
  check("the follower verified the burn", await followed(), await follower.syncHead());
  const supply1 = await supply();
  check("the follower's burned_ants rises by exactly 0.5 ANET; /supply reconciles", supply1.burned_ants === supply0.burned_ants + amount && supply1.reconciles === true, { supply0, supply1 });

  // Refused: coins still vesting, more than the balance, a replayed request, nothing.
  const tip = await tipNow();
  const [a1, c2] = [await bal(A), await bal(C)];
  const locked = await refusal(() => burn(KEY_A, ANET / 10));
  check("A's burn of coins still vesting is refused (only unlocked ANET, AIP-2)", /only unlocked ANET can pay for this \(AIP-2\)/.test(locked), locked);
  const over = await refusal(() => burn(KEY_C, c2 + 1));
  check("a burn above C's balance is refused", /insufficient ANET balance/.test(over), over);
  const replay = await refusal(() => producer.post("/native/burn", body));
  check("the same signed burn sent again is refused (replayed nonce)", /^409 .*replayed or stale signed action nonce/.test(replay), replay);
  const zero = await refusal(() => burn(KEY_C, 0));
  check("a burn of 0 ANTS is refused", /amount_ants must be greater than zero/.test(zero), zero);
  await sleep(5_000);
  check("the refused burns charged no fee and sealed nothing", (await bal(A)) === a1 && (await bal(C)) === c2 && (await tipNow()) === tip, { a1, c2, tip, now: [await bal(A), await bal(C), await tipNow()] });
}

if (phase === "fees") {
  // A block with fees: the seats' shares go to the payout wallet.
  const target = (await tipNow()) + 1;
  const { block, before, after, here, share } = await feeBlock(target);
  check(`block ${target} (${arg}) pays both seats' shares to the payout wallet; the seats stay at 0 ANTS and in miners`,
    here && block.miners.includes(S1) && block.miners.includes(S2) && after[0] === 0 && after[1] === 0 && after[2] === before[2] + 2 * share, { before, after, share, miners: block.miners });
}

if (phase === "compare") {
  const rows: string[] = [];
  let same = false;
  for (let i = 0; i < 10 && !same; i += 1) {
    rows.length = 0;
    for (const wallet of [A, C, D, S1, S2, P]) {
      const [p, f] = await Promise.all([view(producer, wallet), view(follower, wallet)]);
      const pick = (v: View) => [v.ants_balance, v.locked_ants, v.sessions].join("/");
      rows.push(`${wallet.slice(0, 12)} ${pick(p)} ${pick(f)}`);
    }
    same = rows.every((row) => row.split(" ")[1] === row.split(" ")[2]) && (await followed());
    if (!same) await sleep(1_500);
  }
  check(`the follower agrees with the producer on every balance (${arg})`, same, rows);
  console.log(`BALANCES ${rows.join("; ")}`);
  const s = await supply();
  check(`the follower's /supply reconciles (${arg}): burned ${s.burned_ants}, outstanding ${s.outstanding_ants}`, s.reconciles === true, s);
  const status = (await follower.nodeStatus()) as { last_error?: string | null };
  check(`the follower reports no error (${arg})`, status.last_error === null, status.last_error);
}

if (phase === "old") {
  // A follower of the release before AIP-8, which kept running across H8.
  const H8 = Number(process.env.ANET_TEST_AIP8_HEIGHT);
  const old = new AnetClient(arg, chainId);
  const status = (await old.nodeStatus()) as { version?: string; last_error?: string | null; head?: { tip_height?: number }; ledger?: Record<string, unknown> };
  check(`the old follower (${status.version}) stopped at block ${H8 - 1}, the last block before H8`, status.head?.tip_height === H8 - 1, status.head);
  check(`it rejects block ${H8} and says why`, new RegExp(`position ${H8}`).test(status.last_error ?? ""), status.last_error);
  check("it keeps serving its verified chain, without AIP-8", status.ledger !== undefined && (status.ledger.aip8_height ?? null) === null, status.ledger);
  const s = await old.get<Supply>("/supply");
  check("its /supply still reconciles at its last block", s.reconciles === true, s);
}

console.log(`OPS ${phase}: ${passed} passed, ${failed} failed`);
process.exit(failed);
