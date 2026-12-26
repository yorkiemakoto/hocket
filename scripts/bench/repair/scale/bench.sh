#!/bin/sh
# PYTHON_DRIVER=/path/to/python3.12 bench.sh NEW_DIRECTORY [--through 10000]
set -eu
umask 077
test "$#" -gt 0
case "$1" in
    /*) out=$1 ;;
    *) out=$PWD/$1 ;;
esac
shift
test ! -e "$out"
cd "$(dirname "$0")/../../../.."
cargo build --release --frozen -p hocketd
dir=scripts/bench/repair/scale
"${PYTHON_DRIVER:-python3}" -E -s -B "$dir/series.py" "$out" --binary "${CARGO_TARGET_DIR:-target}/release/hocketd" "$@"
python3 -E -s -B "$dir/verify.py" "$out" --write
