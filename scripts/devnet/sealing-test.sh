#!/usr/bin/env bash
# Producer sealing devnet test (docs/aips/aip-4.md §3): the two 0.7.2 producer
# bugs, fixed at every height. A producer on a throwaway PostgreSQL is watched
# by a follower of this build and one of an older release (DEVNET_OLD_NODE,
# such as 0.7.1 or 0.7.2), which must both accept every block. V, the only
# wallet with 1,000 sessions and so the only miner, creates an ANRC-20 token
# and mints some to W, a wallet with no sessions, so W has an account. Then:
#  1. A new activation credit of V is pending when V sends its whole balance
#     with it, less the fee. Followers apply a block's transfers before its
#     other records, so the producer seals the credit, and the transfer in the
#     next block (0.7.2 sealed both in one block, which every follower rejects).
#  2. V, holding no activated ANTS any more, mints to W again and earns the
#     25,000 ANTS fee back as its share: its account does not change, but the
#     block lists it (0.7.2 left it out, and every follower credits it 25,000
#     ANTS that no record debits).
# A block seals as soon as its epoch has work, so epochs last 20 s here: a
# block opens one, and V's credit then waits in the producer for the next.
#
# Requirements: cargo, Node.js 22.18+, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# DEVNET_PRODUCER_NODE may name another build for the producer: an older
# release reproduces both bugs (its followers stop).
# Usage: scripts/devnet/sealing-test.sh (DEVNET_KEEP=1 keeps the logs in target/devnet-sealing)
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${DEVNET_WORK:-$ROOT/target/devnet-sealing}"
PGPORT="${DEVNET_PG_PORT:-55439}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18680"
F1="http://127.0.0.1:18681" # this build
F2="http://127.0.0.1:18682" # older release
NODE="$ROOT/target/release/anet-private-mainnet"
PRODUCER_NODE="${DEVNET_PRODUCER_NODE:-$NODE}"
OLD_NODE="${DEVNET_OLD_NODE:-$NODE}"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
EPOCH=20
R=262144 # ANTS recorded per session (0.00262144 ANET)
FEE=25000
KEY_V=4f3edf983ac636a65a842ce7c78d9aa706d3b113bce036f7a4f6f7d6f7f6f7f6 # public test key
V=ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C # its wallet: the only one with 1,000 sessions, so the only miner
W=ANET55F4D76633104076B891E2DD56F391EC84BF # no sessions
FAILED=0
PIDS=""

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; FAILED=$((FAILED + 1)); }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
head_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['block_count'], d['tip_hash']" 2>/dev/null; }
tip() { curl -sf --max-time 3 "$PRODUCER/sync/head" | json "d['tip_height']" 2>/dev/null; }
balance() { curl -sf --max-time 3 "$PRODUCER/accounts/$1" | json "d['ants_balance']" 2>/dev/null || echo 0; }
ops() { node "$ROOT/scripts/devnet/sealing-ops.ts" "$PRODUCER" "$CHAIN" "$KEY_V" "$@" 2>>"$WORK/ops.err"; }
second() { echo $(($(date +%s) % EPOCH)); } # seconds into the current epoch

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
}
healthy() { for _ in $(seq 1 30); do curl -sf --max-time 3 "$1/health" >/dev/null && return 0; sleep 1; done; return 1; }

