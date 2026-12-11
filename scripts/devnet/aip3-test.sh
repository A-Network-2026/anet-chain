#!/usr/bin/env bash
# AIP-3 devnet test (docs/aips/aip-3.md): followers derive the fee-recipient
# validator set from the session counts sealed in earlier blocks and the
# chain's bootstrap seats. A producer on a throwaway PostgreSQL with two devnet
# seats (ANET_BOOTSTRAP_VALIDATORS) crosses the AIP-3 height
# (ANET_TEST_AIP3_HEIGHT) live, watched by a follower with AIP-3 and one on the
# old rules. Wallets then reach 1,000 sessions one by one past 21: every block
# must list exactly the set that an independent model of the rule derives
# ($WORK/vset.py), the seats fill in below 21 organic validators and retire at
# 21, and transfers pay their fees to that set. The producer restarts with the
# Web2 database down and still lists it. Finally a self-consistent rogue chain
# that pays a block's fees to a wallet of its choice (rogue-peer.py pay) is
# rejected by a follower with AIP-3 and accepted by a follower on the old rules
# (AIP-3 is a soft fork).
#
# Requirements: cargo, python3, psql, and PostgreSQL server binaries (initdb,
# pg_ctl, postgres) on PATH or in $PG_BIN. DEVNET_OLD_NODE may name an older
# release binary (such as 0.7.1) for the old-rules followers; by default they
# run this build without ANET_TEST_AIP3_HEIGHT.
# Usage: scripts/devnet/aip3-test.sh (DEVNET_KEEP=1 keeps the logs in target/devnet-aip3)
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${DEVNET_WORK:-$ROOT/target/devnet-aip3}"
PGPORT="${DEVNET_PG_PORT:-55438}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18480"
F1="http://127.0.0.1:18481" # AIP-3
F2="http://127.0.0.1:18483" # old rules
ROGUE="http://127.0.0.1:18482"
NODE="$ROOT/target/release/anet-private-mainnet"
OLD_NODE="${DEVNET_OLD_NODE:-$NODE}"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
R=262144 # ANTS recorded per session (0.00262144 ANET)
KEY_P=4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6 # public test key
P=ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C # its wallet: 1,000 sessions and mined coins, pays the fees
S1="$(printf 'ANET%036X' $((0x5EA1)))" S2="$(printf 'ANET%036X' $((0x5EA2)))" # seats, before every other address
ROGUE_WALLET=ANET0BAD0BAD0BAD0BAD0BAD0BAD0BAD0BAD0BAD # no sessions
FAILED=0
PIDS=""
# Scripts only: an interactive user types the password hidden instead.
export ANET_WALLET_PASSWORD="devnet-wallet-password"

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; FAILED=$((FAILED + 1)); }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
head_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['block_count'], d['tip_hash']" 2>/dev/null; }
cli() { "$NODE" "$@" --chain-id "$CHAIN"; }
field() { sed -n "s/^$1: *//p"; } # value of a "Label: value" line of CLI output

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
healthy() { for _ in $(seq 1 30); do curl -sf --max-time 3 "$1/health" >/dev/null && return 0; sleep 1; done; return 1; }
start_producer() { start producer "$NODE" --bootstrap --start-node --bind 127.0.0.1:18480; healthy "$PRODUCER"; }
start_f1() { start f1 "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18481; }
start_f2() { start f2 env -u ANET_TEST_AIP3_HEIGHT "$OLD_NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f2" --rpc-bind 127.0.0.1:18483; }

converged() { # producer has sealed pending work and every follower URL serves the same head
  local want again url ok
  for _ in $(seq 1 30); do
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
confirmed_on() { # node, hash: waits until the CLI reports the transaction confirmed
  for _ in $(seq 1 30); do
    cli tx status "$2" --node "$1" 2>/dev/null | grep -q '^Status: *confirmed' && return 0
    sleep 2
  done
  return 1
}
sessions_on() { curl -sf "$1/accounts/$2" | json "d['sessions']" 2>/dev/null || echo 0; }
add_wallet() { # wallet, sessions: completed sessions without rewards (no mined coins)
  $PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions)
      VALUES ('$1', 0, $2, $2);
    INSERT INTO mining_sessions (user_id, is_completed, reward)
      SELECT id, TRUE, 0 FROM users, generate_series(1, $2) WHERE wallet_address = '$1'" || fail "could not add $1"
}
send_fee() { # P sends 0.01 ANET to W1; the 25,000 ANTS fee goes to the block's miners
  local hash
  hash="$(cli send --from payer --to "$W1" --amount 0.01 --node "$PRODUCER" --wallet-dir "$WORK/wallet" --yes 2>>"$WORK/send.err" | field Transaction)"
  [ ${#hash} = 64 ] && confirmed_on "$F1" "$hash" && converged "$F1" "$F2"
}
vset() { python3 "$WORK/vset.py" "$F1" "$S1,$S2" "${ANET_TEST_AIP3_HEIGHT:-18446744073709551615}"; }
producer_set() { curl -sf "$PRODUCER/network/discovery" | json "','.join(d['eligible_validators'])" 2>/dev/null; }
next_set() { vset | json "','.join(d['next'])"; }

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

# The rule of docs/aips/aip-3.md §2.2, written again from the specification:
# replays a node's blocks and reports every block from the height whose miners
# differ from the set derived from the counts sealed before it.
cat >"$WORK/vset.py" <<'EOF'
import json, re, sys, urllib.request
node, seats, height = sys.argv[1], sys.argv[2].split(","), int(sys.argv[3])
def get(path):
    with urllib.request.urlopen(node + path, timeout=10) as response:
        return json.load(response)
count = get("/sync/head")["block_count"]
blocks = []
while len(blocks) < count:
    start = len(blocks)
    blocks += get(f"/blocks?from={start}&to={min(start + 255, count - 1)}&position=true")
def derive(sealed):
    eligible = sorted((-n, w) for w, n in sealed.items() if n >= 1000 and re.fullmatch("ANET[0-9A-F]{36}", w))
    organic = [w for _, w in eligible if w not in seats]
    return (organic if len(organic) >= 21 else organic + [w for _, w in eligible if w in seats])[:2100]
sealed, active = {}, False
report = {"governed": 0, "wrong": [], "seated": 0, "retired": 0, "fees_seated": 0, "fees_retired": 0, "paid_early": []}
for block in blocks:
    active = active or block["block_height"] >= height
    if active:
        expected = derive(sealed)
        report["governed"] += 1
        if block["miners"] != expected:
            report["wrong"].append(block["block_height"])
        kind = "seated" if any(seat in expected for seat in seats) else "retired"
        report[kind] += 1
        report["fees_" + kind] += block["total_fees_ants"] > 0
        report["paid_early"] += [w for w, a in block["account_state_changes"].items()
                                 if a["sessions"] >= 1000 > sealed.get(w, 0) and w in block["miners"]]
    for wallet, account in block["account_state_changes"].items():
        sealed[wallet] = account["sessions"]
report["next"] = derive(sealed)
print(json.dumps(report))
EOF

# Like mainnet, every transfer pays the fixed 25,000 ANTS network fee. Nodes
# advertise only themselves, so followers stay on this devnet; a devnet reads
# its seats from ANET_BOOTSTRAP_VALIDATORS, on the producer and on followers.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json" \
  ANET_TEST_AMENDMENT_HEIGHT=0 ANET_SEED_NODES="$PRODUCER" ANET_BOOTSTRAP_VALIDATORS="$S1,$S2"

# Old rules: the producer seeds the seats, then P activates. The genesis block
# (one second long) is created first: the seats are seeded as soon as the
# producer starts, and a block sealed before the genesis block's epoch ends
# would overlap it.
"$NODE" --bootstrap >>"$WORK/producer.log" 2>&1 || { echo "could not create the genesis block"; exit 2; }
sleep 3
start_producer || { echo "producer did not start"; exit 2; }
start_f1
$PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions) VALUES ('$P', 1000 * $R, 1000, 1000);
  INSERT INTO mining_sessions (user_id, is_completed, reward)
    SELECT id, TRUE, 0.00262144 FROM users, generate_series(1, 1000) WHERE wallet_address = '$P'"
for _ in $(seq 1 30); do [ "$(sessions_on "$F1" "$P")" = 1000 ] && [ "$(sessions_on "$F1" "$S2")" = 1000 ] && break; sleep 1; done
converged "$F1" && pass "the follower verified the seeded seats and the activation of P under the old rules" \
  || fail "follower did not converge after activation"
[ "$(printf '%s\n' "$KEY_P" | cli wallet restore payer --wallet-dir "$WORK/wallet" 2>/dev/null | field Address)" = "$P" ] \
  || fail "could not restore P's wallet"

# Both nodes restart with the AIP-3 height two blocks ahead; the chain crosses
# it live, sealing wallets W1 to W21 one by one (W1 below the height).
tip="$(curl -sf "$PRODUCER/sync/head" | json "d['tip_height']")"
export ANET_TEST_AIP3_HEIGHT=$((tip + 2))
kill "$PID_producer" "$PID_f1"; sleep 2
start_producer || { echo "producer did not restart"; exit 2; }
start_f1
start_f2
mismatches=0
for k in $(seq 1 21); do
  wallet="$(printf 'ANETA%035X' "$k")" sessions=$((1000 + 10 * (k * 7 % 5)))
  eval "W$k=$wallet"
  add_wallet "$wallet" "$sessions"
  for _ in $(seq 1 30); do [ "$(sessions_on "$F1" "$wallet")" = "$sessions" ] && break; sleep 1; done
  converged "$F1" "$F2" || fail "no convergence after W$k reached $sessions sessions"
  listed="$(producer_set)"
  [ -n "$listed" ] && [ "$listed" = "$(next_set)" ] || { fail "after W$k the producer lists $listed"; mismatches=$((mismatches + 1)); }
  count="$(echo "$listed" | tr ',' '\n' | grep -c .)"
  case $k in
    19) [ "$count" = 22 ] && [ "${listed%,$S1,$S2}" != "$listed" ] \
          && pass "with 20 organic validators the seats fill in, last: 22 validators" || fail "20 organic: $listed" ;;
    20) [ "$count" = 21 ] && ! echo "$listed" | grep -q "$S1\|$S2" \
          && pass "at 21 organic validators the seats retire: 21 validators" || fail "21 organic: $listed" ;;
  esac
  [ "$k" = 10 ] || [ "$k" = 21 ] && { send_fee || fail "transfer after W$k was not confirmed"; }
