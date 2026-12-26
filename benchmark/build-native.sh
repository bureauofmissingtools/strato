#!/usr/bin/env bash
# Build a host-specific CLI with profiles collected from static inputs.
set -euo pipefail
cd "$(dirname "$0")/.."

if (( $# > 1 )) || [[ $# == 1 && $1 != --fetch ]]; then
    echo "Usage: $0 [--fetch]" >&2
    exit 2
fi

host=$(rustc -vV | sed -n 's/^host: //p')
profdata="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"
if [[ ! -x "$profdata" ]]; then
    echo 'Install the matching profiler with rustup component add llvm-tools' >&2
    exit 1
fi

# Use a new path for every profile. Cargo fingerprints the -Cprofile-use
# argument but cannot detect a changed profile at the same path.
work=$(mktemp -d)
echo "Build workspace is $work"
mkdir "$work/raw"
export CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=8
CARGO_TARGET_DIR="$work/instrumented" \
    RUSTFLAGS="-Cprofile-generate=$work/raw -Cllvm-args=--vp-counters-per-site=8 -Ctarget-cpu=native" \
    cargo build --locked --release -p strato_cli
python3 benchmark/train.py "$work/instrumented/release/strato" "$@"
"$profdata" merge -o "$work/strato.profdata" "$work/raw"
CARGO_TARGET_DIR="$work/optimized" \
    RUSTFLAGS="-Cprofile-use=$work/strato.profdata -Ctarget-cpu=native" \
    cargo build --locked --release -p strato_cli
binary="$work/optimized/release/strato"
python3 tests/accuracy/check.py "$binary" "$@"
echo "Native CLI at $binary"