# The first block a node holds for which the Python expression on b is true:
# "height miners total_fees_ants post-state-of-V", or "none".
find_block() {
  curl -sf "$1/blocks?from=0&to=255&position=true" | python3 -c "
import json, sys
for b in json.load(sys.stdin):
    if $2:
        v = b['account_state_changes'].get('$V')
        print(b['block_height'], ','.join(b['miners']), b['total_fees_ants'],
              'unlisted' if v is None else f\"{v['ants_balance']}/{v['activated_ants']}\")
        break
else:
    print('none')" 2>/dev/null || echo none
}
event() { echo "any(e['event_type'] == '$1' and $2 for e in b['events'])"; }
sealed_on() { # node, expression: waits until a block for which it holds is sealed there
  for _ in $(seq 1 45); do [ "$(find_block "$1" "$2")" != none ] && return 0; sleep 2; done
  return 1
}
caught_up() { # every follower URL serves the producer's head
  local want url ok
  for _ in $(seq 1 30); do
    want="$(head_of "$PRODUCER")" ok=1
    for url in "$@"; do [ -n "$want" ] && [ "$(head_of "$url")" = "$want" ] || ok=0; done
    [ "$ok" = 1 ] && return 0
    sleep 1
  done
  return 1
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
add_wallet() { # wallet, completed sessions, ANTS recorded per session
  $PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions)
      VALUES ('$1', $2 * $3, $2, $2);
    INSERT INTO mining_sessions (user_id, is_completed, reward)
      SELECT id, TRUE, $3 / 100000000.0 FROM users, generate_series(1, $2) WHERE wallet_address = '$1'" || fail "could not add $1"
}

# Like mainnet, every transfer pays the fixed 25,000 ANTS network fee. W has no
# sessions, so the producer runs in its test mode that lets it receive ANET.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=$EPOCH ANET_WEB2_SYNC_SECONDS=2 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json" \
  ANET_TEST_AMENDMENT_HEIGHT=0 ANET_SEED_NODES="$PRODUCER"
"$PRODUCER_NODE" --bootstrap >>"$WORK/producer.log" 2>&1 || { echo "could not create the genesis block"; exit 2; }
# The first block's epoch must start after the genesis block.
sleep $((EPOCH + 1 - $(second)))
start producer env ANET_ALLOW_INELIGIBLE_WALLET_TEST=1 "$PRODUCER_NODE" --bootstrap --start-node --bind 127.0.0.1:18680
healthy "$PRODUCER" || { echo "producer did not start"; exit 2; }
start f1 "$NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18681
start f2 "$OLD_NODE" --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f2" --rpc-bind 127.0.0.1:18682
healthy "$F1" && healthy "$F2" || { echo "followers did not start"; exit 2; }
echo "producer $("$PRODUCER_NODE" --version), followers $("$NODE" --version) and $("$OLD_NODE" --version)"

add_wallet "$V" 1000 "$R"
for _ in $(seq 1 60); do [ "$(balance "$V")" = $((1000 * R)) ] && break; sleep 0.5; done
created="$(ops token SEAL | json "d['symbol']")"
token="$(event TokenTransferred "e['attributes'].get('op') == 'create'")"
[ "$created" = SEAL ] && sealed_on "$F1" "$token" || fail "token creation: '$created'"
minted="$(ops mint SEAL "$W" 1 | json "d['total_supply']")"
first_mint="$(event TokenTransferred "e['attributes'].get('op') == 'mint' and e['attributes']['amount'] == '1'")"
[ "$minted" = 1001 ] && sealed_on "$F1" "$first_mint" && caught_up "$F1" "$F2" \
  && pass "V was credited $((1000 * R)) ANTS, created the ANRC-20 token SEAL and minted 1 to W; both followers accepted" \
  || fail "setup: credit, token '$created', mint '$minted'"

# 1. A block that seals one more session of V, without a reward, early in an
# epoch opens it; the rewards of V's new sessions are then recorded, and the
# credit waits in the producer for the next epoch.
v_sql="FROM users WHERE wallet_address = '$V'"
opened=""
for _ in 1 2 3 4; do
  before="$(tip)"
  $PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward) SELECT id, TRUE, 0 $v_sql;
    UPDATE users SET total_sessions = total_sessions + 1, successful_sessions = successful_sessions + 1 WHERE wallet_address = '$V'"
  for _ in $(seq 1 120); do [ "$(tip)" != "$before" ] && break; sleep 0.25; done
  [ "$(tip)" != "$before" ] && [ "$(second)" -lt 8 ] && { opened="$(tip)"; break; }
