#!/usr/bin/env bash
# Run in a disposable container. Both drivers put their temporary trees
# beside the Go clone or the fork report, so keep both paths off bind mounts.
set -euo pipefail
scratch=$(mktemp -d /tmp/hocket-overlay.XXXXXXXX)
cd "$scratch"
mkdir results
mv /results/environment.txt /results/runner.txt
{
  head -n 3 /results/runner.txt
  uname -smr
  nproc
  echo "filesystem $(stat -f -c %T .)"
  git --version
  python3 --version
  for limit in cpu.max memory.max pids.max; do
    if [[ -r /sys/fs/cgroup/$limit ]]; then
      echo "$limit $(cat "/sys/fs/cgroup/$limit")"
    fi
  done
  (cd /input && sha256sum baseline candidate workspaces*.py workspaces_overlay.sh)
} | tee /results/environment.txt
if [[ $(stat -f -c %T .) != overlayfs ]]; then
  echo "The container scratch directory must use OverlayFS." >&2
  exit 1
fi

# Copy only the benchmark inputs. The worker and the driver run from the
# same layer. The only data copied back are full or partial measurements.
cp -R /input/go .
cp /input/{baseline,candidate,workspaces*.py} .
export PYTHONDONTWRITEBYTECODE=1
trap 'cp -R results/. /results/' EXIT
python3 workspaces_linux.py results --go go --base baseline --head candidate --require-overlayfs
python3 workspaces_fork.py results/fork.json --go go --daemon candidate | tee results/fork.md
