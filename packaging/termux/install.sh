#!/data/data/com.termux/files/usr/bin/bash
# Installs an ANET verifying node on an Android phone, inside Termux (64-bit ARM).
# Downloads the release binary, checks it against SHA256SUMS, and adds three
# commands: anet-node-start, anet-node-stop, anet-node-status. No root, no keys,
# no account. The node checks every block itself and keeps a copy on the phone;
# while the phone is offline it keeps that copy, and when it is back online it
# downloads only the blocks it missed.
#
#   curl -fsSLO https://raw.githubusercontent.com/A-Network-2026/anet-chain/main/packaging/termux/install.sh
#   bash install.sh
#
# Optional: ANET_VERSION (a release tag, default: the latest release).
set -euo pipefail

REPO="A-Network-2026/anet-chain"
NODE_HOME="$HOME/anet-node"
PEERS="https://explorer.a-network.net,https://anet-private-mainnet.onrender.com,https://anet-i5.tailaadc35.ts.net"

case "${PREFIX:-}" in
  *com.termux*) ;;
  *) echo "Run this inside Termux on Android."; exit 1 ;;
esac
if [ "$(uname -m)" != "aarch64" ]; then
  echo "The release binary is for 64-bit ARM phones; this phone reports $(uname -m)."
  echo "See 'Android phone (Termux)' in docs/NODE_OPERATOR_GUIDE.md for building from source."
  exit 1
fi
command -v curl >/dev/null || pkg install -y curl

VERSION="${ANET_VERSION:-$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" |
  grep -o '"tag_name": *"[^"]*"' | head -1 | sed 's/.*"\(v[^"]*\)"/\1/')}"
[ -n "$VERSION" ] || { echo "Could not find the latest release; set ANET_VERSION, e.g. ANET_VERSION=v0.6.8"; exit 1; }
ASSET="anet-core-$VERSION-android-aarch64.tar.gz"
BASE="${ANET_BASE_URL:-https://github.com/$REPO/releases/download/$VERSION}"
RAW="https://raw.githubusercontent.com/$REPO/$VERSION/packaging/node-health.sh"

mkdir -p "$NODE_HOME/bin" "$NODE_HOME/logs" "$NODE_HOME/store" "$NODE_HOME/release"
cd "$NODE_HOME/release"
echo "Downloading ANET Core $VERSION for Android..."
curl -fsSLO "$BASE/$ASSET"
curl -fsSLO "$BASE/SHA256SUMS"
grep " $ASSET\$" SHA256SUMS | sha256sum -c -
tar -xzf "$ASSET" -C "$NODE_HOME/bin"
mv "$NODE_HOME/bin/anet-private-mainnet" "$NODE_HOME/bin/anet-node"
chmod 755 "$NODE_HOME/bin/anet-node"
curl -fsSL "${ANET_HEALTH_URL:-$RAW}" -o "$NODE_HOME/bin/node-health.sh"
"$NODE_HOME/bin/anet-node" --version

cat > "$PREFIX/bin/anet-node-start" <<EOF
#!$PREFIX/bin/sh
# Starts the ANET node in the background if it is not running.
if pgrep -f "$NODE_HOME/bin/anet-node --follow-peer" >/dev/null; then echo "ANET node is already running."; exit 0; fi
log="$NODE_HOME/logs/node.log"
if [ -f "\$log" ] && [ "\$(wc -c < "\$log")" -gt 10485760 ]; then mv "\$log" "\$log.1"; fi
# One sync pass every 5 minutes (blocks come every 5-6 minutes) to save battery and data.
ANET_VERIFY_INTERVAL_SECONDS=300 nohup "$NODE_HOME/bin/anet-node" --follow-peer "$PEERS" \\
  --expect-chain-id anet-private-mainnet-1 --follower-store "$NODE_HOME/store" \\
  --rpc-bind 127.0.0.1:9090 >> "\$log" 2>&1 &
echo "ANET node started. Check it with: anet-node-status"
EOF

cat > "$PREFIX/bin/anet-node-stop" <<EOF
#!$PREFIX/bin/sh
pkill -f "$NODE_HOME/bin/anet-node --follow-peer" && echo "ANET node stopped." || echo "ANET node was not running."
EOF

cat > "$PREFIX/bin/anet-node-status" <<EOF
#!$PREFIX/bin/sh
ANET_NODE_HOME="$NODE_HOME" exec bash "$NODE_HOME/bin/node-health.sh"
EOF
chmod 755 "$PREFIX/bin/anet-node-start" "$PREFIX/bin/anet-node-stop" "$PREFIX/bin/anet-node-status"

# Started at boot when the Termux:Boot app is installed; harmless otherwise.
mkdir -p "$HOME/.termux/boot"
printf '#!%s/bin/sh\nanet-node-start\n' "$PREFIX" > "$HOME/.termux/boot/anet-node"
chmod 755 "$HOME/.termux/boot/anet-node"

anet-node-start
echo "The first sync downloads about 100 MB and takes a few minutes."
