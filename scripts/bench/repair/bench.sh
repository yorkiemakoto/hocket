#!/bin/sh
# Offline one-command reproduction. Resolve an output path relative to the caller.
set -eu
umask 077
if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || { [ "$#" -eq 2 ] && [ "$2" != --full ]; }; then
    echo "usage: $0 NEW_OUTPUT_DIRECTORY [--full]" >&2
    exit 2
fi
case "$1" in
    /*) out=$1 ;;
    *) out=$PWD/$1 ;;
esac
if [ -e "$out" ]; then
    echo "use a new output directory" >&2
    exit 2
fi
cd "$(dirname "$0")/../../.."
cargo build --release --frozen -p hocketd
bin=${CARGO_TARGET_DIR:-target}/release/hocketd
if [ "$#" -eq 2 ]; then
    python3 -E -s -B scripts/bench/repair/run.py "$out" --binary "$bin" --full
    python3 -E -s -B scripts/bench/repair/audit.py "$out" --write
else
    python3 -E -s -B scripts/bench/repair/run.py "$out" --binary "$bin"
    python3 -E -s -B scripts/bench/repair/audit.py "$out" --smoke
fi
