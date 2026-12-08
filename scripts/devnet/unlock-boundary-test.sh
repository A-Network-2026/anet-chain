#!/usr/bin/env bash
# Genesis Unlock boundary test (whitepaper 5.7 and 5.9): one producer on a
# throwaway PostgreSQL and one follower. A wallet activates at exactly 1,000
# credited sessions and never below; banned and deleted accounts and flagged
# sessions never count; crossing the threshold live, repeated syncs, a
# database outage and a producer restart leave every wallet credited exactly
# once, and the follower verifies every credit from the sealed blocks.
#
# Requirements: cargo, python3, psql, and PostgreSQL server binaries (initdb,
# pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: scripts/devnet/unlock-boundary-test.sh
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="$(mktemp -d -t anet-unlock)"
PGPORT="${DEVNET_PG_PORT:-55434}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18180"
F1="http://127.0.0.1:18181"
NODE="$ROOT/target/release/anet-private-mainnet"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
R=262144 # ANTS recorded per session (0.00262144 ANET)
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
start_producer() {
  start producer --bootstrap --start-node --bind 127.0.0.1:18180
  for _ in $(seq 1 30); do curl -sf --max-time 3 "$PRODUCER/health" >/dev/null && return 0; sleep 1; done
  return 1
}
start_follower() { start f1 --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18181; }
pg_start() { "$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null; }

converged() { # producer has sealed pending work and the follower serves the same head
  local want again
  for _ in $(seq 1 30); do
    want="$(head_of "$PRODUCER")"
    sleep 2.5
    again="$(head_of "$PRODUCER")"
    [ -n "$want" ] && [ "$want" = "$again" ] && [ "$(head_of "$F1")" = "$want" ] && return 0
  done
  return 1
}

activated() { curl -sf -H 'Accept: application/json' "$PRODUCER/accounts/$1" | json "d['total_activated_ants']" 2>/dev/null || echo 0; }
expect() { # wallet, expected total_activated_ants, label: waits up to ~30 s for the producer to agree
  local got
  for _ in $(seq 1 20); do got="$(activated "$1")"; [ "$got" = "$2" ] && break; sleep 1.5; done
  [ "$got" = "$2" ] && pass "$3" || fail "$3: $1 has $got ANTS activated, expected $2"
}
add_sessions() { # wallet, count: completes sessions and records their rewards, as the backend does
  $PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
      SELECT id, TRUE, 0.00262144 FROM users, generate_series(1, $2) WHERE wallet_address = '$1';
    UPDATE users SET ants_balance = ants_balance + $2 * $R, total_sessions = total_sessions + $2,
      successful_sessions = successful_sessions + $2 WHERE wallet_address = '$1'"
}
receipts() { # SessionActivation receipts sealed in the chain served by $1
  python3 - "$1" <<'PY'
import json, sys, urllib.request
url = sys.argv[1]
get = lambda path: json.load(urllib.request.urlopen(urllib.request.Request(url + path, headers={"Accept": "application/json"})))
count = get("/sync/head")["block_count"]
total = 0
for start in range(0, count, 256):
    page = get(f"/blocks?from={start}&to={min(start + 255, count - 1)}&position=true")
    total += sum(1 for block in page for e in block.get("events") or [] if e.get("event_type") == "SessionActivation")
print(total)
PY
}
snapshot() { for w in $ALL; do printf '%s=%s ' "$w" "$(activated "$w")"; done; }

W998=ANET099809980998099809980998099809980998
W999=ANET099909990999099909990999099909990999
W1000=ANET100010001000100010001000100010001000
W1001=ANET100110011001100110011001100110011001
WBAN=ANETBA00BA00BA00BA00BA00BA00BA00BA00BA00
WDEL=ANETDE00DE00DE00DE00DE00DE00DE00DE00DE00
WFLAG=ANETF1A6F1A6F1A6F1A6F1A6F1A6F1A6F1A6F1A6
ALL="$W998 $W999 $W1000 $W1001 $WBAN $WDEL $WFLAG"

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
(cd "$ROOT" && cargo build --release -q) || exit 2
"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
pg_start || exit 2
sleep 2
PSQL="psql -q -h 127.0.0.1 -p $PGPORT -U anet"
$PSQL -d postgres -c "CREATE DATABASE anet_devnet" && $PSQL -d anet_devnet -f "$ROOT/scripts/devnet/schema.sql" || exit 2
# Columns and table the dashboard metrics behind /stats/investor read (activation does not use them).
$PSQL -d anet_devnet -c "ALTER TABLE users ADD COLUMN email_verified BOOLEAN, ADD COLUMN last_seen_at TIMESTAMPTZ,
    ADD COLUMN is_mining BOOLEAN, ADD COLUMN session_end_time TIMESTAMPTZ, ADD COLUMN last_mining_start TIMESTAMPTZ,
    ADD COLUMN claimed_anet NUMERIC, ADD COLUMN country TEXT;
  CREATE TABLE network_stats (total_mined_ants BIGINT, total_anet_distributed NUMERIC, is_mining_active BOOLEAN);
  INSERT INTO network_stats VALUES (0, 0, TRUE)" || exit 2

# The producer starts from an empty ledger so every credit is sealed on-chain.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json"
start_producer || { echo "producer did not start"; exit 2; }
start_follower

$PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions, is_banned, is_deleted) VALUES
  ('$W998', 998 * $R, 998, 998, false, false), ('$W999', 999 * $R, 999, 999, false, false),
  ('$W1000', 1000 * $R, 1000, 1000, false, false), ('$W1001', 1001 * $R, 1001, 1001, false, false),
  ('$WBAN', 1000 * $R, 1000, 1000, true, false), ('$WDEL', 1000 * $R, 1000, 1000, false, true),
  ('$WFLAG', 1000 * $R, 1000, 1000, false, false)"
$PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
  SELECT u.id, TRUE, 0.00262144 FROM users u, generate_series(1, u.successful_sessions)"
$PSQL -d anet_devnet -c "UPDATE mining_sessions SET is_flagged = true WHERE id = (SELECT MIN(ms.id) FROM mining_sessions ms
  JOIN users u ON u.id = ms.user_id WHERE u.wallet_address = '$WFLAG')"

expect "$W1000" $((1000 * R)) "1,000 credited sessions activate the recorded rewards"
expect "$W1001" $((1001 * R)) "1,001 credited sessions activate the recorded rewards"
for case in "$W998:998 sessions" "$W999:999 sessions" "$WBAN:a banned account" "$WDEL:a deleted account" \
  "$WFLAG:1,000 sessions with one flagged (999 counted)"; do
  [ "$(activated "${case%%:*}")" = 0 ] && pass "${case#*:} do not activate" || fail "${case#*:} activated $(activated "${case%%:*}") ANTS"
done

# The follower is offline while one wallet crosses 1,000 live and another earns one more session.
kill "$PID_f1"; sleep 1
add_sessions "$W999" 1
add_sessions "$W1001" 1
expect "$W999" $((1000 * R)) "a wallet crossing 1,000 sessions live activates once"
expect "$W1001" $((1002 * R)) "one more session after activation credits exactly one more reward"
start_follower
converged && pass "a follower that was offline catches up with the activation blocks it missed" || fail "follower did not catch up"

before="$(snapshot)"; sealed="$(receipts "$PRODUCER")"
sleep 12 # four more Web2 syncs with nothing new
[ "$(snapshot)" = "$before" ] && [ "$(receipts "$PRODUCER")" = "$sealed" ] \
  && pass "repeated syncs with nothing new credit nothing and seal no receipt ($sealed receipts)" \
  || fail "idle syncs changed activation: $(snapshot) vs $before; receipts $(receipts "$PRODUCER") vs $sealed"

"$PG_BIN/pg_ctl" -D "$WORK/pg" stop -m fast >/dev/null
sleep 10 # syncs fail while the database is down
pg_start; sleep 3
[ "$(snapshot)" = "$before" ] && pass "a database outage changes no activation" || fail "activation changed during the outage: $(snapshot)"
add_sessions "$W999" 1
expect "$W999" $((1001 * R)) "after the database returns, a new session is credited exactly once"
for _ in $(seq 1 20); do [ "$(receipts "$PRODUCER")" -gt "$sealed" ] && break; sleep 1.5; done
[ "$(receipts "$PRODUCER")" -gt "$sealed" ] && pass "the producer reconnects to its database and seals the new credit into a block" \
  || fail "the producer did not seal a block after the database outage: $(grep -c 'block production skipped' "$WORK/producer.log") production failures logged"

converged || true
before="$(snapshot)"; sealed="$(receipts "$PRODUCER")"
kill "$PID_producer"; sleep 2
start_producer || fail "producer did not restart"
sleep 12
[ "$(snapshot)" = "$before" ] && [ "$(receipts "$PRODUCER")" = "$sealed" ] \
  && pass "a restarted producer rebuilds every activation from sealed blocks and credits nothing twice" \
  || fail "restart changed activation: $(snapshot) vs $before; receipts $(receipts "$PRODUCER") vs $sealed"

total=$(((1001 + 1000 + 1002) * R))
converged && pass "follower agrees with the producer after the restart" || fail "follower diverged after the restart"
report="$(curl -sf "$F1/node/status" | json "(d['ledger']['native_supply_ants'], d['ledger']['activation_credited_ants'], d['ledger']['legacy_issuance_ants'])")"
[ "$report" = "($total, $total, 0)" ] \
  && pass "the follower verified $total ANTS of activation from the blocks, and native supply equals it" \
  || fail "follower ledger report $report, expected ($total, $total, 0)"
[ "$(receipts "$F1")" = "$(receipts "$PRODUCER")" ] && pass "the follower holds the same $(receipts "$F1") activation receipts" \
  || fail "receipts differ: follower $(receipts "$F1"), producer $(receipts "$PRODUCER")"
investor="$(curl -sf -H 'Accept: application/json' "$PRODUCER/stats/investor" | json "d['native_supply_ants']")"
[ "$investor" = "$total" ] && pass "the producer's /stats/investor native_supply_ants matches the follower ($investor)" \
  || fail "/stats/investor native_supply_ants is '$investor', the follower verified $total"

[ "$FAILED" = 0 ] && echo "UNLOCK BOUNDARY TEST: ALL PASSED" || echo "UNLOCK BOUNDARY TEST: $FAILED FAILED"
exit "$FAILED"