done
[ -n "$opened" ] || { fail "could not open an epoch with a block"; exit 1; }
sealed="$(balance "$V")"
$PSQL -d anet_devnet -c "UPDATE mining_sessions SET reward = $R / 100000000.0 WHERE user_id = (SELECT id $v_sql);
  UPDATE users SET ants_balance = $R * total_sessions WHERE wallet_address = '$V'"
for _ in $(seq 1 50); do [ "$(balance "$V")" != "$sealed" ] && break; sleep 0.2; done
pending="$(balance "$V")"
queued="$(ops transfer "$W" $((pending - FEE)) | json "d['transaction_id']")"
if [ "$(tip)" = "$opened" ] && [ ${#queued} = 64 ] && [ "$pending" -gt "$sealed" ]; then
  pass "V sent $((pending - FEE)) ANTS plus the fee: $sealed ANTS sealed and a credit of $((pending - sealed)) still pending (tip $opened)"
else
  fail "the transfer was not queued while the credit was pending: tip $(tip) after $opened, $sealed then $pending ANTS, transaction '$queued'"
fi
transfer="any(t['tx_hash'] == '$queued' for t in b['transactions'])"
credit="$(event SessionActivation "e['attributes'].get('address') == '$V' and b['block_height'] > $opened and e['attributes'].get('credited_ants', '0') != '0'")"
for node in "$F1" "$F2"; do sealed_on "$node" "$transfer" || fail "the transfer was not sealed on $node"; done
credit_block="$(find_block "$F1" "$credit")" transfer_block="$(find_block "$F1" "$transfer")"
if [ "${credit_block%% *}" != none ] && [ "${transfer_block%% *}" = $((${credit_block%% *} + 1)) ] \
  && [ "$(find_block "$F2" "$transfer")" = "$transfer_block" ]; then
  pass "the producer sealed the credit in block ${credit_block%% *} and the transfer only it funds in block ${transfer_block%% *}; both followers accepted both"
else
  fail "credit block '$credit_block', transfer block '$transfer_block'"
fi
grep -q "only a credit of this block funds wait for the next block" "$WORK/producer.log" \
  && pass "the producer logged that the transfer waits for the next block" || fail "no log of the waiting transfer"

# 2. V holds the 25,000 ANTS fee share of its transfer and no activated ANTS.
[ "$(balance "$V")" = "$FEE" ] && [ "${transfer_block##* }" = "$FEE/0" ] \
  && pass "V holds $FEE ANTS, none of them activated, and is the only miner (${transfer_block#* })" \
  || fail "V after its transfer: $(balance "$V") ANTS, block '$transfer_block'"
minted="$(ops mint SEAL "$W" 3 | json "d['total_supply']")"
mint="$(event TokenTransferred "e['attributes'].get('op') == 'mint' and e['attributes']['amount'] == '3'")"
[ "$minted" = 1004 ] && sealed_on "$F1" "$mint" && sealed_on "$F2" "$mint" || fail "the mint was not sealed on both followers: '$minted'"
mint_block="$(find_block "$F1" "$mint")"
[ "$mint_block" = "${mint_block%% *} $V $FEE $FEE/0" ] && [ "$(find_block "$F2" "$mint")" = "$mint_block" ] \
  && pass "the block that seals V's second mint lists V unchanged at $FEE ANTS (its fee share repays its fee); both followers accepted it" \
  || fail "mint block '$mint_block'"
caught_up "$F1" "$F2" && pass "both followers, $("$NODE" --version) and $("$OLD_NODE" --version), serve the producer's head" \
  || fail "the followers did not reach the producer's head $(head_of "$PRODUCER")"

[ "$FAILED" = 0 ] && echo "SEALING TEST: ALL PASSED" || echo "SEALING TEST: $FAILED FAILED"
exit "$FAILED"