done
[ "$mismatches" = 0 ] && pass "after each of the 21 wallets the producer's validator list was the set derived from the sealed counts"
report="$(vset)"
echo "$report" | python3 -c "import json,sys; d=json.load(sys.stdin); sys.exit(0 if d['governed'] > 20 and not d['wrong'] else 1)" \
  && pass "every block from height $ANET_TEST_AIP3_HEIGHT lists exactly the derived set: $(echo "$report" | json "d['governed']") blocks" \
  || fail "blocks whose miners differ from the derived set: $report"
echo "$report" | python3 -c "import json,sys; d=json.load(sys.stdin); sys.exit(0 if min(d['fees_seated'], d['fees_retired']) > 0 and not d['paid_early'] else 1)" \
  && pass "fees went to the set with the seats and after they retired; no wallet was paid in the block that sealed its 1,000th session" \
  || fail "fee blocks and early payments: $report"
status="$(curl -sf "$F1/node/status" | json "d['ledger']['aip3_height']") $(curl -sf "$F2/node/status" | json "d['ledger'].get('aip3_height')")"
[ "$status" = "$ANET_TEST_AIP3_HEIGHT None" ] \
  && pass "the AIP-3 follower reports aip3_height $ANET_TEST_AIP3_HEIGHT; the old-rules follower ($("$OLD_NODE" --version)) follows without it" \
  || fail "follower aip3_height: $status"

