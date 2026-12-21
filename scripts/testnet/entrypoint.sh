#!/usr/bin/env bash
# Starts the testnet producer: in its container on Render (scripts/testnet/Dockerfile,
# render.testnet.yaml) and on this computer (run-local.sh). Extra arguments go to the node.
#  1. Reads the consensus settings of testnet.env; a variable already set in the environment
#     wins, like a .env file.
#  2. Refuses to start without the producer key of ANET_PRODUCER_ADDRESS, because followers
#     accept only blocks signed by it.
#  3. Creates the testnet ledger in an empty database (ledger.sh init) and, on the first start,
#     the genesis block from that empty ledger.
#  4. Funds the faucet wallet TESTNET_FAUCET_ADDRESS up to TESTNET_FAUCET_FUND_ANET test ANET
#     in total, when both are set (raise the amount and restart to top it up).
#  5. Runs the producer.
set -eu

HERE="$(cd "$(dirname "$0")" && pwd)"
NODE="${ANET_NODE_BIN:-anet-private-mainnet}"

while IFS= read -r line; do
  case "$line" in '' | '#'*) continue ;; esac
  name="${line%%=*}"
  printenv "$name" >/dev/null || export "$line"
done <"$HERE/testnet.env"

[ "$ANET_CHAIN_ID" = anet-testnet-1 ] || { echo "entrypoint: ANET_CHAIN_ID must be anet-testnet-1" >&2; exit 1; }
: "${ANET_GENESIS_PATH:?set ANET_GENESIS_PATH to a file on persistent storage}"
signer="$("$NODE" --print-producer-address 2>/dev/null)" || signer=unset
[ "$signer" = "$ANET_PRODUCER_ADDRESS" ] || {
  echo "entrypoint: ANET_BLOCK_SIGNING_KEY ($signer) is not the testnet producer key $ANET_PRODUCER_ADDRESS" >&2
  exit 1
}

"$HERE/ledger.sh" init
if [ ! -s "$ANET_GENESIS_PATH" ]; then
  chain=0
  "$HERE/ledger.sh" has-chain || chain=$?
  if [ "$chain" = 0 ]; then
    echo "entrypoint: the database holds testnet blocks but $ANET_GENESIS_PATH is missing: put back the saved copy of /genesis/producer-config.json, or reset the testnet (scripts/testnet/README.md)" >&2
    exit 1
  elif [ "$chain" != 1 ]; then
    echo "entrypoint: could not check the database for testnet blocks" >&2
    exit 1
  fi
  "$NODE" --bootstrap
  sleep 3 # the first block's epoch must start after the genesis block's
fi
if [ -n "${TESTNET_FAUCET_ADDRESS:-}" ] && [ -n "${TESTNET_FAUCET_FUND_ANET:-}" ]; then
  "$HERE/ledger.sh" fund "$TESTNET_FAUCET_ADDRESS" "$TESTNET_FAUCET_FUND_ANET"
fi
exec "$NODE" --bootstrap --start-node "$@"
