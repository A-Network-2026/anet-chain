#!/usr/bin/env bash
# Builds libanet_node.so (mobile/) for the A Network Android app into
# target/mobile-dist/android/jniLibs/<abi>/, and checks that the 64-bit
# libraries use 16 KB pages (Google Play). Needs the Android NDK and cargo-ndk.
#   mobile/build-android.sh            # arm64-v8a armeabi-v7a x86_64
#   ABIS=arm64-v8a mobile/build-android.sh
set -euo pipefail
cd "$(dirname "$0")/.."

ABIS="${ABIS:-arm64-v8a armeabi-v7a x86_64}"
OUT=target/mobile-dist/android/jniLibs
NDK="${ANDROID_NDK_HOME:-$(ls -d "${ANDROID_HOME:?set ANDROID_HOME or ANDROID_NDK_HOME}"/ndk/* | sort -V | tail -1)}"
export ANDROID_NDK_HOME="$NDK"

targets=() args=()
for abi in $ABIS; do
  case "$abi" in
    arm64-v8a) targets+=(aarch64-linux-android) ;;
    armeabi-v7a) targets+=(armv7-linux-androideabi) ;;
    x86_64) targets+=(x86_64-linux-android) ;;
    *) echo "unknown ABI $abi" >&2; exit 2 ;;
  esac
  args+=(-t "$abi")
done
rustup target add "${targets[@]}" >/dev/null
rm -rf "$OUT"
cargo ndk "${args[@]}" --platform 24 -o "$OUT" build --release --locked -p anet-node-mobile

readelf=$(ls "$NDK"/toolchains/llvm/prebuilt/*/bin/llvm-readelf | head -1)
bin=$(dirname "$readelf")
for abi in $ABIS; do
  so="$OUT/$abi/libanet_node.so"
  test -s "$so"
  "$bin/llvm-strip" --strip-unneeded "$so"
  for symbol in anet_node_start anet_node_stop anet_node_is_running anet_node_last_error anet_node_version; do
    "$bin/llvm-nm" -D --defined-only "$so" | grep -q " T $symbol\$" || { echo "$so: $symbol is not exported" >&2; exit 1; }
  done
  case "$abi" in armeabi-v7a) continue ;; esac
  if "$readelf" -lW "$so" | awk '$1 == "LOAD" && $NF != "0x4000" { bad = 1 } END { exit bad }'; then
    echo "$so: 16 KB aligned"
  else
    echo "$so is not 16 KB aligned" >&2
    exit 1
  fi
done
ls -l "$OUT"/*/libanet_node.so
