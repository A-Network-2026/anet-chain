#!/usr/bin/env bash
# Release gate: every check a consensus-affecting ANET Core release must pass,
# in one command (docs/SECURITY_MODEL.md, CONTRIBUTING.md).
#
#   PG_BIN=/path/to/postgresql/bin scripts/devnet/security-suite.sh [history-peer]
#
# 1. build, unit tests, rustfmt, clippy (warnings fail), cargo audit (when installed);
# 2. every devnet test, in three waves that use different ports: multinode, AIP-2,
#    command-line wallet, slow database; then Genesis Unlock boundary, the exchange
#    simulator in both modes and AIP-3; then multinode and AIP-2 under AIP-4 and
#    the producer's sealing test;
# 3. a replay of the whole mainnet history from history-peer (default: the public
#    explorer; your own follower, e.g. http://127.0.0.1:9090, is faster) through the
#    follower checks and the producer's startup validation.
# Needs what the devnet tests need: cargo, Node.js 22.18+, python3, psql and the
# PostgreSQL server binaries. Exit status: the number of failed steps.
set -u
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PEER="${1:-https://explorer.a-network.net}"
WORK="$(mktemp -d -t anet-suite)"
FAILED=0
RESULTS=()
cd "$ROOT" || exit 1

step() { # name, command...: runs it, keeps its output in $WORK/name.log
  local name=$1; shift
  if "$@" >"$WORK/$name.log" 2>&1; then RESULTS+=("PASS  $name"); else
    RESULTS+=("FAIL  $name (exit $?, log $WORK/$name.log)"); FAILED=$((FAILED + 1)); fi
}
devnet() { # name, script, args...: a devnet test with its PASS/FAIL line counts
  local name=$1 script=$2; shift 2
  "scripts/devnet/$script" "$@" >"$WORK/$name.log" 2>&1
  local code=$? passed failed
  passed=$(grep -c '^PASS' "$WORK/$name.log") failed=$(grep -c '^FAIL' "$WORK/$name.log")
  echo "$code $passed $failed" >"$WORK/$name.result"
}
collect() { # name: the result of a devnet test run by `devnet`
  local code passed failed
  read -r code passed failed <"$WORK/$1.result"
  if [ "$code" = 0 ] && [ "$failed" = 0 ]; then RESULTS+=("PASS  $1: $passed checks"); else
    RESULTS+=("FAIL  $1: $passed passed, $failed failed, exit $code (log $WORK/$1.log)"); FAILED=$((FAILED + 1)); fi
}

echo "Work directory: $WORK"
step build cargo build --release --locked
step unit-tests cargo test --release --locked
step rustfmt cargo fmt --check
step clippy cargo clippy --release --locked --all-targets -- -D warnings
if cargo audit --version >/dev/null 2>&1; then step cargo-audit cargo audit; else RESULTS+=("SKIP  cargo-audit (cargo install cargo-audit --locked)"); fi

echo "Devnet tests, wave 1"
devnet multinode multinode-test.sh & devnet aip2 aip2-test.sh & devnet cli-wallet cli-wallet-test.sh &
devnet slow-db slow-db-test.sh & wait
echo "Devnet tests, wave 2"
devnet unlock-boundary unlock-boundary-test.sh & devnet exchange-sim exchange-sim-test.sh &
DEVNET_PG_PORT=55437 devnet exchange-sim-aip2 exchange-sim-test.sh aip2 & devnet aip3 aip3-test.sh & wait
echo "Devnet tests, wave 3"
ANET_TEST_AIP4_HEIGHT=0 devnet multinode-aip4 multinode-test.sh & DEVNET_AIP4=1 devnet aip2-aip4 aip2-test.sh &
devnet sealing sealing-test.sh & wait
for name in multinode aip2 cli-wallet slow-db unlock-boundary exchange-sim exchange-sim-aip2 aip3 multinode-aip4 aip2-aip4 sealing; do
  collect "$name"
done

echo "Mainnet history from $PEER"
download() {
  mkdir -p "$WORK/history"
  curl -fsS --retry 3 "$PEER/sync/head" >"$WORK/history/head.json" || return 1
  local count from to
  count=$(python3 -c "import json,sys; print(json.load(sys.stdin)['block_count'])" <"$WORK/history/head.json") || return 1
  for ((from = 0; from < count; from += 256)); do
    to=$((from + 255)); [ "$to" -lt "$count" ] || to=$((count - 1))
    curl -fsS --retry 3 "$PEER/blocks?from=$from&to=$to&position=true" >"$WORK/history/$(printf 'page-%06d.json' "$from")" || return 1
  done
  echo "$count blocks"
}
step history-download download
if [ -s "$WORK/history/head.json" ]; then
  step history-replay env ANET_VERIFY_DIR="$WORK/history" cargo test --release --locked -- --ignored verify_downloaded_history --nocapture
  grep -o 'verified [0-9]* blocks' "$WORK/history-replay.log" | head -1
fi

echo
echo "SECURITY SUITE"
printf '  %s\n' "${RESULTS[@]}"
if [ "$FAILED" = 0 ]; then echo "SECURITY SUITE: ALL PASSED"; rm -rf "$WORK/history"; else echo "SECURITY SUITE: $FAILED FAILED (logs in $WORK)"; fi
exit "$FAILED"
