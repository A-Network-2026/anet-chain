// Exchange integration simulator for native ANET on a devnet. The exchange
// reads only its own verified follower (deposit detection, confirmations,
// balances), signs withdrawals offline with the TypeScript SDK, and broadcasts
// through the producer, because followers are read-only. Its books live in a
// JSON file so a node failure can be tested between phases. The aip2-* phases
// run on a devnet past its AIP-2 height (docs/aips/aip-2.md).
// Usage: node scripts/devnet/exchange-sim.ts <producer> <follower> <chain-id> <books.json> <phase>
//   phase: setup|scan|withdraw|reconcile, or aip2-pre|aip2-deposit|aip2-scan|aip2-sweep|aip2-withdraw|aip2-reconcile|aip2-rogue
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import {
  AnetClient,
  AnetError,
  addressFromPrivateKey,
  isValidAddress,
  signTransfer,
  type SignedTransfer,
} from "../../sdk/typescript/src/index.ts";

const [producerUrl = "", followerUrl = "", chainId = "anet-devnet-1", booksPath = "", phase = "setup"] = process.argv.slice(2);
const producer = new AnetClient(producerUrl, chainId);
const follower = new AnetClient(followerUrl, chainId);
const KEY_HOT = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6"; // the exchange's hot wallet: an eligible miner wallet (1,000 sessions)
const KEY_B = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1"; // customer with 999 sessions
const KEY_C = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2"; // customer with 1,200 sessions
const KEY_D = "3e3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3"; // customer with 1,500 sessions
const HOT = addressFromPrivateKey(KEY_HOT);
const C = addressFromPrivateKey(KEY_C);
const D = addressFromPrivateKey(KEY_D);
const ANET = 100_000_000;
const CONFIRMATIONS = 1; // one producer, no fork choice: a sealed block the follower verified is final

type Books = {
  hotStart: number;
  fresh: string;
  scannedTo: number;
  customers: Record<string, number>;
  suspense: number;
  credited: string[];
  feesPaid: number;
  feeIncome: number;
  withdrawals: Record<string, { customer: string; tx: SignedTransfer; status: string }>;
};
const books: Books = existsSync(booksPath)
  ? JSON.parse(readFileSync(booksPath, "utf8"))
  : { hotStart: 0, fresh: "", scannedTo: 0, customers: { "cust-c": 0, "cust-d": 0 }, suspense: 0, credited: [], feesPaid: 0, feeIncome: 0, withdrawals: {} };
const save = () => writeFileSync(booksPath, JSON.stringify(books, null, 2));

