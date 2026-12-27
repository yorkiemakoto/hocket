#!/bin/sh
# Install a local SDK wheel into a disposable venv and use only the public client.
set -eu
umask 077
test "$#" -gt 0 || { echo 'Pass a new output path' >&2; exit 2; }
: "${WHEELHOUSE:?Set WHEELHOUSE to a local directory of build and runtime wheels}"
wheels=$(cd "$WHEELHOUSE" && pwd)
driver=${PYTHON_DRIVER:-python3}
out=$1
shift
case "$out" in
    /*) ;;
    *) out="$PWD/$out" ;;
esac
paired=
if [ "${1:-}" = --paired ]; then
    case "${2:-}" in smoke|full) paired=pair-$2 ;; *) echo 'Use --paired smoke or full' >&2; exit 2 ;; esac
    shift 2
fi
cd "$(dirname "$0")/../../../.."
if [ -z "$paired" ]; then
    cargo build --release --frozen -p hocketd
fi
work=$(mktemp -d "${TMPDIR:-/tmp}/hocket-client.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
"$driver" -I -m venv "$work/venv"
py=$work/venv/bin/python
mkdir "$work/sdk" "$work/home"
cp -R sdk/python/src sdk/python/pyproject.toml sdk/python/README.md "$work/sdk/"
env -i PATH=/usr/bin:/bin HOME="$work/home" PIP_CONFIG_FILE=/dev/null \
    "$py" -I -m pip --disable-pip-version-check install --no-cache-dir --no-index \
    --find-links "$wheels" -q --only-binary=:all: "$work/sdk"
if [ -n "$paired" ]; then
    "$py" -I -B scripts/bench/repair/client/series.py "$out" "$@" --mode "$paired"
else
    "$py" -I -B scripts/bench/repair/client/series.py "$out" \
        --binary "${CARGO_TARGET_DIR:-target}/release/hocketd" "$@"
fi
