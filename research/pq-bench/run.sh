#!/usr/bin/env bash
# Regenerates the raw output embedded in RESULTS.md: environment, the
# benchmark (release build) and the upstream known-answer test suites of the
# exact crate versions used (cloned at their release tags into kat-src/).
#   ./run.sh            full run
#   ./run.sh --quick    smoke run (numbers not meaningful)
#   ./run.sh --no-kat   skip the upstream test suites
#   RUNS=5 ./run.sh     benchmark runs (default 3; summarize.py aggregates them)
set -euo pipefail
cd "$(dirname "$0")"

quick=""
kat=1
for arg in "$@"; do
  case "$arg" in
    --quick) quick="--quick" ;;
    --no-kat) kat=0 ;;
  esac
done

echo "## Environment"
echo "date (UTC): $(date -u '+%Y-%m-%d %H:%M:%S')"
echo "machine: $(sysctl -n hw.model) | $(sysctl -n machdep.cpu.brand_string) | $(sysctl -n hw.perflevel0.physicalcpu) performance + $(sysctl -n hw.perflevel1.physicalcpu) efficiency cores | $(( $(sysctl -n hw.memsize) / 1073741824 )) GiB"
echo "os: $(sw_vers -productName) $(sw_vers -productVersion) ($(sw_vers -buildVersion)) $(uname -m)"
echo "power: $(pmset -g batt | head -1 | sed "s/Now drawing from //") | lowpowermode $(pmset -g | awk '/lowpowermode/ {print $2; exit}')"
echo "load averages before: $(sysctl -n vm.loadavg)"
rustc -V
cargo -V
echo "crates (Cargo.lock):"
awk '/^name = /{n=$3} /^version = /{gsub(/"/,"",n); gsub(/"/,"",$3); print "  " n " " $3}' Cargo.lock |
  grep -E '^  (ml-dsa|ml-kem|slh-dsa|k256|ecdsa|secp256k1|secp256k1-sys|libcrux-ml-dsa|libcrux-ml-kem|sha2|sha3|keccak|ripemd|getrandom|signature|module-lattice) '
echo

runs="${RUNS:-3}"
echo "## Benchmark (release build, ${runs} runs ${quick})"
cargo build --release --locked -q
for run in $(seq 1 "$runs"); do
  echo "### Run ${run} of ${runs} (load averages: $(sysctl -n vm.loadavg))"
  ./target/release/pq-bench ${quick}
  echo
  if [ "$run" -lt "$runs" ]; then sleep 20; fi
done
echo "load averages after: $(sysctl -n vm.loadavg)"
echo

if [ "$kat" = 1 ]; then
  echo "## Upstream known-answer tests (NIST ACVP and Wycheproof vectors of each repository)"
  # The exact release tags of the crates in Cargo.lock, with their pinned
  # Wycheproof submodule (kat-src/ is scratch space; delete it freely).
  run_kat() {
    local repo="$1" tag="$2" package="$3"
    local dir="kat-src/$(basename "$repo")-${package}-${tag##*/}"
    if [ ! -d "$dir" ]; then
      git clone -q --depth 1 --branch "$tag" "https://github.com/RustCrypto/${repo}" "$dir" 2>/dev/null
      git -C "$dir" submodule update --init --depth 1 -q 2>/dev/null || true
    fi
    echo "### ${package} ${tag} (commit $(git -C "$dir" rev-parse HEAD))"
    (cd "$dir" && cargo test --release --locked --no-fail-fast -p "${package}" 2>&1) |
      grep -E '^(running [0-9]+ tests|test .* \.\.\. |test result:|     Running |error)' || true
    echo
  }
  run_kat signatures ml-dsa/v0.1.3 ml-dsa
  run_kat signatures slh-dsa/v0.2.0 slh-dsa
  run_kat KEMs ml-kem/v0.3.8 ml-kem
  run_kat elliptic-curves k256/v0.14.0 k256
fi
