#!/usr/bin/env bash
# Stops and removes the ANET node LaunchAgents. Keeps ~/anet-node (binary,
# verified store, logs); delete that folder yourself to remove everything.
set -euo pipefail
DOMAIN="gui/$(id -u)"
for label in net.a-network.node net.a-network.node-health; do
  launchctl bootout "$DOMAIN/$label" 2>/dev/null || true
  rm -f "$HOME/Library/LaunchAgents/$label.plist"
done
echo "Removed the ANET node LaunchAgents."
