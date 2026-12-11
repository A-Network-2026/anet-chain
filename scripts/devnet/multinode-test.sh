#!/usr/bin/env bash
# Multi-node devnet test: one producer on a throwaway PostgreSQL, three
# independent follower nodes, real signed ANRC-20/native operations through the
# TypeScript SDK, outage/restart/failover, and two hostile peers.
#
# Requirements: cargo, node >= 22.18, python3, psql, and PostgreSQL server
# binaries (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: scripts/devnet/multinode-test.sh (ANET_TEST_AIP4_HEIGHT=0 runs it with
# AIP-4 active, docs/aips/aip-4.md)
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
  ('ANETC97F3D380594DB96CB67FF4202BC4E49CA98', 1200*262144, 1200, 1200),
  ('ANET3E024279A61F19CC36935094EAA0CAC04CB8', 1500*262144, 1500, 1500),
  ('ANET5E55104CA95E55104CA95E55104CA95E5510', 1000*262144 + 3*4882812, 1000, 1000)"
# Release 0.6.3 counts only completed mining_sessions rows, not the account counters,
# so seed one completed session row per counted session, with the reward it recorded.
$PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
  SELECT u.id, TRUE, 0.00262144 FROM users u, generate_series(1, u.successful_sessions)"
# The last wallet's balance also holds 3 launch-rate rewards from sessions the rule does not count.
$PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, status, reward)
  SELECT u.id, TRUE, 'completed_retroactive', 0.04882812 FROM users u, generate_series(1, 3)
  WHERE u.wallet_address = 'ANET5E55104CA95E55104CA95E55104CA95E5510'"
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
credited="$(curl -sf -H 'Accept: application/json' "$PRODUCER/accounts/ANET5E55104CA95E55104CA95E55104CA95E5510" | json "d['total_activated_ants']")"
[ "$credited" = "262144000" ] && pass "activation stops at the rewards recorded on counted sessions; the rest of the balance is not minted" \
  || fail "activation credited $credited ANTS instead of the 262144000 recorded on counted sessions"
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

# .ant names: real signed operations, then every node must agree on every record.
domain_state() { curl -sf "$1/domains/name/$2" | json "(d['owner'], d['resolver'], d['listing'] and (d['listing']['listing_id'], d['listing']['highest_bidder'], d['listing']['highest_bid_ants']))" 2>/dev/null; }
domains_agree() { # label
  local bad=0 want name url
  for name in devnet-gold.ant c-name.ant; do
    want="$(domain_state "$PRODUCER" $name)"
    for url in "$F1" "$F2" "$F3"; do
      [ "$(domain_state "$url" $name)" = "$want" ] || { fail "$url resolves $name as $(domain_state "$url" $name), producer as $want"; bad=1; }
    done
  done
  ops="$(for url in "$F1" "$F2" "$F3"; do curl -sf "$url/node/status" | json "(d['ledger']['domains'], d['ledger']['domain_ops_verified'])"; done | sort -u)"
  [ "$(echo "$ops" | wc -l | tr -d ' ')" = 1 ] || { fail "followers verified different .ant operations: $ops"; bad=1; }
  [ "$bad" = 0 ] && pass "$1: producer and 3 independent followers agree on every .ant record ($ops names, operations verified)"
}
node "$ROOT/scripts/devnet/domain-ops.ts" "$PRODUCER" "$CHAIN" domains || FAILED=$((FAILED + 1))
converged "$F1" "$F2" "$F3" && pass "followers converge after .ant operations" || fail "no convergence after .ant operations"
domains_agree "after registration, transfer, sale and bids"

market() { curl -sf "$PRODUCER/domains/market" | json "d['escrow_ants'], d['open_bids_ants'], [l['listing_id'] for l in d['listings']]" 2>/dev/null; }
before="$(domain_state "$PRODUCER" devnet-gold.ant) $(domain_state "$PRODUCER" c-name.ant) $(market)"
kill "$PID_producer"; sleep 2
start producer --bootstrap --start-node --bind 127.0.0.1:18080
for _ in $(seq 1 30); do curl -sf --max-time 3 "$PRODUCER/health" >/dev/null && break; sleep 2; done
after="$(domain_state "$PRODUCER" devnet-gold.ant) $(domain_state "$PRODUCER" c-name.ant) $(market)"
[ -n "$before" ] && [ "$after" = "$before" ] && pass "restarted producer rebuilds identical .ant state and escrow from sealed blocks" \
  || fail "producer .ant state changed across restart: $after vs $before"

