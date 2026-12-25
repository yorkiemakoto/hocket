# Hocket

Hocket is a single-host execution kernel for cloud agents. It is built for
personal agents, coding agents, and self-hosted Code Mode backends that need
to run many agent tasks on one machine without giving each task its own
container.

Hocket treats one agent task as one schedulable unit. For each task it manages:

- an isolated git worktree,
- shell command execution under cgroup v2 / namespace / Landlock / seccomp limits,
- dependency downloads and a content-addressed cache,
- per-provider LLM stream quota,
- suspend/resume state when the task waits on an LLM response, a human
  approval, or an external API.

When a task suspends, Hocket releases its CPU and disk I/O quota while keeping
its worktree state and LLM stream reservation. Another task can immediately
use the released resources. The goal is simple: one machine should serve many
more concurrent agents than a container-per-task architecture.

## What Hocket is not

- Not a container runtime. It uses cgroup v2, namespaces, Landlock, and seccomp
  directly.
- Not an LLM gateway. It manages per-provider stream quotas as part of the task
  ledger, but does not proxy model traffic.
- Not a git reimplementation. It uses `gix` and `git2` for worktree lifecycle.

## Who it is for

- Teams running cloud personal agents with many suspended tasks.
- Teams building Code Mode execution backends.
- Teams self-hosting coding agents that need worktree isolation and high
  concurrency on one host.
