// Drives every .ant operation against a devnet producer with the TypeScript
// SDK, including the requests the node must refuse (docs/ANT_DOMAINS_SPEC.md).
// Usage: node scripts/devnet/domain-ops.ts <producer-url> <chain-id> <domains|settle>
import { AnetClient, AnetError, domainRequest, type DomainView } from "../../sdk/typescript/src/index.ts";

const [url = "http://127.0.0.1:18080", chainId = "anet-devnet-1", phase = "domains"] = process.argv.slice(2);
const client = new AnetClient(url, chainId);
const KEY_A = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6"; // 1,000 sessions
const KEY_B = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1"; // 999 sessions
const KEY_C = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2"; // 1,200 sessions
const KEY_D = "3e3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7c3"; // 1,500 sessions
const A = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";
const B = "ANET55F4D76633104076B891E2DD56F391EC84BF";
const C = "ANETC97F3D380594DB96CB67FF4202BC4E49CA98";
const D = "ANET3E024279A61F19CC36935094EAA0CAC04CB8";
const NAME = "devnet-gold.ant";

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
const balance = async (address: string) => Number((await client.account(address)).ants_balance);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
/** Wait until the name's last operation is sealed and the producer is idle. */
async function sealed(name = NAME): Promise<DomainView> {
  for (let i = 0; i < 40; i += 1) {
    const view = await client.domain(name);
    const head = await client.syncHead();
    await sleep(2_500);
    if (!view.pending && (await client.syncHead()).block_count === head.block_count) return view;
  }
  throw new Error(`${name} was not sealed`);
}