let failed = 0;
function check(name: string, ok: boolean, detail: unknown = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : ` ${JSON.stringify(detail)}`}`);
  if (!ok) failed += 1;
}
const finding = (text: string) => console.log(`FINDING ${text}`);
async function refusal(send: () => Promise<unknown>): Promise<string> {
  try {
    await send();
    return "";
  } catch (error) {
    return error instanceof AnetError ? `${error.status} ${error.message}` : String(error);
  }
}
const balance = async (address: string) => Number((await follower.account(address)).ants_balance);

async function fee(): Promise<{ feeAnts: number; active: boolean }> {
  const info = await producer.networkFee();
  return { feeAnts: info.active ? info.fixed_fee_ants : 1_000, active: info.active };
}
/** Online: nonce and fee. Offline: sign. The signed transaction is stored before broadcast. */
async function prepare(key: string, to: string, amountAnts: number, memo?: string): Promise<SignedTransfer> {
  const nonce = await producer.nextNonce(addressFromPrivateKey(key));
  const { feeAnts, active } = await fee();
  const request = memo === undefined ? { to, amountAnts, nonce, feeAnts } : { to, amountAnts, nonce, feeAnts, memo };
  return signTransfer(key, request, { chainId, networkFeeActive: active });
}
const broadcast = (tx: SignedTransfer) => producer.post<{ tx_hash?: string }>("/transactions", tx);

type BlockTx = { tx_type: string; from: string; to: string; amount_ants: number; fee_ants: number; nonce: number; memo?: string; tx_hash?: string };
type Block = { transactions?: BlockTx[]; miners?: string[]; fee_per_miner?: number };

/** Credits deposits to the hot wallet found in blocks the exchange's own follower verified. */
async function scanDeposits(): Promise<number> {
  const head = await follower.syncHead();
  const final = head.block_count - CONFIRMATIONS; // positions with enough confirmations: [0, final]
  let credits = 0;
  for (let from = books.scannedTo; from <= final; from += 256) {
    const page = (await follower.blocks(from, Math.min(from + 255, final))) as Block[];
    for (const block of page) {
      // The hot wallet holds 1,000 sessions, so it is a validator seat and earns fee shares.
      if (block.miners?.includes(HOT)) books.feeIncome += block.fee_per_miner ?? 0;
      for (const tx of block.transactions ?? []) {
        if (tx.tx_type !== "transfer" || tx.to !== HOT || tx.from === HOT) continue;
        const id = tx.tx_hash || `${tx.from}:${tx.nonce}`;
        if (books.credited.includes(id)) continue;
        books.credited.push(id);
        const memo = (tx.memo ?? "").trim();
        if (memo in books.customers) books.customers[memo] = (books.customers[memo] ?? 0) + tx.amount_ants;
        else books.suspense += tx.amount_ants;
        credits += 1;
      }
    }
  }
  books.scannedTo = Math.max(books.scannedTo, final + 1);
  save();
  return credits;
}

/** A customer withdrawal, idempotent per request id: a retry re-broadcasts the same signed transaction. */
async function withdraw(requestId: string, customer: string, to: string, amountAnts: number): Promise<string> {
  const existing = books.withdrawals[requestId];
  if (existing) {
    const again = await refusal(() => broadcast(existing.tx));
    return `retry of ${requestId}: ${again || "accepted"}`;
  }
  if (!isValidAddress(to.trim().toUpperCase())) return "invalid address";
  const { feeAnts } = await fee();
  if ((books.customers[customer] ?? 0) < amountAnts) return "insufficient customer balance";
  const tx = await prepare(KEY_HOT, to, amountAnts);
  books.customers[customer] = (books.customers[customer] ?? 0) - amountAnts;
  books.withdrawals[requestId] = { customer, tx, status: "signed" };
  save();
  const error = await refusal(() => broadcast(tx));
  if (error) {
    books.customers[customer] = (books.customers[customer] ?? 0) + amountAnts;
    books.withdrawals[requestId] = { customer, tx, status: `refused: ${error}` };
    save();
    return error;
  }
  books.feesPaid += feeAnts;
  books.withdrawals[requestId] = { customer, tx, status: "broadcast" };
  save();
  return "";
}

if (phase === "setup") {
  const head = await follower.syncHead();
  check("the exchange's own follower serves the expected chain", head.chain_id === chainId && head.block_count > 0, head);
  books.hotStart = await balance(HOT);
  books.scannedTo = head.block_count;
  const freshKey = crypto.getRandomValues(new Uint8Array(32));
  books.fresh = addressFromPrivateKey(freshKey);
  const toFresh = await refusal(async () => broadcast(await prepare(KEY_C, books.fresh, ANET, "cust-c")));
  check("an ordinary new exchange address cannot receive native ANET (recipient needs 1,000 sessions)", /1000 Web2 sessions/.test(toFresh), toFresh);
  finding(`per-customer deposit addresses and a fresh hot or cold wallet cannot be used: "${toFresh}"`);
  const fromB = await refusal(async () => broadcast(await prepare(KEY_B, HOT, ANET, "cust-b")));
  check("a customer below 1,000 sessions cannot deposit", /sender must complete|sender account not found/.test(fromB), fromB);
  for (const [key, amount, memo] of [[KEY_C, 2 * ANET, "cust-c"], [KEY_D, 3 * ANET, "cust-d"], [KEY_D, ANET / 2, "no-such-customer"]] as const) {
    const error = await refusal(async () => broadcast(await prepare(key, HOT, amount, memo)));
    check(`deposit of ${amount / ANET} ANET tagged ${memo} accepted by the producer`, error === "", error);
  }
  const c = await follower.account(C);
  finding(`customer C's coins are all mined and activated just now (total_activated_ants ${c.total_activated_ants}, 0% vested), yet they moved to the exchange wallet: under the current rules the vesting lock stays with C's account, not with the coins`);
  save();
}

if (phase === "scan") {
  let credits = -1;
  const error = await refusal(async () => {
    credits = await scanDeposits();
  });
  if (error) {
    console.log(`SCAN-FAILED-CLOSED ${error}`);
  } else {
    console.log(`SCANNED credits=${credits} customers=${JSON.stringify(books.customers)} suspense=${books.suspense}`);
  }
}

if (phase === "withdraw") {
  check("deposits were credited once, by memo, from verified blocks", books.customers["cust-c"] === 2 * ANET && books.customers["cust-d"] === 3 * ANET && books.suspense === ANET / 2, books);
  const before = await balance(C);
  check("withdrawal to an eligible wallet is signed offline and broadcast", (await withdraw("w-1", "cust-c", C, ANET)) === "", books.withdrawals["w-1"]);
  const retry = await withdraw("w-1", "cust-c", C, ANET);
  check("a retried withdrawal request re-sends the same signed transaction and never pays twice", retry.startsWith("retry of w-1") && !retry.endsWith("accepted") && books.customers["cust-c"] === ANET, { retry, books: books.customers });
  check("an invalid address is refused before signing", (await withdraw("w-2", "cust-c", "ANETXYZ", 1)) === "invalid address");
  check("a withdrawal above the customer's balance is refused", (await withdraw("w-3", "cust-d", D, 4 * ANET)) === "insufficient customer balance");
  const toFresh = await withdraw("w-4", "cust-d", books.fresh, ANET);
  check("a withdrawal to a new wallet is refused by the node and the customer is refunded", /1000 Web2 sessions/.test(toFresh) && books.customers["cust-d"] === 3 * ANET, { toFresh, books: books.customers });
  finding(`customers can withdraw only to wallets with 1,000 sessions: "${toFresh}"`);
  console.log(`C_BEFORE ${before}`);
}

if (phase === "reconcile") {
  const hot = await balance(HOT);
  const liabilities = Object.values(books.customers).reduce((sum, value) => sum + value, 0) + books.suspense;
  check("reconciliation: hot wallet = starting funds - fees paid + validator fee income + customer liabilities", hot === books.hotStart - books.feesPaid + books.feeIncome + liabilities, { hot, hotStart: books.hotStart, feesPaid: books.feesPaid, feeIncome: books.feeIncome, liabilities });
  const head = await follower.syncHead();
  const sealed = Object.values(books.withdrawals).filter((w) => w.status === "broadcast");
  check("every broadcast withdrawal is sealed in a block the follower verified", sealed.length === 1 && books.scannedTo <= head.block_count, sealed.map((w) => w.tx.tx_hash));
  console.log(`BOOKS ${JSON.stringify({ customers: books.customers, suspense: books.suspense, feesPaid: books.feesPaid, feeIncome: books.feeIncome, hot })}`);
}

// ── AIP-2: unlocked ANET moves between any addresses ───────────────────────
// The exchange works as on other chains: a fresh deposit address per
// customer, swept to a hot wallet with no sessions, and withdrawals to any
// address. Coins still vesting can reach none of them.
type Vesting = {
  ants_balance?: number;
  sessions?: number;
  locked_ants?: number;
  unlocked_ants?: number;
  spendable_ants?: number;
  unlocks?: { unlock_ms: number; ants: number }[];
  vesting_anchor_ms?: number;
};
type Aip2Books = {
  hotKey: string;
  depositKeys: Record<string, string>;
  payoutKey: string;
  customerTxs: SignedTransfer[];
  scannedTo: number;
  customers: Record<string, number>;
  credited: string[];
  sealedOut: string[];
  deposited: number;
  withdrawn: number;
  feesPaid: number;
  withdrawals: Record<string, { customer: string; tx: SignedTransfer; status: string }>;
};
const R = 262_144; // ANTS per session
const MONTH = Number(process.env.ANET_TEST_VESTING_MONTH_MS);
const DAY = Math.max(1, Math.floor(MONTH / 30));
const VESTING = /only unlocked ANET|still vesting/;
const randomKey = () => Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString("hex");
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const vestingOf = (client: AnetClient, address: string) => client.account(address).then((v) => v as Vesting, () => ({}) as Vesting);
const lockedSum = (v: Vesting) => (v.unlocks ?? []).reduce((sum, unlock) => sum + unlock.ants, 0);
const aip2 = phase.startsWith("aip2-");
const ex: Aip2Books = aip2 && phase !== "aip2-pre"
  ? JSON.parse(readFileSync(booksPath, "utf8"))
  : { hotKey: randomKey(), depositKeys: { "cust-c": randomKey(), "cust-d": randomKey() }, payoutKey: randomKey(), customerTxs: [], scannedTo: 0, customers: { "cust-c": 0, "cust-d": 0 }, credited: [], sealedOut: [], deposited: 0, withdrawn: 0, feesPaid: 0, withdrawals: {} };
const saveLedger = () => writeFileSync(booksPath, JSON.stringify(ex, null, 2));
const hot = aip2 ? addressFromPrivateKey(ex.hotKey) : "";
const depositAddress = (customer: string) => addressFromPrivateKey(ex.depositKeys[customer] ?? "");

/** Waits until the producer has sealed everything pending (its head stops moving). */
async function settled() {
  for (let i = 0; i < 40; i += 1) {
    const head = await producer.syncHead();
    await sleep(2_500);
    if ((await producer.syncHead()).tip_hash === head.tip_hash) return;
  }
  throw new Error("the producer did not go idle");
}

/** Credits transfers to the customers' deposit addresses found in blocks the exchange's follower verified. */
async function scanDepositAddresses(): Promise<number> {
  const head = await follower.syncHead();
  const final = head.block_count - CONFIRMATIONS;
  const owner = new Map(Object.keys(ex.depositKeys).map((customer) => [depositAddress(customer), customer]));
  let credits = 0;
  for (let from = ex.scannedTo; from <= final; from += 256) {
    const page = (await follower.blocks(from, Math.min(from + 255, final))) as Block[];
    for (const tx of page.flatMap((block) => block.transactions ?? [])) {
      if (tx.from === hot && tx.tx_hash) ex.sealedOut.push(tx.tx_hash);
      const customer = owner.get(tx.to);
      const id = tx.tx_hash || `${tx.from}:${tx.nonce}`;
      if (tx.tx_type !== "transfer" || !customer || ex.credited.includes(id)) continue;
      ex.credited.push(id);
      ex.customers[customer] = (ex.customers[customer] ?? 0) + tx.amount_ants;
      ex.deposited += tx.amount_ants;
      credits += 1;
    }
  }
  ex.scannedTo = Math.max(ex.scannedTo, final + 1);
  saveLedger();
  return credits;
}

/** A withdrawal from the hot wallet, idempotent per request id; the customer pays the network fee. */
async function withdrawFromHot(requestId: string, customer: string, to: string, amountAnts: number): Promise<string> {
  const existing = ex.withdrawals[requestId];
  if (existing) {
    const again = await refusal(() => broadcast(existing.tx));
    return `retry of ${requestId}: ${again || "accepted"}`;
  }
  if (!isValidAddress(to.trim().toUpperCase())) return "invalid address";
  const { feeAnts } = await fee();
  if ((ex.customers[customer] ?? 0) < amountAnts + feeAnts) return "insufficient customer balance";
  const tx = await prepare(ex.hotKey, to, amountAnts);
  ex.customers[customer] = (ex.customers[customer] ?? 0) - amountAnts - feeAnts;
  ex.withdrawals[requestId] = { customer, tx, status: "signed" };
  saveLedger();
  const error = await refusal(() => broadcast(tx));
  if (error) {
    ex.customers[customer] = (ex.customers[customer] ?? 0) + amountAnts + feeAnts;
    ex.withdrawals[requestId] = { customer, tx, status: `refused: ${error}` };
  } else {
    ex.withdrawn += amountAnts;
    ex.feesPaid += feeAnts;
    ex.withdrawals[requestId] = { customer, tx, status: "broadcast" };
  }
  saveLedger();
  return error;
}

if (phase === "aip2-pre") {
  ex.scannedTo = (await follower.syncHead()).block_count;
  const c = await vestingOf(follower, C);
  check("AIP-2 is active on the exchange's follower: C's mined coins are all locked, with their unlock times", c.locked_ants === c.ants_balance && (c.unlocks ?? []).length === 4 && lockedSum(c) === c.locked_ants, c);
  const status = await producer.get<Record<string, unknown>>(`/accounts/${C}/unlock-status`);
  check("unlock-status reports the same AIP-2 balances: nothing unlocked or spendable yet", status.locked_ants === c.locked_ants && status.unlocked_ants === 0 && status.spendable_ants === 0 && status.p2p_enabled === true, status);
  const toDeposit = await refusal(async () => broadcast(await prepare(KEY_C, depositAddress("cust-c"), ANET / 2)));
  check("a deposit of coins still vesting to a fresh deposit address is refused by the producer", VESTING.test(toDeposit), toDeposit);
  saveLedger();
}

if (phase === "aip2-deposit") {
  const anchors = await Promise.all([C, D].map(async (wallet) => (await vestingOf(producer, wallet)).vesting_anchor_ms ?? 0));
  const unlockAt = Math.max(...anchors.map((anchor) => Math.ceil((anchor + 6 * MONTH) / DAY) * DAY));
  if (Date.now() < unlockAt + 3_000) await sleep(unlockAt + 3_000 - Date.now());
  const c = await vestingOf(producer, C);
  check("after the first tranche a quarter of C's mined coins is unlocked and spendable", (c.unlocked_ants ?? 0) >= (1_200 * R) / 4 && c.spendable_ants === c.unlocked_ants && (c.unlocks ?? []).length === 3, c);

  const { feeAnts } = await fee();
  const deposits = [[KEY_C, "cust-c", ANET / 2], [KEY_D, "cust-d", (3 * ANET) / 5], [KEY_D, "cust-d", ANET / 5]] as const;
  for (const [key, customer, amount] of deposits) {
    const before = await vestingOf(producer, addressFromPrivateKey(key));
    const tx = await prepare(key, depositAddress(customer), amount);
    const error = await refusal(() => broadcast(tx));
    check(`a deposit of ${amount / ANET} ANET of unlocked coins to ${customer}'s fresh deposit address is accepted`, error === "", error);
    ex.customerTxs.push(tx);
    if (key === KEY_C) {
      const after = await vestingOf(producer, C);
      const queued = after.ants_balance === before.ants_balance && after.spendable_ants === (after.unlocked_ants ?? 0) - amount - feeAnts;
      const sealedAlready = (after.ants_balance ?? 0) < (before.ants_balance ?? 0) && after.spendable_ants === after.unlocked_ants;
      check("spendable_ants leaves out the queued deposit until it is sealed", queued || sealedAlready, { before, after });
    }
  }
  // Everything C can fund beyond its queued deposit: more than its unlocked coins.
  const all = await vestingOf(producer, C);
  const fundable = (all.ants_balance ?? 0) - ((all.unlocked_ants ?? 0) - (all.spendable_ants ?? 0)) - feeAnts;
  const overdraw = await refusal(async () => broadcast(await prepare(KEY_C, depositAddress("cust-c"), fundable)));
  check("a deposit above C's unlocked balance is still refused", VESTING.test(overdraw), { overdraw, all });
  saveLedger();
}