if [ "${DEVNET_SETTLE_AUCTION:-0}" = 1 ]; then
  echo "waiting for the 1-hour devnet auction to end before settling it"
  node "$ROOT/scripts/devnet/domain-ops.ts" "$PRODUCER" "$CHAIN" settle || FAILED=$((FAILED + 1))
  converged "$F1" "$F2" "$F3" && pass "followers converge after the auction settles" || fail "no convergence after settlement"
  domains_agree "after auction settlement"
fi

kill "$PID_f2"; sleep 1
node "$ROOT/scripts/devnet/sdk-ops.ts" "$PRODUCER" "$CHAIN" offline >/dev/null || fail "offline-phase operations"
follower f2 "http://127.0.0.1:18081" 18082
converged "$F1" "$F2" "$F3" && pass "restarted follower resumes from its store and catches up" || fail "restart catch-up"

kill "$PID_f1"; sleep 1
node "$ROOT/scripts/devnet/sdk-ops.ts" "$PRODUCER" "$CHAIN" offline >/dev/null || fail "failover-phase operations"
converged "$F2" "$F3" && pass "followers fail over to discovered peers when a peer goes down" || fail "failover"

# v4.9 amendment: every node restarts with a published activation height a few
# blocks ahead, then the chain crosses it live
# (docs/AMENDMENT_v4.9_NETWORK_FEE_AND_NFT_IDENTITY.md).
tip="$(curl -sf "$PRODUCER/sync/head" | json "d['tip_height']")"
export ANET_TEST_AMENDMENT_HEIGHT=$((tip + 6))
kill "$PID_producer" "$PID_f2" "$PID_f3"; sleep 2
start producer --bootstrap --start-node --bind 127.0.0.1:18080
for _ in $(seq 1 30); do curl -sf --max-time 3 "$PRODUCER/health" >/dev/null && break; sleep 2; done
follower f2 "$PRODUCER" 18082
follower f3 "http://127.0.0.1:18082" 18083
$PSQL -d anet_devnet -c "CREATE TABLE nft_identity_issuance (id BIGSERIAL PRIMARY KEY, user_id BIGINT NOT NULL,
  owner_wallet TEXT NOT NULL, identity_id TEXT UNIQUE NOT NULL, metadata_hash TEXT NOT NULL, artwork_hash TEXT NOT NULL,
  claim_auth JSONB NOT NULL, status TEXT NOT NULL DEFAULT 'ready', failure_reason TEXT, issued_block_height BIGINT,
  created_at TIMESTAMPTZ DEFAULT NOW(), updated_at TIMESTAMPTZ DEFAULT NOW())"
node "$ROOT/scripts/devnet/amendment-ops.ts" "$PRODUCER" "$CHAIN" pre || FAILED=$((FAILED + 1))
node "$ROOT/scripts/devnet/amendment-ops.ts" "$PRODUCER" "$CHAIN" fees || FAILED=$((FAILED + 1))

queue_claim() { # claim JSON from amendment-ops.ts → queued row, prints its identity id
  local id owner claim
  id="$(echo "$1" | json "d['identity_id']")"
  owner="$(echo "$1" | json "d['owner']")"
  claim="$(echo "$1" | json "json.dumps(d['claim'])")"
  echo "INSERT INTO nft_identity_issuance (user_id, owner_wallet, identity_id, metadata_hash, artwork_hash, claim_auth)
        VALUES (1, :'owner', :'id', repeat('ab', 32), repeat('cd', 32), (:'claim')::jsonb)" \
    | $PSQL -d anet_devnet -v owner="$owner" -v id="$id" -v claim="$claim" >/dev/null
  echo "$id"
}
nft_status() { curl -sf "$1/identity/nft/id/$2" | json "d['status']" 2>/dev/null; }
genuine="$(queue_claim "$(node "$ROOT/scripts/devnet/amendment-ops.ts" "$PRODUCER" "$CHAIN" claim)")"
forged="$(queue_claim "$(node "$ROOT/scripts/devnet/amendment-ops.ts" "$PRODUCER" "$CHAIN" forged-claim)")"
for _ in $(seq 1 30); do [ "$(nft_status "$PRODUCER" "$genuine")" = sealed ] && break; sleep 2; done
[ "$(nft_status "$PRODUCER" "$genuine")" = sealed ] && pass "a 999-session wallet with no ANET receives its NFT Identity record, fee-free" \
  || fail "NFT Identity $genuine was not sealed"
unreadable="ANID-00000000000000000BAD"
echo "INSERT INTO nft_identity_issuance (user_id, owner_wallet, identity_id, metadata_hash, artwork_hash, claim_auth)
      VALUES (1, 'ANET55F4D76633104076B891E2DD56F391EC84BF', :'id', repeat('ab', 32), repeat('cd', 32),
              '{\"timestamp\": \"2026-02-30T24:00:00.000Z\"}'::jsonb)" | $PSQL -d anet_devnet -v id="$unreadable" >/dev/null
