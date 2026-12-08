#!/usr/bin/env bash
# Exchange simulator run (docs/EXCHANGE_INTEGRATION_KIT.md): a devnet producer
# on a throwaway PostgreSQL, the exchange's own follower, and the phases of
# scripts/devnet/exchange-sim.ts. The follower is stopped during one scan to
# show the exchange fails closed. With WINDOWS_SSH_HOST set, a second computer
# (a Windows node reached over SSH) also verifies the resulting chain.
#
# Requirements: cargo, node >= 22.18, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: [WINDOWS_SSH_HOST=host] scripts/devnet/exchange-sim-test.sh
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="$(mktemp -d -t anet-exsim)"
PGPORT="${DEVNET_PG_PORT:-55435}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18280"
F1="http://127.0.0.1:18281"
NODE="$ROOT/target/release/anet-private-mainnet"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
R=262144
FAILED=0
PIDS=""

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; FAILED=$((FAILED + 1)); }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
head_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['block_count'], d['tip_hash']" 2>/dev/null; }

cleanup() {
  for pid in $PIDS; do kill "$pid" 2>/dev/null; done
  "$PG_BIN/pg_ctl" -D "$WORK/pg" stop -m fast >/dev/null 2>&1
  [ "${DEVNET_KEEP:-0}" = 1 ] && echo "logs kept in $WORK" || rm -rf "$WORK"
}
trap cleanup EXIT

start() { # name, args...
  local name=$1; shift
  ANET_VERIFY_INTERVAL_SECONDS=2 "$NODE" "$@" >>"$WORK/$name.log" 2>&1 &
  PIDS="$PIDS $!"
  eval "PID_$name=$!"
}
start_follower() { start f1 --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18281; }
converged() {
  local want again
  for _ in $(seq 1 30); do
    want="$(head_of "$PRODUCER")"
    sleep 2.5
    again="$(head_of "$PRODUCER")"
    [ -n "$want" ] && [ "$want" = "$again" ] && [ "$(head_of "$F1")" = "$want" ] && return 0
  done
  return 1
}
sim() { node "$ROOT/scripts/devnet/exchange-sim.ts" "$PRODUCER" "$F1" "$CHAIN" "$WORK/books.json" "$1" | tee "$WORK/sim-$1.log"; }
count_fail() { FAILED=$((FAILED + $(grep -c '^FAIL' "$WORK/sim-$1.log"))); }
activated() { curl -sf -H 'Accept: application/json' "$PRODUCER/accounts/$1" | json "d['total_activated_ants']" 2>/dev/null || echo 0; }

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
(cd "$ROOT" && cargo build --release -q) || exit 2
"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
"$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null || exit 2
sleep 2
PSQL="psql -q -h 127.0.0.1 -p $PGPORT -U anet"
$PSQL -d postgres -c "CREATE DATABASE anet_devnet" && $PSQL -d anet_devnet -f "$ROOT/scripts/devnet/schema.sql" || exit 2

export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json"
start producer --bootstrap --start-node --bind 127.0.0.1:18280
for _ in $(seq 1 30); do curl -sf --max-time 3 "$PRODUCER/health" >/dev/null && break; sleep 1; done
start_follower
$PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions) VALUES
  ('ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C', 1000 * $R, 1000, 1000),
  ('ANET55F4D76633104076B891E2DD56F391EC84BF', 999 * $R, 999, 999),
  ('ANETC97F3D380594DB96CB67FF4202BC4E49CA98', 1200 * $R, 1200, 1200),
  ('ANET3E024279A61F19CC36935094EAA0CAC04CB8', 1500 * $R, 1500, 1500)"
$PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
  SELECT u.id, TRUE, 0.00262144 FROM users u, generate_series(1, u.successful_sessions)"
for _ in $(seq 1 30); do [ "$(activated ANET3E024279A61F19CC36935094EAA0CAC04CB8)" = $((1500 * R)) ] && break; sleep 1; done
converged && pass "the exchange's follower verified the activation of the three eligible wallets" || fail "follower did not converge after activation"

sim setup; count_fail setup
converged || fail "no convergence after deposits"
kill "$PID_f1"; sleep 1
sim scan | grep -q '^SCAN-FAILED-CLOSED' && pass "with its follower down the exchange credits nothing (fails closed)" || fail "scan did not fail closed"
start_follower
converged || fail "follower did not catch up after its outage"
sim scan | grep -q '^SCANNED credits=3 ' && pass "after recovery the follower's verified blocks credit all 3 deposits" || fail "expected 3 credits: $(cat "$WORK/sim-scan.log")"
sim scan | grep -q '^SCANNED credits=0 ' && pass "scanning again credits nothing twice" || fail "duplicate credits: $(cat "$WORK/sim-scan.log")"
sim withdraw; count_fail withdraw
before="$(sed -n 's/^C_BEFORE //p' "$WORK/sim-withdraw.log")"
converged || fail "no convergence after the withdrawal"
after="$(curl -sf "$F1/accounts/ANETC97F3D380594DB96CB67FF4202BC4E49CA98" | json "d['ants_balance']")"
extra=$((after - before - 100000000)) # C is a validator seat too: it may also receive a share of the block's fee
[ -n "$before" ] && [ "$extra" -ge 0 ] && [ "$extra" -lt 1000 ] \
  && pass "the customer's wallet received 1 ANET (plus a $extra ANTS validator fee share), verified by the follower" \
  || fail "customer balance $after, expected $before + 100000000 plus at most a fee share"
sim scan >/dev/null
sim reconcile; count_fail reconcile

if [ -n "${WINDOWS_SSH_HOST:-}" ]; then
  ssh -N -o ExitOnForwardFailure=yes -R 18380:127.0.0.1:18280 "$WINDOWS_SSH_HOST" </dev/null & PIDS="$PIDS $!"
  sleep 5
  remote="$(ssh "$WINDOWS_SSH_HOST" 'powershell -NoProfile -NonInteractive -Command -' <<'EOF' | tr -d '\r'
Remove-Item -Recurse -Force E:\anet\devnet-exsim -ErrorAction SilentlyContinue
$out = & E:\anet\node\bin\anet-node.exe --follow-peer http://127.0.0.1:18380 --expect-chain-id anet-devnet-1 --follower-store E:\anet\devnet-exsim --follow-once 2>&1 | Out-String
Remove-Item -Recurse -Force E:\anet\devnet-exsim -ErrorAction SilentlyContinue
$out.Substring([Math]::Max(0, $out.Length - 400))
EOF
)"
  echo "$remote" | python3 -c "import re,sys; sys.stdout.write(re.sub(r'\x1b\[[0-9;]*m', '', sys.stdin.read()))" >"$WORK/windows.log"
  remote="$(grep -oE 'block_count=[0-9]+ tip=[0-9a-f]{64}' "$WORK/windows.log" | tail -1)"
  want="$(curl -sf "$F1/sync/head" | json "'block_count=%d tip=%s' % (d['block_count'], d['tip_hash'])")"
  [ -n "$remote" ] && [ "$remote" = "$want" ] && pass "a second computer ($WINDOWS_SSH_HOST) independently verified the same chain: $remote" \
    || fail "second computer reports '$remote', the exchange's follower '$want': $(tail -3 "$WORK/windows.log")"
fi

[ "$FAILED" = 0 ] && echo "EXCHANGE SIMULATOR: ALL PASSED" || echo "EXCHANGE SIMULATOR: $FAILED FAILED"
exit "$FAILED"
