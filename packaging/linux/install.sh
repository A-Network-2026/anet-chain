#!/usr/bin/env bash
# Installs an ANET verifying node (follower) as a systemd service on Linux,
# including WSL2 distributions with systemd enabled. Runs as an unprivileged
# system user, restarts on failure, serves a read-only RPC on 127.0.0.1:9090.
# No database, no keys. A health check runs every 10 minutes.
#
#   sudo packaging/linux/install.sh /path/to/anet-private-mainnet
#
# Optional: ANET_FOLLOW_PEERS, ANET_RPC_BIND. Remove with uninstall.sh.
set -euo pipefail

BIN_SRC="${1:?usage: sudo install.sh /path/to/anet-private-mainnet}"
PEERS="${ANET_FOLLOW_PEERS:-https://explorer.a-network.net,https://anet-private-mainnet.onrender.com}"
RPC_BIND="${ANET_RPC_BIND:-127.0.0.1:9090}"
NODE_HOME=/var/lib/anet-node
HERE="$(cd "$(dirname "$0")/.." && pwd)"

[ "$(id -u)" -eq 0 ] || { echo "run as root (sudo)"; exit 1; }
id anet-node >/dev/null 2>&1 ||
  useradd --system --home-dir "$NODE_HOME" --create-home --shell /usr/sbin/nologin anet-node
install -m 755 "$BIN_SRC" /usr/local/bin/anet-node
install -m 755 "$HERE/node-health.sh" /usr/local/bin/anet-node-health
install -d -o anet-node -g anet-node "$NODE_HOME/store"
/usr/local/bin/anet-node --version

cat > /etc/systemd/system/anet-node.service <<EOF
[Unit]
Description=ANET verifying node (follower)
Wants=network-online.target
After=network-online.target

[Service]
User=anet-node
Group=anet-node
Environment=RUST_LOG=info
ExecStart=/usr/local/bin/anet-node --follow-peer $PEERS --expect-chain-id anet-private-mainnet-1 --follower-store $NODE_HOME/store --rpc-bind $RPC_BIND
Restart=always
RestartSec=30
TimeoutStopSec=30
Nice=10
IOSchedulingClass=idle
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=$NODE_HOME

[Install]
WantedBy=multi-user.target
EOF

cat > /etc/systemd/system/anet-node-health.service <<EOF
[Unit]
Description=ANET node health check

[Service]
Type=oneshot
User=anet-node
Environment=ANET_NODE_HOME=$NODE_HOME
Environment=ANET_NODE_RPC=http://$RPC_BIND
ExecStart=/usr/local/bin/anet-node-health
EOF

cat > /etc/systemd/system/anet-node-health.timer <<EOF
[Unit]
Description=ANET node health check every 10 minutes

[Timer]
OnBootSec=5min
OnUnitActiveSec=10min

[Install]
WantedBy=timers.target
EOF

# On WSL2 systemd starts with the distribution, and its bus can take ~20 s to appear.
for _ in $(seq 1 90); do [ -S /run/systemd/private ] && break; sleep 1; done
systemctl is-system-running --wait >/dev/null 2>&1 || true
systemctl daemon-reload
systemctl enable --now anet-node.service anet-node-health.timer
echo "Installed. Status: systemctl status anet-node ; logs: journalctl -u anet-node ; health: journalctl -u anet-node-health"
