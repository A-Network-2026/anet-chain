#!/usr/bin/env bash
# Regression test for a slow production database (2026-11-13/14): the dashboard
# aggregation outlasts the 8 s request budget, and the Web2 sync scans every
# mining session. Metrics must warm through one detached query, and neither
# job may hold up the shared connection that stores blocks and records
# signed-action nonces. Needs PostgreSQL server binaries on PATH or in $PG_BIN,
# psql on PATH, and Node.js (for the SDK).
#
# Usage: scripts/devnet/slow-db-test.sh [node-binary]
set -u
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
NODE="${1:-$ROOT/target/release/anet-private-mainnet}"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
PGPORT="${DEVNET_PG_PORT:-55433}"
SLOW_S=12 # network_stats: dashboard metrics only
SYNC_S=3  # mining_sessions: Web2 sync, metrics and account lookups
WORK="$(mktemp -d)"
PID=""
cleanup() {
  [ -n "$PID" ] && kill "$PID" 2>/dev/null
  "$PG_BIN/pg_ctl" -D "$WORK/pg" stop -m fast >/dev/null 2>&1
  rm -rf "$WORK"
}
trap cleanup EXIT
[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }

"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
"$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null || exit 2
sleep 2
PSQL="psql -qtA -h 127.0.0.1 -p $PGPORT -U anet"
$PSQL -d postgres -c "CREATE DATABASE anet_devnet" >/dev/null || exit 2
$PSQL -d anet_devnet -f "$ROOT/scripts/devnet/schema.sql" >/dev/null || exit 2
# Columns the dashboard reads, and views slower than the request budgets.
$PSQL -d anet_devnet >/dev/null <<SQL || exit 2
ALTER TABLE users ADD COLUMN email_verified BOOLEAN, ADD COLUMN last_seen_at TIMESTAMPTZ,
  ADD COLUMN is_mining BOOLEAN, ADD COLUMN session_end_time TIMESTAMPTZ,
  ADD COLUMN last_mining_start TIMESTAMPTZ, ADD COLUMN claimed_anet NUMERIC, ADD COLUMN country TEXT;
ALTER TABLE mining_sessions ADD COLUMN status TEXT;
ALTER TABLE mining_sessions RENAME TO mining_sessions_data;
CREATE VIEW mining_sessions AS SELECT d.* FROM mining_sessions_data d, pg_sleep($SYNC_S);
-- One (ineligible) session row, so the sleep in the view is evaluated.
INSERT INTO users (wallet_address, total_sessions, successful_sessions) VALUES ('ANET0000000000000000000000000000000000AA', 1, 1);
INSERT INTO mining_sessions_data (user_id, is_completed, status) VALUES (1, TRUE, 'completed');
CREATE TABLE network_stats_data (total_mined_ants BIGINT, total_anet_distributed NUMERIC, is_mining_active BOOLEAN);
INSERT INTO network_stats_data VALUES (0, 0, TRUE);
CREATE VIEW network_stats AS SELECT d.* FROM network_stats_data d, pg_sleep($SLOW_S);
SQL

export ANET_CHAIN_ID=anet-devnet-1 PGSSLMODE=disable ANET_EXPLORER_DASHBOARD_CACHE_MS=3000 ANET_WEB2_SYNC_SECONDS=1 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/genesis.json" ANET_CHAIN_PATH="$WORK/chain.json"
"$NODE" --bootstrap --start-node --bind 127.0.0.1:18180 >"$WORK/node.log" 2>&1 &
PID=$!
for _ in $(seq 60); do curl -sf -o /dev/null http://127.0.0.1:18180/health && break; sleep 1; done

URL=http://127.0.0.1:18180/stats/investor
FAILED=0
check() { # name, condition-result
  if [ "$2" = 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; FAILED=1; fi
}
probe() { curl -s -o /dev/null -m 30 -w '%{http_code} %{time_total}' "$URL"; }
signed_create() { # a valid signed request from an unfunded wallet: "<status> <seconds>"
  node --input-type=module -e "
import { randomBytes } from 'node:crypto';
import { createTokenRequest } from '$ROOT/sdk/typescript/src/index.ts';
const body = createTokenRequest(randomBytes(32), { symbol: 'ZPROBE', name: 'Probe', decimals: 0, initialSupply: 1, mintable: false }, { chainId: 'anet-devnet-1' });
const t0 = performance.now();
const res = await fetch('http://127.0.0.1:18180/tokens/anrc20/create', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
console.log(res.status, ((performance.now() - t0) / 1000).toFixed(3));"
}

CURLS=""
for i in 1 2 3 4 5; do probe >"$WORK/cold$i" & CURLS="$CURLS $!"; done
sleep 1
codes="" slowest=0
for _ in 1 2 3; do
  read -r c s <<<"$(signed_create)"
  codes="$codes $c" slowest=$(awk "BEGIN{print ($s > $slowest) ? $s : $slowest}")
  sleep 1
done
running=$($PSQL -d anet_devnet -c "SELECT count(*) FROM pg_stat_activity
  WHERE state = 'active' AND query LIKE '%FROM network_stats%' AND pid <> pg_backend_pid()")
wait $CURLS
echo "cold requests: $(cat "$WORK"/cold* | tr '\n' ' ')"
check "at most one aggregation runs at a time (running: $running)" "$([ "$running" -le 1 ] && echo 0 || echo 1)"
check "signed actions are not held up by the background queries (codes:$codes, slowest ${slowest}s)" \
  "$([ "$codes" = " 400 400 400" ] && awk "BEGIN{exit !($slowest < 1)}" && echo 0 || echo 1)"

sleep $((SLOW_S + SYNC_S - 5))
read -r code secs <<<"$(probe)"
check "cache warmed by the detached query: $code in ${secs}s" "$([ "$code" = 200 ] && awk "BEGIN{exit !($secs < 2)}" && echo 0 || echo 1)"

read -r code secs <<<"$(curl -s -o /dev/null -m 30 -w '%{http_code} %{time_total}' http://127.0.0.1:18180/explorer)"
check "explorer home skips the fallback queries once metrics exist: $code in ${secs}s" "$([ "$code" = 200 ] && awk "BEGIN{exit !($secs < 2)}" && echo 0 || echo 1)"

sleep 4
read -r code secs <<<"$(probe)"
check "expired cache is served while it refreshes: $code in ${secs}s" "$([ "$code" = 200 ] && awk "BEGIN{exit !($secs < 2)}" && echo 0 || echo 1)"

exit $FAILED
