// Drives ANRC-20 and native operations against a devnet producer with the
// TypeScript SDK, including requests the node must refuse.
// Usage: node scripts/devnet/sdk-ops.ts <producer-url> <chain-id> <phase>
import { AnetClient, AnetError, tokenMoveRequest } from "../../sdk/typescript/src/index.ts";

const [url = "http://127.0.0.1:18080", chainId = "anet-devnet-1", phase = "initial"] = process.argv.slice(2);
const client = new AnetClient(url, chainId);
const MINER_1000 = "4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6";
const MINER_999 = "1c3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7a1";
const MINER_1200 = "2d3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7b2";
const ADDR_999 = "ANET55F4D76633104076B891E2DD56F391EC84BF";
const ADDR_1200 = "ANETC97F3D380594DB96CB67FF4202BC4E49CA98";
const ADDR_1000 = "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C";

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

if (phase === "initial") {
  const token = await client.createToken(MINER_1000, { symbol: "devt", name: "Devnet Token", decimals: 8, initialSupply: 1_000_000n, mintable: true });
  check("eligible miner creates ANRC-20 token", token.symbol === "DEVT" && token.total_supply === 1_000_000, token);
  await client.transferToken(MINER_1000, "DEVT", ADDR_1200, 250_000);
  await client.mintToken(MINER_1000, "DEVT", ADDR_999, 5_000);
  await client.transferToken(MINER_1200, "DEVT", ADDR_1000, 1_000);
  const view = await client.token("DEVT");
  check("token supply = initial + minted", view.total_supply === 1_005_000 && view.holders === 3, view);

  await refused("999-session wallet cannot create a token", 400, () =>
    client.createToken(MINER_999, { symbol: "NOPE", name: "Nope", decimals: 0, initialSupply: 1, mintable: false }));
  await refused("non-owner cannot mint", 400, () => client.mintToken(MINER_1200, "DEVT", ADDR_1200, 1));
  await refused("WANET is reserved", 400, () =>
    client.createToken(MINER_1200, { symbol: "WANET", name: "Fake", decimals: 8, initialSupply: 1, mintable: false }));
  const body = tokenMoveRequest(MINER_1200, "transfer", "DEVT", ADDR_999, 10, { chainId });
  await refused("amount altered after signing is rejected", 401, () => client.post("/tokens/anrc20/transfer", { ...body, amount: "10000" }));
  await client.post("/tokens/anrc20/transfer", body);
  await refused("replayed signed authorization is rejected", 409, () => client.post("/tokens/anrc20/transfer", body));
  await refused("insufficient token balance is rejected", 400, () => client.transferToken(MINER_999, "DEVT", ADDR_1000, 999_999));

  await refused("ANET cannot be sent to a wallet below 1000 sessions", 400, () => client.transfer(MINER_1200, ADDR_999, 100_000_000));
  const sent = await client.transfer(MINER_1200, ADDR_1000, 100_000_000, "devnet native transfer");
  check("native ANET transfer between eligible miners accepted", Boolean(sent), sent);
} else {
  // Produced while a follower is offline, to exercise catch-up.
  await client.transferToken(MINER_1000, "DEVT", ADDR_1200, 7);
  await client.transferToken(MINER_1200, "DEVT", ADDR_999, 3);
  check("offline-phase token transfers accepted", true);
}

process.exit(failures === 0 ? 0 : 1);
