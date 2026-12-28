#!/usr/bin/env bash
# Acceptance checks for a public read-only ANET Core mainnet follower (owner directive P12, section 7).
#   deploy/fly-follower/acceptance.sh [follower] [producer]
# Read-only except for refused write attempts (POST/PUT/DELETE must be refused) and one short burst
# to confirm the rate limit. Needs curl and jq.
set -u
F="${1:-https://follower.a-network.net}"
P="${2:-https://explorer.a-network.net}"
CHAIN=anet-private-mainnet-1
GENESIS=24f8723fe1ea0b186d28b5574979fdd91236328e6c1c733ae93989389bb9d49b
fail=0
pass() { echo "PASS  $*"; }
bad() { echo "FAIL  $*"; fail=1; }
get() { curl -fsS --max-time 20 "$1"; }

health=$(get "$F/health") || { bad "$F/health did not answer"; exit 1; }
[ "$(jq -r .status <<<"$health")" = ok ] && [ "$(jq -r .role <<<"$health")" = follower ] \
  && [ "$(jq -r .produces_blocks <<<"$health")" = false ] && [ "$(jq -r .chain_id <<<"$health")" = "$CHAIN" ] \
  && pass "/health: ok, role follower, produces no blocks, chain $CHAIN" || bad "/health: $health"

fh=$(get "$F/sync/head"); ph=$(get "$P/sync/head")
[ "$(jq -r .genesis_hash <<<"$fh")" = "$GENESIS" ] && [ "$(jq -r .chain_id <<<"$fh")" = "$CHAIN" ] \
  && pass "/sync/head: genesis ${GENESIS:0:12}…, chain $CHAIN" || bad "/sync/head identity: $fh"
lag=$(( $(jq -r .block_count <<<"$ph") - $(jq -r .block_count <<<"$fh") ))
[ "$lag" -le 2 ] && pass "synchronized: $lag block(s) behind the producer (follower tip $(jq -r .tip_height <<<"$fh"))" \
  || bad "synchronization: $lag blocks behind the producer"

count=$(jq -r .block_count <<<"$fh")
for pos in 0 1 1000 10000 25000 40000 50000 $(( count - 2 )); do
  a=$(get "$F/blocks?from=$pos&to=$pos&position=true" | jq -r '.[0].hash // empty')
  b=$(get "$P/blocks?from=$pos&to=$pos&position=true" | jq -r '.[0].hash // empty')
  [ -n "$a" ] && [ "$a" = "$b" ] && pass "position $pos: same block ${a:0:16}…" || bad "position $pos: follower '$a' producer '$b'"
done

for path in "/htlc?wallet=ANET42B8FE58FF57D3F095B5C26294DCD785C2B0" "/htlc/$(printf '0%.0s' {1..64})"; do
  a=$(curl -s --max-time 20 -w ' %{http_code}' "$F$path"); b=$(curl -s --max-time 20 -w ' %{http_code}' "$P$path")
  [ "$a" = "$b" ] && pass "GET $path: same answer as the producer (${a##* })" || bad "GET $path: follower '$a' producer '$b'"
done

for req in "POST /transactions" "POST /htlc/claim" "POST /htlc/lock" "POST /htlc/refund" "PUT /accounts/x" "DELETE /blocks/1"; do
  code=$(curl -s -o /dev/null --max-time 20 -w '%{http_code}' -X "${req%% *}" -H 'content-type: application/json' -d '{}' "$F${req#* }")
  case "$code" in 403|404|405) pass "$req refused ($code)" ;; *) bad "$req answered $code" ;; esac
done

cors=$(curl -s -D - -o /dev/null --max-time 20 -H 'Origin: https://a-network.net' "$F/sync/head" | tr -d '\r' | grep -i '^access-control-allow-origin:')
[ -n "$cors" ] && pass "CORS for https://a-network.net: ${cors#*: }" || bad "no CORS header for https://a-network.net"

# Followers serve no /network/consensus; the scheduled rules are compiled into the release: AIP-5 and AIP-7 at
# block 60,000 (ANET Core 0.10.0 and later), AIP-8 at block 66,000 (0.11.0 and later).
version=$(get "$F/node/status" | jq -r .version)
if [ "$(printf '%s\n' 0.11.0 "$version" | sort -V | head -1)" = 0.11.0 ]; then
  pass "ANET Core $version carries every scheduled activation (60,000 and 66,000)"
else
  bad "ANET Core $version is older than 0.11.0: it would stop at block 66,000"
fi

codes=$(for _ in $(seq 1 120); do curl -s -o /dev/null --max-time 10 -w '%{http_code}\n' "$F/sync/head" & done; wait)
limited=$(grep -c '^429$' <<<"$codes"); ok=$(grep -c '^200$' <<<"$codes")
[ "$limited" -gt 0 ] && pass "rate limit: a burst of 120 requests got $ok answers and $limited × 429" \
  || echo "NOTE  rate limit not reached by 120 parallel requests ($ok × 200)"

exit "$fail"
