#!/usr/bin/env bash
# One health line for an ANET verifying node (macOS or Linux): local tip
# against a public peer, process memory and CPU, store size, free disk.
# Exits 1 when the node is down or lagging. Rotates node logs over 50 MB.
set -uo pipefail

RPC="${ANET_NODE_RPC:-http://127.0.0.1:9090}"
PEER="${ANET_HEALTH_PEER:-https://explorer.a-network.net}"
NODE_HOME="${ANET_NODE_HOME:-$HOME/anet-node}"
MAX_LAG="${ANET_MAX_LAG_BLOCKS:-3}"
LOG_MAX_BYTES=$((50 * 1024 * 1024))

num() { grep -o "\"$1\":[0-9]*" | head -1 | cut -d: -f2; }

http_code=$(curl -s -m 10 -o /dev/null -w '%{http_code}' "$RPC/health")
local_count=$(curl -fsS -m 10 "$RPC/sync/head" 2>/dev/null | num block_count)
peer_count=$(curl -fsS -m 20 "$PEER/sync/head" 2>/dev/null | num block_count)
peers_in_sync=$(curl -fsS -m 10 "$RPC/node/status" 2>/dev/null | grep -o '"in_sync"' | wc -l | tr -d ' ')

pid=$(pgrep -f -- "--follower-store $NODE_HOME/store" | head -1)
rss_mb=-; cpu_s=-
if [ -n "$pid" ]; then
  rss_mb=$(( $(ps -o rss= -p "$pid") / 1024 ))
  # Total CPU seconds used since start ([DD-][HH:]MM:SS[.ss]); ps %cpu is a decaying average on macOS.
  cpu_s=$(ps -o time= -p "$pid" | awk '{n = split($1, a, ":"); s = a[n] + (n > 1 ? a[n-1] * 60 : 0);
    if (n > 2) { m = split(a[n-2], h, "-"); s += (m > 1 ? h[1] * 86400 + h[2] * 3600 : h[1] * 3600) } printf "%d", s}')
fi
store_mb=$(du -sk "$NODE_HOME/store" 2>/dev/null | awk '{print int($1/1024)}')
disk_free_gb=$(df -k "$NODE_HOME" | awk 'NR==2 {print int($4/1048576)}')

lag=-
status=OK
if [ -z "$local_count" ]; then
  status=DOWN
elif [ "$http_code" = "503" ]; then
  status=SYNCING # first sync, or catching up after a restart
elif [ "$http_code" != "200" ]; then
  status=DOWN
elif [ -n "$peer_count" ]; then
  lag=$((peer_count - local_count))
  [ "$lag" -gt "$MAX_LAG" ] && status=LAGGING
else
  status=PEER_UNREACHABLE
fi
[ "${disk_free_gb:-0}" -lt 2 ] && status="$status,LOW_DISK"

echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) status=$status health=$http_code local=${local_count:--} peer=${peer_count:--} lag=$lag peers_in_sync=$peers_in_sync rss_mb=$rss_mb cpu_s=$cpu_s store_mb=${store_mb:--} disk_free_gb=$disk_free_gb"

for log in "$NODE_HOME"/logs/*.log; do
  [ -f "$log" ] || continue
  if [ "$(wc -c < "$log")" -gt "$LOG_MAX_BYTES" ]; then
    cp "$log" "$log.1" && : > "$log"
  fi
done

case "$status" in OK|SYNCING|PEER_UNREACHABLE) exit 0 ;; *) exit 1 ;; esac
