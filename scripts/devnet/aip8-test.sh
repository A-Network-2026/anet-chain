#!/usr/bin/env bash
# AIP-8 devnet test (docs/aips/aip-8.md): retired bootstrap seats and native
# burns. A producer on a throwaway PostgreSQL with two devnet bootstrap seats
# (ANET_BOOTSTRAP_VALIDATORS), a payout wallet (ANET_TEST_AIP8_PAYOUT) and the
# first seat's owner wallet (ANET_TEST_AIP8_MOVES; the second seat is burned),
# a follower of this build (F1) and a follower of the previous release (F0)
# cross AIP-2, AIP-3, AIP-4 and AIP-5 live in mainnet order, then AIP-8 at a
# devnet height H8 (ANET_TEST_AIP8_HEIGHT; mainnet ignores these settings).
# scripts/devnet/aip8-ops.ts drives the wallets with the TypeScript SDK:
# - fee shares (R1): blocks H8-2 and H8-1 pay each seat its share (H8-1's fee
#   is paid with coins still vesting, so both seats hold vesting coins);
#   blocks H8 and later pay both seats' shares to the payout wallet, with the
#   seats still in `miners` and at 1,000 sealed sessions;
# - the seat retirement (R2): block H8 starts with one SeatRetired record per
#   seat: the first seat's whole balance moved to its owner's wallet with its
#   unlock dates, the second's burned, coins still vesting included; no other
#   block retires a seat; burned_ants rises by the burned seat's balance only;
# - native burns (R3): refused for block H8-2; accepted for unlocked ANET;
#   refused for coins still vesting, above the balance, for a replayed signed
#   request and for 0 ANTS, without charging a fee;
# - supply (R5): issued and remaining capacity never change with a burn;
#   GET /burns lists every burn (newest first) and sums to /supply's
#   burned_ants; the producer's /supply and /burns equal the follower's;
# - a wallet without sessions wraps and unwraps WANET (AIP-7), nothing issued;
# - AnetScan shows the burn records and the supply section;
# - nodes: F1 agrees with the producer on every balance; F0 stops at block
#   H8-1 and keeps serving; a fresh follower of this build verifies the whole
#   chain; followers without the AIP-8 settings, or with another disposition
#   of the seats, reject block H8; the producer restarts after H8 and keeps
#   paying the seats' shares to the payout wallet.
#
# DEVNET_OLD_NODE names the previous release binary for F0 (such as ANET Core
# 0.10.0 or 0.10.1); by default F0 runs this build without the AIP-8 settings.
# Requirements: cargo, node >= 22.18, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN; the SDK's
# dependencies installed (npm ci in sdk/typescript).
# Usage: scripts/devnet/aip8-test.sh (DEVNET_KEEP=1 keeps the logs in target/devnet-aip8)
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${DEVNET_WORK:-$ROOT/target/devnet-aip8}"
PGPORT="${DEVNET_PG_PORT:-55448}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18680"
F1="http://127.0.0.1:18681" # this build, AIP-8 at H8
F0="http://127.0.0.1:18682" # the previous release
NODE="$ROOT/target/release/anet-private-mainnet"
OLD_NODE="${DEVNET_OLD_NODE:-$NODE}"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
R=262144 # ANTS recorded per session (0.00262144 ANET)
A=ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C # 1,000 sessions, activated for the burns: its coins still vest
C=ANETC97F3D380594DB96CB67FF4202BC4E49CA98 # 4,000 sessions, activated first: pays the fees, burns unlocked ANET
D=ANET3E024279A61F19CC36935094EAA0CAC04CB8 # 1,000 sessions, no mined coins
L=ANET42BD97D0A859A07529C11F77CCE5B76E0065 # 1,000 sessions, activated before H8: pays block H8-1's fee with coins still vesting
P=ANET03A7E40395613E2399AFEEC5E8456345E145 # the payout wallet (public test key 5a5edf98…), no sessions
M=ANET55F4D76633104076B891E2DD56F391EC84BF # the first seat's owner wallet (public test key 1c3edf98…), no sessions
S1="$(printf 'ANET%036X' $((0x5EA1)))" S2="$(printf 'ANET%036X' $((0x5EA2)))" # the seats; S2 also has mined coins
FAILED=0
PASSED=0
PIDS=""