for _ in $(seq 1 15); do [ "$(nft_status "$PRODUCER" "$unreadable")" = rejected ] && break; sleep 2; done
[ "$(nft_status "$PRODUCER" "$unreadable")" = rejected ] && pass "an unreadable queued claim is rejected visibly instead of blocking the queue" \
  || fail "unreadable claim $unreadable was not rejected"
for _ in $(seq 1 15); do [ "$(nft_status "$PRODUCER" "$forged")" = rejected ] && break; sleep 2; done
[ "$(nft_status "$PRODUCER" "$forged")" = rejected ] && pass "a claim not signed by its owner is refused" || fail "forged claim $forged was not refused"
converged "$F2" "$F3" && pass "followers converge across the amendment height" || fail "no convergence after the amendment"
owner_view() { curl -sf "$1/identity/nft/owner/ANET55F4D76633104076B891E2DD56F391EC84BF" | json "d['identity_id'], d['status'], d['block_height']" 2>/dev/null; }
want="$(owner_view "$PRODUCER")"
[ -n "$want" ] && [ "$(owner_view "$F2")" = "$want" ] && [ "$(owner_view "$F3")" = "$want" ] \
  && pass "followers serve the same NFT Identity record from their own verified ledger: $want" || fail "NFT Identity views differ: $want"
reports="$(for url in "$F2" "$F3"; do curl -sf "$url/node/status" | json "(d['ledger']['native_supply_ants'], d['ledger']['network_fees_ants'], d['ledger']['nft_identities'])"; done | sort -u)"
[ "$(echo "$reports" | wc -l | tr -d ' ')" = 1 ] \
  && echo "$reports" | python3 -c "import sys,ast; s,f,n=ast.literal_eval(sys.stdin.read()); sys.exit(0 if (s,f,n)==($supply,25000,1) else 1)" \
  && pass "followers verified the 25,000 ANTS action fee record, 1 NFT Identity and unchanged native supply" \
  || fail "amendment ledger reports $reports (supply before: $supply)"

# Creator NFTs (docs/CREATOR_NFT_SPEC.md): every node restarts with an activation
# height a few blocks ahead, then the chain crosses it live. C (1,200 sessions)
# receives an NFT Identity first, so C can publish.
tip="$(curl -sf "$PRODUCER/sync/head" | json "d['tip_height']")"
export ANET_TEST_CREATOR_NFT_HEIGHT=$((tip + 6))
kill "$PID_producer" "$PID_f2" "$PID_f3"; sleep 2
start producer --bootstrap --start-node --bind 127.0.0.1:18080
for _ in $(seq 1 30); do curl -sf --max-time 3 "$PRODUCER/health" >/dev/null && break; sleep 2; done
follower f2 "$PRODUCER" 18082
follower f3 "http://127.0.0.1:18082" 18083
creator="$(queue_claim "$(node "$ROOT/scripts/devnet/creator-nft-ops.ts" "$PRODUCER" "$CHAIN" claim)")"
node "$ROOT/scripts/devnet/creator-nft-ops.ts" "$PRODUCER" "$CHAIN" pre || FAILED=$((FAILED + 1))
for _ in $(seq 1 30); do [ "$(nft_status "$PRODUCER" "$creator")" = sealed ] && break; sleep 2; done
[ "$(nft_status "$PRODUCER" "$creator")" = sealed ] && pass "the creator's NFT Identity is sealed" || fail "NFT Identity $creator was not sealed"
node "$ROOT/scripts/devnet/creator-nft-ops.ts" "$PRODUCER" "$CHAIN" market >"$WORK/cnft.log" || FAILED=$((FAILED + 1))
grep -E "^(PASS|FAIL)" "$WORK/cnft.log"
cnft="$(tail -1 "$WORK/cnft.log")"
converged "$F2" "$F3" && pass "followers converge across the Creator NFT activation" || fail "no convergence after the Creator NFT activation"
cnft_view() { curl -sf "$1/creator-nft/token/$cnft" | json "d['owner'], d['creator'], d['sales_count'], d['last_sale_ants']" 2>/dev/null; }
want="$(cnft_view "$PRODUCER")"
[ -n "$want" ] && [ "$(cnft_view "$F2")" = "$want" ] && [ "$(cnft_view "$F3")" = "$want" ] \
  && pass "followers serve the same Creator NFT from their own verified ledger: $want" || fail "Creator NFT views differ: $want"
