# Installed-client decision after the pilot

Freeze before collecting any 1,024 or 16-source cell. Keep the original
[plan](PROTOCOL.md), pilot and rejected example. No pilot repeat.

The eight-repair example on 394501e completed all commands and rejected
a real command-section header. Corrected the final log check in 2a09bf3
before the pilot. The three N=128 pilot cells on that revision yielded
the following p95s on all 56 timed Git checks, in milliseconds.

| Path | Planned | Receipt to permit | POST | Ack to observed slot | Payload exit to done |
|---|---:|---:|---:|---:|---:|
| A | 435.159 | 385.269 | 0 | 0.376 | 2.679 |
| P | 479.757 | 429.467 | 4.033 | 1.616 | 2.734 |
| G, rejected | 1491.384 | 1387.387 | 2.146 | 0.648 | 3.961 |

G recorded a failed read before command entry at permit 318 after all
short checks finished. Its original error string was not retained. Only
119/128 repairs were verified. It is a negative diagnostic observation
with no pass or full throughput claim. A and G both met the predeclared
outer-wait trigger on complete short-command schedules.

## One common scheduling change

Use the optional SDK CallQueue for a, p, g. Keep BatchQueue on A, P, G.
Charge elapsed permit time across first turns of actual calls and
already-started work with a shared two-start window. Each new call gets
one first turn, even a bulk call. Rotate those turns by producer and use
FIFO within that producer. This avoids carrying earlier service debt
into the order of concurrent first turns. The original 16-source
[experiment](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-scale.md#increasing-the-number-of-active-producers)
charged the first-turn group by source too and delayed Git 0.

Rotate all remaining tails and continuations using measured per-producer
service and alternating lanes, including the first fix. The policy can
reward producers that split calls. It provides no hard bound. Do not
change payload, implementation of any operation, host gates, successful
observation or measurement clock. All SDK paths use the same wheel in
the formal comparison. Each type of command is eligible under the same
rules. No additional parameter selection.

## Failure handling for independent paths

Keep the original order. On a failed SDK terminal snapshot, preserve
only fixed category hints derived from the error. If a G or g cell
fails this way, stop both auto variants. Retain the failure, classify
all remaining auto plans as unstarted and count missing checks at
infinity. Keep any previously completed auto rows separately and give
no auto verdict. Continue only the untouched A and P cells with the
same guards in their original order. No substitution or retry. Other
in-arm errors and host stops retain the original stopping rules.
