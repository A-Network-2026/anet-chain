// Drives AIP-2 (docs/aips/aip-2.md, vesting follows the coins) against a
// devnet producer with the TypeScript SDK. The node runs with a vesting month
// of seconds (ANET_TEST_VESTING_MONTH_MS) and an AIP-2 height
// (ANET_TEST_AIP2_HEIGHT); state.json keeps the fresh wallets between phases.
// Usage: node scripts/devnet/aip2-ops.ts <producer> <follower> <chain-id> <state.json> <activate|pre|post|aip4|aip5|compare|rogue> [label]
import { createHash, randomBytes } from "node:crypto";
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

const [producerUrl = "", followerUrl = "", chainId = "anet-devnet-1", statePath = "", phase = "pre", label = ""] = process.argv.slice(2);
const producer = new AnetClient(producerUrl, chainId);
const follower = new AnetClient(followerUrl, chainId);
const KEY_A = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6"; // miner, 1,000 sessions
const KEY_C = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2"; // miner, 1,200 sessions
const KEY_D = "3e3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3"; // 1,000 sessions, no mined coins
const A = addressFromPrivateKey(KEY_A);
const B = "ANET55F4D76633104076B891E2DD56F391EC84BF"; // 999 sessions
const C = addressFromPrivateKey(KEY_C);
const D = addressFromPrivateKey(KEY_D);
const R = 262_144; // ANTS per session
const ANET = 100_000_000;
const MONTH = Number(process.env.ANET_TEST_VESTING_MONTH_MS);
const DAY = Math.max(1, Math.floor(MONTH / 30));

type State = { keyF: string; keyG: string };
const state: State = existsSync(statePath)
  ? JSON.parse(readFileSync(statePath, "utf8"))
  : { keyF: Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString("hex"), keyG: Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString("hex") };
writeFileSync(statePath, JSON.stringify(state));
const F = addressFromPrivateKey(state.keyF); // fresh wallets: no sessions
const G = addressFromPrivateKey(state.keyG);

