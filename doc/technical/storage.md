# Storage: every file Hufu writes, and when it goes

| | |
|---|---|
| **Status** | Current |
| **Last updated** | 2026-12-24 |
| **Related** | [Technical design](technical-design.md), [user guide: Freeing disk space](../guide/user-guide.md#freeing-disk-space), [ADR-0006](../adr/0006-file-based-job-store.md), [ADR-0015](../adr/0015-talking-to-a-running-job.md) |

Hufu keeps everything in plain files under its home, `~/.hufu` or `$HUFU_HOME`. This page lists
each file, who writes it, and what removes it, so that nothing grows without bound and nothing is
removed while it is in use.

Two rules hold throughout:

- **Nothing that has not ended is removed.** A job that is queued, starting or running, a mission
  that has not ended (paused ones included), and every worktree one of them works in, are never
  touched by any cleanup. A record directory younger than an hour is left alone too, since it may
  still be being written.
- **Nothing is kept forever by accident.** Whatever cannot end by itself is ended after the
  retention period and then removed like any finished record, and every log is capped.

The cleanup is `hufu prune` (and `hufu_prune`). It also runs on its own once an hour: in the
daemon, or without one in the runner of a job that ends. `retention.max_age` (30 days),
`retention.max_jobs` (2000), `retention.worktree_max_age` (30 days, `off` to keep) and
`retention.raw_max_age` (7 days, `off` to keep) set its limits.

## Configuration

| Path | Written by | Removed |
|---|---|---|
| `config.yaml` | `hufu init`, `hufu up`, `hufu config set`, `hufu profile …`, the MCP configuration tools | Never; it is yours |
| `.hufu/config.yaml` in a project | `--project` on the same commands | Never |

`hufu setup` also edits each host's own configuration (for example `~/.codex/config.toml`) and keeps
a backup of the original next to it. Those files belong to the host and are not Hufu's to remove;
`hufu setup --remove` takes the registration out again.

It also writes the Hufu skill: `~/.claude/skills/hufu/SKILL.md` for Claude Code, and
`~/.agents/skills/hufu/SKILL.md` for Codex, Grok Build, Kimi Code and Antigravity together. Running it
again replaces a copy from another version; `--remove` deletes it, the shared one when no other of
those four has Hufu registered.

## Jobs: `jobs/<id>/`

| File | Written by | Lifetime |
|---|---|---|
| `spec.json` | `hufu run`, `hufu_submit`, a continuation | The job's record |
| `state.json` | The runner, as the job moves, and once a second at most while the agent works | The job's record |
| `events.ndjson` | The runner: every normalized event | The job's record, kept whole |
| `result.json` | The runner, once the job ends | The job's record |
| `tally.json` | The runner, after the acceptance checks | The job's record |
| `raw/stdout.log`, `raw/stderr.log` | The runner: the agent's own output, untouched | `retention.raw_max_age` after the job ended, before the rest of its record: it is most of what a job takes on disk, and the events hold what matters of it. At most 64 MiB each (`HUFU_RAW_LOG_LIMIT` in bytes); past that a note says so and the rest is not kept |
| `runner.log` | The runner's own output, for crashes | The job's record |
| `runner.lock` | Empty: the runner holds a lock on it while it runs, which tells a live runner from a dead one | The job's record |
| `children.ndjson` | The runner of a job that started helper jobs (computer use) | The job's record |
| `cancel.request` | `hufu cancel`, `hufu_cancel` | The job's record |
| `output-schema.json`, `last-message.txt`, `prompt.txt` | Adapters that hand these to their agent as files; `prompt.txt` is the prompt of Grok Build and Kimi Code | Replaced on each attempt; the job's record |
| `inbox/<time>-<id>.json` | `hufu send`, `hufu_send`: a message waiting for the runner | Moved to `messages/` when the runner takes it, or deleted by its sender when the inbox closed first. When the job ends, what is left is reported as undelivered |
| `messages/<time>-<id>.json` | The runner: messages it took | The job's record |
| `asks/<id>.json` | `hufu approve`, `hufu_approve`: the answer to a question of a job with `approvals: ask`. The open question itself is in `state.json` | The job's record |
| `inbox.closed` | The runner, when the job takes no more messages | The job's record; removed when the daemon requeues a lost job |

**When a job's record goes.** A finished job's directory is removed once it is older than
`retention.max_age`, or when more than `retention.max_jobs` finished jobs are kept, oldest first,
but not while its worktree is still there, so that every worktree can be traced to its job
(`hufu prune --worktrees` removes both). A job that is still queued with no runner and no daemon to
start it, untouched for longer than `retention.max_age`, is ended as `abandoned` and removed one
retention period later. A record directory that a crash left without a readable state is removed
too, and so is a half-written `.<file>.….tmp` older than a day, here and in `run/`.

## Missions: `missions/<id>/`

| File | Written by | Lifetime |
|---|---|---|
| `mission.json` | The mission driver | The mission's record |
| `plan.json` | The driver, once a plan is accepted | The mission's record |
| `ledger.ndjson` | The driver: every step and verdict | The mission's record |
| `report.md` | The driver, when the mission ends | The mission's record |
| `driver.lock` | Empty: the driver holds a lock on it while it runs | The mission's record |
| `driver.log` | The driver's own output | The mission's record |
| `caller-plan.json`, `caller-review-<task>.json` | `hufu mission answer`, `hufu_mission_answer` | Deleted by the driver once the answer has taken effect |
| `pause.request` | `hufu mission pause`, `hufu_mission_pause` | Deleted when the mission is resumed or its driver starts again; otherwise the mission's record |
| `abort.request` | `hufu mission abort`, `hufu_mission_abort` | The mission's record |

A mission's record goes like a job's, after `retention.max_age`. A mission that is paused, or
whose driver has stopped without ending it, untouched for longer than `retention.max_age`, is
ended as `abandoned` (its running jobs are cancelled first) and removed one retention period later.

## Worktrees: `worktrees/<id>/`

A job or mission with `isolation: worktree` works in a git worktree of the repository on branch
`hufu/<id>`. A worktree goes once no job has used it for `retention.worktree_max_age`, counted from
the last time a job finished in it, so follow-up jobs keep it young. Before it goes, changes left
uncommitted in it are committed to its branch. The branch then stays if it holds a commit that no
other branch has, so the work can still be merged, and is deleted with the worktree otherwise.
Worktrees whose job record is gone are removed too. A continuation of a job whose worktree was
removed brings it back from the branch.

## The run directory: `run/`

| File | Written by | Lifetime |
|---|---|---|
| `slots/<job>.slot`, `slots/.lock` | The runner: one slot per running job, for the concurrency limits | Deleted when the job ends; one whose process is gone is deleted by the next job that looks, and by the cleanup |
| `slots/<job>.wait` | The runner of a job that waits for a slot: its place in the queue | Deleted when the job starts or is cancelled; one whose process is gone goes like a slot |
| `daemon.json` | The daemon: its pid and start time | Deleted when the daemon stops; ignored once its process is gone, and removed by the cleanup a day later |
| `daemon.log` | The daemon's output | Moved to `daemon.log.1` when the daemon starts and the log is over 5 MiB; one old log is kept |
| `daemon.stop` | `hufu daemon stop` | Deleted once the daemon has stopped, and at the next start |
| `prune.json` | The automatic cleanup: when it last ran and what it removed | Replaced each run |
| `quota/<profile>.json` | `hufu usage`, `hufu_usage`, and the runner when an agent reports its limits or a job ends as `rate_limited`: the last report on the account's usage limits. Figures and times only, no credentials | Replaced by the next report; removed by the cleanup once the profile is no longer configured, or after 30 days without a new report |
| `rr-<pool>` | Round-robin pools: the next member | Removed by the cleanup once the pool is no longer configured |

## Outside the home

| Path | Written by | Lifetime |
|---|---|---|
| `hufu-selftest-*` in the system's temporary directory | `hufu doctor --self-test` | Removed when the self-test ends; a leftover older than a day is removed by the cleanup |
| `hufu-update_*` in the system's temporary directory | `hufu update`, while it downloads and checks a release | Removed when the update ends; a leftover older than a day is removed by the cleanup |
| Branches `hufu/<id>` in your repositories | Jobs and missions with `isolation: worktree` | See [Worktrees](#worktrees-worktreesid) |