if (phase === "aip2-scan") {
  const credits = await scanDepositAddresses();
  check("deposits are credited per deposit address from blocks the exchange's follower verified", credits === 3 && ex.customers["cust-c"] === ANET / 2 && ex.customers["cust-d"] === (4 * ANET) / 5, { credits, customers: ex.customers });
  const held = await Promise.all(Object.keys(ex.depositKeys).map((customer) => vestingOf(follower, depositAddress(customer))));
  check("the deposit addresses hold only unlocked coins", held.every((v) => v.locked_ants === 0 && lockedSum(v) === 0 && (v.ants_balance ?? 0) > 0), held);
  const again = await refusal(() => broadcast(ex.customerTxs[0]));
  const rescan = await scanDepositAddresses();
  check("a re-sent deposit is refused and rescanning credits nothing twice", again !== "" && rescan === 0 && ex.deposited === (13 * ANET) / 10, { again, rescan, deposited: ex.deposited });
}

if (phase === "aip2-sweep") {
  const errors: string[] = [];
  for (const customer of Object.keys(ex.depositKeys)) {
    const { feeAnts } = await fee();
    const held = await balance(depositAddress(customer));
    const error = await refusal(async () => broadcast(await prepare(ex.depositKeys[customer] ?? "", hot, held - feeAnts)));
    if (error) errors.push(error);
    else ex.feesPaid += feeAnts;
  }
  check("deposit addresses without sessions sweep to the exchange's hot wallet, which has none either", errors.length === 0, errors);
  saveLedger();
}

