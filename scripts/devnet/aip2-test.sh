#!/usr/bin/env bash
# AIP-2 devnet test (docs/aips/aip-2.md): vesting follows the coins and
# unlocked ANET moves freely. A producer on a throwaway PostgreSQL and one
# follower run with a vesting month of seconds (ANET_TEST_VESTING_MONTH_MS)
# and cross the AIP-2 height (ANET_TEST_AIP2_HEIGHT) live, while
# scripts/devnet/aip2-ops.ts drives the wallets with the TypeScript SDK.
# Finally a rogue producer that ignores AIP-2 seals locked coins to a fresh
# wallet: a follower with AIP-2 rejects that block, and a follower on the old
# rules accepts it (AIP-2 is a soft fork).
#
# DEVNET_AIP4=1 also activates AIP-4 (docs/aips/aip-4.md) at the AIP-2 height
# (ANET_TEST_AIP4_HEIGHT): the producer checks every block before sealing it,
# the remaining DEX, export and portal-lock records are sealed too, each with
# the wallet's signed request, which the follower checks, and a peer serving a
# copy of the chain with 1 ANTS moved between two accounts is rejected by an
# AIP-4 follower and accepted by a follower without it (a soft fork).
#
# DEVNET_AIP5=1 runs the AIP-4 mode and activates AIP-5 (docs/aips/aip-5.md)
# one block after the AIP-2 height (ANET_TEST_AIP5_HEIGHT): until then the HTLC
# routes answer that AIP-5 is not active; then B locks coins still vesting for
# D, who claims them with the secret, and C locks unlocked coins for a fresh
# wallet and refunds them after the expiry height. The follower verifies every
# record and serves the same locks, and a follower without AIP-5 rejects the
# first HTLC record (AIP-5 is not a soft fork).
#
# Requirements: cargo, node >= 22.18, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: scripts/devnet/aip2-test.sh (DEVNET_KEEP=1 keeps the logs in target/devnet-aip2)
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${DEVNET_WORK:-$ROOT/target/devnet-aip2}"
PGPORT="${DEVNET_PG_PORT:-55436}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18380"
F1="http://127.0.0.1:18381"
ROGUE="http://127.0.0.1:18382"
NODE="$ROOT/target/release/anet-private-mainnet"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
R=262144 # ANTS recorded per session (0.00262144 ANET)
A=ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C # 1,000 sessions, mined
B=ANET55F4D76633104076B891E2DD56F391EC84BF # 999 sessions
C=ANETC97F3D380594DB96CB67FF4202BC4E49CA98 # 1,200 sessions, mined
D=ANET3E024279A61F19CC36935094EAA0CAC04CB8 # 1,000 sessions, no mined coins
FAILED=0
PIDS=""
[ "${DEVNET_AIP5:-0}" = 1 ] && DEVNET_AIP4=1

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
start_producer() { start producer --bootstrap --start-node --bind 127.0.0.1:18380; healthy "$PRODUCER"; }
start_follower() { start f1 --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18381; }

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
add_sessions() { # wallet, count: completes sessions and records their rewards, as the backend does
  $PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
      SELECT id, TRUE, 0.00262144 FROM users, generate_series(1, $2) WHERE wallet_address = '$1';
    UPDATE users SET ants_balance = ants_balance + $2 * $R, total_sessions = total_sessions + $2,
      successful_sessions = successful_sessions + $2 WHERE wallet_address = '$1'"
}
ops() { # producer URL, phase of aip2-ops.ts[, label]; counts its FAIL lines, and a crash as one
  node "$ROOT/scripts/devnet/aip2-ops.ts" "$1" "$F1" "$CHAIN" "$WORK/state.json" "$2" "${3:-}" | tee "$WORK/ops-$2.log"
  [ "${PIPESTATUS[0]}" = 0 ] || grep -q '^FAIL' "$WORK/ops-$2.log" || fail "aip2-ops.ts $2 crashed"
  FAILED=$((FAILED + $(grep -c '^FAIL' "$WORK/ops-$2.log")))
}

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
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

