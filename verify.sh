#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
quick=false
case "${1:-}" in
  "") ;;
  --quick) quick=true ;;
  *) echo "Usage: ./verify.sh [--quick]" >&2; exit 2 ;;
esac
command -v cargo >/dev/null
command -v clang >/dev/null
cargo llvm-cov --version
ulimit -n 4096

if [[ -d target ]] && [[ $(du -sk target | awk '{print $1}') -gt 20971520 ]]; then
  echo "target/ exceeds 20 GiB. Run cargo clean when you no longer need the build cache." >&2
fi

cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D clippy::pedantic -D clippy::nursery
cargo test --locked --workspace
cargo llvm-cov --locked -p floor --fail-under-lines 85

if ! "$quick"; then
  command -v autumn >/dev/null
  verifier="${VERUS:-verus}"
  command -v "$verifier" >/dev/null
  cargo build --locked --release -p loam-app
  scratch=$(mktemp -d)
  pid=
  reader_pid=
  cleanup() {
    if [[ -n $reader_pid ]]; then kill -TERM "$reader_pid" 2>/dev/null || true; wait "$reader_pid" || true; fi
    if [[ -n $pid ]]; then kill -TERM "$pid" 2>/dev/null || true; wait "$pid" || true; fi
    if [[ ${LOAM_KEEP_VERIFY_DATA:-0} == 1 ]]; then
      echo "Drill data: $scratch"
    else
      rm -rf -- "$scratch"
    fi
  }
  trap cleanup EXIT
  port=${LOAM_VERIFY_PORT:-3390}
  LOAM_LAB_DIR="$scratch/lab" LOAM_HOST_BASE_PORT="$((port + 1))" \
    AUTUMN_SERVER__PORT="$port" AUTUMN_PROFILE=dev RUST_LOG=warn \
    target/release/loam console >"$scratch/console.log" 2>&1 &
  pid=$!
  ready=false
  for _ in $(seq 1 120); do
    if curl --max-time 1 -fsS "http://127.0.0.1:$port/api/state" >/dev/null 2>&1; then
      ready=true
      break
    fi
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep 0.15
  done
  if ! "$ready"; then cat "$scratch/console.log" >&2; exit 1; fi
  if ! python3 tools/drill.py --url "http://127.0.0.1:$port" --kills "${LOAM_DRILL_KILLS:-10}"; then
    tail -100 "$scratch/console.log" >&2
    exit 1
  fi
  LOAM_LAB_DIR="$scratch/lab" LOAM_NATURALIST_PORT="$((port + 4))" AUTUMN_PROFILE=dev RUST_LOG=warn \
    target/release/loam naturalist >"$scratch/naturalist.log" 2>&1 &
  reader_pid=$!
  if ! python3 tools/drill.py --url "http://127.0.0.1:$port" \
    --check-reader "http://127.0.0.1:$((port + 4))"; then
    tail -100 "$scratch/naturalist.log" >&2
    exit 1
  fi
  autumn routes audit -p loam-app --bin loam
  for proof in verus/src/*.rs; do
    "$verifier" --crate-type lib --out-dir "$scratch" "$proof"
  done
fi
