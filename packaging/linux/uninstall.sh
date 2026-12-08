#!/usr/bin/env bash
# Stops and removes the ANET node service. Keeps /var/lib/anet-node (the
# verified store); delete it yourself to remove everything.
set -euo pipefail
[ "$(id -u)" -eq 0 ] || { echo "run as root (sudo)"; exit 1; }
# On WSL2 systemd starts with the distribution, and its bus can take ~20 s to appear.
for _ in $(seq 1 90); do [ -S /run/systemd/private ] && break; sleep 1; done
systemctl is-system-running --wait >/dev/null 2>&1 || true
systemctl disable --now anet-node.service anet-node-health.timer 2>/dev/null || true
rm -f /etc/systemd/system/anet-node.service /etc/systemd/system/anet-node-health.service \
  /etc/systemd/system/anet-node-health.timer /usr/local/bin/anet-node /usr/local/bin/anet-node-health
systemctl daemon-reload
echo "Removed the ANET node service."
