#!/usr/bin/env bash
# Command-line wallet devnet test (docs/CLI_WALLET.md): a producer on a
# throwaway PostgreSQL and one follower, driven only through the wallet
# commands of the node binary. The follower plays the user's own node: the
# wallet reads only from it and refuses the producer or a node that is down. Wallet A is created with the CLI and funded the
# way the backend credits mining; a copy restored from A's recovery phrase in
# another wallet directory ("another computer") sends ANET and the follower
# verifies the settlement; a transfer signed offline in one directory is
# broadcast from another; the network refuses a duplicate, a wrong chain id
# and an overdraft.
#
# Requirements: cargo, python3, psql, and PostgreSQL server binaries
# (initdb, pg_ctl, postgres) on PATH or in $PG_BIN.
# Usage: scripts/devnet/cli-wallet-test.sh (DEVNET_KEEP=1 keeps the logs in target/devnet-cli-wallet)
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${DEVNET_WORK:-$ROOT/target/devnet-cli-wallet}"
PGPORT="${DEVNET_PG_PORT:-55442}"
CHAIN="anet-devnet-1"
PRODUCER="http://127.0.0.1:18580"
F1="http://127.0.0.1:18581"
NODE="$ROOT/target/release/anet-private-mainnet"
PG_BIN="${PG_BIN:-$(dirname "$(command -v postgres 2>/dev/null || echo /missing/postgres)")}"
R=262144 # ANTS recorded per session (0.00262144 ANET)
FEE=25000
PC1="$WORK/pc1" PC2="$WORK/pc2" PC3="$WORK/pc3" # wallet directories of three "computers"
FAILED=0
PIDS=""
# Scripts only: an interactive user types the password hidden instead.
export ANET_WALLET_PASSWORD="devnet-wallet-password"

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; FAILED=$((FAILED + 1)); }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
head_of() { curl -sf --max-time 3 "$1/sync/head" | json "d['block_count'], d['tip_hash']" 2>/dev/null; }
cli() { "$NODE" "$@" --chain-id "$CHAIN" --producer "$PRODUCER"; }
field() { sed -n "s/^$1: *//p"; } # value of a "Label: value" line of CLI output
balance_on() { curl -sf "$1/accounts/$2" | json "d['ants_balance']" 2>/dev/null || echo 0; }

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
confirmed_on() { # node, hash[, sender]: waits until the CLI reports the transaction confirmed
  for _ in $(seq 1 30); do
    cli tx status "$2" --node "$1" ${3:+--from "$3"} 2>/dev/null | grep -q '^Status: *confirmed' && return 0
    sleep 2
  done
  return 1
}
refused() { # expected message (extended regex), command...: the command fails and says why
  local expected=$1 out; shift
  out="$("$@" 2>&1 </dev/null)" && { echo "    unexpectedly succeeded: $out"; return 1; }
  echo "$out" | grep -qE "$expected" || { echo "    $(echo "$out" | tail -2 | tr '\n' ' ')"; return 1; }
}

[ -x "$PG_BIN/initdb" ] && [ -x "$PG_BIN/postgres" ] || { echo "PostgreSQL server binaries not found; set PG_BIN"; exit 2; }
(cd "$ROOT" && cargo build --release -q) || exit 2
rm -rf "$WORK" && mkdir -p "$WORK" || exit 2
"$PG_BIN/initdb" -D "$WORK/pg" -U anet --auth=trust >/dev/null || exit 2
"$PG_BIN/pg_ctl" -D "$WORK/pg" -o "-p $PGPORT -k $WORK -c listen_addresses=127.0.0.1" -l "$WORK/pg.log" start >/dev/null || exit 2
sleep 2
PSQL="psql -q -h 127.0.0.1 -p $PGPORT -U anet"
$PSQL -d postgres -c "CREATE DATABASE anet_devnet" && $PSQL -d anet_devnet -f "$ROOT/scripts/devnet/schema.sql" || exit 2

# Like mainnet, every transfer pays the fixed 25,000 ANTS network fee from the first block.
export ANET_CHAIN_ID="$CHAIN" PGSSLMODE=disable ANET_EPOCH_SECONDS=2 ANET_WEB2_SYNC_SECONDS=3 ANET_TEST_AMENDMENT_HEIGHT=0 \
  DATABASE_URL="host=127.0.0.1 port=$PGPORT user=anet dbname=anet_devnet" \
  ANET_GENESIS_PATH="$WORK/producer/genesis.json" ANET_CHAIN_PATH="$WORK/producer/chain.json"
