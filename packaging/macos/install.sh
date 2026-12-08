#!/usr/bin/env bash
# Installs an ANET verifying node (follower) for the current macOS user as a
# LaunchAgent: starts at login, restarts after a crash, runs at background
# priority, serves a read-only RPC on 127.0.0.1:9090. No database, no keys.
#
#   packaging/macos/install.sh /path/to/anet-private-mainnet
#
# Optional: ANET_NODE_HOME (default ~/anet-node), ANET_FOLLOW_PEERS,
# ANET_RPC_BIND. Remove with packaging/macos/uninstall.sh.
set -euo pipefail

BIN_SRC="${1:?usage: install.sh /path/to/anet-private-mainnet}"
NODE_HOME="${ANET_NODE_HOME:-$HOME/anet-node}"
PEERS="${ANET_FOLLOW_PEERS:-https://explorer.a-network.net,https://anet-private-mainnet.onrender.com}"
RPC_BIND="${ANET_RPC_BIND:-127.0.0.1:9090}"
AGENTS="$HOME/Library/LaunchAgents"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
DOMAIN="gui/$(id -u)"

mkdir -p "$NODE_HOME/bin" "$NODE_HOME/logs" "$NODE_HOME/store" "$AGENTS"
install -m 755 "$BIN_SRC" "$NODE_HOME/bin/anet-node"
install -m 755 "$HERE/node-health.sh" "$NODE_HOME/bin/anet-node-health"
"$NODE_HOME/bin/anet-node" --version

cat > "$AGENTS/net.a-network.node.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>net.a-network.node</string>
  <key>ProgramArguments</key>
  <array>
    <string>$NODE_HOME/bin/anet-node</string>
    <string>--follow-peer</string><string>$PEERS</string>
    <string>--expect-chain-id</string><string>anet-private-mainnet-1</string>
    <string>--follower-store</string><string>$NODE_HOME/store</string>
    <string>--rpc-bind</string><string>$RPC_BIND</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict><key>RUST_LOG</key><string>info</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>30</integer>
  <key>ProcessType</key><string>Background</string>
  <key>LowPriorityIO</key><true/>
  <key>Nice</key><integer>10</integer>
  <key>StandardOutPath</key><string>$NODE_HOME/logs/node.log</string>
  <key>StandardErrorPath</key><string>$NODE_HOME/logs/node.log</string>
</dict>
</plist>
EOF

cat > "$AGENTS/net.a-network.node-health.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>net.a-network.node-health</string>
  <key>ProgramArguments</key>
  <array><string>$NODE_HOME/bin/anet-node-health</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>ANET_NODE_HOME</key><string>$NODE_HOME</string>
    <key>ANET_NODE_RPC</key><string>http://$RPC_BIND</string>
  </dict>
  <key>StartInterval</key><integer>600</integer>
  <key>ProcessType</key><string>Background</string>
  <key>StandardOutPath</key><string>$NODE_HOME/logs/health.log</string>
  <key>StandardErrorPath</key><string>$NODE_HOME/logs/health.log</string>
</dict>
</plist>
EOF

for label in net.a-network.node net.a-network.node-health; do
  launchctl bootout "$DOMAIN/$label" 2>/dev/null || true
  # bootout returns before launchd has removed the job; bootstrapping too early fails with error 5.
  for _ in $(seq 1 20); do launchctl print "$DOMAIN/$label" >/dev/null 2>&1 || break; sleep 0.5; done
  for attempt in 1 2 3; do
    launchctl bootstrap "$DOMAIN" "$AGENTS/$label.plist" && break
    [ "$attempt" = 3 ] && { echo "could not load $label"; exit 1; }
    sleep 2
  done
done

echo "Installed. Status: curl -s http://$RPC_BIND/health ; logs: $NODE_HOME/logs"
