# Technical Design

| | |
|---|---|
| **Status** | Describes Hufu 1.5 as implemented |
| **Last updated** | 2026-12-24 (usage limits and their part in pools, section 3.1; `images`, `own_mcp` and `approvals` in the task spec, section 4; exit code 9 for a job's question; questions to the requester, section 8.2); 2026-12-24 (locks that say whether a runner or a driver lives, sections 8, 9.7 and 14; steps of computer use skip the queue; cancelling reaches the tally checks); 2026-12-24 (failed tool calls with their reason and `tool_failures`, section 7; waiting jobs start in submission order without the daemon, section 8; heartbeats that do not wait for the disk, section 6; the daemon reads only jobs that have not ended, and `retention.raw_max_age`, section 14); 2026-12-16 (a profile whose agent became another one, `Adapter::successor`, section 15); 2026-12-15 (which adapters take `add_dirs` and `allow_execute`, `session_usage` in the result, section 7.2); 2026-12-15 (a mission's report is written before its final state is saved, and an answered question is not returned again, sections 9.5 and 9.7); 2026-12-14 (an interrupt stays an interrupt when a tool call ends first, section 8.1; taking and withdrawing a message take turns under a lock, section 8.1; `add_dirs` in the task spec; runs below `full-access` the same for every agent: the run request's allowed commands, a note for agents that stop at approvals, unfinished turns continued by the runner, section 8.1, and `allow` on denied actions; `allow_execute` for every adapter with command rules; change lists read the repositories inside a plain directory; shared-workspace warning; daemon log lines; `hufu logs -f` reads only what was added; MCP: every call on its own thread with a gate of eight, a lock for configuration writes, slow calls as tasks, `pollIntervalMs: 1000`); 2026-12-09 (1.3.0: a wait returns with the first job that ends and the end of its final message, a long final message keeps its start and its end, waits on threads of their own and as background tasks, section 11; 2026-12-08, 1.2.0: talking to a running job, section 8.1, and a set lifetime for every file, section 14; 1.1.3: the caller as advisor, section 9.5; 1.1.2: cleanup of old worktrees, `hufu_prune`; Grok Build adapter and setup host; earlier: rewritten after implementation, with a synchronous core, own protocol clients, accounts and pools, setup, daemon, three platforms) |
| **Related** | [Architecture](../architecture/architecture.md), [Adapter contract](adapter-contract.md), [Requirements](../requirements/requirements.md), [User guide](../guide/user-guide.md) |

This document turns the [architecture](../architecture/architecture.md) into concrete formats and
behaviours: the source layout, configuration, the task spec, the on-disk store, the event and
result shapes, the runner, the mission protocol, the MCP server and the test strategy. How
individual agents are driven is in the [adapter contract](adapter-contract.md). How to use the
result is in the [user guide](../guide/user-guide.md).

## 1. Stack

| Concern | Choice | Notes |
|---|---|---|
| Language | Rust, edition 2024, minimum version 1.89 | [ADR-0007](../adr/0007-implement-in-rust.md) |
| Concurrency | Threads and blocking I/O. No async runtime | [ADR-0009](../adr/0009-synchronous-core-and-own-protocol-clients.md) |
| CLI | `clap` (derive) | |
| Serialization | `serde`, `serde_json`; `serde-saphyr` for YAML | YAML 1.2 rules: only `true` and `false` are booleans, so a profile named `y` or `no` stays a string |
| JSON Schema | A validator written for Hufu, covering the subset that agents' structured output uses | `hufu-core/src/schema.rs` |
| ACP client | Written for Hufu on `serde_json`: JSON-RPC 2.0 over the agent's stdio, protocol version 1 | [ADR-0009](../adr/0009-synchronous-core-and-own-protocol-clients.md) |
| MCP server | Written for Hufu on `serde_json`: newline-delimited JSON-RPC over stdio | Same record |
| Process control | `std::process`, plus `libc` on Unix and `windows-sys` on Windows | All platform differences are in `hufu-contract/src/proc.rs` |
| Randomness | `getrandom`, for ids | |
| Tests | `cargo test`. End-to-end tests run the built binary against fake agents that live in the binary itself | Section 13 |
| Distribution | One `hufu` binary per platform; static on Linux | [Deployment](../deployment/deployment.md#3-install) |

That is the whole dependency list. The release profile optimizes for size, uses thin LTO and strips
symbols; a release binary is about 4 MB.

## 2. Source layout

All code, including its manifests and tests, lives under [`src/`](../../src/README.md), which is a
Cargo workspace. The repository root holds only documentation and repository metadata.

```text
src/
├── Cargo.toml  Cargo.lock  rustfmt.toml
├── crates/
│   ├── hufu-contract/      # what adapters and the core share; depends on nothing of Hufu's
│   │   └── src/            # types (Adapter trait, Profile, Capabilities, RunRequest, RunOutcome),
│   │                       # event, proc (processes on three platforms), time, json
│   ├── hufu-adapters/      # one module per adapter
│   │   └── src/            # codex_cli, agy_cli, grok_cli, cursor_cli, claude_cli, kimi_cli, pi, acp,
│   │                       # external, common
│   ├── hufu-core/          # everything agent-agnostic
│   │   └── src/
│   │       ├── config      # config files, merge, validation, editing
│   │       ├── spec        # task spec and the normalized job spec
│   │       ├── submit      # validation, profile and pool resolution, launching runners
│   │       ├── runner      # one process per job: slot, attempts, heartbeat, timeouts, result
│   │       ├── slots       # concurrency limits as files
│   │       ├── store       # job directories, atomic writes, lost-job detection
│   │       ├── workspace   # git worktrees, change detection
│   │       ├── tally       # acceptance checks
│   │       ├── schema      # JSON Schema validation
│   │       ├── capability  # computer-use routing, grants, pre-flight
│   │       ├── mission     # advisor loop, plan and verdict handling, budgets
│   │       ├── setup       # registering with host agents
│   │       ├── doctor      # health check and self-test
│   │       ├── update      # `hufu update`: release manifest, SHA-256, replacing the program
│   │       └── ops         # configuration edits and pruning shared by CLI and MCP
│   ├── hufu-mcp/           # MCP server
│   ├── hufu-daemon/        # optional daemon
│   ├── hufu-testing/       # fake agents and the conformance suite
│   └── hufu-cli/           # the `hufu` binary: commands, human and JSON output, exit codes
│       └── tests/e2e/      # end-to-end tests
├── install/                # install.sh, install.ps1
└── integrations/
    └── claude-code/        # skill and CLAUDE.md snippet
```

Dependency rule, enforced by the crate graph: `hufu-core` and `hufu-adapters` each depend on
`hufu-contract` and not on each other. `hufu-mcp` and `hufu-daemon` depend on `hufu-core`.
`hufu-cli` depends on all of them and wires the adapters in through the `AdapterRegistry` trait.

## 3. Configuration

Two files, merged key by key with the project file winning:

| File | Scope |
|---|---|
| `~/.hufu/config.yaml` (or `$HUFU_HOME/config.yaml`) | User-wide profiles and defaults |
| `<project>/.hufu/config.yaml` | Project overrides; safe to commit because it holds no secrets. Found by walking up from the workspace |

Under both lie the **presets**: one profile per supported agent (`codex`, `agy`, `grok`, `cursor`,
`claude`, `kimi`, `pi`, `agy-acp`, `grok-acp`, `cursor-acp`, `kimi-acp`, `dsh`), so that an installed
agent works with an empty configuration. A profile of the same name in a file replaces the preset.

A full, test-checked sample is [`doc/examples/config.yaml`](../examples/config.yaml); the key
reference is in the [user guide](../guide/user-guide.md#11-configuration-reference). The top-level
keys are `version`, `defaults`, `limits`, `roles`, `profiles`, `pools`, `capabilities`, `missions`
and `retention`.

Profile fields:

| Field | Applies to | Meaning |
|---|---|---|
| `description` | all | One line shown in listings and given to a managed advisor as part of the roster |
| `adapter` | all | `codex-cli`, `agy-cli`, `grok-cli`, `cursor-cli`, `claude-cli`, `kimi-cli`, `pi`, `acp`, `external` |
| `command` | `acp`, `external`; optional elsewhere | Argv that starts the agent. For CLI adapters, an override of the program |
| `model` | all | Default model id, passed through verbatim |
| `provider` | `pi` | Provider name as pi knows it |
| `effort`, `effort_fallback` | all | Default effort; `error` (default) or `nearest`. See [adapter contract, section 4](adapter-contract.md#4-effort-mapping) |
| `permission`, `allow_full_access` | all | Default tier for this profile. `full-access` as a default needs `allow_full_access: true` |
| `account` | all | A label for the account, shown in listings and in results |
| `home` | adapters with a home variable | The agent's own configuration and login directory. The adapter turns it into `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `GROK_HOME`, `CURSOR_CONFIG_DIR`, `KIMI_CODE_HOME` or `PI_CODING_AGENT_DIR` |
| `env` | all | Names of environment variables the agent process may inherit |
| `env_from` | all | `{AGENT_VAR: SHELL_VAR}`: the agent sees the first name with the value of the second |
| `vars` | all | Literal variables. A key or value that looks like a secret is refused |
| `own_mcp` | adapters with `own_mcp_off` | `false`: jobs run without the MCP servers of the agent's own configuration |
| `approvals` | adapters with `asks` | `deny` (default) or `ask`: what happens to an action the tier does not cover. Section 8.2 |
| `args` | all | Extra arguments appended verbatim. An escape hatch; adapters reject arguments that would change the permission tier |
| `provides` | all | `{computer_use: {via: native \| lcu \| <name>, check: [argv]}}`. Section 12 |
| `permission_requests`, `allow_execute`, `auth_method` | `acp`; `allow_execute`: every adapter with command rules (`agy-cli`, `claude-cli`, `grok-cli` on macOS and Linux, `acp`, adapter programs that declare `command_rules`) | `unverified` (default) or `verified`; command prefixes allowed at `workspace-write` (`fetch` allows web fetches in ACP agents); the `authenticate` method to call. See [adapter contract, sections 3.1 and 3.3](adapter-contract.md#33-headless-runs-below-full-access) |

**Validation** reports every problem at once: unknown adapters, roles and pools naming profiles
that do not exist, an advisor that is a pool, a computer-use agent that does not declare the
capability, unparseable durations, secrets in `vars`, `full-access` defaults without the opt-in.
Unknown keys and YAML errors are refused when the file is read. A configuration with problems
still serves the read-only commands (`agents`, `doctor`, `config`, `status`), so that it can be
repaired with Hufu itself, but no job or mission starts from it.

**Editing.** `hufu config set`, `hufu profile ...`, `hufu pool ...` and the MCP configuration tools
all go through `hufu-core/src/ops.rs`: the file is read as a document, the change is applied, the
result merged with the other file is validated, and only then is it written, atomically. An edit
to the project file is validated together with the user-wide file it builds on. Comments in a
hand-written file are not preserved by an edit.

### 3.1 Accounts and pools

- A **profile** is the unit of "one agent, one model, one account". Several profiles may use the
  same adapter. Accounts are told apart by `home` (a separate login directory) or by `env` /
  `env_from` (a separately named API key). Hufu holds names and paths, never credentials.
- A **pool** has `members` (profiles) and a `strategy`. Wherever a task names an agent, it may name
  a pool. At submission Hufu orders the members by strategy: `failover` keeps the listed order,
  `round-robin` rotates the starting point (a counter in `run/rr-<pool>`), `least-busy` sorts by
  running jobs. Each member is then checked against the task (`submit::fit`): one that cannot
  enforce the tier or map the effort level, or that would run at a different tier than the first
  usable member, is left out with a warning, and a task no member can take is refused. The first
  member left is the job's profile and the others are its alternates, each with its own resolved
  model and effort; a model or effort named on the task applies to all of them. The runner tries
  them in that order and moves to the next member only when one fails with `agent_unavailable`,
  `auth_required` or `rate_limited`. The profile that actually ran is recorded in the state and
  the result.
- **Usage limits.** `run/quota/<profile>.json` holds the last report on a profile's account
  (`hufu-core/src/quota.rs`): from `hufu usage`, from a `quota` event of a running agent, or written
  after a job ended as `rate_limited`, when the runner asks the agent once if it can say
  (`reports_quota`) and otherwise notes the limit for 15 minutes. It gives the agent 15 seconds, and
  less when the job is cancelled, since the next member of the pool waits for it. Members whose
  account is used up go behind the others, with a warning, and each part is ordered by itself; they
  are never left out. A submission
  only reads the files and starts no agent. A job the account finishes later clears the note, and a
  report made with another `adapter`, `home` or `account` is ignored, since the profile then means
  another account.
- Nothing balances work across different executors. A task names one profile or pool: the caller
  picks it (`hufu run -a`, `hufu_submit`), or, in a mission, the advisor does in its plan
  (section 9). Concurrency limits (`limits`) make a job wait for a slot; they never move it.
- `roles.advisor` is one profile. `roles.executors` is a list of profiles and pools; its first
  entry is the default agent of `hufu run`.

## 4. Task spec

A task can be given as flags, as a file (`-f task.yaml`, YAML or JSON), or both, with flags
overriding the file. A test-checked sample is [`doc/examples/task.yaml`](../examples/task.yaml).

| Field | Required | Default | Meaning |
|---|---|---|---|
| `prompt` | yes | | The instruction given to the agent |
| `agent` | no | First of `roles.executors` | A profile or pool |
| `version` | no | `1` | Spec version |
| `title` | no | First line of the prompt | Shown in listings |
| `cwd` | no | Caller's directory | Workspace root for the agent |
| `add_dirs` | no | | More directories the agent may use under its tier, resolved like `cwd`. Only profiles whose adapter has `extra_dirs` (`agy-cli`, `claude-cli`, `codex-cli`, `codex-app`, `kimi-cli`, `acp`, and adapter programs that declare it) accept them; how each one passes them on is in the [adapter contract, section 3.3](adapter-contract.md#33-headless-runs-below-full-access). The read-only check and the change list cover `cwd` only |
| `permission` | no | Profile, then global default | `read-only`, `workspace-write`, `full-access` |
| `effort` | no | Profile, then global default | `off`, `low`, `medium`, `high`, `xhigh`, `max`, `default`, `native:<value>` |
| `model` | no | Profile | Overrides the profile's model |
| `timeout` | no | Global default | Wall-clock limit per attempt, enforced by Hufu |
| `inactivity_timeout` | no | Global default | Limit on silence from the agent |
| `images` | no | | Image files that go with the prompt, resolved like `cwd`: PNG, JPEG, GIF or WebP by name and by content, at most 20 of 10 MiB each. Only profiles whose adapter has `images`. Not copied: the job reads them when it starts. A follow-up does not send them again |
| `own_mcp` | no | Profile, then `true` | `false` runs the agent without the MCP servers of its own configuration. Only profiles whose adapter has `own_mcp_off` |
| `approvals` | no | Profile, then `deny` | `ask` puts an action the tier does not cover to the requester. Only profiles whose adapter has `asks`; refused in a mission. Section 8.2 |
| `isolation` | no | Global default (`none`) | `worktree` runs the task on a new branch in a new git worktree |
| `output.schema` | no | | JSON Schema for the final answer: inline, or a path |
| `acceptance` | no | | Tally checks. See [section 10](#10-tally-checks) |
| `strict_permissions` | no | `false` | When `true`, any denied action fails the job |
| `depends_on` | no | | Job ids that must succeed, and not be rejected, first |
| `retry` | no | Global default | `{max_attempts, on: [reasons], backoff}` |
| `labels` | no | | Free-form key/value pairs |
| `grants` | no | none | Capabilities beyond the workspace, each with its scope. Section 12 |
| `computer_use` | no | | `{route, agent}`: a per-task override of the routing |

**Validation order.** The configuration as a whole, then the spec, then profile or pool
resolution, then capability checks against what the adapter declares (tier, effort, resume, where
the tier may come from), then computer-use routing and pre-flight, then workspace checks (the
directory exists; a git repository if `isolation: worktree`). Any failure refuses the submission
with exit code `2` and creates no job. `--dry-run` runs all of it and prints the launch plan.

The validated task is written once as `spec.json`: every default applied, the resolved profile
embedded, the order of pool members fixed. A runner needs nothing but that file and the
configuration's limits.

## 5. Command-line interface

The command reference is in the [user guide](../guide/user-guide.md); `hufu <command> --help` is
generated from the same definitions. What matters to callers that are agents or scripts:

- `hufu run` prints the job id and returns as soon as the job is recorded and its runner started.
  `--wait` blocks until a terminal state and prints the result.
- `hufu result` is compact by default: state, verdict, final message clipped to
  `defaults.result_chars`, changed files, denied actions, warnings. A longer final message keeps
  its first quarter and its last three quarters around a line that says how much was left out
  (`runner::clip_middle`), because agents put their conclusion last. `--full` returns everything.
- `hufu wait` blocks until every job has ended or, with `--any`, until one has (a job that had
  already ended counts), or until `--timeout` runs out. `runner::wait_jobs` does this for the CLI
  and the MCP server alike.
- `--json` makes every command print one document with a `v` field. An error is then
  `{"v": 1, "error": {"kind", "message"}}` with the usual exit code.
- Every error message says what was wrong, where, and what would be accepted.

### Exit codes

| Code | Meaning |
|---|---|
| `0` | Success. For `run --wait`, `wait` and `result`: the job succeeded and was not rejected |
| `1` | Internal error in Hufu |
| `2` | Usage, validation or configuration error. Nothing was run |
| `3` | Job failed |
| `4` | Job cancelled |
| `5` | Job timed out |
| `6` | `wait` timed out; the job is still running |
| `7` | Job lost |
| `8` | Job succeeded but was rejected by its tally check |
| `9` | Something waits for the caller: a mission whose advisor is `caller`, or a job with an open question (`approvals: ask`) |
| `10` | Agent unavailable or not authenticated. From `up` and `init`: no supported agent is installed |

## 6. Job store

`$HUFU_HOME` defaults to `~/.hufu`.

```text
~/.hufu/
├── config.yaml
├── jobs/
│   └── j_7k2m9x4qpd/
│       ├── spec.json          # normalized task, written once
│       ├── state.json         # current state, rewritten atomically
│       ├── events.ndjson      # normalized events, append-only
│       ├── result.json        # written once, just before the terminal state
│       ├── tally.json         # acceptance check outcomes, if any
│       ├── children.ndjson    # child jobs, for computer-use hand-overs
│       ├── cancel.request     # present once cancellation was asked for
│       ├── inbox/             # messages sent with `hufu send`, until the runner takes them
│       ├── messages/          # messages the runner took, in order
│       ├── asks/              # answers to the job's questions
│       ├── inbox.closed       # present once the job takes no more messages
│       ├── runner.log         # the runner's own stderr
│       └── raw/
│           ├── stdout.log     # the agent's output, untouched
│           └── stderr.log
├── missions/
│   └── m_3f8h1c5tzn/
│       ├── mission.json       # goal, advisor, roster, budgets, tasks and their state
│       ├── plan.json          # the validated plan
│       ├── ledger.ndjson      # every dispatch, check outcome and verdict
│       ├── report.md
│       ├── driver.log
│       ├── caller-plan.json, caller-review-<task>.json   # an answer of the caller, until the driver takes it
│       └── pause.request, abort.request
├── worktrees/                 # git worktrees of isolated jobs and missions
└── run/
    ├── slots/                 # one file per live runner, and one per waiting one
    ├── rr-<pool>              # round-robin counters
    ├── quota/                 # the last report on each profile's usage limits
    ├── prune.json             # when the automatic cleanup last ran, and what it removed
    └── daemon.json, daemon.log (daemon.log.1), daemon.stop
```

What writes each file and when it goes: [storage](storage.md).

- **Ids** are short and time-sortable, prefixed `j_` for jobs and `m_` for missions.
- **Atomicity.** JSON files are written to a temporary sibling and renamed over the target.
  `events.ndjson` is appended one complete line at a time. Reads retry briefly, because on Windows
  a rename can collide with a reader for a moment.
- **Durability.** A spec, a change of a job's final state and a result are on the disk itself before
  the write returns. The heartbeat of a running job, once a second at most, is only kept in order:
  on macOS with a write barrier (`F_BARRIERFSYNC`) instead of a flush of the drive's whole cache,
  which would hold up every program that writes. A power cut can cost the last heartbeat, not the
  file.
- **`state.json`** holds the state, verdict, reason, the profile that is running, runner and agent
  process ids, times, heartbeat, attempt number, last activity and the resolved agent version.
- **Ordering.** `result.json` is written before `state.json` turns terminal, so a waiter that sees
  a terminal state always finds the result. The runner builds the result from a copy of the state
  and marks its shared state terminal only once `result.json` is on disk, because the watchdog
  saves the shared state on its own.
- **No secrets.** `spec.json` records the names of passed-through environment variables, not values.

## 7. Events and results

### 7.1 Normalized events

Every adapter emits the same event types. Each line of `events.ndjson` is one event:

```json
{"v":1,"seq":42,"ts":"2026-11-12T17:03:11.120Z","type":"tool.call","id":"c7","kind":"edit","title":"src/auth/refresh.ts","status":"completed"}
```

| Type | Meaning |
|---|---|
| `job.state` | The job entered a new state |
| `agent.message` | Text from the agent; `final: true` marks the final answer |
| `agent.thought` | Reasoning text, when the agent exposes it |
| `tool.call` | A tool call started or changed status. `kind` uses ACP's vocabulary: `read`, `edit`, `delete`, `move`, `search`, `execute`, `think`, `fetch`, `other`. A tool of an MCP server is titled `mcp: server/tool` for every agent. A failed call says why in `detail.error`, as far as the agent tells |
| `permission.request` | The agent asked for permission; includes Hufu's decision: `allow`, `reject`, or `ask` when the question goes to the requester (section 8.2) |
| `permission.denied` | An action was skipped for lack of permission, whether Hufu denied it or the agent denied itself; `allow` says what would let it through next time, where Hufu can say |
| `plan` | The agent published or updated a plan |
| `usage` | Token or cost figures reported by the agent |
| `quota` | What the agent said about its account's usage limits while it worked: `windows` (`name`, `group`, `used_percent`, `resets_at`), `exhausted` |
| `requester.message` | A message sent with `hufu send`: `received`, `delivered` (with `via`: `steer`, `interrupt` or `turn`) or `undelivered` |
| `turn` | The job started another turn in the same session (`n`, `resumed`, the messages it carries) |
| `warning`, `error` | Problems that did or did not stop the job |

### 7.2 Result envelope

```json
{
  "v": 1,
  "job": "j_7k2m9x4qpd",
  "state": "succeeded",
  "verdict": "accepted",
  "title": "Share one in-flight token refresh",
  "agent": {
    "profile": "codex-work", "adapter": "codex-cli", "account": "work", "version": "0.167.2",
    "model": "gpt-6.1-sol", "effort": "high", "permission": "workspace-write"
  },
  "final_message": "Refactored refresh() to share one in-flight promise. 14 tests pass.",
  "structured_output": null,
  "changes": {
    "files": ["src/auth/refresh.ts", "test/auth/refresh.test.ts"],
    "branch": "hufu/j_7k2m9x4qpd", "base": "4c1e9a2"
  },
  "denied_actions": [],
  "tool_failures": [{"tool": "db/run_query", "error": "server failed to load: npx: not found", "count": 2}],
  "warnings": [],
  "tally": [{"check": "command", "description": "npm test -- auth", "passed": true, "duration_ms": 8412}],
  "usage": {"input_tokens": 48211, "output_tokens": 3907},
  "session": {"id": "…", "resumable": true},
  "timing": {"queued_at": "…", "started_at": "…", "finished_at": "…", "duration_s": 312},
  "attempts": 1
}
```

A failed job also has `reason` (one of the reason codes in the
[adapter contract](adapter-contract.md#21-failure-reasons)) and `detail`. A job that handed over
computer-use steps lists them under `children`; a mission's job carries `mission`. `tool_failures`
lists the tools of MCP servers that failed for the agent, each different error once with how often
it came (at most 20), and is left out when there are none: the agent often works around a server that did not
start, and only whoever gave the task can mend it. Other failed calls, such as a test run that
fails, are part of the work and stay in the events. The adapters report all of it through
`Collected::tool_failed`. `usage` is what
the job itself used. When the agent counts for its whole session, the result also has
`session_usage`, its running totals at the end of the job, which a follow-up job takes off its own
figures.

`changes.files` comes from comparing the workspace before and after the job: the git state when
the workspace is a repository (`git status --porcelain=v1 -z --untracked-files=all`, plus
`git diff --name-only` between the two commits when HEAD moved). Otherwise
(`workspace::snapshot_plain`) the directory is walked: a sub-directory holding `.git` is a
repository and is read through git like a work tree, up to eight at once on scoped threads, its
commit kept in `Snapshot::nested` so that new commits there are listed too; `SKIPPED_DIRS`
(`.git`, `.hg`, `.svn`, `node_modules`, `__pycache__`, `.venv`, `.gradle`, `.next`, `.nuxt`,
`.cache`, `.pytest_cache`, `.mypy_cache`, `.tox`) and directories with a `CACHEDIR.TAG` are left
out; a directory that cannot be read is skipped; every other file is fingerprinted by size and
modification time. Past 20,000 such files or 15 seconds, or when the workspace itself cannot be
read, there is no snapshot, and the list is the paths the agent reported in `edit`, `delete` and
`move` events. Paths are relative to the workspace.

When the list is not empty and the job ran without a worktree, the runner looks for other jobs at
`workspace-write` or above whose workspace lies inside this one or around it and that ran while it
did (`overlapping_writers`). A read-only job then gets a warning instead of `tier_violated`, since
the changes cannot be pinned on it; a writing job gets a warning naming them, since their changes
can be in its list.

## 8. Runner mechanics

1. **Detach.** `hufu run` starts `hufu __runner <job>` as a detached process and does not wait for
   it: its own session on Unix, its own hidden console and process group on Windows, with output
   going to `runner.log`. On Windows the caller's standard handles are made non-inheritable first,
   because otherwise the runner would keep the caller's output pipe open and whoever reads
   `hufu run`'s output would wait for the whole job.
2. **Dependencies.** The runner waits until every job in `depends_on` has succeeded; one that
   failed or was rejected ends this job with `dependency_failed`.
3. **Slot.** The runner takes a slot file under a short-lived lock, subject to the global limit,
   the per-profile limit and, for computer use, the display limit. Until there is room the job
   stays `queued` and keeps a ticket beside the slots, with the time it was submitted and the limits
   it is under. A runner that asks for a slot first gives every earlier ticket its slot in mind and
   takes one only if there is still room, so a freed slot goes to the job submitted first among
   those it lets start: one held back by its own profile's limit holds up nobody else. The job's
   `last_activity` names the limit in the way and how many jobs are ahead. A ticket counts while
   its process lives and renews it (every three seconds; ignored after fifteen). The first in line
   look ten times a second, so a freed slot is not left empty, and those further back less often, up
   to every 1.5 seconds, because each look reads the whole queue. Files of dead
   processes, and of jobs that have ended, are removed by whoever reads them. With the daemon
   running, jobs are left for it to start (section 14). A computer-use step takes no slot and is not
   left to the daemon: the job that asked for it holds a slot until the step is done.
4. **Launch.** The runner resolves the workspace (creating the worktree if asked), takes a snapshot
   of it, builds the run request and calls the adapter. Below `full-access` the request carries
   the commands the run may use without approval, for an adapter with command rules, and for an
   agent that ends its turn at approvals the prompt starts with a note on what the run may do
   ([adapter contract, section 3.3](adapter-contract.md#33-headless-runs-below-full-access)); every
   turn's request is built the same way. The agent's environment is a small fixed
   set (`PATH`, home, locale, temp directory, proxy and certificate variables, the Windows system
   variables) plus what the profile names; a variable named in `env_from` that is not set fails
   the attempt with `auth_required`, naming the variable.
5. **Pool members and retries.** A member that fails with `agent_unavailable`, `auth_required` or
   `rate_limited` is followed by the next member. A failure whose reason is in the retry policy is
   retried after the backoff, up to `max_attempts`. The attempts of a runner that died count.
6. **Heartbeat.** Every five seconds, or a second after something happened, a watchdog thread
   rewrites `state.json` with a fresh timestamp (section 6, durability).
7. **Timeouts.** The watchdog also holds a wall-clock timer per attempt and an inactivity timer.
   Either one firing cancels the agent and ends the job as `timed_out`.
8. **Cancel.** `hufu cancel` writes `cancel.request`; the watchdog sees it within a second. The
   adapter is asked to stop: ACP `session/cancel`, or `SIGTERM` to the agent's process group (for a
   stop that hands the agent a message, `SIGINT` first, as Ctrl-C would, then `SIGTERM` after the
   grace period). After the grace period (ten seconds) the whole tree is killed: the process group and, found through
   the process table, descendants that left it. On Windows there is no polite signal for a hidden
   console process, so the tree is ended at once with `taskkill /T /F`. `--force` kills from the
   outside without waiting. A cancel during the tally checks ends the command that runs. A job
   whose directory was removed counts as cancelled, since nobody could stop it any more.
9. **Finish.** The runner computes changes, enforces the tier (`tier_violated` for a read-only job
   that changed files), validates structured output, runs the tally checks, writes `result.json`,
   then the terminal state, and releases its slot.
10. **Lost jobs.** Any command that reads a non-terminal job whose heartbeat is older than thirty
    seconds and whose runner process is gone rewrites it as `lost` with reason `runner_died`. A
    zombie process counts as gone, and so does a process that does not hold `runner.lock`: the
    runner holds that lock to its end, while its process id may belong to another program after a
    restart of the machine. The lock also keeps a job to one runner. The agent of a lost job is not killed automatically: its
    process id may have been reused, and a wrong kill is worse than a leftover.
11. **Bugs.** A panic in the runner is caught and ends the job as `failed` with `internal_error`,
    so that a bug in Hufu does not look like a crash of the machine.

### 8.1 Messages and turns

`hufu send` writes a message to `inbox/` (at most 50 per job, 64 KiB each). The watchdog moves
waiting messages to `messages/` by renaming them, which is how the runner takes them; a sender
withdraws a message by deleting it. Both hold a lock on `inbox/.lock` while they do, because on
macOS a rename and a delete of the same file can both report success when they meet. Exactly one
of the two succeeds.

- **Delivery.** For an adapter with `live_input`, the watchdog pushes taken messages into the run
  request's mailbox, and the adapter hands them to the agent ([adapter contract, section
  1.2](adapter-contract.md#12-messages-while-the-agent-works)). For the others, the runner's event
  sink tracks open tool calls; when a steer message waits and a tool call has just finished with
  none open, or an interrupt waits, the run is cancelled with the reason `redirect`, and the next
  turn resumes the session with the messages (`resume_after_stop`), or starts again with the task
  and every message. A turn stopped for an interrupt is delivered `via: interrupt`, also when a
  tool call finished before the watchdog saw the message.
- **Turns.** After the first turn the runner keeps going while messages wait: it takes them, emits
  `turn`, marks them delivered and runs the adapter again in the same profile and workspace. A
  resumed turn that fails is followed by one fresh start with the task and every message.
- **Unfinished turns.** The runner (`converse`) also takes another turn when the adapter reports
  the last one `unfinished`: the agent ended it at a refused action, or with a progress note while
  subagents it started still worked. When no message waits, it continues the same session with a
  prompt that tells the agent to finish, and records a warning
  (`Hufu continues its session and tells it to finish (n/3)`). At most three times per job, and
  not for a progress note when the task has an output schema. A turn still refused at the end
  fails the job as the adapter reported it, usually `permission_denied`, with
  `also after N continuation(s)` and what would allow it in the detail; a progress note still there
  adds the warning `the answer may be incomplete`. See
  [adapter contract, section 3.3](adapter-contract.md#33-headless-runs-below-full-access).
- **Closing.** When a turn ends and nothing waits, the runner writes `inbox.closed` and looks once
  more; the sender writes its message, then looks for the marker, and withdraws the message if the
  inbox is closed. Either the runner takes the message, or the sender gets it back and continues
  the job in a new one. A job never waits for a message.
- **Ending.** The result counts `turns`. Messages still waiting when the job ends (it failed, was
  cancelled or timed out) are reported as `undelivered` events and warnings, and the inbox closes.
  A message can wait since long before the end, queued behind a turn that failed, so each warning
  says when the message was sent and in which state the job ended.
  A lost job's inbox is closed by whoever marks it lost; the daemon reopens it when it requeues
  the job, and the new attempt's prompt carries every message.
- **Time.** The job's `timeout` runs from the start of its first turn and covers all of them;
  `inactivity_timeout` is per turn. `redirect` never replaces a user cancel or a timeout, and a
  turn starts only after the previous agent's process tree has exited.
- **Continuations.** A message to an ended job creates a job with `continues` set. Its runner waits
  until the previous job is terminal, resumes its session (or starts with the task and every
  message of the chain), and works in the same place, re-attaching a removed worktree from its
  branch.
- **Images and forks.** A task's images go with its first prompt. A turn that resumes the session
  does not send them again; an agent started anew gets them again with the task. A follow-up with
  `fork` starts in a copy of the session, and later turns of that job stay in the copy.

### 8.2 Questions to the requester

With `approvals: ask` ([ADR-0016](../adr/0016-the-requester-can-answer-approvals.md)) the run
request carries an `Approver`. An adapter with `asks` calls it when its agent wants to take an
action the tier refuses, and blocks until there is an answer.

- The question gets an id and stands in `state.json` as `ask`: `tool`, `kind`, `detail` (the whole
  command, path or address), `why`, `at` and `expires_at`. A job has one open question at a time;
  a second one waits for the first.
- `hufu approve` and `hufu_approve` write `asks/<id>.json`. The runner looks for it every 100 ms. An
  answer holds for that one action.
- Every wait returns when a job it follows has an open question: `hufu wait`, `hufu run --wait` and
  `hufu resume --wait` with exit code `9`, `hufu_wait` with the question in `ask`.
- Without an answer within `defaults.approval_timeout`, on a cancel or a timeout, and when an
  `interrupt` message arrives, the action is refused as it would have been without `ask`.
- An open question counts as activity, so `inactivity_timeout` does not end the job; `timeout` does.
- Never asked about: anything at `full-access`, edits at `read-only` (rule: a read-only job that
  changed files is `tier_violated` whoever allowed them), and a change of the agent's mode.
- Jobs of a mission and computer-use steps always run with `deny`.

## 9. Missions: the managed advisor loop

A mission runs an advisor profile through the ordinary adapter layer, at `read-only`, and asks it
for JSON.

### 9.1 What the advisor is given

- The goal, in the user's words.
- The **roster**: each executor's name, a one-line description from configuration, its
  capabilities (tiers, effort levels, whether it can resume, whether it can operate the desktop),
  and its model and account where the profile names them. A pool is listed with its members and
  the details of its first member.
- The plan schema and the rules: use only roster profiles, request the lowest tier that works,
  give every write task an acceptance check.

### 9.2 Plan

```json
{
  "v": 1,
  "summary": "Split the refresh logic, then update callers, then document.",
  "tasks": [
    {
      "id": "t1",
      "title": "Refactor refresh()",
      "prompt": "…",
      "agent": "codex-high",
      "permission": "workspace-write",
      "effort": "high",
      "depends_on": [],
      "acceptance": [{"command": "npm test -- auth"}]
    },
    {
      "id": "t2",
      "title": "Update callers",
      "prompt": "…",
      "agent": "kimi",
      "permission": "workspace-write",
      "depends_on": ["t1"],
      "acceptance": [{"command": "npm run typecheck"}]
    }
  ]
}
```

Hufu validates the plan the same way it validates a task spec, plus: ids are unique, the dependency
graph has no cycle, every agent is on the roster (a profile or a pool), no task exceeds the
mission's maximum tier, every acceptance command starts with an allowed prefix, and every grant is
inside `allowed_grants`. An invalid plan, or an answer that is not JSON, is sent back once with the
errors; a second one fails the mission with `plan_invalid`.

Optional fields may be left out or given as `null`. Agents with native structured output are given
a schema in which every property is required but nullable, because that is the only form some of
them accept; Hufu fills in absent nullable properties before validating.

Tasks whose dependencies are met run side by side up to `max_parallel`. A goal the advisor answers
with an empty plan becomes a single task for the first executor.

### 9.3 Getting JSON out of an agent

In order of preference: the agent's own structured-output feature (Codex `--output-schema`,
Antigravity and Claude Code `--json-schema`); otherwise an instruction appended to the prompt to
answer with a single fenced JSON block, which Hufu extracts and validates. Either way the answer is
validated by Hufu's own JSON Schema validator, and a mismatch fails the job with `invalid_output`.

### 9.4 Review

After each job, the advisor receives the task, the compact result and the tally outcomes, and
returns:

```json
{"v": 1, "task": "t1", "verdict": "revise", "reason": "Tests pass but the public type changed.",
 "follow_up": "Restore the original signature of refresh() and keep the shared-promise behaviour."}
```

| Verdict | Effect |
|---|---|
| `accept` | The task is done. Dependants become ready |
| `revise` | The follow-up is sent to the same session if the agent can resume, otherwise as a new job with the earlier result attached. Counts against the task's round limit |
| `abort` | The mission stops and reports |

Whether the advisor reviews every result is configurable per mission: `review: always`,
`on_failure` (the default: only results whose checks failed or whose job failed) or `never`.
A task whose automatic checks fail is not accepted because the advisor said `accept`.

The review is a follow-up in the advisor's planning session where the agent can resume, so the
advisor still knows its own plan; the follow-up carries the review schema instead of the plan
schema.

### 9.5 The caller as advisor

`advisor: caller` (or `roles.advisor: caller`) names no profile: whoever started the mission plans
and reviews it, through the MCP tools or the command line. Hufu cannot start that agent (Claude
Desktop, for one), so the driver asks and waits instead of running an advisor job.
[ADR-0014](../adr/0014-the-caller-can-advise-a-mission.md).

- **Plan.** A plan given with the start (`plan` on `hufu_mission_start`, `--plan`, `plan:` in a
  mission file) is validated by the rules of 9.2 before the mission is created; one that cannot run
  is refused and no mission exists. Without one, the mission stays `planning` and its `needs`
  carries the brief of 9.1. `hufu_mission_answer` (`hufu mission answer --plan`) validates the
  answer at once, refuses it with every problem, or writes `caller-plan.json`, which the driver
  validates again and adopts. A plan given up front is also possible with a profile as advisor,
  which then only reviews.
- **Review.** Where 9.4 would start a review job, the task becomes `reviewing` and the mission's
  `needs` names the task and its job. The answer is written to `caller-review-<task>.json` together
  with the job it judged; the driver takes it and applies the verdict exactly as an advisor's, so
  failed checks still outrank `accept`. An answer about an earlier round is discarded.
- **Waiting.** `hufu_mission_wait` and `hufu mission wait` return when the mission ended, paused,
  or has an open question (exit code 9). What looks open is checked against `mission.json` a second
  time, because the driver may have applied and removed the answer after the mission was first
  read. A pause does not wait for an open review. Time spent
  waiting counts toward `max_wall_clock`, so a mission nobody answers ends at its budget.
- **Ledger.** `plan.requested`, `plan.answered`, `plan.accepted`, `review.requested`,
  `review.answered` and `review.finished` carry `"by": "caller"`.

### 9.6 Budgets

`max_rounds_per_task`, `max_tasks`, `max_wall_clock`, and `max_tokens` or `max_cost` where usage is
reported. The first one exhausted stops the mission. Finished work is kept.

### 9.7 The driver

A mission is driven by its own detached process, `hufu __mission <id>`, which holds no state that
is not also in `mission.json` and `ledger.ndjson`. That is what makes `pause`, `resume` and
recovery after a restart the same operation: a new driver reads the files and continues, and
finished tasks are not repeated. `pause` lets running jobs finish; `abort` cancels them. With
`isolation: worktree` the whole mission works in one worktree on branch `hufu/<mission>`. When the
mission ends, the driver writes `report.md`, and only then saves the final state. While it runs it
holds `driver.lock`, which keeps a mission to one driver and tells a live one from a process that
got its number later.

## 10. Tally checks

Checks run in the job's workspace after the agent finishes, in the order listed. All must pass for
the verdict to be `accepted`.

| Check | Passes when |
|---|---|
| `command: <shell>` | The command exits `0` within its timeout |
| `paths: {allow: [...], deny: [...]}` | Every changed file matches an `allow` glob and none matches a `deny` glob |
| `schema: <file>` | The structured output validates against the schema |
| `no_denied_actions: true` | The agent reported no skipped actions. `strict_permissions: true` goes further and fails the job itself |
| `review: advisor` | The mission's advisor returns `accept`. Only valid inside a mission |

Check commands run with the caller's privileges, not the agent's tier, so they are part of the
trusted task spec. In a mission, checks written by the advisor are limited to commands that start
with a prefix from `missions.acceptance_commands`. A command has a ten-minute limit unless the
check sets `timeout`. Outcomes are stored in `tally.json` and in the result.

Independently of any check, a `read-only` job that changed files fails with `tier_violated`.

## 11. MCP server

`hufu mcp` is a stdio MCP server. It is not a client of the daemon: it calls the same functions as
the CLI, so it works with or without one.

| Group | Tools |
|---|---|
| Dispatch | `hufu_agents`, `hufu_models`, `hufu_submit`, `hufu_status`, `hufu_wait`, `hufu_result`, `hufu_logs`, `hufu_cancel`, `hufu_send`, `hufu_resume` |
| Missions | `hufu_mission_start`, `hufu_mission_status`, `hufu_mission_wait`, `hufu_mission_answer`, `hufu_mission_pause`, `hufu_mission_resume`, `hufu_mission_abort` |
| Configuration | `hufu_config_get`, `hufu_config_set`, `hufu_profile_set`, `hufu_profile_remove`, `hufu_pool_set`, `hufu_pool_remove`, `hufu_init`, `hufu_setup` |
| Health and disk | `hufu_doctor`, `hufu_prune` |

- **Waiting.** `hufu_submit` returns the id at once. `hufu_wait` blocks until one of its jobs has
  ended (`until: any`, the default; a job that had already ended counts) or every one has
  (`until: all`), or until `timeout_s` (default 50 s, at most 600 s) runs out. It answers with
  `wait_timed_out` (true when what it waited for did not happen in time, which its description
  tells the caller to read as "still running"), `jobs`, `pending` (the ids still running) and
  `next` (the calls to make next). A job that ended carries the last 1,500 characters of its final
  message (`runner::clip_start`), with `final_message_chars` and `final_message_clipped`, so the
  conclusion arrives with the news. `hufu_result` clips with `runner::clip_middle` like
  `hufu result`, adds `final_message_clipped`, `final_message_chars` and a `note`, and gives all
  of it with `full: true`.
- **Waits on their own thread.** `hufu_wait` and `hufu_mission_wait` are the tools that block.
  Called on their own (not in a batch), each runs on a scoped thread of its own, so the loop
  that reads requests goes on answering other calls. The thread is registered under the request
  id with a stop flag. `notifications/cancelled` for that id sets the flag; the wait returns at
  its next look (within 250 ms) and its answer is dropped, since a cancelled request gets none.
  When stdin closes, every flag is set and the server exits without waiting out a call. Answers
  from all threads go through one lock on stdout, one line each.
- **Every other call on its own thread, too.** Outside child mode, any other `tools/call` (on its
  own, not in a batch) also runs on a scoped thread registered under its request id, so answers
  come in the order calls finish, as JSON-RPC allows. These threads take a turn from a gate of
  eight (`WORKERS`; waits are not counted) and give it back when done; a call cancelled while it
  waits for a turn never runs. A cancelled call's answer is dropped; tools that cannot stop
  part-way (a doctor run, a model listing) finish in the background. The tools that write the
  configuration or a host's settings (`hufu_config_set`, `hufu_profile_set`,
  `hufu_profile_remove`, `hufu_pool_set`, `hufu_pool_remove`, `hufu_init`, `hufu_setup`) hold one
  lock while they run, so a read-modify-write of `config.yaml` cannot lose a concurrent one.
  Everything else was already safe beside other `hufu` processes and is equally safe beside
  other threads. When stdin closes, the server exits once running calls of this kind are done.
- **Slow calls become tasks.** For a host that takes tasks, `hufu_doctor`, `hufu_models` and
  `hufu_prune` (the tools that start agents or clean up the disk) run on a further thread; if no
  answer has come after eight seconds (`HUFU_MCP_TASK_AFTER_MS` shortens it in tests), the call is
  answered with a task that shares the call's stop flag, and the tool's result goes to that task
  when it arrives. Its id (`<tool>~<pid>-<n>`) names nothing to take up again after a restart.
- **Background tasks.** The server implements the MCP tasks extension
  (`io.modelcontextprotocol/tasks`) of the revision `2026-07-28`. `server/discover` lists it under
  `capabilities.extensions` (not in child mode). A `tools/call` of `hufu_wait` or
  `hufu_mission_wait` whose `params._meta["io.modelcontextprotocol/clientCapabilities"].extensions`
  names the extension is answered at once with a task: `resultType: "task"`, `taskId`,
  `status: "working"`, `createdAt`, `lastUpdatedAt`, `pollIntervalMs: 1000` and `ttlMs: null`.
  The wait runs on its own thread without a time limit, whatever `timeout_s` says, since it holds
  no call open.
  - `tasks/get` answers with the task. While it works, `statusMessage` says what it waits for
    (for `hufu_wait` each job's id, state, minutes running and last activity; for
    `hufu_mission_wait` the mission's state; at most 600 characters). Once the wait is over,
    `status: "completed"` and `result` holds the tool's answer, the same `CallToolResult` a
    synchronous call gets.
  - `tasks/cancel` stops the wait, not the jobs: the task turns `cancelled`, and an answer that
    comes later does not replace that. `tasks/update` is answered and changes nothing, since Hufu
    never asks the host for input.
  - **Revival.** A task id names the tool and what it waits for:
    `hufu_wait.<until>.<job>...~<n>` or `hufu_mission_wait.<mission>~<n>`. A server started anew,
    after the host was restarted and resumed its session, does not know the task; on `tasks/get`
    it decodes the id, starts the same wait again and answers as if it had opened it. Claude Code
    polls the old id again after `--resume`, and asks about an unknown task for about five minutes
    before it reports the outcome as unknown. When a job
    or mission reference holds anything but letters, digits, `_` and `-`, or the id would pass 128
    characters, the task gets an id that names nothing (`hufu_wait~<pid>-<n>`); a new server
    answers `tasks/get` for it with `-32602`, as for any task it does not know.
  - When the host disconnects, every task's wait is stopped.
  - Hufu sends no progress notifications: Claude Code, the host that uses this, never shows them
    to the model. It moves such a call to the background and hands the model the result as a task
    notification when the task completes; where and how is in the
    [agent landscape](../research/agent-landscape.md#311-mcp-background-tasks-in-claude-code).
  - A host whose request does not name the extension gets the synchronous answers above.
- **Results are structured.** A tool answers with text and, for objects, the same value as
  `structuredContent`. Failures are tool results with `isError: true` and Hufu's error kind, so
  the calling model can read and react to them; protocol errors are reserved for the protocol.
- **Configuration tools** make the same validated edits as the CLI. `hufu_setup` without a list of
  agents registers with every agent found, exactly like `hufu setup`.
- **Protocol.** Newline-delimited JSON-RPC 2.0. Handshake revisions `2025-11-25`, `2025-06-18`,
  `2025-03-26` and `2024-11-05`; the handshake-free revision `2026-07-28`, where each request
  names its revision and results carry `resultType: "complete"` (or `"task"`, above);
  `server/discover`, which also carries the server info in
  `_meta["io.modelcontextprotocol/serverInfo"]`; batches. On `2026-07-28`, `tools/list`,
  `resources/list` and `prompts/list` carry `ttlMs: 0` and `cacheScope: "private"`, so a host
  asks again rather than keep them.
  Errors: `-32700` parse, `-32601` unknown method, `-32602` unknown tool, bad arguments or unknown
  task, `-32022` unsupported revision.
- **Child mode.** `hufu mcp --child-of <job>` serves exactly one tool, `computer_use`, to the
  executor of that job (section 12).
- A panic inside one tool is answered as a tool error; the server and the host's session go on.

## 12. Capability routing: computer use

Some work needs more than code tools. **Computer use** means operating a desktop application
through its interface. It can be served by a separately configured agent or by the job's own agent
([requirements, section 7.9](../requirements/requirements.md#79-capability-routing),
[ADR-0008](../adr/0008-computer-use-is-a-routable-capability.md)). The design borrows from LCU
([study](../research/computer-use.md)).

### 12.1 Configuration

```yaml
profiles:
  claude:
    adapter: claude-cli
    provides:
      computer_use: {via: native}   # this executor can operate the desktop itself
  desk:
    adapter: codex-cli
    provides:
      computer_use: {via: lcu}      # a profile kept for desktop operation, through LCU
  codex:
    adapter: codex-cli              # provides no computer use

capabilities:
  computer_use:
    route: dedicated                # dedicated | executor
    agent: desk                     # any profile that declares the capability
    when_unavailable: error         # error | executor
    max_concurrent: 1               # one operator per display
```

| `route` | Meaning |
|---|---|
| `executor` | The job's own agent operates the desktop. Valid only for profiles that declare `provides.computer_use`; otherwise the task is refused |
| `dedicated` | Computer-use steps are carried out by the profile named in `agent`, whichever agent is executing the task. That profile can be one of the executors or a profile used for nothing else; either way it must declare the capability |

A task may override the route and the agent (`computer_use: {route, agent}`, or
`--computer-use-route`, `--computer-use-agent`). When the dedicated agent is the job's own profile,
the route collapses to `executor`. Hufu does not install or configure the runtime; `via` only
tells Hufu how to check readiness.

### 12.2 Granting

```yaml
grants:
  - capability: computer_use
    apps: ["Figma", "Notes"]        # the app scope
```

- Without the grant, no route is set up and the executor is not offered the tool, whatever its
  permission tier.
- The app scope is required and has no wildcards. Terminal applications and agent host
  applications are always refused. Browsers and password managers are allowed only by name and
  come with a warning in the result.
- In a mission, the advisor may request a grant only if `allowed_grants` includes the capability,
  and only for applications listed there.
- A grant does not carry over to a follow-up job.

### 12.3 Pre-flight

Before launch, without touching the screen:

1. The serving profile declares the capability. For `via: lcu` on a platform LCU does not support,
   the task is refused.
2. Where the runtime can list what it already allows (`lcu apps` for LCU, or the profile's
   `check` command), every application in the scope must be in that list. If one is missing, the
   task is refused with the command a person must run. Hufu never runs it, and never answers a
   runtime's approval prompt. Where the runtime cannot be asked, the job carries a warning instead.
3. The display slot is free, or the job queues for it.

`hufu doctor` reports the same per profile.

### 12.4 How a dedicated route works

1. For a task with the grant, the runner attaches a small MCP server to the executor's session:
   `hufu mcp --child-of <job>`. Over ACP this uses the `mcpServers` parameter of `session/new`;
   Codex and Claude Code take it through their own MCP configuration flags. An executor whose
   adapter cannot attach an MCP server cannot use the dedicated route, and the task is refused at
   validation.
2. The server offers one tool, `computer_use`, taking an instruction.
3. A call creates a **child job** on the dedicated profile, linked to the parent, carrying the
   parent's app scope, and waits for it within the parent's remaining time.
4. The child's final message is returned as the tool result. Its events and raw output stay in the
   child job's directory.
5. Child jobs do not take a slot of the global limit, since they are part of their parent, but the
   child holds the display slot while it runs. Cancelling the parent cancels its children.

### 12.5 Safety

- Computer use is scoped to one job and to the listed applications.
- Computer use acts outside the workspace. Worktree isolation and permission tiers do not contain
  it, and a grant should be read as wider than `full-access`.
- The recommended setup is a separate machine, VM or user account for the operating agent.

## 13. Testing

| Layer | What | How |
|---|---|---|
| Unit | Parsers for each agent's output, tier and effort mapping, configuration validation and merging, schema validation, routing, time and process helpers | `cargo test`, in each crate |
| Fake agents | One fake per adapter flavour, compiled into the `hufu` binary and started as `hufu __fake-agent <flavor>` | They print what the real agent's documentation says it prints, and take directives in the prompt (`[[fake:slow=1500]]`, `[[fake:deny]]`, `[[fake:deny-stop]]`, `[[fake:hang]]`, `[[fake:auth]]`, `[[fake:malformed]]`, ...) to produce the bad cases: exit 0 with no output, soft-denied actions, a hang, a crash mid-stream, malformed JSON, a login error, a rate limit |
| Conformance | Every adapter passes one shared suite, C1 to C12 | Explicit tier flags, refusal of unsupported tiers and effort levels, cancel within the grace period, a final message or a failure, never an empty success |
| End to end | The built binary, in a throwaway home, against the fakes | `src/crates/hufu-cli/tests/e2e/`: jobs, missions, MCP (with a client of its own), computer use, the daemon, configuration and setup. Includes durability: kill the caller, kill the runner, kill the daemon, and check the store |
| Documentation | The files under `doc/examples/` | Loaded and used by an end-to-end test |
| Self-test | `hufu doctor --self-test` | A user-facing subset of the same idea: three real jobs against the fakes |
| Platforms | Linux, macOS, Windows | The whole suite runs on all three in CI |
| Live | Real agents | Run by the maintainer on their own Mac with logged-in agents; every adapter verified on 2026-12-07. Not part of CI, because it needs logins |

Because the fakes live in the shipped binary, the end-to-end tests exercise the same executable a
user installs, and need nothing else on the machine but `git`.

## 14. Daemon

The daemon is optional and stateless: everything it knows is in the job store.

- **Presence.** `run/daemon.json` holds its pid and a heartbeat refreshed every few seconds. A
  daemon counts as running only if the process is alive **and** the heartbeat is fresh, which also
  covers a daemon that died without cleaning up.
- **Queue.** While a daemon is running, `hufu run` records the job as queued for the daemon instead
  of starting a runner. The daemon starts runners oldest first while there is room. If the daemon
  disappears, any command that looks at such a job starts its runner directly, and so does the
  runner of a job that depends on it or continues it, whenever the daemon went away.
- **Cost.** The daemon looks for work every 400 ms. It reads the jobs that have not ended
  (`store::OpenJobs`) and leaves out every finished one it has seen, so its cost follows the live
  work, not the size of the store: with 2,000 finished jobs an idle daemon takes under 1% of a core
  instead of about 9%.
- **Lost jobs.** A job that became `lost` with `runner_died` after the daemon started, and whose
  retry policy has attempts left, is put back in the queue. With `isolation: worktree` it goes on in
  the worktree it had.
- **Cleanup** runs once an hour according to `retention`, see [Cleanup](#cleanup) below.
- **Stopping** uses a marker file, so it works the same on every platform; running jobs are not
  touched.

### Cleanup

`hufu-core::prune` frees what finished work leaves on disk. `hufu prune`, the `hufu_prune` tool and
the automatic cleanup all run it; the automatic one applies `retention` as configured and nothing
more.

- **When.** The daemon runs it when it starts and then once an hour. Without a daemon, a job's
  runner runs it after its job has ended, if `run/prune.json` says it has not run for an hour; the
  file is written before the work starts, so that runners ending together do not all do it. A
  configuration that cannot be read cleans up nothing, and an unreadable
  `retention.worktree_max_age` counts as `off`.
- **Worktrees.** Each directory under `worktrees/` is matched with the jobs and missions that use
  it: its own record, and any job whose `cwd` or workspace path lies inside it (a follow-up, a
  mission's tasks). One that a job or mission which has not ended uses is never touched. Its age is
  the time since a job or mission last finished in it; without any record, the time since the
  directory last changed, and not while a record directory of that id is younger than an hour
  (being written). A worktree older than `retention.worktree_max_age` goes: uncommitted changes
  are committed to its branch (one that is not on a branch and has changes is kept and reported),
  then `git worktree remove --force` in its repository, found from the record or the worktree's
  `.git` file, with a plain delete and `git worktree prune` as the fallback. Its branch is then
  deleted only if no commit is on it alone (`git rev-list <branch> --not --exclude=<branch> --all`
  is empty), so a branch with work on it always stays.
- **Abandoned work.** A queued job with no runner (and not waiting for the daemon), and a mission
  that is paused or whose driver is gone, idle for longer than `retention.max_age`, is ended as
  `abandoned` (a mission's running jobs are cancelled first). Its record then ages from that
  moment like any other.
- **Leftovers.** Temporary directories of `hufu doctor --self-test` and `hufu update` older than a
  day, `run/rr-<pool>` files of pools no longer configured, `run/daemon.json` of a daemon gone for
  a day, slots and tickets of dead runners, and half-written `.tmp` files older than a day are
  removed.
- **Raw output.** `raw/` of a job that finished more than `retention.raw_max_age` ago goes, while its
  events and result stay (`removed_raw`; `hufu prune --raw-older-than`). `hufu logs --raw` then says
  so. An unreadable value counts as `off`.
- **Logs.** The daemon writes one dated line to its standard error, which is `run/daemon.log`, for
  each thing it does: start and stop, each queued job it starts with its time in the queue and how
  many were running, a job it could not start, each lost job it queues again, and each cleanup
  with its duration and what it removed. `run/prune.json` records `took_ms` too. The daemon moves
  `run/daemon.log` to `daemon.log.1` when it starts and the log is over
  5 MiB. A runner keeps at most 64 MiB of each raw stream of the agent (`HUFU_RAW_LOG_LIMIT`), then
  writes one note; `events.ndjson` is never cut.
- **Records.** Finished jobs older than `retention.max_age` or beyond `retention.max_jobs`, and
  finished missions older than `retention.max_age`, go, except a job of a mission that has not
  ended. A record whose worktree stays is kept (`kept_for_worktree`); `--worktrees` removes the
  worktree along with it. Record directories without `state.json` or `mission.json` go once they
  are that old too.
- **Report.** Removed items, `freed_bytes` (measured before removal), and, for `hufu prune` and
  `hufu_prune`, `disk` (the home's size by kind) and `last_automatic`. A failure to remove one
  item is listed under `errors` and the run goes on.

## 15. Setup and health

- **An agent that became another one.** `submit::current` asks the adapter (`Adapter::successor`)
  whether a profile's agent has been replaced, as Cursor's CLI was by Grok Build, and goes on with
  the profile it returns, under the same name and with a warning. A submission, a follow-up, `hufu
  models`, `hufu doctor` and `hufu agents --probe` ask; a plain listing does not, because the answer
  may take a `--version`. `hufu resume` in a session of the agent that is gone is
  refused; a message to such a job starts a new session with the task and every message, as it does
  whenever the profile runs another adapter than the job did. `hufu init`
  does not ask, so one program is found as one agent.
- **`hufu init`** looks for each preset's program on `PATH`, writes a commented `config.yaml`
  naming what it found, and picks default roles: the advisor is the first agent found, looking in
  the order `codex`, `claude`, `agy`, `grok`, `kimi`, `pi`, `cursor` (Cursor's old CLI), and the executors are all the agents
  found. With no agent found it writes nothing (`action: skipped`, exit code `10`), so that the
  next run, after an agent is installed, writes a complete file; an existing file is always kept,
  and a file naming no agent would otherwise need `--force` to be refreshed. `--force` writes the
  file regardless. With one agent found the report carries a hint that it holds both roles.
- **`hufu setup`** registers the MCP server with host agents (table in the
  [deployment guide](../deployment/deployment.md#5-connect-host-agents)). JSON and TOML files of
  other tools are edited in place under a marker or a single key, with a one-time backup; for
  Claude Code the host's own `claude mcp add` is used, because its settings file is not a stable
  interface. The skill is compiled in from `src/integrations/claude-code/SKILL.md` and written to
  Claude Code's skills directory and, once for the other hosts that load skills, to `.agents/skills`.
- **`hufu up`** is `init`, `setup`, `daemon start` and `doctor` in one, and safe to repeat. It
  never asks a question, because agents run it. It probes first: when no profile's agent is
  installed it stops before `setup` and `daemon start`, prints each supported agent's install and
  login command, and exits with `10`. Otherwise it reports `ready` only when the configuration is
  valid and at least one installed agent is not known to be logged out. When no host is found it
  returns the generic `mcpServers` entry as a `manual` action instead of registering nothing
  silently.
- **`hufu doctor`** probes each profile (installed, version, login where it can be seen without
  running a model), lists configuration problems, and prints next steps. Among them: no agent
  installed (with the command that applies, `hufu up` or `hufu init --force`), a configuration
  file that names no roles although an agent is installed, and a single profile that is both the
  advisor and the only executor. `--self-test` runs three
  jobs against the fakes in a temporary home: a background job, an ACP job with a permission
  decision, and a cancel that must leave no process behind.

- **`hufu update`** ([ADR-0013](../adr/0013-self-update-with-system-tools.md)) reads
  `hufu-manifest.json` of the newest or the named release, downloads the archive for the platform
  with the system's `curl` or `wget`, checks its SHA-256 sum with code of its own, unpacks it with
  the system's `tar`, and starts the new program once to see that it runs and reports the expected
  version. Only then is the program replaced, by a rename; on Windows the running program is
  renamed aside first and removed later by a short-lived helper. The daemon is restarted if one
  was running, and `doctor` is run by the new program. With no release to download it builds with
  `cargo install` into a scratch directory and installs the result the same way. A process that
  still runs the old program starts its runners from the new one.

## 16. Versioning

- The configuration, the task spec and every JSON output carry `version` or `v`, currently `1`.
- The CLI follows semantic versioning from 1.0.0: a breaking change to a command, a flag, the
  configuration or a JSON output needs a new major version. (Before 1.0, breaking changes were
  listed in the release notes.) `hufu update` orders versions as Semantic Versioning does, so `1.1.0-alpha.2`
  comes before `1.1.0-rc.1`, and both come before `1.1.0`.
- The agent version an adapter saw is recorded in each job's state and result, so a report about a
  misbehaving agent always says which version it was.