start producer --bootstrap --start-node --bind 127.0.0.1:18580
healthy "$PRODUCER" || { echo "producer did not start: $(tail -3 "$WORK/producer.log")"; exit 2; }
start f1 --follow-peer "$PRODUCER" --expect-chain-id "$CHAIN" --follower-store "$WORK/f1" --rpc-bind 127.0.0.1:18581

# Wallet A on computer 1, recipient B on computer 3.
A="$(cli wallet new alice --wallet-dir "$PC1" </dev/null 2>/dev/null | field Address)"
B="$(cli wallet new bob --wallet-dir "$PC3" </dev/null 2>/dev/null | field Address)"
[[ "$A" =~ ^ANET[0-9A-F]{36}$ && "$B" =~ ^ANET[0-9A-F]{36}$ ]] && pass "wallet new created A=$A and B=$B" || fail "wallet new: '$A' '$B'"
mode="$(python3 -c 'import os,sys; print(oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$PC1/alice.json")"
[ "$mode" = 0o600 ] && pass "the keystore file is readable only by its owner ($mode)" || fail "keystore mode $mode"
SECRET="$(cli wallet export alice --show-secret --yes --wallet-dir "$PC1" 2>/dev/null)"
[ "$(echo "$SECRET" | wc -w | tr -d ' ')" = 12 ] && ! grep -qF "$SECRET" "$PC1/alice.json" \
  && pass "wallet export shows a 12-word recovery phrase that the keystore holds only encrypted" || fail "export or keystore contents"

# Fund A and B the way the backend credits mining: 1,000 completed sessions each.
$PSQL -d anet_devnet -c "INSERT INTO users (wallet_address, ants_balance, total_sessions, successful_sessions) VALUES
  ('$A', 1000 * $R, 1000, 1000), ('$B', 1000 * $R, 1000, 1000)"
$PSQL -d anet_devnet -c "INSERT INTO mining_sessions (user_id, is_completed, reward)
  SELECT u.id, TRUE, 0.00262144 FROM users u, generate_series(1, u.successful_sessions)"
for _ in $(seq 1 30); do [ "$(activated "$A")" = $((1000 * R)) ] && [ "$(activated "$B")" = $((1000 * R)) ] && break; sleep 1; done
converged && pass "the follower verified the activation of A and B" || fail "no convergence after activation"
cli balance alice --node "$F1" --wallet-dir "$PC1" >"$WORK/balance-f1.out" 2>&1
grep -q "^Total: *2.62144000 ANET (262,144,000 ANTS)" "$WORK/balance-f1.out" \
  && pass "balance through the follower: $(field Total <"$WORK/balance-f1.out")" || fail "follower balance: $(cat "$WORK/balance-f1.out")"
[ "$(field 'Next nonce' <"$WORK/balance-f1.out")" = 1 ] && grep -q '^Spendable: *2.62119000 ANET' "$WORK/balance-f1.out" \
  && grep -q "^Verified: *by your node $F1" "$WORK/balance-f1.out" \
  && pass "balance: verified by your node, with the spendable amount after the fee and the next nonce from the producer" \
  || fail "balance details: $(cat "$WORK/balance-f1.out")"
refused "not a node that verifies blocks" cli balance "$A" --node "$PRODUCER" \
  && pass "the wallet refuses to read balances from the producer instead of your own node" || fail "balance through the producer"
refused "none answers" cli balance "$A" --node http://127.0.0.1:9 \
  && pass "the wallet refuses to work while your own node is not running" || fail "balance with no node"
out="$("$NODE" balance "$A" --chain-id "$CHAIN" --node "$F1" --producer http://127.0.0.1:9 2>&1)" \
  && echo "$out" | grep -q "^Total: *2.62144000 ANET" && echo "$out" | grep -q "did not answer on chain $CHAIN" && ! echo "$out" | grep -q "^Next nonce" \
  && pass "with the producer down, balance still shows what your node verified and says what is unknown" || fail "balance without producer: $out"

# Computer 2 restores A from the phrase alone.
restored="$(printf '%s\n' "$SECRET" | cli wallet restore alice --wallet-dir "$PC2" 2>/dev/null | field Address)"
[ "$restored" = "$A" ] && pass "restored from the 12-word phrase alone in another wallet directory: same address" \
  || fail "restored $restored instead of $A"