if (phase === "domains") {
  const registered = await client.domainAction(KEY_A, "ant_register", "Devnet-Gold");
  check("eligible wallet registers a .ant name", registered.name === NAME && registered.owner === A && registered.resolver === A, registered);
  await refused("duplicate registration is rejected", 400, () => client.domainAction(KEY_C, "ant_register", NAME));
  await refused("reserved name is rejected", 400, () => client.domainAction(KEY_C, "ant_register", "anet"));
  await refused("look-alike Unicode name is rejected", 400, () => client.post("/domains/register", { ...domainRequest(KEY_C, "ant_register", "ok", {}, { chainId }), name: "dіgitalgold" }));
  await refused("wallet below 1,000 sessions cannot register", 400, () => client.domainAction(KEY_B, "ant_register", "nope"));
  const signed = domainRequest(KEY_C, "ant_register", "c-name", {}, { chainId });
  await refused("name changed after signing is rejected", 401, () => client.post("/domains/register", { ...signed, name: "other-name" }));
  await client.post("/domains/register", signed);
  await refused("replayed signed registration is rejected", 409, () => client.post("/domains/register", signed));

  await sealed();
  check("forward resolution returns the owner", (await client.resolveDomain(NAME)) === A);
  await client.domainAction(KEY_A, "ant_set_primary", NAME);
  check("reverse resolution returns the primary name", (await client.reverseDomain(A)).name === NAME);
  await refused("only the owner can change the resolver", 400, () => client.domainAction(KEY_C, "ant_set_resolver", NAME, { address: C }));
  await refused("only the owner can transfer", 400, () => client.domainAction(KEY_C, "ant_transfer", NAME, { to: C }));
  await refused("a name cannot be transferred to an ineligible wallet", 400, () => client.domainAction(KEY_A, "ant_transfer", NAME, { to: B }));

  // Pay by name: resolve first, then sign a normal transfer to the address.
  const payee = await client.resolveDomain(NAME);
  const before = await balance(A);
  await client.transfer(KEY_C, payee, 1_000_000, `to ${NAME}`);
  await sealed();
  check("ANET sent to a .ant name reaches the resolved wallet", payee === A && (await balance(A)) >= before + 1_000_000, { payee });

  await client.domainAction(KEY_A, "ant_transfer", NAME, { to: C });
  const moved = await sealed();
  check("transfer moves ownership and resets the resolver", moved.owner === C && moved.resolver === C, moved);
  check("transfer clears the old reverse record", (await client.reverseDomain(A)).name === null);

  await client.domainAction(KEY_C, "ant_list", NAME, { kind: "fixed", priceAnts: 50_000 });
  const listing = (await client.domain(NAME)).listing!;
  await refused("wrong price is rejected", 400, () => client.domainAction(KEY_D, "ant_buy", NAME, { listingId: listing.listing_id, priceAnts: 49_999 }));
  await refused("ineligible buyer is rejected", 400, () => client.domainAction(KEY_B, "ant_buy", NAME, { listingId: listing.listing_id, priceAnts: 50_000 }));
  await refused("clearing a primary name that does not exist is rejected", 400, () => client.domainAction(KEY_B, "ant_set_primary", ""));
  // A purchase may not spend ANET already committed to a queued transfer
  // (that would make the next block unbuildable and halt production).
  await client.transfer(KEY_A, C, (await balance(A)) - 1_000 - 49_999);
  await refused("a purchase cannot spend ANET committed to a queued transfer", 400,
    () => client.domainAction(KEY_A, "ant_buy", NAME, { listingId: listing.listing_id, priceAnts: 50_000 }));
  await sealed();
  const [sellerBefore, buyerBefore] = [await balance(C), await balance(D)];
  await client.domainAction(KEY_D, "ant_buy", NAME, { listingId: listing.listing_id, priceAnts: 50_000 });
  await refused("a sold listing cannot be bought twice", 400, () => client.domainAction(KEY_A, "ant_buy", NAME, { listingId: listing.listing_id, priceAnts: 50_000 }));
  const sold = await sealed();
  check("fixed-price sale pays the seller exactly and transfers the name", sold.owner === D && (await balance(C)) === sellerBefore + 50_000 && (await balance(D)) === buyerBefore - 50_000, sold);

  await refused("domain-auction below the 10,000 ANTS floor is rejected", 400, () => client.domainAction(KEY_D, "ant_list", NAME, { kind: "domain-auction", priceAnts: 9_999, durationHours: 1 }));
  await client.domainAction(KEY_D, "ant_list", NAME, { kind: "domain-auction", priceAnts: 10_000, durationHours: 1 });
  const auction = (await client.domain(NAME)).listing!;
  const bid = (key: string, amountAnts: number) => client.domainAction(key, "ant_bid", NAME, { listingId: auction.listing_id, amountAnts });
  await refused("bid below the floor is rejected", 400, () => bid(KEY_A, 9_999));
  await sealed();
  const bidderBefore = await balance(A);
  await bid(KEY_A, 10_000);
  await bid(KEY_C, 15_000);
  await refused("bids must increase", 400, () => bid(KEY_A, 15_000));
  await refused("the seller cannot bid", 400, () => bid(KEY_D, 20_000));
  await refused("an auction with bids cannot be cancelled", 400, () => client.domainAction(KEY_D, "ant_cancel", NAME, { listingId: auction.listing_id }));
  await refused("an auction cannot settle before it ends", 400, () => client.domainAction(KEY_D, "ant_settle", NAME, { listingId: auction.listing_id }));
  await refused("a listed name cannot be transferred", 400, () => client.domainAction(KEY_D, "ant_transfer", NAME, { to: A }));
  await sealed();
  const market = await client.domainMarket();
  check("escrow holds exactly the highest bid and the outbid bidder is refunded",
    market.escrow_ants === 15_000 && market.open_bids_ants === "15000" && (await balance(A)) === bidderBefore, market);
} else {
  const auction = (await client.domain(NAME)).listing!;
  const wait = Date.parse(auction.ends_at!) + 3_000 - Date.now();
  if (wait > 0) await sleep(wait);
  await refused("an outbid wallet cannot settle", 400, () => client.domainAction(KEY_A, "ant_settle", NAME, { listingId: auction.listing_id }));
  const sellerBefore = await balance(D);
  await client.domainAction(KEY_C, "ant_settle", NAME, { listingId: auction.listing_id });
  const won = await sealed();
  const market = await client.domainMarket();
  check("settled auction pays the seller from escrow and moves the name to the winner",
    won.owner === C && won.listing === null && market.escrow_ants === 0 && (await balance(D)) === sellerBefore + 15_000, won);
}

process.exit(failures === 0 ? 0 : 1);
