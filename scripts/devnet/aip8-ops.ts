// Drives AIP-8 (docs/aips/aip-8.md: retired bootstrap seats and native burns)
// against a devnet producer with the TypeScript SDK, for aip8-test.sh. The
// nodes run with AIP-2 to AIP-5 active in mainnet order, two bootstrap seats
// (ANET_BOOTSTRAP_VALIDATORS), a payout wallet (ANET_TEST_AIP8_PAYOUT), the
// first seat moved to a wallet (ANET_TEST_AIP8_MOVES, the second is burned)
// and, from the boundary phase, an AIP-8 height (ANET_TEST_AIP8_HEIGHT).
// Usage: node scripts/devnet/aip8-ops.ts <producer> <follower> <chain-id> <state.json> <phase> [arg]
//   phases: cross <height> | fund | boundary <H8> | burns | unwrap | explorer <H8> | fees <label> | compare <label> | old <old-follower-url>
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
const KEY_L = "6b3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7d4"; // 1,000 sessions: pays block H8-1's fee with coins still vesting
const KEY_P = "5a5edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3"; // the payout wallet: no sessions
const A = addressFromPrivateKey(KEY_A);
const C = addressFromPrivateKey(KEY_C);
const D = addressFromPrivateKey(KEY_D);
const L = addressFromPrivateKey(KEY_L);
const [S1 = "", S2 = ""] = (process.env.ANET_BOOTSTRAP_VALIDATORS ?? "").split(",");
const P = process.env.ANET_TEST_AIP8_PAYOUT ?? "";
// Where block H8 moves the first seat (its owner's wallet); the second is burned.
const M = (process.env.ANET_TEST_AIP8_MOVES ?? "").split("=")[1] ?? "";
const ANET = 100_000_000;
const FEE = 25_000;

