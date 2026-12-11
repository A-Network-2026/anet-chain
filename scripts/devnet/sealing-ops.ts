// Signs the operations of sealing-test.sh with the TypeScript SDK and prints
// the producer's answer.
// Usage: node scripts/devnet/sealing-ops.ts <producer-url> <chain-id> <key> transfer <to> <ants>
//        node scripts/devnet/sealing-ops.ts <producer-url> <chain-id> <key> token <symbol>
//        node scripts/devnet/sealing-ops.ts <producer-url> <chain-id> <key> mint <symbol> <to> <units>
import { AnetClient } from "../../sdk/typescript/src/index.ts";

const [url, chainId, key, op, ...args] = process.argv.slice(2);
const client = new AnetClient(url, chainId);
let answer: unknown;
if (op === "transfer") {
  answer = await client.transfer(key, args[0], Number(args[1]));
} else if (op === "token") {
  answer = await client.createToken(key, { symbol: args[0], name: `${args[0]} token`, decimals: 0, initialSupply: 1_000n, mintable: true });
} else if (op === "mint") {
  answer = await client.mintToken(key, args[0], args[1], BigInt(args[2]));
} else {
  throw new Error(`unknown operation ${op}`);
}
console.log(JSON.stringify(answer));