pass() { echo "PASS $*"; PASSED=$((PASSED + 1)); }
fail() { echo "FAIL $*"; FAILED=$((FAILED + 1)); }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
head_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['block_count'], d['tip_hash']" 2>/dev/null; }
tip_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['tip_height']" 2>/dev/null; }

cleanup() {
  for pid in $PIDS; do kill "$pid" 2>/dev/null; done
  "$PG_BIN/pg_ctl" -D "$WORK/pg" stop -m fast >/dev/null 2>&1
  [ "${DEVNET_KEEP:-0}" = 1 ] && echo "logs kept in $WORK" || rm -rf "$WORK"
}
trap cleanup EXIT

start() { # name, binary, args...
  local name=$1; shift
  ANET_VERIFY_INTERVAL_SECONDS=2 "$@" >>"$WORK/$name.log" 2>&1 &
  PIDS="$PIDS $!"
  eval "PID_$name=$!"
}
healthy() { for _ in $(seq 1 60); do curl -sf --max-time 3 "$1/health" >/dev/null && return 0; sleep 1; done; return 1; }
start_producer() { start producer "$NODE" --bootstrap --start-node --bind 127.0.0.1:18680; healthy "$PRODUCER"; }
start_f1() { start f1 "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18681; }
start_f0() {
  start f0 env -u ANET_TEST_AIP8_HEIGHT -u ANET_TEST_AIP8_PAYOUT -u ANET_TEST_AIP8_MOVES "$OLD_NODE" --follow-peer "$PRODUCER" \
    --expect-chain-id "$CHAIN" --follower-store "$WORK/f0" --rpc-bind 127.0.0.1:18682
}
converged() { # the producer is idle and every follower URL serves its head
  local want again url ok
  for _ in $(seq 1 40); do
    want="$(head_of "$PRODUCER")"
    sleep 2.5
    again="$(head_of "$PRODUCER")"
    [ -n "$want" ] && [ "$want" = "$again" ] || continue
    ok=1
    for url in "$@"; do [ "$(head_of "$url")" = "$want" ] || ok=0; done
    [ "$ok" = 1 ] && return 0
  done
  return 1
}
activated() { curl -sf -H 'Accept: application/json' "$PRODUCER/accounts/$1" | json "d.get('total_activated_ants', 0)" 2>/dev/null || echo 0; }
add_user() { # wallet, sessions, mined (1/0): completed sessions and their rewards, as the backend records them
  $PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions)
      VALUES ('$1', $3 * $2 * $R, $2, $2);
    INSERT INTO mining_sessions (user_id, is_completed, reward)
      SELECT u.id, TRUE, CASE WHEN $3 = 1 THEN 0.00262144 ELSE 0 END FROM users u, generate_series(1, $2) WHERE u.wallet_address = '$1'"
}
await_activation() { # wallet, ANTS
  for _ in $(seq 1 60); do [ "$(activated "$1")" = "$2" ] && return 0; sleep 1; done
  return 1
}
ops() { # phase[, arg]: runs aip8-ops.ts against the producer and F1, counting its PASS and FAIL lines
  node "$ROOT/scripts/devnet/aip8-ops.ts" "$PRODUCER" "$F1" "$CHAIN" "$WORK/state.json" "$1" "${2:-}" 2>&1 \
    | grep -v ExperimentalWarning | tee "$WORK/ops-$1.log"
  [ "${PIPESTATUS[0]}" = 0 ] || grep -q '^FAIL' "$WORK/ops-$1.log" || fail "aip8-ops.ts $1 crashed"
  PASSED=$((PASSED + $(grep -c '^PASS' "$WORK/ops-$1.log")))
  FAILED=$((FAILED + $(grep -c '^FAIL' "$WORK/ops-$1.log")))
}

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
[ -d "$ROOT/sdk/typescript/node_modules/@noble" ] || { echo "run npm ci in sdk/typescript first"; exit 2; }
(cd "$ROOT" && cargo build --release -q) || exit 2
rm -rf "$WORK" && mkdir -p "$WORK" || exit 2
"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
"$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null || exit 2
sleep 2
PSQL="psql -q -h 127.0.0.1 -p $PGPORT -U anet"
$PSQL -d postgres -c "CREATE DATABASE anet_devnet" && $PSQL -d anet_devnet -f "$ROOT/scripts/devnet/schema.sql" || exit 2
# The NFT Identity queue the v4.9 amendment reads (left empty).
$PSQL -d anet_devnet -c "CREATE TABLE nft_identity_issuance (id BIGSERIAL PRIMARY KEY, user_id BIGINT NOT NULL,
  owner_wallet TEXT NOT NULL, identity_id TEXT UNIQUE NOT NULL, metadata_hash TEXT NOT NULL, artwork_hash TEXT NOT NULL,
  claim_auth JSONB NOT NULL, status TEXT NOT NULL DEFAULT 'ready', failure_reason TEXT, issued_block_height BIGINT,
  created_at TIMESTAMPTZ DEFAULT NOW(), updated_at TIMESTAMPTZ DEFAULT NOW())" || exit 2
