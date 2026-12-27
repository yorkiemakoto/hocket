#!/bin/sh
# Private Python installation. Do not build or implicitly select a daemon.
set -eu
umask 077
: "${PYTHON_DRIVER:?Set PYTHON_DRIVER to Python 3.12.16}"
: "${WHEELHOUSE:?Set WHEELHOUSE to the local wheel directory}"
: "${HOCKETD:?Set HOCKETD to the pinned absolute release path}"
case "${1:-}" in smoke|fault|full|plan) ;; *) echo "Use plan, smoke, fault or full and a new directory" >&2; exit 2 ;; esac
test "$#" = 2
wheels=$(cd "$WHEELHOUSE" && pwd)
out=$2
case "$out" in /*) ;; *) out="$PWD/$out" ;; esac
cd "$(dirname "$0")/../../../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/hocket-identity.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/sdk" "$work/home"
cp -R sdk/python/src sdk/python/pyproject.toml sdk/python/README.md "$work/sdk/"
"$PYTHON_DRIVER" -I -m venv "$work/env"
py=$work/env/bin/python
env -i PATH=/usr/bin:/bin HOME="$work/home" PIP_CONFIG_FILE=/dev/null \
    "$py" -I -m pip --disable-pip-version-check install --no-cache-dir --no-index \
    --only-binary=:all: --find-links "$wheels" -q "$work/sdk"
env -i PATH=/usr/bin:/bin HOME="$work/home" "$py" -I -B \
    scripts/bench/repair/client/identity_run.py "$1" "$out" "$HOCKETD"