# The producer restarts with the Web2 database down: no sync, only its blocks.
$PSQL -d anet_devnet -c "ALTER TABLE users RENAME TO users_offline" || fail "could not take the Web2 tables offline"
kill "$PID_producer"; sleep 2
start_producer || fail "producer did not restart without the Web2 database"
sleep 4
listed="$(producer_set)"
grep -q "postgres sync unavailable" "$WORK/producer.log" && [ -n "$listed" ] && [ "$listed" = "$(next_set)" ] \
  && ! echo "$listed" | grep -q "$S1\|$S2" \
  && pass "restarted without the Web2 database, the producer lists the derived set (retired seats stay out)" \
  || fail "after the restart the producer lists $listed"
send_fee && [ "$(vset | json "len(d['wrong'])")" = 0 ] \
  && pass "its next block pays the fee to that set and both followers accept it" || fail "no valid block after the restart"
kill "$PID_producer"
$PSQL -d anet_devnet -c "ALTER TABLE users_offline RENAME TO users" >/dev/null

# A rogue peer serves the chain with the last fee paid to a wallet of its choice.
python3 "$ROOT/scripts/devnet/rogue-peer.py" "$F1" 18482 pay "$ROGUE_WALLET" >"$WORK/rogue.log" 2>&1 & PIDS="$PIDS $!"
for _ in $(seq 1 30); do grep -q serving "$WORK/rogue.log" && break; sleep 1; done
position="$(sed -n 's/.*corrupted position \([0-9]*\).*/\1/p' "$WORK/rogue.log")"
fees="$(curl -sf "$F1/blocks?from=$position&to=$position&position=true" | json "d[0]['total_fees_ants']")"
rogue_tip="$(curl -sf "$ROGUE/sync/head" | json "d['tip_hash']")"
if "$NODE" --follow-peer "$ROGUE" --expect-chain-id "$CHAIN" --follower-store "$WORK/f3" --follow-once >"$WORK/f3.log" 2>&1; then
  fail "an AIP-3 follower accepted the rogue chain"
