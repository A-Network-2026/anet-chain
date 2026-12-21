#!/usr/bin/env bash
# Generates the two testnet keys into a private directory, never into the repository:
#   producer.key  the block signing key of the testnet producer (ANET_BLOCK_SIGNING_KEY)
#   faucet.key    the key of the faucet wallet (the backend's TESTNET_FAUCET_KEY)
# Each key file holds 64 hex characters and is readable by its owner only (600, directory 700).
# The script prints only the public addresses; put them in scripts/testnet/testnet.env.
# Never reuse a mainnet key on the testnet, or a testnet key on mainnet.
# Usage: scripts/testnet/new-keys.sh <directory>   (refuses to overwrite an existing key)
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DIR="${1:?usage: scripts/testnet/new-keys.sh <directory outside the repository>}"
NODE="${ANET_NODE_BIN:-$ROOT/target/release/anet-private-mainnet}"

case "$DIR" in /*) ABS="$DIR" ;; *) ABS="$PWD/$DIR" ;; esac
case "$ABS/" in "$ROOT"/*) echo "refusing: $DIR is inside the repository"; exit 2 ;; esac
[ -x "$NODE" ] || (cd "$ROOT" && cargo build --release -q) || exit 2

umask 077
mkdir -p "$DIR"
chmod 700 "$DIR"
for name in producer faucet; do
  [ ! -e "$DIR/$name.key" ] || { echo "refusing: $DIR/$name.key exists"; exit 2; }
done
for name in producer faucet; do
  openssl rand -hex 32 >"$DIR/$name.key"
  chmod 600 "$DIR/$name.key"
  # The node derives the address of any key the same way (secp256k1, RIPEMD-160).
  address="$(ANET_BLOCK_SIGNING_KEY="$(cat "$DIR/$name.key")" "$NODE" --print-producer-address)"
  echo "$address" >"$DIR/$name.address"
  echo "$name: $address (key in $DIR/$name.key)"
done
