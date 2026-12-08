// Exchange integration simulator for native ANET on a devnet. The exchange
// reads only its own verified follower (deposit detection, confirmations,
// balances), signs withdrawals offline with the TypeScript SDK, and broadcasts
// through the producer, because followers are read-only. Its books live in a
// JSON file so a node failure can be tested between phases.
// Usage: node scripts/devnet/exchange-sim.ts <producer> <follower> <chain-id> <books.json> <setup|scan|withdraw|reconcile>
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

process.exit(failed);