type Unlock = { unlock_ms: number; ants: number };
type State = { seats?: { b1: number; b2: number; l1: number; l2: number; u1: Unlock[]; u2: Unlock[] }; payout?: number };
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
type View = { ants_balance?: number; locked_ants?: number; unlocked_ants?: number; sessions?: number; total_activated_ants?: number; unlocks?: Unlock[]; asset_balances?: Record<string, number> };
type Event = { event_type: string; attributes: Record<string, string> };
type Block = { block_height: number; hash: string; miners: string[]; fee_per_miner: number; total_fees_ants: number; events: Event[]; transactions: { tx_hash: string }[] };
type Supply = {
  burned_ants: number; outstanding_ants: number; activation_issued_ants: number; issued_ants: number; remaining_ants: number; locked_ants: number;
  seat_moved_ants: number; burn_records: number; burned_by_kind: Record<string, number>; reconciles: boolean; source: string;
};
type BurnRecord = { height: number; block_hash: string; kind: string; wallet_or_seat: string; ants: number; to: string | null; request_id: string | null; sealed_at: string };
type Burns = { count: number; burned_ants_total: number; moved_ants_total: number; records: BurnRecord[] };
const view = (client: AnetClient, address: string) => client.get<View>(`/accounts/${address}`).then((v) => v, () => ({}) as View);
const bal = async (address: string) => (await view(producer, address)).ants_balance ?? 0;
const tipNow = async () => (await producer.syncHead()).tip_height ?? -1;
const blockAt = (height: number) => producer.get<Block>(`/blocks/height/${height}`);
const supply = () => follower.get<Supply>("/supply");
const burns = (client = follower, query = "") => client.get<Burns>(`/burns${query}`);
/** The producer's /supply and /burns equal the follower's (its follower ledger over its own blocks). */
async function sameReports(label: string) {
  await followed();
  const [ps, fs, pb, fb] = await Promise.all([producer.get<Supply>("/supply"), supply(), burns(producer), burns()]);
  const strip = ({ source: _source, ...rest }: Supply) => rest;
  check(`the producer's /supply and /burns equal the follower's (${label})`,
    JSON.stringify(strip(ps)) === JSON.stringify(strip(fs)) && JSON.stringify(pb) === JSON.stringify(fb), { ps, fs, pb, fb });
  check(`/burns lists exactly the burned_ants of /supply (${label}): ${fb.burned_ants_total} ANTS in ${fb.count} records`,
    fb.burned_ants_total === fs.burned_ants && fb.count === fs.burn_records && fb.moved_ants_total === fs.seat_moved_ants, { fs, fb });
}
const installments = (unlocks: Unlock[] = []) => unlocks.map(({ ants, unlock_ms }) => ({ ants, unlock_ms }));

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
/** A signed action whose payload repeats the request body, as the node rebuilds it. */
async function action(key: string, route: string, path: string, body: Record<string, Json>) {
  const { active } = await producer.networkFee();
  return producer.post(path, { ...body, auth: signAction(key, route, withNetworkFee(route, { route, ...body }, active), { chainId }) });
}
async function send(key: string, to: string, amountAnts: number) {
  const from = addressFromPrivateKey(key);
  return producer.post("/transactions", signTransfer(key, { to, amountAnts, nonce: await producer.nextNonce(from), feeAnts: FEE }, { chainId, networkFeeActive: true }));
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
/** A wallet (C by default) pays 0.01 ANET to D in the block at `target`: the block's fee shares, and the balances of the seats and the payout wallet around it. */
async function feeBlock(target: number, key = KEY_C) {
  await tickTo(target - 1);
  const wallets = [S1, S2, P];
  const before = await Promise.all(wallets.map(bal));
  const payer = addressFromPrivateKey(key);
  const transfer = signTransfer(key, { to: D, amountAnts: ANET / 100, nonce: await producer.nextNonce(payer), feeAnts: FEE }, { chainId, networkFeeActive: true });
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

  // R1 below H8: each seat earns its share. L pays block H8-1's fee with
  // coins still vesting, so both seats hold vesting coins at H8.
  const l0 = await view(producer, L);
  check("L's mined coins all still vest", (l0.locked_ants ?? 0) > ANET && (l0.unlocked_ants ?? 0) < FEE, l0);
  for (const [target, key] of [[H8 - 2, KEY_C], [H8 - 1, KEY_L]] as const) {
    const { block, before, after, here, share } = await feeBlock(target, key);
    check(`block ${target} seals C's transfer and lists both seats among its miners`, here && block.miners.includes(S1) && block.miners.includes(S2), block.miners);
    check(`block ${target} pays each seat its ${share} ANTS fee share and the payout wallet nothing`,
      share > 0 && after[0] === before[0] + share && after[1] === before[1] + share && after[2] === before[2], { before, after, share });
    check(`block ${target} retires no seat`, retirements(block).length === 0, retirements(block));
  }
  check("the follower verified block H8-1", await followed(), await follower.syncHead());
  const [v1, v2] = await Promise.all([view(follower, S1), view(follower, S2)]);
  const seats = {
    b1: v1.ants_balance ?? 0, b2: v2.ants_balance ?? 0, l1: v1.locked_ants ?? 0, l2: v2.locked_ants ?? 0,
    u1: installments(v1.unlocks), u2: installments(v2.unlocks),
  };
  state.seats = seats;
  save();
  check(`after block ${H8 - 1} seat 1 holds ${seats.b1} ANTS (${seats.l1} still vesting) and seat 2 ${seats.b2} ANTS (${seats.l2} still vesting)`,
    seats.b1 > seats.l1 && seats.l1 > 0 && seats.l2 > 0 && seats.b2 > seats.l2 && seats.u1.length > 0, { v1, v2 });
  const m0 = await view(follower, M);
  check(`the move destination ${M} has no sessions and holds nothing before block ${H8}`, (m0.ants_balance ?? 0) === 0 && (m0.sessions ?? 0) === 0, m0);
  const supply0 = await supply();
  check(`the follower's /supply reconciles before block ${H8}`, supply0.reconciles === true, supply0);
  const burns0 = await burns();

  // Block H8: the seat retirement, and the seats' shares go to the payout wallet.
  const { block, before, after, here, share } = await feeBlock(H8);
  const records = block.events.slice(0, 2).map(({ event_type, attributes: a }) =>
    [event_type, a.address, a.disposition, a.to ?? null, Number(a.amount_ants), Number(a.locked_ants), JSON.parse(a.installments ?? "null")]);
  check(`block ${H8} starts with one SeatRetired record per seat, in seat order: seat 1's whole balance moved to ${M} with its unlock dates, seat 2's burned (coins still vesting included)`,
    JSON.stringify(records) === JSON.stringify([
      ["SeatRetired", S1, "move", M, seats.b1, seats.l1, seats.u1],
      ["SeatRetired", S2, "burn", null, seats.b2, seats.l2, seats.u2],
    ]), { records, seats });
  check(`block ${H8} has no other SeatRetired record`, retirements(block).length === 2, retirements(block).length);
  check(`block ${H8} seals C's transfer; the seats stay in its miners`, here && block.miners.includes(S1) && block.miners.includes(S2), block.miners);
  check(`block ${H8} pays both seats' shares (2 x ${share} ANTS) to the payout wallet ${P}; the seats end at 0 ANTS`,
    after[0] === 0 && after[1] === 0 && after[2] === before[2] + 2 * share, { before, after, share });
  check("the follower verified block H8", await followed(), await follower.syncHead());
  const [w1, w2, m1] = await Promise.all([view(follower, S1), view(follower, S2), view(follower, M)]);
  check("on the follower the seats hold 0 ANTS, none still vesting, and keep 1,000 sealed sessions",
    w1.ants_balance === 0 && w2.ants_balance === 0 && (w1.locked_ants ?? 0) === 0 && (w2.locked_ants ?? 0) === 0 && w1.sessions === 1_000 && w2.sessions === 1_000, { w1, w2 });
  check(`on the follower ${M} holds seat 1's ${seats.b1} ANTS, the ${seats.l1} still vesting with the same unlock dates`,
    m1.ants_balance === seats.b1 && m1.locked_ants === seats.l1 && JSON.stringify(installments(m1.unlocks)) === JSON.stringify(seats.u1), { m1, seats });
  const supply1 = await supply();
  check(`the follower's burned_ants rises by exactly seat 2's ${seats.b2} ANTS (the move burns nothing) and outstanding falls by as much; /supply reconciles`,
    supply1.burned_ants === supply0.burned_ants + seats.b2 && supply1.outstanding_ants === supply0.outstanding_ants - seats.b2
      && supply1.seat_moved_ants === seats.b1 && supply1.burned_by_kind.seat_burn === seats.b2 && supply1.reconciles === true, { supply0, supply1 });
  check("issuance and the remaining capacity are unchanged by the retirement (a burn never makes room)",
    supply1.issued_ants === supply0.issued_ants && supply1.remaining_ants === supply0.remaining_ants
      && supply1.activation_issued_ants === supply0.activation_issued_ants, { supply0, supply1 });
  const burns1 = await burns();
  const listed = burns1.records.slice(0, 2).map((r) => [r.height, r.block_hash === block.hash, r.kind, r.wallet_or_seat, r.ants, r.to]);
  check(`/burns lists block ${H8}'s seat burn and seat move first (newest first)`,
    burns1.count === burns0.count + 2 && JSON.stringify(listed) === JSON.stringify([[H8, true, "seat_burn", S2, seats.b2, null], [H8, true, "seat_move", S1, seats.b1, M]]), { burns0, burns1 });
  await sameReports(`after block ${H8}`);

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
  check("the burn leaves issuance and the remaining capacity unchanged (a burn never makes room for new issuance)",
    supply1.issued_ants === supply0.issued_ants && supply1.remaining_ants === supply0.remaining_ants && supply1.outstanding_ants === supply0.outstanding_ants - amount,
    { supply0, supply1 });
  const newest = (await burns(follower, "?limit=1")).records[0];
  check("/burns lists the burn first, with C's signed request id",
    newest?.kind === "native_burn" && newest.wallet_or_seat === C && newest.ants === amount && newest.height === height
      && newest.request_id === String((body.auth as { action_hash?: string }).action_hash ?? "").toLowerCase(), newest);
  await sameReports("after the burn");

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

if (phase === "unwrap") {
  // A wallet without sessions (the payout wallet P) wraps unlocked ANET and
  // unwraps the WANET (AIP-7: the native DEX takes any wallet's unlocked ANET
  // from the AIP-5 height): ANET comes back from the WANET backing, nothing is
  // issued, and no export, vault or bridge record is involved.
  check("P is the payout wallet's test key and has no sessions", addressFromPrivateKey(KEY_P) === P && ((await view(producer, P)).sessions ?? 0) === 0, P);
  await send(KEY_C, P, ANET / 100);
  await sealed();
  const amount = ANET / 1000;
  const wanetOf = async (address: string) => (await view(producer, address)).asset_balances?.WANET ?? 0;
  const registry = () => follower.get<{ total_supply: number }>("/tokens/anrc20/WANET").then((t) => t.total_supply, () => 0);
  const [supply0, wanet0, units0] = [await supply(), await registry(), await wanetOf(P)];
  const wrapped = await refusal(() => action(KEY_P, "dex_wrap", "/dex/wrap", { wallet: P, amount_ants: amount }));
  await sealed();
  const units = (await wanetOf(P)) - units0;
  check(`P (0 sessions) wraps ${amount} ANTS of unlocked ANET into ${units} WANET units`, wrapped === "" && units > 0, { wrapped, units });
  const unwrapped = await refusal(() => action(KEY_P, "dex_unwrap", "/dex/unwrap", { wallet: P, amount_units: units }));
  await sealed();
  check("P (0 sessions) unwraps its WANET back into native ANET", unwrapped === "" && (await wanetOf(P)) === units0, { unwrapped, now: await wanetOf(P) });
  check("the follower verified the wrap and the unwrap", await followed(), await follower.syncHead());
  const tip = await tipNow();
  const recent: Block[] = (await producer.blocks(Math.max(0, tip - 5), tip)) as Block[];
  const kinds = recent.flatMap((b) => b.events.map((e) => e.event_type));
  const unwrapRecord = recent.flatMap((b) => b.events).find((e) => e.event_type === "WanetUnwrapped");
  check("the unwrap is sealed as WanetUnwrapped with P's signed request; no NativeBurned export record",
    unwrapRecord !== undefined && JSON.parse(unwrapRecord.attributes.auth ?? "{}").wallet === P && !kinds.includes("NativeBurned"), kinds);
  const [supply1, wanet1] = [await supply(), await registry()];
  check("WANET total supply and native supply are unchanged; nothing issued or burned (WANET is backed 1:1 by native ANET)",
    wanet1 === wanet0 && supply1.outstanding_ants === supply0.outstanding_ants && supply1.issued_ants === supply0.issued_ants
      && supply1.burned_ants === supply0.burned_ants && supply1.reconciles === true, { wanet0, wanet1, supply0, supply1 });
}

if (phase === "explorer") {
  // AnetScan, served by the producer: burn records in block and address views, and the supply section.
  const H8 = Number(arg);
  const page = (path: string) => fetch(`${producerUrl}${path}`).then((r) => r.text());
  const [home, h8, s1, s2, m, c] = await Promise.all(["/explorer", `/explorer/blocks/${H8}`, `/explorer/accounts/${S1}`, `/explorer/accounts/${S2}`, `/explorer/accounts/${M}`, `/explorer/accounts/${C}`].map(page));
  check("the explorer's dashboard shows Supply and Burns: outstanding, cumulative burned and issued, remaining capacity, reconciliation",
    ["Supply and Burns", "Cumulative Burned", "Cumulative Issued", "Remaining Capacity", "Reconciles: issued − burned = outstanding"].every((text) => home.includes(text)), home.length);
  check("the dashboard no longer labels wallet balances as activated supply", !home.includes("<span>Activated Supply</span>") && !home.includes("Activated On-Chain Supply") && home.includes("Wallet Balances (L1)"), home.length);
  check(`the explorer's block ${H8} lists the seat retirement: one seat burned, one moved to ${M}`,
    h8.includes("Seat retired: burned") && h8.includes("Seat retired: moved") && h8.includes(M), h8.length);
  check("the explorer's seat and destination pages list their retirement records",
    s1.includes("Seat retired: moved") && s2.includes("Seat retired: burned") && m.includes("Seat retired: moved"), [s1.length, s2.length, m.length]);
  check("the explorer's page of C lists its native burn", c.includes("Native burn"), c.length);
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
    for (const wallet of [A, C, D, L, S1, S2, P, M]) {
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
  await sameReports(arg);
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