let failed = 0;
function check(name: string, ok: boolean, detail: unknown = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : ` :: ${JSON.stringify(detail)}`}`);
  if (!ok) failed += 1;
}
async function refusal(send: () => Promise<unknown>): Promise<string> {
  try {
    await send();
    return "";
  } catch (error) {
    return error instanceof AnetError ? `${error.status} ${error.message}` : String(error);
  }
}
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
type View = { ants_balance?: number; locked_ants?: number; unlocked_ants?: number; total_activated_ants?: number; vesting_anchor_ms?: number };
const view = (client: AnetClient, address: string) => client.account(address).then((v) => v as View, () => ({}) as View);
const locked = async (address: string) => (await view(producer, address)).locked_ants;

/** First unlock of a credit anchored at `anchor`, as the node rounds it. */
const firstUnlock = (anchor: number) => Math.ceil((anchor + 6 * MONTH) / DAY) * DAY;

async function fee() {
  const info = await producer.networkFee();
  return { feeAnts: info.active ? info.fixed_fee_ants : 1_000, active: info.active };
}
async function send(key: string, to: string, amountAnts: number) {
  const nonce = await producer.nextNonce(addressFromPrivateKey(key));
  const { feeAnts, active } = await fee();
  return producer.post("/transactions", signTransfer(key, { to, amountAnts, nonce, feeAnts }, { chainId, networkFeeActive: active }));
}
/** A signed action whose payload repeats the request body, as the node rebuilds it. */
async function action(key: string, route: string, path: string, body: Record<string, Json>) {
  const { active } = await fee();
  const auth = signAction(key, route, withNetworkFee(route, { route, ...body }, active), { chainId });
  return producer.post(path, { ...body, auth });
}
const wrap = (key: string, amount: number) => action(key, "dex_wrap", "/dex/wrap", { wallet: addressFromPrivateKey(key), amount_ants: amount });
const burn = (key: string, amount: number) =>
  action(key, "bridge_burn", "/bridge/burn", { sender: addressFromPrivateKey(key), bsc_recipient: `0x${"ab".repeat(20)}`, amount_ants: amount, token_symbol: "ANET" });
const swap = (key: string, amount: number) =>
  action(key, "dex_swap", "/dex/swap/execute", { trader: addressFromPrivateKey(key), token_symbol: "WANET", amount_in: amount, anet_to_token: true, min_amount_out: null, deadline_block: null });

/** Wait until the producer has sealed everything pending (its head stops moving). */
async function sealed() {
  for (let i = 0; i < 40; i += 1) {
    const head = await producer.syncHead();
    await sleep(2_500);
    if ((await producer.syncHead()).tip_hash === head.tip_hash) return;
  }
  throw new Error("the producer did not go idle");
}
let activityNonce = Date.now();
function tick() {
  const payload = { route: "app_activity", source: "web", action: "aip2_tick", wallet: A, screen: null, status: null, client_version: null, detail: null };
  activityNonce += 1;
  return producer.post("/app/activity", { source: "web", action: "aip2_tick", wallet: A, auth: signAction(KEY_A, "app_activity", payload, { chainId, nonce: activityNonce }) });
}
const VESTING = /only unlocked ANET|still vesting/;
const RESERVE = "__tpow_fee_reserve__"; // takes the remainder of every block's fees
/** ANTS still locked across every wallet that holds any here, the fee reserve included. */
async function totalLocked() {
  const reserve = await producer.get<View>(`/accounts/${RESERVE}`).catch(() => ({}) as View);
  const wallets = await Promise.all([A, C, D].map((wallet) => view(producer, wallet)));
  return [...wallets, reserve].reduce((sum, v) => sum + (v.locked_ants ?? 0), 0);
}

if (phase === "activate") {
  // Until block N is sealed only the producer, whose next block is governed by AIP-2, shows it.
  const height = Number(process.env.ANET_TEST_AIP2_HEIGHT);
  const sealedAt = async () => ((await producer.syncHead()).tip_height ?? -1) >= height;
  for (let i = 0; i < 30 && ((await locked(A)) === undefined || !(await sealedAt())); i += 1) {
    await tick();
    await sleep(2_500);
  }
  check(`AIP-2 activates at height ${height}: balances show locked and unlocked ANET`, (await locked(A)) !== undefined && (await sealedAt()), await view(producer, A));
}

if (phase === "pre") {
  const a = await view(producer, A);
  const unlockAt = firstUnlock(a.vesting_anchor_ms ?? 0);
  check("the test runs before the first tranche unlocks", Date.now() < unlockAt - 15_000, { now: Date.now(), unlockAt });
  check("activation builds every miner's installments from its mined total", a.locked_ants === 1_000 * R && (await locked(C)) === 1_200 * R, { a, c: await view(producer, C) });

  const toFresh = await refusal(() => send(KEY_A, F, ANET / 2));
  check("locked coins cannot go to a fresh address", VESTING.test(toFresh), toFresh);
  const toB = await refusal(() => send(KEY_A, B, ANET / 2));
  check("locked coins cannot go to a wallet with 999 sessions", VESTING.test(toB), toB);
  const toD = await refusal(() => send(KEY_A, D, ANET));
  check("locked coins can go to an eligible wallet (1,000 sessions)", toD === "", toD);
  await sealed();
  // D is also a validator seat: its share of A's fee came from A's locked coins too.
  const d = await view(producer, D);
  check("they keep their lock in the recipient", d.locked_ants === d.ants_balance && (d.ants_balance ?? 0) >= ANET, d);
  const sender = await view(producer, A);
  check("the fee came from the sender's locked coins and stays locked with the validators", sender.locked_ants === sender.ants_balance && (await totalLocked()) === 2_200 * R, { sender, total: await totalLocked() });

  const wrapped = await refusal(() => wrap(KEY_D, ANET / 10));
  check("received locked coins cannot be wrapped to WANET", VESTING.test(wrapped), wrapped);
  const burned = await refusal(() => burn(KEY_D, ANET / 10));
  check("received locked coins cannot be bridged out", VESTING.test(burned), burned);
  const created = await refusal(() => producer.createToken(KEY_D, { symbol: "VEST", name: "Vest", decimals: 0, initialSupply: 1_000n, mintable: false }));
  check("the network fee may use locked coins", created === "", created);
  await sealed();
  const after = await view(producer, D);
  check("and they keep their unlock times with the validators: nothing unlocked early", after.locked_ants === after.ants_balance && (await totalLocked()) === 2_200 * R, { after, total: await totalLocked() });
}

if (phase === "post") {
  const unlockAt = Math.max(...(await Promise.all([A, C].map(async (w) => firstUnlock((await view(producer, w)).vesting_anchor_ms ?? 0)))));
  if (Date.now() < unlockAt + 3_000) await sleep(unlockAt + 3_000 - Date.now());

  // A's first installment (250 R) paid the fee and most of D's 1 ANET, so D's
  // coins unlock on A's schedule: 250 R - 25,000 now, the rest later.
  check("received coins unlock on the sender's schedule", (await locked(D)) === ANET - (250 * R - 25_000), await view(producer, D));
  check("the sender's later installments stay locked", (await locked(A)) === 1_000 * R - ANET - 25_000, await view(producer, A));
  const wrapped = await refusal(() => wrap(KEY_C, ANET / 10));
  check("unlocked coins can be wrapped", wrapped === "", wrapped);
  await sealed();
  const pool = await refusal(() =>
    action(KEY_C, "dex_create_pool", "/dex/pools/create", { provider: C, token_symbol: "WANET", anet_amount_ants: ANET / 20, token_amount_units: ANET / 20, fee_bps: null }));
  check("unlocked coins can fund a pool", pool === "", pool);
  await sealed();
  const d = await view(producer, D);
  const bigSwap = await refusal(() => swap(KEY_D, (d.unlocked_ants ?? 0) + 1));
  check("received coins still locked cannot be swapped out", VESTING.test(bigSwap), { bigSwap, d });
  const smallSwap = await refusal(() => swap(KEY_D, ANET / 100));
  check("received coins that unlocked can be swapped", smallSwap === "", smallSwap);

  const toFresh = await refusal(() => send(KEY_C, F, (3 * ANET) / 10));
  check("unlocked coins go to a fresh address", toFresh === "", toFresh);
  const toB = await refusal(() => send(KEY_C, B, ANET / 20));
  check("unlocked coins go to a wallet with 999 sessions", toB === "", toB);
  await sealed();
  const f = await view(producer, F);
  check("the fresh address holds them unlocked", f.ants_balance === (3 * ANET) / 10 && f.locked_ants === 0, f);
  const onward = await refusal(() => send(state.keyF, G, ANET / 10));
  check("the fresh address can send them on", onward === "", onward);
  await sealed();
  check("a second fresh address receives them", (await view(producer, G)).ants_balance === ANET / 10, await view(producer, G));
  const overdraw = await refusal(() => send(KEY_A, F, ANET));
  check("a transfer above the unlocked balance still cannot reach a fresh address", VESTING.test(overdraw), overdraw);

  // The shell credited 4 more sessions to C: on C's schedule, its first quarter is already unlocked.
  for (let i = 0; i < 20 && (await view(producer, C)).total_activated_ants !== 1_204 * R; i += 1) await sleep(1_500);
  await sealed();
  check("a later credit adds installments on the miner's schedule", (await locked(C)) === (3 * 1_204 * R) / 4, await view(producer, C));
}

if (phase === "aip4") {
  // AIP-4 mode (docs/aips/aip-4.md): the DEX and export records the other
  // phases do not seal, each attributed by the follower from its record and
  // checked against the wallet's signed request it seals (R6).
  type Pool = { anet_reserve_ants: string; token_reserve_units: string; lp_positions: Record<string, string> };
  type Assets = { asset_balances?: Record<string, number> };
  const pool = () => producer.get<Pool>("/dex/pools/WANET");
  const wanet = async (address: string) => (await producer.get<Assets>(`/accounts/${address}`)).asset_balances?.WANET ?? 0;
  const before = await pool();
  const anet = ANET / 100;
  const units = Number((BigInt(anet) * BigInt(before.token_reserve_units)) / BigInt(before.anet_reserve_ants));
  const added = await refusal(() =>
    action(KEY_C, "dex_add_liquidity", "/dex/pools/add-liquidity", { provider: C, token_symbol: "WANET", anet_amount_ants: anet, token_amount_units: units }));
  check("liquidity can be added", added === "", added);
  await sealed();
  const lp = BigInt((await pool()).lp_positions[C] ?? "0") / 2n;
  const removed = await refusal(() =>
    action(KEY_C, "dex_remove_liquidity", "/dex/pools/remove-liquidity", { provider: C, token_symbol: "WANET", lp_units: lp.toString() }));
  check("liquidity can be removed", removed === "", removed);
  const half = Math.floor((await wanet(D)) / 2);
  const back = await refusal(() =>
    action(KEY_D, "dex_swap", "/dex/swap/execute", { trader: D, token_symbol: "WANET", amount_in: half, anet_to_token: false, min_amount_out: null, deadline_block: null }));
  check("WANET can be swapped into ANET", back === "", back);
  await sealed();
  const rest = await wanet(D);
  const unwrapped = await refusal(() => action(KEY_D, "dex_unwrap", "/dex/unwrap", { wallet: D, amount_units: rest }));
  check("WANET can be unwrapped", rest > 0 && unwrapped === "", { rest, unwrapped });
  const exported = await refusal(() => burn(KEY_C, ANET / 100));
  check("unlocked coins can be bridged out", exported === "", exported);
  const lock = { sender: C, dst_chain_id: 56, dst_recipient: `0x${"cd".repeat(20)}`, amount_ants: ANET / 100 };
  const locked = await refusal(() => action(KEY_C, "portal_lock", "/bridge/x/lock", lock));
  check("unlocked coins can be locked in the portal", locked === "", locked);
  await sealed();
}

if (phase === "aip5") {
  // AIP-5 mode (docs/aips/aip-5.md): a lock that is claimed with its secret
  // and a lock that is refunded after its expiry height; the follower checks
  // every record and serves the same locks.
  type Unlock = { unlock_ms: number; ants: number };
  type Lock = { id: string; sender: string; recipient: string; amount_ants: number; status: string; expiry_height: number; locked_height: number; settled_height: number | null; preimage: string | null; unlocks: Unlock[] | null; pending: boolean };
  const KEY_B = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1"; // B: 1,000 sessions since its late activation
  const newSecret = () => randomBytes(32).toString("hex");
  const hashOf = (secret: string) => createHash("sha256").update(Buffer.from(secret, "hex")).digest("hex");
  const nextHeight = async () => ((await producer.syncHead()).tip_height ?? -1) + 1;
  /** Signed as the website signs it: the amount as a string, a deadline in whole seconds, the BNB Chain binding. */
  const lock = async (key: string, recipient: string, amount: number, secret: string, blocks: number, deadlineMs = 3_600_000) =>
    (await action(key, "htlc_lock", "/htlc/lock", {
      wallet: addressFromPrivateKey(key), recipient, amount_ants: String(amount), hashlock: hashOf(secret),
      expiry_height: (await nextHeight()) + blocks, deadline: new Date(Math.ceil((Date.now() + deadlineMs) / 1_000) * 1_000).toISOString().replace(".000Z", "Z"),
      counter: { chain: "bnb-56", contract: `0x${"cd".repeat(20)}`, lock: `0x${hashOf(secret)}`, trade: secret.slice(0, 8) },
    })) as Lock;
  const claim = (id: string, preimage: string) => producer.post<Lock>("/htlc/claim", { id, preimage });
  const refund = (id: string) => producer.post<Lock>("/htlc/refund", { id });
  /** The lock as the follower serves it from its own verified ledger, once it reaches `status`. */
  async function verified(id: string, status: string): Promise<Lock | undefined> {
    for (let i = 0; i < 30; i += 1) {
      const view = await follower.get<Lock>(`/htlc/${id}`).catch(() => undefined);
      if (view?.status === status) return view;
      await sleep(1_000);
    }
    return undefined;
  }
  const b = await view(producer, B);
  check("B signs with KEY_B; locking 0.5 ANET needs its coins still vesting", addressFromPrivateKey(KEY_B) === B && (b.unlocked_ants ?? 0) < ANET / 2 && (b.locked_ants ?? 0) > ANET / 2, b);

  const fresh = await refusal(() => lock(state.keyF, D, ANET / 100, newSecret(), 20));
  check("a wallet without sessions is not refused for its sessions (v6.0)", !/sealed sessions/.test(fresh), fresh);
  const s1 = newSecret();
  const toFresh = await refusal(() => lock(KEY_B, F, ANET / 2, s1, 20));
  check("coins still vesting cannot be locked for a wallet without 1,000 sessions", VESTING.test(toFresh), toFresh);
  const sold = await lock(KEY_B, D, ANET / 2, s1, 20);
  check("coins still vesting can be locked for a wallet with 1,000 sessions", sold.status === "open" && sold.pending, sold);
  await sealed();
  const open = await verified(sold.id, "open");
  check("the follower verified the lock and its coins still vesting in escrow", open !== undefined && (open.unlocks ?? []).length > 0 && open.amount_ants === ANET / 2, open);
  const wrong = await refusal(() => claim(sold.id, newSecret()));
  check("a wrong preimage is refused", /does not match the hashlock/.test(wrong), wrong);
  for (const bytes of [31, 33]) {
    const other = await refusal(() => claim(sold.id, randomBytes(bytes).toString("hex")));
    check(`a ${bytes}-byte preimage is refused (the BNB Chain contract takes 32 bytes)`, /exactly 64 hex characters/.test(other), other);
  }
  const notYet = await refusal(() => refund(sold.id));
  check("a lock cannot be refunded before its expiry height", /can be refunded from block/.test(notYet), notYet);
  const dBefore = await view(producer, D);
  const claimed = await claim(sold.id, `0x${s1.toUpperCase()}`);
  check("anyone claims it with the secret (0x and upper case accepted); its preimage shows once sealed (0.12.2)", claimed.status === "claimed" && claimed.pending && claimed.preimage === null, claimed);
  // Keepers see the secret at once: the producer reports the claim pending until it is sealed.
  const [byId, byWallet] = await Promise.all([producer.get<Lock>(`/htlc/${sold.id}`), producer.get<{ locks: Lock[] }>(`/htlc?wallet=${D}&status=claimed`)]);
  const tipNow = (await producer.syncHead()).tip_height ?? -1;
  const listed = byWallet.locks.find((entry) => entry.id === sold.id);
  check("the producer serves the pending claim at once and its preimage once sealed", [byId, listed].every((entry) => entry?.status === "claimed" && (entry.pending ? entry.preimage === null : entry.preimage === s1)), { byId, listed, tipNow });
  const twice = await refusal(() => claim(sold.id, s1));
  check("a lock settles once", /already claimed/.test(twice), twice);
  await sealed();
  const done = await verified(sold.id, "claimed");
  check("the follower verified the claim and serves the preimage as 64 lowercase hex", done?.preimage === s1, done);
  const d = await view(producer, D);
  const times = (open?.unlocks ?? []).map((unlock) => unlock.unlock_ms);
  const dUnlocks = (await producer.get<{ unlocks?: Unlock[] }>(`/accounts/${D}`)).unlocks ?? [];
  check("the recipient receives the coins with the sender's unlock times", (d.ants_balance ?? 0) - (dBefore.ants_balance ?? 0) === ANET / 2 && times.every((time) => dUnlocks.some((unlock) => unlock.unlock_ms === time)), { dBefore, d, times, dUnlocks });

  // C locks unlocked coins for a fresh wallet with a deadline seconds away; once it passes, the producer
  // refuses even the right secret, and C refunds after the expiry height.
  const s2 = newSecret();
  const unclaimed = await lock(KEY_C, F, ANET / 100, s2, 13, 4_000);
  await sealed();
  check("unlocked coins can be locked for any wallet", (await verified(unclaimed.id, "open")) !== undefined, unclaimed);
  const cLocked = await view(producer, C);
  const deadline = Date.parse((await producer.get<{ deadline: string }>(`/htlc/${unclaimed.id}`)).deadline);
  if (Date.now() < deadline + 500) await sleep(deadline + 500 - Date.now());
  const pastDeadline = await refusal(() => claim(unclaimed.id, s2));
  check("from its deadline the producer refuses a claim, even with the secret", (await nextHeight()) < unclaimed.expiry_height && /deadline .* has passed; it can only be refunded at its expiry height/.test(pastDeadline), pastDeadline);
  for (let i = 0; i < 40 && (await nextHeight()) < unclaimed.expiry_height; i += 1) {
    await tick();
    await sleep(2_500);
  }
  await sealed();
  const late = await refusal(() => claim(unclaimed.id, s2));
  check("from its expiry height a lock can no longer be claimed", /expired at block/.test(late), late);
  const refunded = await refund(unclaimed.id);
  check("anyone refunds it to its sender from the expiry height", refunded.status === "refunded" && refunded.sender === C, refunded);
  await sealed();
  check("the follower verified the refund", (await verified(unclaimed.id, "refunded")) !== undefined);
  const c = await view(producer, C);
  check("the sender got its coins back", (c.ants_balance ?? 0) - (cLocked.ants_balance ?? 0) === ANET / 100, { cLocked, c });

  const pages = await Promise.all([producer, follower].map((client) => client.get("/accounts/eligible?limit=500")));
  const lists = await Promise.all([producer, follower].map((client) => client.get(`/htlc?wallet=${B}`)));
  const sellers = (pages[0] as { accounts: { address: string }[] }).accounts.map((account) => account.address);
  check("both nodes serve the same eligible sellers and locks", JSON.stringify(pages[0]) === JSON.stringify(pages[1]) && JSON.stringify(lists[0]) === JSON.stringify(lists[1]) && [A, B, C, D].every((w) => sellers.includes(w)) && !sellers.includes(F), { pages, lists });
}

if (phase === "compare") {
  const rows: string[] = [];
  let same = false;
  for (let i = 0; i < 3 && !same; i += 1) {
    rows.length = 0;
    for (const wallet of [A, B, C, D, F, G]) {
      const [p, f] = await Promise.all([view(producer, wallet), view(follower, wallet)]);
      const pick = (v: View) => [v.ants_balance, v.locked_ants, v.unlocked_ants].join("/");
      rows.push(`${wallet.slice(0, 10)} ${pick(p)} ${pick(f)}`);
    }
    same = rows.every((row) => row.split(" ")[1] === row.split(" ")[2]);
    if (!same) await sleep(1_000);
  }
  check(`the follower agrees with the producer on every balance, locked and unlocked (${label})`, same, rows);
  console.log(`BALANCES ${rows.join("; ")}`);
}

if (phase === "rogue") {
  // The rogue producer ignores AIP-2: it seals A's locked coins to the fresh address F.
  const sent = await refusal(() => send(KEY_A, F, ANET));
  check("the rogue producer accepts locked coins for a fresh address", sent === "", sent);
  await sealed();
  console.log(`ROGUE ${A} -> ${F}`);
}

process.exit(failed);
