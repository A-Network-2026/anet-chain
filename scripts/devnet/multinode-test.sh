#!/usr/bin/env bash
# Multi-node devnet test: one producer on a throwaway PostgreSQL, three
# independent follower nodes, real signed ANRC-20/native operations through the
# TypeScript SDK, outage/restart/failover, and two hostile peers.
#
# Requirements: cargo, node >= 22.18, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: scripts/devnet/multinode-test.sh
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="$(mktemp -d -t anet-devnet)"
PGPORT="${DEVNET_PG_PORT:-55432}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18080"
NODE="$ROOT/target/release/anet-private-mainnet"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
FAILED=0
PIDS=""

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; FAILED=$((FAILED + 1)); }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
head_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['block_count'], d['tip_hash']" 2>/dev/null; }

cleanup() {
  for pid in $PIDS; do kill "$pid" 2>/dev/null; done
  "$PG_BIN/pg_ctl" -D "$WORK/pg" stop -m fast >/dev/null 2>&1
  rm -rf "$WORK"
}
trap cleanup EXIT

start() { # name, args...
  local name=$1; shift
  ANET_VERIFY_INTERVAL_SECONDS=2 "$NODE" "$@" >"$WORK/$name.log" 2>&1 &
  PIDS="$PIDS $!"
  eval "PID_$name=$!"
}

follower() { # name, peers, rpc-port
  start "$1" --follow-peer "$2" --expect-chain-id "$CHAIN" --follower-store "$WORK/$1" --rpc-bind "127.0.0.1:$3"
}

converged() { # waits until the producer has sealed pending work and every URL reports its head
  local want again got url
  for _ in $(seq 1 30); do
    want="$(head_of "$PRODUCER")"
    sleep 2.5
    again="$(head_of "$PRODUCER")"
    [ -n "$want" ] && [ "$want" = "$again" ] || continue
    got=1
    for url in "$@"; do [ "$(head_of "$url")" = "$want" ] || got=0; done
    [ "$got" = 1 ] && return 0
  done
  return 1
}

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
(cd "$ROOT" && cargo build --release -q) || exit 2

"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
"$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null || exit 2
sleep 2
PSQL="psql -q -h 127.0.0.1 -p $PGPORT -U anet"
$PSQL -d postgres -c "CREATE DATABASE anet_devnet" && $PSQL -d anet_devnet -f "$ROOT/scripts/devnet/schema.sql" || exit 2

# The producer starts from an empty ledger so every credit is sealed on-chain.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json"
start producer --bootstrap --start-node --bind 127.0.0.1:18080
sleep 4
$PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions) VALUES
  ('ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C', 1000*262144, 1000, 1000),
  ('ANET55F4D76633104076B891E2DD56F391EC84BF', 999*262144, 999, 999),
  ('ANETC97F3D380594DB96CB67FF4202BC4E49CA98', 1200*262144, 1200, 1200)"
sleep 7

follower f1 "$PRODUCER" 18081
sleep 2
follower f2 "http://127.0.0.1:18081" 18082
follower f3 "http://127.0.0.1:18081,http://127.0.0.1:18082" 18083
F1=http://127.0.0.1:18081 F2=http://127.0.0.1:18082 F3=http://127.0.0.1:18083

converged "$F1" "$F2" "$F3" && pass "3 followers agree with the producer on genesis, chain and tip" || fail "followers did not converge"
credited="$(curl -sf -H 'Accept: application/json' "$PRODUCER/accounts/ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C" | json "d['total_activated_ants']")"
[ "$credited" = "262144000" ] && pass "activation credits the Web2 ledger balance (halving schedule), not a launch-rate floor" \
  || fail "activation credited $credited ANTS instead of the Web2 balance 262144000"
node "$ROOT/scripts/devnet/sdk-ops.ts" "$PRODUCER" "$CHAIN" initial || FAILED=$((FAILED + 1))
converged "$F1" "$F2" "$F3" && pass "followers converge after ANRC-20 and native operations" || fail "no convergence after operations"

