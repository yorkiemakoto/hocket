# Offline repair tools

For a working example, start with [eight local repairs](../../../sdk/python/README.md#repair-a-local-fixture-offline).
For timings and limitations see the [four-source results](../../../docs/repair-w4.md).
No archived run, network access or model account is needed to test the verifiers.
Use Python 3.12 on POSIX to include the process-group tests. Set
`PYTHON_DRIVER` to an absolute interpreter path if needed. From the
repository root, run each directory separately because the generations
have different modules named `verify`.

```sh
(
  set -eu
  py=${PYTHON_DRIVER:-python3.12}
  "$py" -IB -c 'import os,sys; assert os.name == "posix" and sys.version_info >= (3, 11)'
  for suite in . fair scale client; do
    "$py" -IB -W error -m unittest discover -s "scripts/bench/repair/$suite"
  done
)
```

The tests generate temporary synthetic inputs for rankings, saturation,
out-of-order events, missing records, cancellations and cleanup. They use
the small source fixtures and the existing [interval trace](../../../docs/deepseek-intervals.jsonl).
They never recreate historical measurements.

## Historical tools

Use the [pinned export instructions](../../../docs/repair-w4.md#verify-offline)
before running archive checks. The export contains the data, original
protocol text, SDK packaging metadata and matching code. Run the commands
below from the **export directory**. The identity and candidate gates,
`*_report.py`, `*_audit.py`, the paired and crossover comparisons, and the
publication modes of the fair and scale tools expect files there. Old
locks and approvals describe historical runs only. Copying data into
today's checkout cannot reproduce a source-pinned run.

```sh
(
  set -eu
  r=scripts/bench/repair
  c=$r/client
  python3 -B "$r/audit.py" docs/repair-replay --check
  python3 -B "$r/fair/verify.py" docs/repair-fair --check
  for name in scale extension mapping contention; do
    python3 -B "$r/scale/verify.py" "docs/repair-$name" --check
  done
  for name in client client-rejected client-preflight client-pilot client-cross client-example paired; do
    python3 -IB "$c/verify.py" "docs/repair-$name" --check
  done
  python3 -IB "$c/paired_report.py"
  python3 -IB "$c/diagnosis_report.py"
  python3 -IB "$c/identity_report.py" docs/repair-identity
  python3 -IB "$c/candidate_audit.py"
  python3 -IB "$c/series_report.py"
)
```

For the earlier supervisor recheck, use its own pinned tree. Run this
separately from the **Git repository root** with that commit available.

```sh
(
  set -eu
  out=$(mktemp -d)
  git archive -o "$out/source.tar" 60ed9130bf8dcc9bd479b84d62eff867e236ce53 docs scripts sdk
  tar -xf "$out/source.tar" -C "$out"
  cd "$out"
  python3 -IB scripts/bench/repair/client/recheck_audit.py
)
```