capital="$(printf '%s' "$SECRET" | awk '{ $1 = toupper(substr($1, 1, 1)) substr($1, 2); print }')"
out="$(printf '%s\n' "$capital" | cli wallet restore capital --wallet-dir "$PC2" 2>&1)" && fail "a capitalised phrase was restored without a choice" \
  || { echo "$out" | grep -q "standard form: $A" && echo "$out" | grep -q "as typed: " \
    && pass "a phrase typed with a capital shows both addresses and asks which one" || fail "capital phrase: $out"; }
[ "$(printf '%s\n' "$capital" | cli wallet restore capital --standard --wallet-dir "$PC2" 2>/dev/null | field Address)" = "$A" ] \
  && pass "--standard restores the standard form, which is A" || fail "--standard did not restore A"
refused "single word" sh -c "printf 'legal\\n' | '$NODE' wallet restore one --wallet-dir '$PC2' --chain-id '$CHAIN'" \
  && pass "a one-word secret (the first line of a pasted phrase) is refused" || fail "a one-word secret was restored"

# Computer 2 sends from the restored copy; the follower verifies the settlement.
a_before="$(balance_on "$F1" "$A")" b_before="$(balance_on "$F1" "$B")"
cli send --from alice --to "$B" --amount 1.25 --memo "cli devnet" --node "$F1" --wallet-dir "$PC2" --yes \
  >"$WORK/send.out" 2>"$WORK/send.err"
