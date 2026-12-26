#!/bin/sh
# Usage: bench.sh NEW_DIR [--full] [--modern /absolute/path/to/python]
set -eu
umask 077
test "$#" -ge 1
case "$1" in
    /*) out=$1 ;;
    *) out=$PWD/$1 ;;
esac
shift
test ! -e "$out"
cd "$(dirname "$0")/../../../.."
cargo build --release --frozen -p hocketd
dir=scripts/bench/repair/fair
python3 -E -s -B "$dir/series.py" "$out" --binary "${CARGO_TARGET_DIR:-target}/release/hocketd" "$@"
python3 -E -s -B "$dir/verify.py" "$out" --write
