#!/usr/bin/env bash
# Builds AnetNode.xcframework (mobile/) for the A Network iOS app into
# target/mobile-dist/ios/: a dynamic framework for devices (ios-arm64) and the
# simulator (ios-arm64-simulator), loaded with
# DynamicLibrary.open('AnetNode.framework/AnetNode'). Needs Xcode.
set -euo pipefail
cd "$(dirname "$0")/.."

export IPHONEOS_DEPLOYMENT_TARGET=15.0
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' mobile/Cargo.toml | head -1)
OUT=target/mobile-dist/ios
WORK=target/mobile-ios
rustup target add aarch64-apple-ios aarch64-apple-ios-sim >/dev/null
rm -rf "$OUT" "$WORK"
mkdir -p "$OUT"

frameworks=()
for pair in aarch64-apple-ios:iPhoneOS aarch64-apple-ios-sim:iPhoneSimulator; do
  triple=${pair%%:*} platform=${pair#*:}
  cargo build --release --locked -p anet-node-mobile --target "$triple"
  fw="$WORK/$triple/AnetNode.framework"
  mkdir -p "$fw"
  cp "target/$triple/release/libanet_node.dylib" "$fw/AnetNode"
  install_name_tool -id @rpath/AnetNode.framework/AnetNode "$fw/AnetNode"
  strip -x "$fw/AnetNode"
  cat > "$fw/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>AnetNode</string>
  <key>CFBundleIdentifier</key><string>net.a-network.AnetNode</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>AnetNode</string>
  <key>CFBundlePackageType</key><string>FMWK</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleSupportedPlatforms</key><array><string>$platform</string></array>
  <key>MinimumOSVersion</key><string>$IPHONEOS_DEPLOYMENT_TARGET</string>
</dict>
</plist>
EOF
  plutil -lint "$fw/Info.plist" >/dev/null
  # install_name_tool and strip invalidate the linker's ad-hoc signature; the
  # app signs the framework again when it embeds it.
  codesign --force --sign - "$fw/AnetNode"
  frameworks+=(-framework "$fw")
done
xcodebuild -create-xcframework "${frameworks[@]}" -output "$OUT/AnetNode.xcframework" >/dev/null
for fw in "$OUT"/AnetNode.xcframework/*/AnetNode.framework; do
  for symbol in anet_node_start anet_node_stop anet_node_is_running anet_node_last_error anet_node_version; do
    nm -gU "$fw/AnetNode" | grep -q " _$symbol\$" || { echo "$fw: $symbol is not exported" >&2; exit 1; }
  done
  echo "$fw: $(otool -D "$fw/AnetNode" | tail -1), $(du -h "$fw/AnetNode" | cut -f1)"
done
