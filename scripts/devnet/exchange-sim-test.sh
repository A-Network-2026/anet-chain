#!/usr/bin/env bash
# Exchange simulator run (docs/EXCHANGE_INTEGRATION_KIT.md): a devnet producer
# on a throwaway PostgreSQL, the exchange's own follower, and the phases of
# scripts/devnet/exchange-sim.ts. The follower is stopped during one scan to
# show the exchange fails closed. With WINDOWS_SSH_HOST set, a second computer
# (a Windows node reached over SSH) also verifies the resulting chain.
#
# With "aip2" the devnet crosses its AIP-2 height (docs/aips/aip-2.md) and the
# exchange works as on other chains: a fresh deposit address per customer, a
# hot wallet with no sessions, withdrawals to fresh addresses. Coins still
# vesting are refused by the producer, and a rogue producer's block that
# deposits them is rejected by the exchange's own follower.
#
# Requirements: cargo, node >= 22.18, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: [WINDOWS_SSH_HOST=host] scripts/devnet/exchange-sim-test.sh [aip2]
set -u

MODE="${1:-}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="$(mktemp -d -t anet-exsim)"
PGPORT="${DEVNET_PG_PORT:-55435}"
CHAIN="anet-devnet-1"
PORT=18280
[ "$MODE" = aip2 ] && PORT=18290
PRODUCER="http://127.0.0.1:$PORT"
F1="http://127.0.0.1:$((PORT + 1))"
ROGUE="http://127.0.0.1:$((PORT + 2))"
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
healthy() { for _ in $(seq 1 30); do curl -sf --max-time 3 "$1/health" >/dev/null && return 0; sleep 1; done; return 1; }
start_follower() { start f1 --follow-peer "${1:-$PRODUCER}" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind "127.0.0.1:$((PORT + 1))"; }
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
sim() { # phase; SIM_PRODUCER overrides the producer the exchange broadcasts to
  node "$ROOT/scripts/devnet/exchange-sim.ts" "${SIM_PRODUCER:-$PRODUCER}" "$F1" "$CHAIN" "$WORK/books.json" "$1" | tee "$WORK/sim-$1.log"
  [ "${PIPESTATUS[0]}" = 0 ] || grep -q '^FAIL' "$WORK/sim-$1.log" || echo "FAIL exchange-sim.ts $1 crashed" >>"$WORK/sim-$1.log"
}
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
if [ "$MODE" = aip2 ]; then
  # As on mainnet, the fixed network fee applies (it reads the NFT Identity
  # queue, left empty); a vesting month of seconds; nodes advertise only themselves.
  $PSQL -d anet_devnet -c "CREATE TABLE nft_identity_issuance (id BIGSERIAL PRIMARY KEY, user_id BIGINT NOT NULL,
    owner_wallet TEXT NOT NULL, identity_id TEXT UNIQUE NOT NULL, metadata_hash TEXT NOT NULL, artwork_hash TEXT NOT NULL,
    claim_auth JSONB NOT NULL, status TEXT NOT NULL DEFAULT 'ready', failure_reason TEXT, issued_block_height BIGINT,
    created_at TIMESTAMPTZ DEFAULT NOW(), updated_at TIMESTAMPTZ DEFAULT NOW())" || exit 2
  export ANET_TEST_AMENDMENT_HEIGHT=0 ANET_TEST_VESTING_MONTH_MS="${DEVNET_VESTING_MONTH_MS:-20000}" ANET_SEED_NODES="$PRODUCER"
fi
start producer --bootstrap --start-node --bind "127.0.0.1:$PORT"
healthy "$PRODUCER"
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

if [ "$MODE" = aip2 ]; then
  # Both nodes restart with the AIP-2 height two blocks ahead; the chain crosses it live.
  tip="$(curl -sf "$PRODUCER/sync/head" | json "d['tip_height']")"
  export ANET_TEST_AIP2_HEIGHT=$((tip + 2))
  kill "$PID_producer" "$PID_f1"; sleep 2
  start producer --bootstrap --start-node --bind "127.0.0.1:$PORT"
  healthy "$PRODUCER" || fail "producer did not restart"
  start_follower
  node "$ROOT/scripts/devnet/aip2-ops.ts" "$PRODUCER" "$F1" "$CHAIN" "$WORK/aip2-ops.json" activate | tee "$WORK/sim-activate.log"
  count_fail activate
  converged && pass "the exchange's follower verified the chain across the AIP-2 height" || fail "no convergence across the AIP-2 height"
  sim aip2-pre; count_fail aip2-pre
  sim aip2-deposit; count_fail aip2-deposit
  converged || fail "no convergence after the deposits"
  sim aip2-scan; count_fail aip2-scan
  sim aip2-sweep; count_fail aip2-sweep
  converged || fail "no convergence after the sweeps"
  sim aip2-withdraw; count_fail aip2-withdraw
  converged || fail "no convergence after the withdrawal"
  sim aip2-reconcile; count_fail aip2-reconcile

  # A rogue producer on a copy of the chain ignores AIP-2 and, with the old
  # session gate disabled, deposits C's locked coins to its deposit address.
  kill "$PID_producer"; sleep 2
  verified="$(head_of "$F1")"
  $PSQL -d postgres -c "CREATE DATABASE anet_rogue TEMPLATE anet_devnet" || fail "could not copy the chain database"
  mkdir -p "$WORK/rogue" && cp "$ANET_GENESIS_PATH" "$WORK/rogue/genesis.json"
  (
    unset ANET_TEST_AIP2_HEIGHT
    export DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_rogue" ANET_ALLOW_INELIGIBLE_WALLET_TEST=1 \
      ANET_GENESIS_PATH="$WORK/rogue/genesis.json" ANET_CHAIN_PATH="$WORK/rogue/chain.json" ANET_SEED_NODES="$ROGUE"
    exec "$NODE" --bootstrap --start-node --bind "127.0.0.1:$((PORT + 2))"
  ) >>"$WORK/rogue.log" 2>&1 &
  PIDS="$PIDS $!"
  healthy "$ROGUE" || fail "rogue producer did not start"
  SIM_PRODUCER="$ROGUE" sim aip2-rogue; count_fail aip2-rogue
  kill "$PID_f1"; sleep 1
  start_follower "$ROGUE"
  status=""
  for _ in $(seq 1 30); do
    status="$(curl -sf --max-time 3 "$F1/node/status" | json "d['last_error'] or ''" 2>/dev/null)"
    echo "$status" | grep -q "breaks the AIP-2 vesting rules.*locked ANTS to" && break
    sleep 1
  done
  echo "$status" | grep -q "breaks the AIP-2 vesting rules.*locked ANTS to" && [ "$(head_of "$F1")" = "$verified" ] \
    && pass "the exchange's follower rejects that block and keeps its verified chain, so nothing is credited" \
    || fail "the exchange's follower did not reject the rogue block: '$status', head $(head_of "$F1"), verified $verified"
  [ "$FAILED" = 0 ] && echo "EXCHANGE SIMULATOR (AIP-2): ALL PASSED" || echo "EXCHANGE SIMULATOR (AIP-2): $FAILED FAILED"
  exit "$FAILED"
fi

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