reports="$(for url in "$F2" "$F3"; do curl -sf "$url/node/status" | json "(d['ledger']['native_supply_ants'], d['ledger']['creator_nfts'], d['ledger']['creator_nft_ops_verified'])"; done | sort -u)"
[ "$(echo "$reports" | wc -l | tr -d ' ')" = 1 ] \
  && echo "$reports" | python3 -c "import sys,ast; s,n,o=ast.literal_eval(sys.stdin.read()); sys.exit(0 if (s,n,o)==($supply,1,7) else 1)" \
  && pass "followers verified 7 Creator NFT operations, 1 token and unchanged native supply" \
  || fail "Creator NFT ledger reports $reports (supply: $supply)"

python3 "$ROOT/scripts/devnet/rogue-peer.py" "$F2" 18091 tamper >"$WORK/rogue-tamper.log" 2>&1 & PIDS="$PIDS $!"
python3 "$ROOT/scripts/devnet/rogue-peer.py" "$F2" 18092 mint >"$WORK/rogue-mint.log" 2>&1 & PIDS="$PIDS $!"
sleep 3
"$NODE" --follow-peer http://127.0.0.1:18091 --expect-chain-id "$CHAIN" --follower-store "$WORK/f4" --follow-once >"$WORK/f4.log" 2>&1
grep -q "failed hash validation" "$WORK/f4.log" && pass "tampered block rejected" || fail "tampered block accepted"
"$NODE" --follow-peer http://127.0.0.1:18092 --expect-chain-id "$CHAIN" --follower-store "$WORK/f5" --follow-once >"$WORK/f5.log" 2>&1
grep -qE "outside sealed mining activation|breaks the AIP-4 attribution rule" "$WORK/f5.log" && pass "self-consistent chain that mints ANET rejected" || fail "rogue mint accepted"
start f6 --follow-peer http://127.0.0.1:18092,$F2 --expect-chain-id "$CHAIN" --follower-store "$WORK/f6" --rpc-bind 127.0.0.1:18086
converged http://127.0.0.1:18086 && pass "node with one hostile and one honest peer follows the honest chain" || fail "mixed-peer node diverged"

# Rebuild a second producer from a downloaded history, as after losing the server.
ARCHIVE="$WORK/archive"; mkdir -p "$ARCHIVE" "$WORK/restored"
curl -sf "$PRODUCER/sync/head" >"$ARCHIVE/head.json"
count="$(json "d['block_count']" <"$ARCHIVE/head.json")"
for from in $(seq 0 256 $((count - 1))); do
  to=$((from + 255)); [ "$to" -lt "$count" ] || to=$((count - 1))
  curl -sf "$PRODUCER/blocks?from=$from&to=$to&position=true" >"$ARCHIVE/page-$(printf %06d "$from").json"
done
cp "$ANET_GENESIS_PATH" "$WORK/restored/genesis.json"
$PSQL -d postgres -c "CREATE DATABASE anet_restored"
export DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_restored" \
  ANET_GENESIS_PATH="$WORK/restored/genesis.json" ANET_CHAIN_PATH="$WORK/restored/chain.json"
"$NODE" --restore-from "$ARCHIVE" >"$WORK/restore.log" 2>&1 && pass "restore verified and wrote $count blocks" \
  || fail "restore failed: $(tail -1 "$WORK/restore.log")"
if "$NODE" --restore-from "$ARCHIVE" >"$WORK/restore2.log" 2>&1; then fail "restore overwrote a database that holds a chain"
elif grep -q "needs an empty database" "$WORK/restore2.log"; then pass "restore refuses a database that already holds a chain"
else fail "second restore failed unexpectedly: $(tail -1 "$WORK/restore2.log")"; fi
start restored --bootstrap --start-node --bind 127.0.0.1:18087
for _ in $(seq 1 30); do curl -sf --max-time 3 http://127.0.0.1:18087/health >/dev/null && break; sleep 2; done
[ "$(head_of http://127.0.0.1:18087)" = "$(json "d['block_count'], d['tip_hash']" <"$ARCHIVE/head.json")" ] \
  && pass "producer rebuilt from the downloaded history serves the same chain" \
  || fail "restored producer serves $(head_of http://127.0.0.1:18087), the history ends at $(json "d['block_count'], d['tip_hash']" <"$ARCHIVE/head.json")"
kill "$PID_restored"

echo "native supply verified: $supply ANTS"
[ "$FAILED" = 0 ] && echo "MULTINODE TEST: ALL PASSED" || echo "MULTINODE TEST: $FAILED FAILED"
exit "$FAILED"
