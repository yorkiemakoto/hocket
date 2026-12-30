# Reproduce the three-arm DSH repair comparison

Read the [selection rule and protocol](PROTOCOL.md) and the
[results](../../../docs/dsh-comparison.md) before comparing modes.
The run separates a one-shot DSH edit from Hocket's two strategies.
The decision is written before any held-out check runs.

## Verify the published data offline

From the repository root with Python 3.9 or newer, run the following commands.
No DSH, credentials or dependencies are needed for this step.

```sh
python3 -B scripts/bench/dsh/test_report.py
python3 -B scripts/bench/dsh/report.py
```

The [public observations](../../../docs/dsh-trials/observations.jsonl) contain
one row per issue and arm in execution order. The scorer verifies 60 cells,
the common minimal prompt digests, the predeclared choice, replay outcomes,
model POST counts, token arithmetic and the [per-issue CSV](../../../docs/dsh-trials/issues.csv).
It prints the totals, P95 and paired outcomes in native / parallel / adaptive order.
This offline step checks consistency. It cannot regenerate an unavailable model response.

- [cases.json](cases.json) maps the SWE-bench instance ID (ending in a **PR** number)
  to the GitHub **issue**. N, P and A are native, fixed parallel and adaptive.
  The visible and held arrays are zero-based indices into that row's PASS_TO_PASS list.
- Each string in `visible` and `replay` starts with the FAIL_TO_PASS targets,
  followed by the seven visible controls. Replay adds the held controls, then
  the dictionary compatibility check on xarray #3676. A dot means pass, F means
  fail and ? means incomplete. Null means no test at that stage. A generated
  proposal that never became a patch has no replay.
- `regressions` and `any_regression` are issue indicators, for the chosen patch
  and for any candidate, respectively. A target still failing is a miss.
  A failed control is a regression. A run that did not finish is counted separately.
- `delivery_us` and `e2e_us` use microseconds. `cost_units` and
  `uncached_units` use hundred-millionths of a yuan at the protocol tariff.
  `responses` contains one entry per successful model POST. Null means the
  secondary stream reader could not capture a model label. It does not
  invalidate the independent DSH usage event. The two account probes sit
  outside the model request counts.

## Prepare the same tasks

The paid driver targets a disposable, **macOS arm64** test machine with
Command Line Tools Python 3.9.6, sandbox-exec, Node 26.13.1, pnpm 12.23.0,
DSH 0.2.2-rc.5, Git and Rust. The evaluator uses an isolated environment and
a read-only filesystem policy for the checkout. Native bash uses DSH's
workspace-write sandbox. Every replay uses the same macOS sandbox. Hocket
commands themselves run as the daemon user. Keep unrelated data, credentials
and services off the machine. Inspect the approval policy before a live run.

Use the [pinned dataset](https://huggingface.co/datasets/SWE-bench/SWE-bench_Verified/tree/78f471bf655a3137b2e8a75af1501690ec009ec3)
and one local bare repository per project. Reuse a cache where possible.
The following commands create a private directory and fetch only missing inputs.
They do not post to any project.

```sh
set -eu
umask 077
bench="$PWD/scripts/bench/dsh"
work=$(mktemp -d /tmp/dsh-compare.XXXXXXXX)
cache="${DSH_BENCH_CACHE:-$work/cache}"
mkdir -p "$cache/mirrors"
rev=78f471bf655a3137b2e8a75af1501690ec009ec3
if [ ! -f "$cache/verified.parquet" ]; then
  curl --fail --location --output "$cache/verified.parquet" \
    "https://huggingface.co/datasets/SWE-bench/SWE-bench_Verified/resolve/$rev/data/test-00000-of-00001.parquet"
fi
for project in pallets/flask pytest-dev/pytest pydata/xarray; do
  target="$cache/mirrors/${project##*/}.git"
  if [ ! -d "$target" ]; then
    git clone --bare --single-branch --no-tags "https://github.com/$project.git" "$target"
  fi
done

/usr/bin/python3 -m venv "$work/dataset"
"$work/dataset/bin/pip" install duckdb==1.4.4
/usr/bin/python3 -m venv "$work/checks"
"$work/checks/bin/pip" install -r "$bench/requirements.txt"
npm ci --prefix plugins/dsh --ignore-scripts
cargo build --locked -p hocketd
export HOCKETD_BIN="$PWD/target/debug/hocketd"
runner="$work/dataset/bin/python"
"$runner" -B "$bench/prepare.py" "$cache" "$work/study"
"$runner" -B "$bench/run.py" "$work/study"
```

Preparation verifies the parquet digest and all 20 prompt input hashes,
extracts the pre-fix trees, applies the upstream test patches, supplies
pytest's missing generated version file, and validates the original and
upstream-repaired controls. No upstream solution goes into the run checkout.
The last command boots both profiles on a local Flask fixture with synthetic
answers. It exercises an abstention and two robust selections without paid calls.

## Opt in to a new paid sample

Use an authorized official DeepSeek CNY account configured in the normal DSH
credential store. Check the rate and balance first. Do not put keys in files
under the run root, command arguments or the repository. The separate balance
probe requests only the official account endpoint. The run retains the change,
never the account balances. No model key is passed to the daemon or test process.

The following step sends the public issue excerpts to DeepSeek. It can spend
money on up to 100 requests. Use the same off-peak window as the report and
check the [tariff](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/).
The offline scorer rejects weekday peak hours under this protocol.
Run in the same shell and use a new output directory.

```sh
"$runner" -B "$bench/run.py" "$work/study" --live
python3 -B "$bench/report.py" --export "$work/study" --data "$work/report"
python3 -B "$bench/report.py" --data "$work/report"
python3 -B "$bench/recheck.py" "$work/study"
```

The runner records the input hashes and commit, then refuses to overwrite
a started live batch. Preserve partial runs and disclose interruptions.
Model sampling, prompt cache state and service latency can change the results.
Keep the private logs, worktrees and patches local. Only the allowlisted export
is intended for review and sharing.


The last command copies the actual delivered files into fresh source trees
and reads pytest JUnit XML independently of the patch replay's console parser.
It requires the retained local worktrees. The measured drivers are pinned in
[the original commit](https://github.com/yorkiemakoto/hocket/tree/1fc2c0bda39a3e7b146ab4ff60e8a39ed224d44d/scripts/bench/dsh).
After sampling we added this optional XML check and changed the auxiliary
model-label reader to read the opening stream event before cancellation.
The archived response labels remain unknown. No model requests were repeated.
