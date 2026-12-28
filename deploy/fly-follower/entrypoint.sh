#!/bin/bash
# Starts the read-only follower (as the unprivileged user `anet`, bound to localhost) and nginx in front of it,
# and exits when either stops, so the platform restarts the Machine. /infra.json reports disk, memory and load
# for the public monitor (no credentials needed).
set -euo pipefail

mkdir -p /data/store /run/anet
chown -R anet:anet /data

setpriv --reuid=anet --regid=anet --init-groups --inh-caps=-all \
  /usr/local/bin/anet-private-mainnet \
    --follow-peer "${ANET_FOLLOW_PEERS:-https://explorer.a-network.net,https://anet-private-mainnet.onrender.com}" \
    --expect-chain-id anet-private-mainnet-1 \
    --follower-store /data/store \
    --rpc-bind 127.0.0.1:9090 &

infra() {
  while true; do
    read -r _ disk_total disk_used _ < <(df -P -B1 /data | tail -1)
    mem_total=$(awk '/^MemTotal:/ {print $2 * 1024}' /proc/meminfo)
    mem_available=$(awk '/^MemAvailable:/ {print $2 * 1024}' /proc/meminfo)
    read -r load1 load5 _ < /proc/loadavg
    printf '{"at":"%s","disk_total_bytes":%s,"disk_used_bytes":%s,"mem_total_bytes":%s,"mem_available_bytes":%s,"load1":%s,"load5":%s,"cpus":%s}\n' \
      "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$disk_total" "$disk_used" "$mem_total" "$mem_available" "$load1" "$load5" "$(nproc)" \
      > /run/anet/infra.json.tmp && mv /run/anet/infra.json.tmp /run/anet/infra.json
    sleep 60
  done
}
infra &

nginx -g 'daemon off;' &

wait -n
echo "a process stopped; exiting so the Machine restarts" >&2
exit 1