# A vesting month of seconds; the fixed network fee applies from block 0, as on
# mainnet. Nodes advertise only themselves, so followers stay on this devnet.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json" \
  ANET_TEST_AMENDMENT_HEIGHT=0 ANET_TEST_VESTING_MONTH_MS="${DEVNET_VESTING_MONTH_MS:-24000}" ANET_BRIDGE_BURN_ENABLED=true \
  ANET_SEED_NODES="$PRODUCER"

# The producer starts from an empty ledger so every credit is sealed on-chain.
start_producer || { echo "producer did not start"; exit 2; }
start_follower
$PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions) VALUES
  ('$A', 1000 * $R, 1000, 1000), ('$B', 999 * $R, 999, 999), ('$C', 1200 * $R, 1200, 1200), ('$D', 0, 1000, 1000)"
$PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
  SELECT u.id, TRUE, CASE WHEN u.ants_balance > 0 THEN 0.00262144 ELSE 0 END FROM users u, generate_series(1, u.successful_sessions)"
for _ in $(seq 1 30); do [ "$(activated "$C")" = $((1200 * R)) ] && break; sleep 1; done
converged && pass "the follower verified the activation of A and C under the old rules" || fail "follower did not converge after activation"

# Both nodes restart with the AIP-2 height two blocks ahead; the chain crosses it live.
tip="$(curl -sf "$PRODUCER/sync/head" | json "d['tip_height']")"
export ANET_TEST_AIP2_HEIGHT=$((tip + 2))
[ "${DEVNET_AIP4:-0}" = 1 ] && export ANET_TEST_AIP4_HEIGHT=$ANET_TEST_AIP2_HEIGHT
[ "${DEVNET_AIP5:-0}" = 1 ] && export ANET_TEST_AIP5_HEIGHT=$((ANET_TEST_AIP2_HEIGHT + 1))
kill "$PID_producer" "$PID_f1"; sleep 2
start_producer || { echo "producer did not restart"; exit 2; }
start_follower
if [ "${DEVNET_AIP5:-0}" = 1 ]; then
  zeros="$(printf '%064d' 0)" hashlock="$(printf 'ab%.0s' $(seq 1 32))"
  auth="{\"wallet\":\"$A\",\"nonce\":1,\"timestamp\":\"2026-12-16T00:00:00Z\",\"chain_id\":\"$CHAIN\",\"payload\":{},\"signature\":\"00\",\"action_hash\":\"00\"}"
  for route in "lock {\"wallet\":\"$A\",\"recipient\":\"$D\",\"amount_ants\":1,\"hashlock\":\"$hashlock\",\"expiry_height\":99,\"auth\":$auth}" \
    "claim {\"id\":\"$zeros\",\"preimage\":\"$zeros\"}" "refund {\"id\":\"$zeros\"}"; do
    answer="$(curl -s -X POST -H 'Content-Type: application/json' -d "${route#* }" "$PRODUCER/htlc/${route%% *}")"
    echo "$answer" | grep -q "AIP-5 (hash time-locked transfers) is not active yet: it activates at block $ANET_TEST_AIP5_HEIGHT" \
      && pass "before block $ANET_TEST_AIP5_HEIGHT POST /htlc/${route%% *} answers that AIP-5 is not active" \
      || fail "POST /htlc/${route%% *} before AIP-5: $answer"
  done
fi
ops "$PRODUCER" activate
ops "$PRODUCER" pre
converged && pass "the follower verified every AIP-2 block" || fail "follower did not converge under AIP-2"
ops "$PRODUCER" compare "before the first tranche"
kill "$PID_producer"; sleep 2
start_producer || fail "producer did not restart"
ops "$PRODUCER" compare "after a producer restart, which rebuilds the installments from the sealed blocks"

# C earns 4 more sessions; the post phase waits for the first tranche to unlock.
add_sessions "$C" 4
ops "$PRODUCER" post
converged && pass "the follower verified the unlocked transfers" || fail "follower did not converge after the first tranche"
ops "$PRODUCER" compare "after the first tranche"

# B's first activation comes after the AIP-2 height, like mainnet's first Genesis Unlock. The genesis
# configuration stays untouched, and a restart replays the sealed blocks to the same state.
genesis_sum="$(shasum -a 256 "$ANET_GENESIS_PATH" | cut -d' ' -f1)"
add_sessions "$B" 1
for _ in $(seq 1 30); do [ "$(activated "$B")" = $((1000 * R)) ] && break; sleep 1; done
[ "$(activated "$B")" = $((1000 * R)) ] && pass "B activated after the AIP-2 height" || fail "B was not activated: $(activated "$B")"
converged || fail "no convergence after B's activation"
[ "$(shasum -a 256 "$ANET_GENESIS_PATH" | cut -d' ' -f1)" = "$genesis_sum" ] \
  && pass "the activation left the genesis configuration untouched" || fail "the genesis configuration was rewritten"
kill "$PID_producer"; sleep 2
start_producer && pass "the producer restarts after an activation past the AIP-2 height" \
  || fail "the producer did not restart after B's activation: $(tail -3 "$WORK/producer.log")"
ops "$PRODUCER" compare "after a restart that follows an activation past the AIP-2 height"
report="$(curl -sf "$F1/node/status" | json "(d['ledger'].get('aip2_height'), d['ledger']['native_supply_ants'] == d['ledger']['activation_credited_ants'], d['ledger']['legacy_issuance_ants'])")"
[ "$report" = "($ANET_TEST_AIP2_HEIGHT, True, 0)" ] \
  && pass "the follower enforces AIP-2 from height $ANET_TEST_AIP2_HEIGHT and all native ANET is sealed activation" \
  || fail "follower ledger report $report"

if [ "${DEVNET_AIP4:-0}" = 1 ]; then
  ops "$PRODUCER" aip4
  converged && pass "the follower attributed every DEX, wrap, unwrap and export record and checked its signed request (AIP-4)" || fail "follower did not converge after the AIP-4 operations"
  ops "$PRODUCER" compare "after the AIP-4 operations"
  aip4="$(curl -sf "$F1/node/status" | json "d['ledger']['aip4_height']")"
  [ "$aip4" = "$ANET_TEST_AIP4_HEIGHT" ] && pass "the follower reports aip4_height $aip4" || fail "follower aip4_height $aip4"
  python3 "$ROOT/scripts/devnet/rogue-peer.py" "$F1" 18383 shift >"$WORK/rogue-shift.log" 2>&1 &
  PIDS="$PIDS $!"
  sleep 3
  shift_tip="$(curl -sf http://127.0.0.1:18383/sync/head | json "d['tip_hash']")"
  if "$NODE" --follow-peer http://127.0.0.1:18383 --expect-chain-id "$CHAIN" --follower-store "$WORK/f4" --follow-once >"$WORK/f4.log" 2>&1; then
    fail "an AIP-4 follower accepted 1 ANTS moved without an operation"
  elif grep -q "breaks the AIP-4 attribution rule" "$WORK/f4.log"; then
    pass "an AIP-4 follower rejects a block that moves 1 ANTS without an operation"
  else
    fail "the AIP-4 follower failed for another reason: $(tail -2 "$WORK/f4.log")"
  fi
  (unset ANET_TEST_AIP2_HEIGHT ANET_TEST_AIP4_HEIGHT; "$NODE" --follow-peer http://127.0.0.1:18383 --expect-chain-id "$CHAIN" --follower-store "$WORK/f5" --follow-once) >"$WORK/f5.log" 2>&1 \
    && grep -q "$shift_tip" "$WORK/f5.log" \
    && pass "a follower without AIP-4 accepts it: AIP-4 only adds checks (soft fork)" \
    || fail "the follower without AIP-4 did not follow the shifted chain: $(tail -2 "$WORK/f5.log")"
fi

if [ "${DEVNET_AIP5:-0}" = 1 ]; then
  ops "$PRODUCER" aip5
  converged && pass "the follower verified every HTLC lock, claim and refund (AIP-5)" || fail "follower did not converge after the AIP-5 operations"
  ops "$PRODUCER" compare "after the AIP-5 operations"
  aip5="$(curl -sf "$F1/node/status" | json "d['ledger']['aip5_height']")"
  [ "$aip5" = "$ANET_TEST_AIP5_HEIGHT" ] && pass "the follower reports aip5_height $aip5" || fail "follower aip5_height $aip5"
  if (unset ANET_TEST_AIP5_HEIGHT; "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f6" --follow-once) >"$WORK/f6.log" 2>&1; then
    fail "a follower without AIP-5 accepted the HTLC records"
  elif grep -q "seals an HTLC record before AIP-5 activates" "$WORK/f6.log"; then
    pass "a follower without AIP-5 rejects the first HTLC record: AIP-5 is not a soft fork"
  else
    fail "the follower without AIP-5 failed for another reason: $(tail -2 "$WORK/f6.log")"
  fi
fi

# A rogue producer on a copy of the chain ignores AIP-2 and, with the old
# session gate disabled, seals A's locked coins to the fresh wallet.
kill "$PID_producer"; sleep 2
$PSQL -d postgres -c "CREATE DATABASE anet_rogue TEMPLATE anet_devnet" || fail "could not copy the chain database"
mkdir -p "$WORK/rogue" && cp "$ANET_GENESIS_PATH" "$WORK/rogue/genesis.json"
(
  unset ANET_TEST_AIP2_HEIGHT
  export DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_rogue" ANET_ALLOW_INELIGIBLE_WALLET_TEST=1 \
    ANET_GENESIS_PATH="$WORK/rogue/genesis.json" ANET_CHAIN_PATH="$WORK/rogue/chain.json" ANET_SEED_NODES="$ROGUE"
  exec "$NODE" --bootstrap --start-node --bind 127.0.0.1:18382
) >>"$WORK/rogue.log" 2>&1 &
PIDS="$PIDS $!"
healthy "$ROGUE" || fail "rogue producer did not start"
ops "$ROGUE" rogue
rogue_tip="$(curl -sf "$ROGUE/sync/head" | json "d['tip_hash']")"
if "$NODE" --follow-peer "$ROGUE" --expect-chain-id "$CHAIN" --follower-store "$WORK/f2" --follow-once >"$WORK/f2.log" 2>&1; then
  fail "an AIP-2 follower accepted the rogue chain"
elif grep -q "breaks the AIP-2 vesting rules.*locked ANTS to" "$WORK/f2.log"; then
  pass "an AIP-2 follower rejects the block that moves locked coins to a fresh wallet"
else
  fail "the AIP-2 follower failed for another reason: $(tail -2 "$WORK/f2.log")"
fi
(unset ANET_TEST_AIP2_HEIGHT; "$NODE" --follow-peer "$ROGUE" --expect-chain-id "$CHAIN" --follower-store "$WORK/f3" --follow-once) >"$WORK/f3.log" 2>&1 \
  && grep -q "$rogue_tip" "$WORK/f3.log" \
  && pass "a follower on the old rules accepts it: AIP-2 only adds checks (soft fork)" \
  || fail "the old-rules follower did not follow the rogue chain: $(tail -2 "$WORK/f3.log")"

[ "$FAILED" = 0 ] && echo "AIP-2 TEST: ALL PASSED" || echo "AIP-2 TEST: $FAILED FAILED"
exit "$FAILED"