HASH="$(field Transaction <"$WORK/send.out")"
grep -q "Chain id:  $CHAIN" "$WORK/send.err" && grep -q "Fee:       0.00025000 ANET (25,000 ANTS)" "$WORK/send.err" \
  && grep -q "Nonce:     1" "$WORK/send.err" && grep -q "To:        $B" "$WORK/send.err" && [ ${#HASH} = 64 ] \
  && grep -q -- "tx status $HASH --from $A --chain-id $CHAIN --node $F1 --producer $PRODUCER" "$WORK/send.err" \
  && pass "send showed recipient, amount, fee, nonce and chain id, the producer accepted $HASH, and the check command keeps the chain, node and producer" \
  || fail "send: $(cat "$WORK/send.out" "$WORK/send.err")"
[ "$(json "d['tx_hash']" <"$PC2/sent/$HASH.json" 2>/dev/null)" = "$HASH" ] \
  && pass "send saved the signed transfer before broadcasting it, for a safe resend" || fail "no saved copy of the sent transfer"
confirmed_on "$F1" "$HASH" && pass "tx status on the follower: confirmed in a block it verified itself" || fail "transfer not confirmed on the follower"
converged || fail "no convergence after the transfer"
a_paid=$((a_before - $(balance_on "$F1" "$A"))) b_got=$(($(balance_on "$F1" "$B") - b_before))
# A and B are validator seats too, so each may also get back a share of the block's fee.
[ "$b_got" -ge 125000000 ] && [ "$b_got" -lt $((125000000 + FEE)) ] && [ "$a_paid" -gt 125000000 ] && [ "$a_paid" -le $((125000000 + FEE)) ] \
  && pass "settled on the follower: B received 1.25 ANET (+$((b_got - 125000000)) ANTS fee share), A paid $a_paid ANTS" \
  || fail "balances moved by A -$a_paid, B +$b_got"

# Computer 1 signs offline; computer 3 broadcasts.
NONCE="$(cli balance alice --node "$F1" --wallet-dir "$PC1" 2>/dev/null | field 'Next nonce')"
cli tx sign --from alice --to "$B" --amount 0.5 --nonce "$NONCE" --out "$WORK/offline.json" --node http://127.0.0.1:9 \
  --wallet-dir "$PC1" --yes 2>"$WORK/sign.err" && [ "$NONCE" = 2 ] \
  && pass "tx sign signed nonce $NONCE with no node reachable" || fail "offline signing: $(cat "$WORK/sign.err")"
OFFLINE="$(json "d['tx_hash']" <"$WORK/offline.json" 2>/dev/null)"
cli tx broadcast "$WORK/offline.json" --node "$F1" --wallet-dir "$PC3" --yes >"$WORK/broadcast.out" 2>&1 \
  && [ "$(field Transaction <"$WORK/broadcast.out")" = "$OFFLINE" ] \
  && pass "a transfer signed in one wallet directory was broadcast from another" || fail "broadcast: $(cat "$WORK/broadcast.out")"
refused "duplicate|stale nonce" cli tx broadcast "$WORK/offline.json" --node "$F1" --yes \
  && pass "broadcasting the same signed transfer again right away is refused" || fail "duplicate accepted"
confirmed_on "$F1" "$OFFLINE" "$A" && pass "tx status --from finds the offline transfer confirmed" || fail "offline transfer not confirmed"
converged || fail "no convergence after the offline transfer"
refused "stale nonce" cli tx broadcast "$WORK/offline.json" --node "$F1" --yes \
  && pass "broadcasting it again after it was sealed is refused (stale nonce)" || fail "sealed duplicate accepted"

# Wrong chain and overdraft.
refused "is on chain" "$NODE" send --from alice --to "$B" --amount 0.1 --node "$F1" --wallet-dir "$PC1" --yes --chain-id anet-wrong-1 \
  && pass "send refuses before signing when your node is on another chain" || fail "send on the wrong chain"
NONCE="$(cli balance alice --node "$F1" --wallet-dir "$PC1" 2>/dev/null | field 'Next nonce')"
"$NODE" tx sign --from alice --to "$B" --amount 0.1 --nonce "$NONCE" --out "$WORK/wrong-chain.json" --wallet-dir "$PC1" --yes --chain-id anet-wrong-1 2>/dev/null
refused 'signed for chain "anet-wrong-1"' cli tx broadcast "$WORK/wrong-chain.json" --node "$F1" --yes \
  && pass "broadcast refuses, before sending, a transfer signed for a chain your node does not follow" || fail "wrong-chain file broadcast"
curl -s -X POST -H 'Content-Type: application/json' --data @"$WORK/wrong-chain.json" "$PRODUCER/transactions" | grep -q "chain_id does not match this node" \
  && pass "the producer refuses a transfer signed for another chain id" || fail "wrong chain id accepted by the producer"
refused "insufficient balance" cli send --from alice --to "$B" --amount 1000 --node "$F1" --wallet-dir "$PC1" --yes \
  && pass "send refuses an amount above the balance before signing" || fail "overdraft send"
cli tx sign --from alice --to "$B" --amount 1000 --nonce "$NONCE" --out "$WORK/overdraft.json" --wallet-dir "$PC1" --yes 2>/dev/null
refused "insufficient ANTS balance" cli tx broadcast "$WORK/overdraft.json" --node "$F1" --yes \
  && pass "the producer refuses an overdraft signed offline" || fail "overdraft accepted"
for body in '{"memo":"a\u0000b"}:NUL' '{"amount_ants":-0.0}:negative zero' '{"payload":{"n":1e16}}:1e16'; do
  code="$(curl -s -o "$WORK/unstorable.out" -w '%{http_code}' -X POST -H 'Content-Type: application/json' \
    --data "${body%:*}" "$PRODUCER/transactions")"
  [ "$code" = 400 ] && grep -q "${body##*:}" "$WORK/unstorable.out" \
    && pass "the producer refuses a request a block could not store (${body##*:})" || fail "unstorable request: $code $(cat "$WORK/unstorable.out")"
done

# Watch-only, wrong password, and the wallet-only name.
cli watch add bob "$B" --wallet-dir "$PC1" >/dev/null && [ "$(cli balance bob --node "$F1" --wallet-dir "$PC1" 2>/dev/null | field Address)" = "$B (bob)" ] \
  && refused "watch-only" cli wallet export bob --show-secret --yes --wallet-dir "$PC1" \
  && pass "watch-only B shows its balance and has no secret to export" || fail "watch-only"
refused "wrong password" env ANET_WALLET_PASSWORD=not-the-password "$NODE" wallet export alice --show-secret --yes --wallet-dir "$PC1" \
  && pass "a wrong password does not open the keystore" || fail "wrong password accepted"
ln -s "$NODE" "$WORK/anet-cli"
[ "$("$WORK/anet-cli" wallet address alice --wallet-dir "$PC2")" = "$A" ] && "$WORK/anet-cli" --help | grep -q "^Usage: anet-cli <COMMAND>" \
  && pass "the same binary named anet-cli runs only the wallet" || fail "anet-cli name"

converged || fail "no final convergence"
mismatches=0
for wallet in "$A" "$B"; do [ "$(balance_on "$F1" "$wallet")" = "$(balance_on "$PRODUCER" "$wallet")" ] || mismatches=$((mismatches + 1)); done
[ "$mismatches" = 0 ] && pass "the follower's verified balances of A and B match the producer" || fail "$mismatches balances differ"

[ "$FAILED" = 0 ] && echo "CLI WALLET TEST: ALL PASSED" || echo "CLI WALLET TEST: $FAILED FAILED"
exit "$FAILED"