elif grep -q "breaks the AIP-3 validator set rules.*miner 1 is $ROGUE_WALLET" "$WORK/f3.log"; then
  pass "an AIP-3 follower rejects the block at position $position that pays its $fees ANTS of fees to $ROGUE_WALLET"
else
  fail "the AIP-3 follower failed for another reason: $(tail -2 "$WORK/f3.log")"
fi
env -u ANET_TEST_AIP3_HEIGHT "$OLD_NODE" --follow-peer "$ROGUE" --expect-chain-id "$CHAIN" --follower-store "$WORK/f4" --follow-once \
  >"$WORK/f4.log" 2>&1 && grep -q "$rogue_tip" "$WORK/f4.log" \
  || fail "the old-rules follower did not follow the rogue chain: $(tail -2 "$WORK/f4.log")"
start f4 env -u ANET_TEST_AIP3_HEIGHT "$OLD_NODE" --follow-peer "$ROGUE" --expect-chain-id "$CHAIN" --follower-store "$WORK/f4" \
  --rpc-bind 127.0.0.1:18484
healthy http://127.0.0.1:18484 && [ "$(curl -sf "http://127.0.0.1:18484/accounts/$ROGUE_WALLET" | json "d['ants_balance']")" = "$fees" ] \
  && pass "a follower on the old rules accepts it and credits $ROGUE_WALLET with the $fees ANTS (AIP-3 only adds checks)" \
  || fail "the old-rules follower did not credit the rogue wallet"

[ "$FAILED" = 0 ] && echo "AIP-3 TEST: ALL PASSED" || echo "AIP-3 TEST: $FAILED FAILED"
exit "$FAILED"
