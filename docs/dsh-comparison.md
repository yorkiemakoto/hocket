# One repair or two? A 20-issue DSH comparison

**Both Hocket strategies delivered a verified patch on the same 14 of 20
issues. One native DSH attempt delivered 13.** Adaptive used 28 model calls
against Parallel's 40, a 30% reduction. Its total time was 1.38 seconds
longer across the 20 issues. Native DSH had the shortest total time and the
lowest token use.

![Native DSH passed 13 of 20 issues with 20 calls in 69.63 seconds. Parallel and Adaptive passed the same 14 with 40 and 28 calls in 106.82 and 108.20 seconds.](images/dsh-trials.svg)

[Per-issue results](#each-decision) · [CSV](dsh-trials/issues.csv) ·
[Candidate observations](dsh-trials/observations.jsonl) ·
[Protocol fixed before sampling](https://github.com/yorkiemakoto/hocket/blob/1fc2c0bda39a3e7b146ab4ff60e8a39ed224d44d/scripts/bench/dsh/PROTOCOL.md) ·
[Reproduce](../scripts/bench/dsh/README.md)

## What changed the result?

All three passed 13 issues and all three missed six. The single difference
was [xarray #2097](https://github.com/pydata/xarray/issues/2097). A Python
object could have a `values` attribute without being an array. Native DSH
and Parallel's minimal attempt still failed that check. Parallel's second
proposal and Adaptive's first proposal each narrowed the conversion and
passed all 18 checks. With one discordant issue, this run cannot establish a
general accuracy gain or isolate the effect of parallelism from the prompt
and model sampling.

- **One answer quickly.** Native DSH took 69.63 seconds in total. This was
  one model-generated repair using the native editor and shell, with the
  affected excerpts supplied. The DSH profile had no Hocket bundle, tools
  or port.
- **Two options to review.** Parallel produced two passing proposals on nine
  issues. On pytest #7392 and xarray #2097 the second proposal rescued a
  failed first attempt. Native DSH also passed #7392 on its own sample.
- **Fewer requests for a single answer.** Across 16 single-file issues,
  Adaptive stopped after 12 first passes. Its four fallbacks produced no
  extra passes. On four multi-file issues it started both proposals. The two
  proposals for xarray #3992 produced the same tree, so the plugin ran one
  visible test job. Both copies failed the independent replay.

## Selection and regressions

Before sampling we fixed the [case list and order](../scripts/bench/dsh/cases.json).
A proposal had to pass every target and seven existing controls for that issue.
We picked the minimal proposal when both passed, regardless of completion order.
If neither passed, we returned no patch. We recorded the decision before reading
diffs, applying the chosen revision or inspecting any additional tests.

| Strategy | Any candidate passed replay | Chosen on visible tests | Chosen and passed replay | No patch | Chosen with a regression |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native DSH | 13/20 | 13 | 13/20 (65%) | 7 | 0/13 |
| Hocket Parallel | 14/20 | 14 | 14/20 (70%) | 6 | 0/14 |
| Hocket Adaptive | 14/20 | 14 | 14/20 (70%) | 6 | 0/14 |

The **any** column is an upper bound for a selector given those candidates.
It cannot justify swapping the submitted patch after seeing the replay.
The **chosen and passed** column is the primary outcome. The two counts
happened to match in every arm.

Across the 20 original trees, 33 target tests failed and 326 controls passed.
The upstream repairs passed all 359. The visible set comprised the 33 targets
and 140 controls. The replay added 185 upstream controls and a previously
identified dictionary compatibility check for xarray #3676. Every issue had
held-out checks. All 86 exported patches were reapplied separately to clean
copies. We also retested the actual delivered files using pytest's JUnit XML
output. All 729 test cases across 41 deliveries passed (231, 249 and 249).
The count includes repeated executions of the same checks.

| Strategy | Model proposals | Exported patches | Patches breaking a control | Issues affected | Incomplete replays |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native DSH | 20 | 20 | 1 | 1 | 0 |
| Parallel | 40 | 38 | 2 | 1 | 1 |
| Adaptive | 28 | 28 | 3 | 2 | 0 |

All three strategies broke a previously passing log capture test on
[pytest #9877](https://github.com/pytest-dev/pytest/issues/9877).
Adaptive's second attempt on [xarray #3676](https://github.com/pydata/xarray/issues/3676)
also broke existing behavior, including dictionary merging. None was selected.
Parallel produced no usable minimal proposal on pytest #7322 or xarray #3676.
On pytest #7569 its unselected second proposal caused pytest to exit with an
internal error in both runs. We cannot classify individual checks on that
proposal. The selected first proposal passed replay.

## Time and cost

| Strategy | DSH through cleanup | End to end | Median | P95 | Model requests | Total tokens |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Native DSH | 55.69 s | 69.63 s | 3.31 s | 4.56 s | 20 | 48,766 |
| Parallel | 92.03 s | 106.82 s | 5.66 s | 6.26 s | 40 | 99,755 |
| Adaptive | 92.86 s | 108.20 s | 5.60 s | 6.35 s | 28 | 77,770 |

Time starts at the launch of a fresh DSH process. The first column includes
model time, visible tests, any Hocket import, diff review by the script,
application and trial cleanup. End to end adds checking the selected patch
in a fresh tree. It includes failed cases and stops at abstention if no patch
is selected. Median and nearest-rank P95 use those 20 end-to-end times.
Common repository setup, daemon startup, billing probes, the extra JUnit
cross-check and unselected replays are outside this clock. Adding per-case
repository setup gives 75.80, 112.46 and 113.74 seconds, respectively.
No human approval time is simulated.

| Strategy | Input miss | Input hit | Hit share | Output | Estimated CNY | CNY if uncached | Estimated CNY per verified fix |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Native DSH | 3,973 | 41,984 | 91.4% | 2,809 | 0.01605 | 0.05719 | 0.00123 |
| Parallel | 7,706 | 84,348 | 91.6% | 7,701 | 0.04020 | 0.12286 | 0.00287 |
| Adaptive | 5,536 | 67,830 | 92.5% | 4,404 | 0.02451 | 0.09098 | 0.00175 |

**The account balance fell by CNY 0.05 over the batch.** The 88 successful
generation POSTs reported 226,291 tokens. Their [off-peak list price](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/)
was CNY 0.08075424 at CNY 1 per million uncached input tokens, 0.02 for
cached input and 4 for output. The two [account balance](https://api-docs.deepseek.com/api/get-user-balance/)
readings had cent precision. The second was requested after a six-second
wait. Rounding alone cannot explain the gap. We have no itemized billing
or verified explanation for the difference. **Actual charges per strategy
are unavailable.** No portion of the observed change was allocated to an arm.

Adaptive used 22.0% fewer tokens than Parallel. At the observed cache mix its
estimated API cost was 39.0% lower. Repricing the same tokens as entirely
uncached reduces that difference to 25.9%. Shared prompts and earlier trials
can warm the cache even with interleaved order. This is a price sensitivity
calculation. It does not predict cold-cache latency or include local compute.

## Each decision

Each cell gives the selected proposal and end-to-end seconds. M means minimal,
R means robust, and a dash means no patch. Every M and R below passed independent
replay. Native DSH made one request per issue and Parallel made two.

| Issue | Native DSH | Parallel | Adaptive | Adaptive requests |
| --- | ---: | ---: | ---: | ---: |
| [flask #5010](https://github.com/pallets/flask/issues/5010) | M · 3.44 | M · 5.83 | M · 4.58 | 1 |
| [pytest #9877](https://github.com/pytest-dev/pytest/issues/9877) | — · 2.42 | — · 4.03 | — · 5.43 | 2 |
| [pytest #7792](https://github.com/pytest-dev/pytest/issues/7792) | — · 2.74 | — · 4.37 | — · 5.70 | 2 |
| [pytest #5606](https://github.com/pytest-dev/pytest/issues/5606) | M · 2.75 | M · 4.54 | M · 4.66 | 1 |
| [pytest #6189](https://github.com/pytest-dev/pytest/issues/6189) | M · 3.97 | M · 5.64 | M · 4.83 | 1 |
| [pytest #7322](https://github.com/pytest-dev/pytest/issues/7322) | — · 2.20 | — · 3.52 | — · 6.01 | 2 |
| [pytest #7392](https://github.com/pytest-dev/pytest/issues/7392) | M · 3.16 | R · 5.21 | M · 4.69 | 1 |
| [pytest #7517](https://github.com/pytest-dev/pytest/issues/7517) | M · 5.17 | M · 7.57 | M · 6.81 | 1 |
| [pytest #7569](https://github.com/pytest-dev/pytest/issues/7569) | M · 3.33 | M · 4.95 | M · 4.42 | 1 |
| [pytest #7486](https://github.com/pytest-dev/pytest/issues/7486) | M · 3.00 | M · 5.81 | M · 4.70 | 1 |
| [xarray #2097](https://github.com/pydata/xarray/issues/2097) | — · 3.27 | R · 5.76 | M · 5.75 | 1 |
| [xarray #3094](https://github.com/pydata/xarray/issues/3094) | M · 4.19 | M · 6.02 | M · 6.09 | 2 |
| [xarray #3150](https://github.com/pydata/xarray/issues/3150) | M · 4.56 | M · 6.03 | M · 5.80 | 1 |
| [xarray #3304](https://github.com/pydata/xarray/issues/3304) | M · 4.02 | M · 6.26 | M · 6.18 | 2 |
| [xarray #3676](https://github.com/pydata/xarray/issues/3676) | — · 3.02 | — · 4.15 | — · 6.35 | 2 |
| [xarray #3992](https://github.com/pydata/xarray/issues/3992) | — · 3.28 | — · 4.42 | — · 4.44 | 2 |
| [xarray #4074](https://github.com/pydata/xarray/issues/4074) | M · 3.71 | M · 5.67 | M · 5.49 | 1 |
| [xarray #4354](https://github.com/pydata/xarray/issues/4354) | M · 4.52 | M · 5.84 | M · 5.86 | 1 |
| [xarray #4627](https://github.com/pydata/xarray/issues/4627) | M · 3.82 | M · 5.86 | M · 5.71 | 1 |
| [xarray #6931](https://github.com/pydata/xarray/issues/6931) | — · 3.04 | — · 5.34 | — · 4.71 | 2 |

## Scope of the evidence

This was a single interleaved pass on 2026-12-31, 00:38–00:44 Beijing time,
on one Apple M6 running macOS 27.0 arm64. We used Hocket at
[the protocol commit](https://github.com/yorkiemakoto/hocket/commit/1fc2c0bda39a3e7b146ab4ff60e8a39ed224d44d),
a debug daemon, DSH 0.2.2-rc.5, Node 26.13.1 and Python 3.9.6. See the
[run record](dsh-trials/run.json) for hashes and the balance delta.

Every generation requested `deepseek-flash` via DSH's official provider with
thinking off and a 2,048-token output limit. DeepSeek's
[model table](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/)
identified that alias as DeepSeek-V4.1-Flash-1214. The auxiliary stream reader
did not capture server labels on any request. We verified the requested alias
and usage, but cannot independently attest the serving build. Counts exclude
catalog lookups and account probes.

This pilot reuses known cases from [SWE-bench Verified](https://huggingface.co/datasets/SWE-bench/SWE-bench_Verified/tree/78f471bf655a3137b2e8a75af1501690ec009ec3).
We selected one Flask, nine pytest and ten xarray issues. Upstream edit
locations determined which old source excerpts to supply. The model received
no upstream fix or test patch. Native and Parallel shared an identical minimal
prompt on every issue. Adaptive changes instructions and can pass limited
failure feedback to its second attempt. All arms used the same pinned Python
environment and tests. Native shell execution and Hocket workspace execution
have different isolation and startup paths. Each replay used the same macOS
sandbox. One draw per strategy, prior exposure to these issues, a small test
subset and scripted approvals limit generalization. The results apply to this focused
repair experiment. A full SWE-bench score and production costs remain unmeasured.
