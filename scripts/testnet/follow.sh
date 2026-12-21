#!/usr/bin/env bash
# Follows the public testnet with ANET Core (a release's anet-private-mainnet, or this build):
# downloads every testnet block, verifies it with the testnet rules of testnet.env (only blocks
# signed by the testnet producer are accepted) and serves the verified copy on 127.0.0.1:9091.
# It never touches your mainnet node (its store, port and chain are separate).
#   ANET_NODE_BIN         the node binary (default: this build, target/release/anet-private-mainnet)
#   ANET_TESTNET_STORE    where the verified copy is kept (default ~/.anet-testnet/node)
#   ANET_TESTNET_RPC_BIND where it is served (default 127.0.0.1:9091)
# Usage: scripts/testnet/follow.sh [peer URL, default https://testnet.a-network.net]
set -eu

HERE="$(cd "$(dirname "$0")" && pwd)"
NODE="${ANET_NODE_BIN:-$HERE/../../target/release/anet-private-mainnet}"
set -a
. "$HERE/testnet.env"
set +a
exec "$NODE" --follow-peer "${1:-https://testnet.a-network.net}" --expect-chain-id "$ANET_CHAIN_ID" \
  --follower-store "${ANET_TESTNET_STORE:-$HOME/.anet-testnet/node}" \
  --rpc-bind "${ANET_TESTNET_RPC_BIND:-127.0.0.1:9091}"