echo "INFO producer and F1: $("$NODE" --version) ($(git -C "$ROOT" rev-parse --short HEAD)$(git -C "$ROOT" diff --quiet || echo '+changes'))"
echo "INFO F0: $("$OLD_NODE" --version) ($OLD_NODE, sha256 $(shasum -a 256 "$OLD_NODE" | cut -c1-16)…)"

# The fixed network fee from block 0 and a vesting month of seconds; nodes
# advertise only themselves, so followers stay on this devnet. Every node of a
# devnet reads the seats, and the AIP-8 settings, from its environment.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json" \
  ANET_TEST_AMENDMENT_HEIGHT=0 ANET_TEST_VESTING_MONTH_MS="${DEVNET_VESTING_MONTH_MS:-36000}" \
  ANET_SESSION_COMMIT_SECONDS=100000 ANET_SEED_NODES="$PRODUCER" ANET_BOOTSTRAP_VALIDATORS="$S1,$S2" \
  ANET_TEST_AIP8_PAYOUT="$P" ANET_TEST_AIP8_MOVES="$S1=$M"
unset ANET_TEST_AIP2_HEIGHT ANET_TEST_AIP3_HEIGHT ANET_TEST_AIP4_HEIGHT ANET_TEST_AIP5_HEIGHT ANET_TEST_AIP8_HEIGHT

start_producer || { echo "producer did not start"; exit 2; }
start_f1
start_f0
add_user "$C" 4000 1
add_user "$D" 1000 0
await_activation "$C" $((4000 * R)) && pass "C activated (4,000 sessions)" || fail "C not activated: $(activated "$C")"
converged "$F1" "$F0" && pass "both followers verified the activation under the old rules" || fail "followers did not converge after activation"

# AIP-2 to AIP-5 activate live, in mainnet order (48,000 < 53,000 < 58,000 < 60,000).
tip="$(tip_of "$PRODUCER")"
export ANET_TEST_AIP2_HEIGHT=$((tip + 2)) ANET_TEST_AIP3_HEIGHT=$((tip + 3)) ANET_TEST_AIP4_HEIGHT=$((tip + 4)) \
  ANET_TEST_AIP5_HEIGHT=$((tip + 5))
kill "$PID_producer" "$PID_f1" "$PID_f0"; sleep 3
start_producer || { echo "producer did not restart"; exit 2; }
start_f1
start_f0
ops cross $((ANET_TEST_AIP5_HEIGHT + 1))
converged "$F1" "$F0" && pass "both followers verified the blocks across AIP-2, AIP-3, AIP-4 and AIP-5" \
  || fail "followers did not converge across AIP-2 to AIP-5"
ops fund

