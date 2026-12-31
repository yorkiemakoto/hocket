#!/usr/bin/env bash
# Install the optional competitor toolchains that `hocket-bench --only compare`
# measures next to Hocket: OSS Monty, CPython on WASI/wasmtime, and Pyodide.
#
# Everything lands in target/bench-tools, which is gitignored: a standalone
# CPython, a venv with pydantic-monty and wasmtime, a CPython WASI build and
# the Pyodide npm package. Nothing is installed system-wide: no brew, no
# global pip, no changes outside this repository.
#
# Usage: scripts/bench-tools.sh [--force]
#
# Environment:
#   HOCKET_BENCH_TOOLS         install root (default: target/bench-tools)
#   HOCKET_BENCH_NPM_REGISTRY  registry for the Pyodide tarball; when unset the
#                              script probes registry.npmjs.org and then
#                              registry.npmmirror.com and uses the first that
#                              answers

set -euo pipefail

PBS_TAG=20261215
PY_VERSION=3.13.18
WASI_TAG=v3.15.3
WASI_ASSET=python-3.15.3-wasi_sdk-33.zip
PYODIDE_VERSION=0.28.2

root=$(cd "$(dirname "$0")/.." && pwd)
tools=${HOCKET_BENCH_TOOLS:-$root/target/bench-tools}
dl=$tools/downloads

force=0
if [ "${1:-}" = "--force" ]; then
  force=1
fi

log() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

# Verify cached archives too. Refuse unknown filenames and duplicate pins.
verify() {
  local archive=$1 name=$2 expected actual
  expected=$(awk -v name="$name" '$2 == name {print $1}' "$root/scripts/bench/archives.sha256")
  [[ $expected =~ ^[a-f0-9]{64}$ ]] || die "missing or ambiguous SHA-256 for $name"
  if command -v sha256sum >/dev/null; then
    actual=$(sha256sum < "$archive")
  else
    actual=$(shasum -a 256 < "$archive")
  fi
  [ "${actual%% *}" = "$expected" ] || die "SHA-256 mismatch for $name"
}

# fetch <url> <destination>
fetch() {
  if [ -s "$2" ] && [ "$force" -eq 0 ]; then
    verify "$2" "${2##*/}"
    return 0
  fi
  log "downloading $(basename "$2")"
  curl -fSL --retry 3 --retry-delay 2 -o "$2.part" "$1" || die "download failed: $1"
  verify "$2.part" "${2##*/}"
  mv "$2.part" "$2"
}

triple() {
  os=$(uname -s)
  arch=$(uname -m)
  case "$os:$arch" in
    Darwin:arm64) echo aarch64-apple-darwin ;;
    Darwin:x86_64) echo x86_64-apple-darwin ;;
    Linux:aarch64 | Linux:arm64) echo aarch64-unknown-linux-gnu ;;
    Linux:x86_64) echo x86_64-unknown-linux-gnu ;;
    *) die "unsupported platform: $os $arch" ;;
  esac
}

mkdir -p "$dl"

# 1. A standalone CPython: the system interpreter is too old for pydantic-monty.
py=$tools/cpython/python/bin/python3
if [ ! -x "$py" ] || [ "$force" -eq 1 ]; then
  target=$(triple)
  asset=cpython-$PY_VERSION+$PBS_TAG-$target-install_only.tar.gz
  archive=$dl/$asset
  fetch "https://github.com/astral-sh/python-build-standalone/releases/download/$PBS_TAG/$asset" "$archive"
  rm -rf "$tools/cpython"
  mkdir -p "$tools/cpython"
  tar -xzf "$archive" -C "$tools/cpython"
fi
[ -x "$py" ] || die "standalone CPython is missing at $py"
log "python: $("$py" -V 2>&1)"

# 2. A venv with the Monty bindings and the wasmtime bindings.
venv_py=$tools/venv/bin/python
if [ ! -x "$venv_py" ] || [ "$force" -eq 1 ]; then
  rm -rf "$tools/venv"
  "$py" -m venv "$tools/venv"
fi
log "installing pinned Monty and wasmtime wheels"
"$venv_py" -m pip install --quiet --disable-pip-version-check \
  --only-binary=:all: --require-hashes -r "$root/scripts/bench/requirements.txt"

# 3. CPython compiled to WASI, the module wasmtime runs.
wasi_dir=$tools/cpython-wasi
if [ ! -f "$wasi_dir/python.wasm" ] || [ "$force" -eq 1 ]; then
  fetch "https://github.com/brettcannon/cpython-wasi-build/releases/download/$WASI_TAG/$WASI_ASSET" "$dl/$WASI_ASSET"
  rm -rf "$wasi_dir"
  mkdir -p "$wasi_dir"
  unzip -q "$dl/$WASI_ASSET" -d "$wasi_dir"
fi
[ -f "$wasi_dir/python.wasm" ] || die "python.wasm is missing under $wasi_dir"

# 4. Pyodide, straight from the npm tarball, so no node_modules tree is needed.
pyodide_dir=$tools/pyodide/node_modules/pyodide
if [ ! -f "$pyodide_dir/pyodide.mjs" ] || [ "$force" -eq 1 ]; then
  tarball=$dl/pyodide-$PYODIDE_VERSION.tgz
  got=0
  for registry in ${HOCKET_BENCH_NPM_REGISTRY:-} https://registry.npmjs.org https://registry.npmmirror.com; do
    if [ -z "$registry" ]; then
      continue
    fi
    url=$registry/pyodide/-/pyodide-$PYODIDE_VERSION.tgz
    if ! curl -fsSI --max-time 10 -o /dev/null "$url"; then
      log "registry unreachable, trying the next one: $registry"
      continue
    fi
    log "downloading pyodide $PYODIDE_VERSION from $registry"
    if curl -fsSL --retry 3 --max-time 600 -o "$tarball.part" "$url"; then
      verify "$tarball.part" "${tarball##*/}"
      mv "$tarball.part" "$tarball"
      got=1
      break
    fi
  done
  [ "$got" -eq 1 ] || die "could not download pyodide $PYODIDE_VERSION"
  rm -rf "$pyodide_dir" "$tools/pyodide/node_modules/package"
  mkdir -p "$tools/pyodide/node_modules"
  tar -xzf "$tarball" -C "$tools/pyodide/node_modules"
  mv "$tools/pyodide/node_modules/package" "$pyodide_dir"
fi
[ -f "$pyodide_dir/pyodide.mjs" ] || die "pyodide.mjs is missing at $pyodide_dir"

log "monty: $("$venv_py" -c 'import importlib.metadata as m; print(m.version("pydantic-monty"))')"
log "wasmtime: $("$venv_py" -c 'import importlib.metadata as m; print(m.version("wasmtime"))')"
log "python.wasm: $wasi_dir/python.wasm ($(du -h "$wasi_dir/python.wasm" | cut -f1))"
log "pyodide: $PYODIDE_VERSION at $pyodide_dir"
log "done: hocket-bench --only compare picks these up automatically"