mismatches=0
for wallet in ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C ANETC97F3D380594DB96CB67FF4202BC4E49CA98 ANET55F4D76633104076B891E2DD56F391EC84BF; do
  want="$(curl -sf -H 'Accept: application/json' "$PRODUCER/accounts/$wallet" | json "d['ants_balance'], sorted(d['asset_balances'].items())")"
  for url in "$F1" "$F2" "$F3"; do
    got="$(curl -sf "$url/accounts/$wallet" | json "d['ants_balance'], sorted(d['asset_balances'].items())" 2>/dev/null)"
    [ "$got" = "$want" ] || { fail "$url state for $wallet differs from producer: $got vs $want"; mismatches=$((mismatches + 1)); }
  done
done
[ "$mismatches" = 0 ] && pass "follower account and token balances match the producer"

reports="$(for url in "$F1" "$F2" "$F3"; do curl -sf "$url/node/status" | json "(d['ledger']['native_supply_ants'], d['ledger']['activation_credited_ants'], d['ledger']['legacy_issuance_ants'], d['ledger']['token_ops_authenticated'], d['ledger']['token_ops_unauthenticated_legacy'])"; done | sort -u)"
supply="$(echo "$reports" | head -1 | python3 -c "import sys,ast; print(ast.literal_eval(sys.stdin.read())[0])")"
[ "$(echo "$reports" | wc -l | tr -d ' ')" = 1 ] && pass "ledger reports identical on all followers: $reports" || fail "ledger reports differ: $reports"
echo "$reports" | python3 -c "import sys,ast; s,a,l,ok,bad=ast.literal_eval(sys.stdin.read()); sys.exit(0 if s==a and l==0 and ok>=5 and bad==0 else 1)" \
  && pass "all native ANET comes from sealed activation; every token operation is signed" || fail "unexpected ledger report $reports"

kill "$PID_f2"; sleep 1
node "$ROOT/scripts/devnet/sdk-ops.ts" "$PRODUCER" "$CHAIN" offline >/dev/null || fail "offline-phase operations"
follower f2 "http://127.0.0.1:18081" 18082
converged "$F1" "$F2" "$F3" && pass "restarted follower resumes from its store and catches up" || fail "restart catch-up"

kill "$PID_f1"; sleep 1
node "$ROOT/scripts/devnet/sdk-ops.ts" "$PRODUCER" "$CHAIN" offline >/dev/null || fail "failover-phase operations"
converged "$F2" "$F3" && pass "followers fail over to discovered peers when a peer goes down" || fail "failover"

python3 "$ROOT/scripts/devnet/rogue-peer.py" "$F2" 18091 tamper >"$WORK/rogue-tamper.log" 2>&1 & PIDS="$PIDS $!"
python3 "$ROOT/scripts/devnet/rogue-peer.py" "$F2" 18092 mint >"$WORK/rogue-mint.log" 2>&1 & PIDS="$PIDS $!"
sleep 3
"$NODE" --follow-peer http://127.0.0.1:18091 --follower-store "$WORK/f4" --follow-once >"$WORK/f4.log" 2>&1
grep -q "failed hash validation" "$WORK/f4.log" && pass "tampered block rejected" || fail "tampered block accepted"
"$NODE" --follow-peer http://127.0.0.1:18092 --follower-store "$WORK/f5" --follow-once >"$WORK/f5.log" 2>&1
grep -q "outside sealed mining activation" "$WORK/f5.log" && pass "self-consistent chain that mints ANET rejected" || fail "rogue mint accepted"
start f6 --follow-peer http://127.0.0.1:18092,$F2 --follower-store "$WORK/f6" --rpc-bind 127.0.0.1:18086
converged http://127.0.0.1:18086 && pass "node with one hostile and one honest peer follows the honest chain" || fail "mixed-peer node diverged"

echo "native supply verified: $supply ANTS"
[ "$FAILED" = 0 ] && echo "MULTINODE TEST: ALL PASSED" || echo "MULTINODE TEST: $FAILED FAILED"
exit "$FAILED"
