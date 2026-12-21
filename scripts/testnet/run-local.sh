#!/usr/bin/env bash
# Runs the testnet on this computer the way Render runs it: a throwaway PostgreSQL, the producer
# started by entrypoint.sh (ledger, genesis block, faucet funding) and a follower of this build
# that verifies every block with the testnet rules. Control-C stops everything.
#   TESTNET_SECRETS=DIR    sign blocks with DIR/producer.key (new-keys.sh); without it a throwaway
#                          key in the work directory signs, and the local follower pins that key
#   TESTNET_FAUCET_ADDRESS the wallet to fund (default: the faucet wallet in testnet.env)
#   TESTNET_FUND_ANET      test ANET for that wallet (default 1000)
#   TESTNET_KEEP=1         keep the data and logs in target/testnet-local
# Requirements: cargo, curl, openssl, python3, psql and the PostgreSQL server binaries (initdb,
# pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: scripts/testnet/run-local.sh
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
HERE="$ROOT/scripts/testnet"
WORK="${TESTNET_WORK:-$ROOT/target/testnet-local}"
PGPORT="${TESTNET_PG_PORT:-55470}"
PRODUCER_BIND="${TESTNET_PRODUCER_BIND:-127.0.0.1:18780}"
FOLLOWER_BIND="${TESTNET_FOLLOWER_BIND:-127.0.0.1:18781}"
PRODUCER="http://$PRODUCER_BIND"
FOLLOWER="http://$FOLLOWER_BIND"
NODE="$ROOT/target/release/anet-private-mainnet"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
FUND_ANET="${TESTNET_FUND_ANET:-1000}"
PIDS=""

json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
healthy() { for _ in $(seq 1 60); do curl -sf --max-time 3 "$1/health" >/dev/null && return 0; sleep 1; done; return 1; }
cleanup() {
  for pid in $PIDS; do kill "$pid" 2>/dev/null; done
  wait 2>/dev/null
  "$PG_BIN/pg_ctl" -D "$WORK/pg" stop -m fast >/dev/null 2>&1
  [ "${TESTNET_KEEP:-0}" = 1 ] && echo "data and logs kept in $WORK" || rm -rf "$WORK"
}
trap 'exit 130' INT TERM
trap cleanup EXIT

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
(cd "$ROOT" && cargo build --release -q) || exit 2
rm -rf "$WORK" && mkdir -p "$WORK/producer" || exit 2

if [ -n "${TESTNET_SECRETS:-}" ]; then
  ANET_BLOCK_SIGNING_KEY="$(cat "$TESTNET_SECRETS/producer.key")" || exit 2
  export ANET_BLOCK_SIGNING_KEY
else
  (umask 077 && openssl rand -hex 32 >"$WORK/producer.key") || exit 2
  ANET_BLOCK_SIGNING_KEY="$(cat "$WORK/producer.key")"
  export ANET_BLOCK_SIGNING_KEY
  ANET_PRODUCER_ADDRESS="$("$NODE" --print-producer-address)" || exit 2
  export ANET_PRODUCER_ADDRESS
fi
# The consensus settings, as entrypoint.sh reads them (a variable already set wins).
while IFS= read -r line; do
  case "$line" in '' | '#'*) continue ;; esac
  printenv "${line%%=*}" >/dev/null || export "$line"
done <"$HERE/testnet.env"

"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
"$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null || exit 2
sleep 2
psql -q -h 127.0.0.1 -p "$PGPORT" -U anet -d postgres -c "CREATE DATABASE anet_testnet" || exit 2

export DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_testnet" PGSSLMODE=disable \
  ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=5 ANET_GENESIS_PATH="$WORK/producer/genesis.json" \
  ANET_CHAIN_PATH="$WORK/producer/chain.json" ANET_SEED_NODES="$PRODUCER" ANET_PUBLIC_RPC_ENDPOINTS="$PRODUCER" \
  TESTNET_FAUCET_FUND_ANET="$FUND_ANET" ANET_NODE_BIN="$NODE" ANET_VERIFY_INTERVAL_SECONDS=2

"$HERE/entrypoint.sh" --bind "$PRODUCER_BIND" >>"$WORK/producer.log" 2>&1 &
PIDS="$PIDS $!"
healthy "$PRODUCER" || { echo "the producer did not start:"; tail -5 "$WORK/producer.log"; exit 1; }
env -u ANET_BLOCK_SIGNING_KEY -u DATABASE_URL "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$ANET_CHAIN_ID" \
  --follower-store "$WORK/follower" --rpc-bind "$FOLLOWER_BIND" >>"$WORK/follower.log" 2>&1 &
PIDS="$PIDS $!"
healthy "$FOLLOWER" || { echo "the follower did not start:"; tail -5 "$WORK/follower.log"; exit 1; }

want=$((FUND_ANET * 100000000))
for _ in $(seq 1 90); do
  credited="$(curl -sf -H 'Accept: application/json' "$FOLLOWER/accounts/$TESTNET_FAUCET_ADDRESS" | json "d.get('total_activated_ants', 0)" 2>/dev/null)"
  [ "${credited:-0}" = "$want" ] && break
  sleep 2
done
[ "${credited:-0}" = "$want" ] || { echo "the faucet wallet was not funded: ${credited:-none}"; tail -5 "$WORK/producer.log"; exit 1; }

head="$(curl -sf "$FOLLOWER/sync/head" | json "f\"{d['chain_id']} at block {d['tip_height']}\"")"
cat <<EOF
The testnet runs on this computer: $head, verified by the follower.
  producer  $PRODUCER (blocks signed by $ANET_PRODUCER_ADDRESS)
  follower  $FOLLOWER
  faucet    $TESTNET_FAUCET_ADDRESS: $FUND_ANET test ANET credited; a quarter unlocks 6, 9, 12 and 15 minutes after the credit
  logs      $WORK/producer.log, $WORK/follower.log
Control-C stops it.
EOF
wait
