# DSH paired repair pilot · 2026-12-31

Freeze this file, the drivers and [case order](cases.json) before sending any
live repair request. Use one block per issue, all three arms once, no rerolls.
One block at a time on one Mac. Cycle through all six orders three times plus
NPA and APN, shuffled with Python seed 497. A previous pilot used these issues.
This is a new run with known cases, unsuitable for estimating general agent accuracy.

## Inputs

Use the pinned SWE-bench Verified parquet, 20 pre-fix trees, original upstream
test patches, and byte-identical pilot task inputs. The upstream repair locates
the excerpt windows. Only the issue and old code, instructions and strategy
enter the prompt. No test output, gold edits or shell commands. Use the same
DSH 0.2.2-rc.5 official DeepSeek Flash route, thinking off, no sampling override,
one user message per request and a limit of 2,048 output tokens per request.
The model alias can move. Record response labels and run in one contiguous window.

- **N** uses a fresh base-only DSH process with no Hocket port or tools. Make one
  minimal proposal via DSH's model service, then use native edit and bash tools.
- **P** loads the released workspace interface from the tested checkout. Run
  hocket_parallel with its default both strategy. The minimal prompt matches N
  exactly. A simultaneous second request asks for a root-cause repair.
- **A** uses the same plugin with adaptive scheduling. Try a minimal change on
  single-file issues and use the plugin's normal fallback on eligible failures.
  Multiple files start two requests together. Adaptive adds distinct instructions
  and may supply a failure category and a bounded previous proposal.

This measures controlled edits with scripted approvals, not autonomous repository
discovery. No human chooses between patches. Both Hocket arms use the same local
daemon, the same start command and independent trials. The daemon stays idle
during N. Use fresh, identical tracked trees and the same pinned Python environment.
The driver approves only the planned tools and bounds proposed edits. Use a
disposable host. The plugin is not an isolation boundary.

## Decision and replay

1. Before generation verify every target fails and every control passes on
   the original tree. Verify the upstream repair passes all checks. Stop on drift.
2. Run the 33 issue-specific target checks and seven visible controls per issue
   (173 total across the set). Select the first fully passing proposal in
   **minimal, robust** order regardless of completion order. If neither passes,
   return no patch. A skipped trial or an untested duplicate cannot displace
   a tested repair. For N use the same rule with one proposal.
3. Record the choice **before** opening diffs or running additional tests.
   For Hocket, use diff, apply the exact reviewed revision in the disposable
   checkout and drop the trials. Check the index and the applied file bytes.
4. Replay each exported patch separately in a fresh pre-fix copy under the same
   offline runner. Repeat the 173 checks plus 185 additional PASS_TO_PASS tests
   and the previously identified xarray #3676 dictionary check. Count a
   regression when a previously passing check fails. Separate incomplete
   checks from observed failures. There is no reselection after replay.
5. Primary endpoint is **selected and all replay checks passed / 20**.
   Also report visible passes, abstentions, issues with any fully passing
   candidate, and regressions on both selected and all attempted patches.
   Keep malformed proposals, edit failures and misses in the denominator.
   Flag infrastructure interruptions and preserve partial attempts.

## Clocks and money

Report both fresh DSH launch through decision, apply and cleanup, and the
end-to-end duration through independent verification of the selected patch
(or abstention). Count unsuccessful cells too. Exclude common repository setup,
daemon boot, billing probes and replay of unselected alternatives. Show sums,
nearest-rank P95 and median. Compare paired outcomes, not just group totals.

Count model POSTs, reported input misses, input hits and output. No more than
100 model requests. Use DeepSeek's off-peak CNY rates per million tokens
(1 / 0.02 / 4 respectively) only during the specified off-peak window.
Also price the identical workload with no cache hits. Measure the account
balance change around the whole run separately. Cent rounding, settlement
and unrelated activity preclude attributing a balance change to a single arm.
No inferred price is an invoice. Do not expose keys, balances, user data,
raw model text or live approval logs.

[DeepSeek model and price table](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/)
and [account balance API](https://api-docs.deepseek.com/api/get-user-balance/).