if (phase === "aip2-withdraw") {
  const h = await vestingOf(follower, hot);
  check("the hot wallet holds every deposit less the sweep fees, unlocked, with no sessions", h.ants_balance === ex.deposited - ex.feesPaid && h.locked_ants === 0 && (h.sessions ?? 0) === 0, h);
  const payout = addressFromPrivateKey(ex.payoutKey);
  const { feeAnts } = await fee();
  check("a withdrawal to the customer's fresh wallet is signed offline and broadcast", (await withdrawFromHot("w-1", "cust-c", payout, ANET / 5)) === "", ex.withdrawals["w-1"]);
  const retry = await withdrawFromHot("w-1", "cust-c", payout, ANET / 5);
  check("a retried withdrawal re-sends the same signed transaction and never pays twice", retry.startsWith("retry of w-1") && !retry.endsWith("accepted") && ex.customers["cust-c"] === ANET / 2 - ANET / 5 - feeAnts, { retry, customers: ex.customers });
  check("a withdrawal above the customer's balance is refused", (await withdrawFromHot("w-2", "cust-d", payout, ANET)) === "insufficient customer balance");
}

if (phase === "aip2-reconcile") {
  await scanDepositAddresses();
  const holdings = (await balance(hot)) + (await Promise.all(Object.keys(ex.depositKeys).map((customer) => balance(depositAddress(customer))))).reduce((sum, ants) => sum + ants, 0);
  check("reconciliation: hot wallet + deposit addresses = deposits - withdrawals - fees paid", holdings === ex.deposited - ex.withdrawn - ex.feesPaid, { holdings, deposited: ex.deposited, withdrawn: ex.withdrawn, feesPaid: ex.feesPaid });
  const payout = await vestingOf(follower, addressFromPrivateKey(ex.payoutKey));
  check("the customer's fresh wallet received 0.2 ANET, unlocked, verified by the follower", payout.ants_balance === ANET / 5 && payout.locked_ants === 0, payout);
  const sealed = Object.values(ex.withdrawals).filter((w) => w.status === "broadcast");
  check("every broadcast withdrawal is sealed in a block the follower verified", sealed.length === 1 && sealed.every((w) => ex.sealedOut.includes(w.tx.tx_hash)), sealed.map((w) => w.tx.tx_hash));
  const liabilities = Object.values(ex.customers).reduce((sum, value) => sum + value, 0);
  console.log(`BOOKS ${JSON.stringify({ customers: ex.customers, liabilities, holdings, feesPaid: ex.feesPaid })}`);
}

if (phase === "aip2-rogue") {
  // This producer ignores AIP-2: it seals a deposit of all of C's coins, some still locked.
  const { feeAnts } = await fee();
  const c = await vestingOf(follower, C);
  const sent = await refusal(async () => broadcast(await prepare(KEY_C, depositAddress("cust-c"), (c.ants_balance ?? 0) - feeAnts)));
  check("a rogue producer that ignores AIP-2 seals locked coins to a fresh deposit address", sent === "" && (c.locked_ants ?? 0) > 0, { sent, c });
  await settled();
}

process.exit(failed);