# The second seat earns mined coins that still vest at H8, like mainnet's ANETE53B….
add_user "$S2" 1000 1
await_activation "$S2" $((1000 * R)) && pass "seat S2 activated: its coins vest" || fail "S2 not activated: $(activated "$S2")"
converged "$F1" "$F0" || fail "no convergence after S2's activation"
# L's coins still vest at H8-1, when it pays a fee with them.
add_user "$L" 1000 1
await_activation "$L" $((1000 * R)) && pass "L activated: its coins vest" || fail "L not activated: $(activated "$L")"
converged "$F1" "$F0" || fail "no convergence after L's activation"

# AIP-8 a few blocks ahead. The producer and F1 restart with the setting; F0,
# which predates AIP-8, keeps running.
tip="$(tip_of "$PRODUCER")"
export ANET_TEST_AIP8_HEIGHT=$((tip + 8))
H8=$ANET_TEST_AIP8_HEIGHT
echo "INFO AIP-8 devnet height H8 = $H8 (producer tip $tip); payout wallet $P; seats $S1 (moved to $M) $S2 (burned)"
kill "$PID_producer" "$PID_f1"; sleep 3
start_producer || { echo "producer did not restart"; exit 2; }
start_f1
healthy "$F1" || fail "F1 did not restart"
ops boundary "$H8"
converged "$F1" && pass "F1 verified every block from H8" || fail "F1 did not converge after H8"
ops compare "after block H8"

# Native burns, with a wallet whose coins all still vest.
add_user "$A" 1000 1
await_activation "$A" $((1000 * R)) && pass "A activated: all its coins vest" || fail "A not activated: $(activated "$A")"
converged "$F1" || fail "no convergence after A's activation"
ops burns
ops compare "after the burns"
ops unwrap
ops explorer "$H8"

# The follower of the previous release stopped cleanly at H8.
ops old "$F0"
grep -q "block at position $H8 rejected" "$WORK/f0.log" && kill -0 "$PID_f0" 2>/dev/null \
  && pass "F0 logs the rejection of block $H8 and is still running" || fail "F0: $(grep -i 'rejected\|error' "$WORK/f0.log" | tail -2)"

# Fresh followers judge block H8 by their settings.
final_tip="$(curl -sf "$PRODUCER/sync/head" | json "d['tip_hash']")"
"$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f-new" --follow-once >"$WORK/f-new.log" 2>&1 \
  && grep -q "$final_tip" "$WORK/f-new.log" \
  && pass "a fresh follower of this build with AIP-8 at H8 verifies the whole devnet chain from genesis" \
  || fail "fresh follower: $(tail -2 "$WORK/f-new.log")"
if (unset ANET_TEST_AIP8_HEIGHT; "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f-none" --follow-once) >"$WORK/f-none.log" 2>&1; then
  fail "a follower without the AIP-8 settings accepted block $H8"
elif grep -q "block $H8 seals a seat retirement before AIP-8 activates" "$WORK/f-none.log"; then
  pass "a follower without the AIP-8 settings stops at block $H8 (not a soft fork: every node upgrades before H8)"
else
  fail "the follower without AIP-8 failed for another reason: $(grep -i error "$WORK/f-none.log" | tail -2)"
fi
if (unset ANET_TEST_AIP8_MOVES; "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f-burn" --follow-once) >"$WORK/f-burn.log" 2>&1; then
  fail "a follower that burns both seats accepted block $H8"
elif grep -q "block $H8 retires the bootstrap seats: its record 1 must retire $S1, which holds .* burning them" "$WORK/f-burn.log"; then
  pass "a follower whose table burns both seats rejects block $H8 (followers require each seat's compiled disposition)"
else
  fail "the follower that burns both seats failed for another reason: $(grep -i error "$WORK/f-burn.log" | tail -2)"
fi

# The producer restarts after H8 (replaying the retirement) and keeps paying the payout wallet.
kill "$PID_producer"; sleep 3
start_producer && pass "the producer restarts after H8: its startup replay checks the seat retirement" \
  || fail "the producer did not restart after H8: $(tail -3 "$WORK/producer.log")"
ops fees "after the producer restart"
converged "$F1" && pass "F1 verified the blocks after the restart" || fail "F1 did not converge after the restart"
ops compare "at the end"

echo "AIP-8 TEST: $PASSED passed, $FAILED failed"
exit "$FAILED"
