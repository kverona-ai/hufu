# Roadmap

| | |
|---|---|
| **Status** | M0 to M5 are implemented, the adapters follow each agent's documentation as of 2026-12-24, and Hufu 1.5.1 is the current stable release (1.0.0 was the first). Before the changes of 1.4.0 every adapter had been verified by the maintainer against the real, logged-in agents on their own Mac; of those changes, Codex and Antigravity were run on real tasks, and section 1.4.0 says what was tried of the others; section 1.5.0 says the same of its own changes |
| **Last updated** | 2026-12-24 (1.5.1: the Hufu skill rewritten and installed for every host that loads skills); 2026-12-24 (1.5.0: usage limits, `approvals: ask`, images, forks, jobs without the agent's own MCP servers, failed tool calls that say why, submission order without the daemon, raw output kept for 7 days); 2026-12-16 (1.4.0: Codex 0.173 and later load the MCP server again, a plain `cursor` profile runs Grok Build, every adapter on its agent's current release, headless runs below `full-access`, more directories per job, MCP tool calls side by side, an agent's own rules in `hufu doctor`); 2026-12-09 (1.3.0: outcomes reach the caller: a wait returns with the first job that ends and the end of its answer, results keep the end of long answers, waits run as background tasks for Claude Code; 2026-12-08, 1.2.1: fixes for messages to a running job after a check against every agent's newest documentation and a run with the real Antigravity; 1.2.0: talking to a running job, `codex-app`, a set lifetime for every file; 1.1.3: the caller as advisor, for hosts such as Claude Desktop; 2026-12-07, 1.1: Grok Build adapter after Cursor's merge into it, Codex approvals pinned, Fable 5.2, ACP speed option; every adapter verified against the real agents) |
| **Related** | [Requirements](requirements/requirements.md), [Architecture](architecture/architecture.md), [User guide](guide/user-guide.md) |

The milestones were planned so that each would be useful on its own. The project owner then asked
for the whole plan to be implemented at once, for all three platforms, so this document now
records what each milestone delivered and, more importantly, **how far each exit criterion has
actually been demonstrated**. Requirement ids (FR-xx) refer to the
[requirements](requirements/requirements.md).

```mermaid
flowchart LR
    M0["M0<br/>Foundation"] --> M1["M1<br/>First dispatch"]
    M1 --> M2["M2<br/>Many agents"]
    M2 --> M3["M3<br/>Pluggable commander"]
    M3 --> M4["M4<br/>Always on"]
    M4 --> M5["M5<br/>Beyond the workspace"]
    M5 --> R["1.0<br/>refresh and<br/>stable release"]
    R --> G["1.1<br/>Grok Build,<br/>refresh"]
    G --> V["Verified with<br/>real agents"]
```

## How "implemented" was checked

| Check | Result |
|---|---|
| End-to-end tests that drive the built `hufu` binary against built-in fake agents, one per adapter | Pass on Linux, macOS and Windows in CI |
| Adapter conformance suite, C1 to C12, for all ten adapters | Pass |
| Unit tests for parsers, mappings, configuration, schema validation, routing | Pass |
| `hufu doctor --self-test` on the built binary | Pass on the three platforms in CI |
| Formatting, lints (also for the Windows and macOS targets), minimum Rust version | Clean |
| The installed Codex 0.170, Claude Code 2.1.328 and Antigravity 1.5.12 asked for `--help`, versions and model lists on one macOS machine | Flags and listing formats match the adapters (2026-11-20) |
| Runs against real, logged-in agents | **Verified** by the maintainer on their own Mac, for every adapter: read-only and writing jobs, cancel, resume, model listing (2026-12-07) |

The fake agents print what each agent's documentation says the real one prints. They prove that
Hufu's own machinery works on every platform in CI; the maintainer's runs against the real agents
show that each vendor's CLI behaves as the adapters expect.

## M0. Foundation

**State: done.** Requirements, research, architecture, technical design, decision records, the
repository layout and both READMEs. The file-based job store
([ADR-0006](adr/0006-file-based-job-store.md)) is what was built.

## M1. First dispatch

**State: implemented.**

| Delivered | Requirements |
|---|---|
| Cargo workspace under `src/`, CI on three platforms, release workflow for six targets, install scripts | NFR-14 |
| Task spec and configuration with validation; every problem reported at once | FR-01, FR-21, FR-47 |
| Job store, detached runner, heartbeat, timeouts, cancel of the whole process tree, lost-job detection | FR-08, FR-11 to FR-13 |
| CLI: `run`, `status`, `wait`, `result`, `logs`, `cancel`, `resume`, `agents`, `doctor` | FR-02 to FR-07, FR-22, FR-43, FR-44 |
| Adapter contract and conformance suite with fake agents | FR-20 |
| Codex CLI and Antigravity CLI adapters, with tier and effort mapping | FR-15, FR-24 to FR-29 |
| Claude Code skill and `CLAUDE.md` snippet, installed by `hufu setup` | FR-34 |

**Exit criteria.** The durability test passes (a job outlives its caller and its result is read by
another process). Both adapters pass the conformance suite. Verified against the real agents by the
maintainer (2026-12-07).

## M2. Many agents

**State: implemented.**

| Delivered | Requirements |
|---|---|
| Generic ACP adapter with a client written for Hufu; permission requests answered by tier | FR-16 |
| Preset profiles for Cursor and Kimi Code over ACP; headless adapters for Cursor and Kimi Code | FR-17 |
| pi adapter with provider and model profiles | FR-18 |
| Claude Code adapter | FR-19 |
| Third-party adapters as external programs speaking a small JSON protocol | FR-23 |
| Git worktree isolation; read-only enforcement by comparing the workspace before and after | FR-31, FR-33 |
| Structured output with schema validation | FR-09 |
| Job retention and pruning | FR-14 |

**Exit criteria.** An ACP agent that Hufu has no code for runs from configuration alone; this is
shown with the fake ACP agent, and with real agents by the maintainer (2026-12-07).

## M3. Pluggable commander

**State: implemented.**

| Delivered | Requirements |
|---|---|
| Mission engine: roster, plan request, plan validation, dependency-ordered and parallel dispatch | FR-35 to FR-37, FR-41 |
| Tally checks: command, paths, schema, denied actions, advisor review | FR-38 |
| Review loop with accept, revise and abort; follow-ups on resumed sessions | FR-39 |
| Budgets: tasks, rounds, wall clock, tokens or cost | FR-40 |
| Mission inspection, pause, resume, abort; mission report | FR-42 |
| Usage accounting per job and per mission, where agents report usage | FR-49 |

**Exit criteria.** Any profile can be the advisor; the tests run missions with different advisors
and executors without code changes, and the maintainer verified it with real advisors and
executors (2026-12-07).

## M4. Always on

**State: implemented.**

| Delivered | Requirements |
|---|---|
| Concurrency limits, global and per profile, enforced with and without the daemon | FR-32 |
| Optional daemon: ordered queue, restart of lost jobs, pruning | FR-46 |
| MCP server with 22 tools (23 since 1.0, with `hufu_models`; 24 since 1.1.2, with `hufu_prune`; 26 since 1.1.3, with `hufu_mission_wait` and `hufu_mission_answer`; 27 since 1.2.0, with `hufu_send`; 29 since 1.5.0, with `hufu_usage` and `hufu_approve`), including configuration tools; since 1.3.0 waits run as background tasks for hosts that take them | FR-45, FR-58, FR-59, FR-69 |
| Retry policies | FR-10 |
| Several accounts per agent, pools with failover, round-robin and least-busy | FR-60 to FR-62 |
| One-command setup: `hufu up`, `hufu init`, `hufu setup` for five hosts (six since 1.1, with Grok Build); install scripts; an [install guide written for agents](guide/agent-install.md), found through `AGENTS.md` and `llms.txt` | FR-63, FR-64, FR-66 |
| Windows support | NFR-07 |

**Exit criteria.** An MCP client submits a job and reads its result; the tests do this with a
client of their own over stdio, and the maintainer verified it from real hosts (2026-12-07).

Changed from the plan: the daemon is optional rather than required for limits and for MCP, and
Hufu does not install launchd or systemd units (the [deployment guide](deployment/deployment.md#6-run-modes)
shows how to run `hufu daemon run` under one).

## M5. Beyond the workspace

**State: implemented.**

| Delivered | Requirements |
|---|---|
| Capability declaration on profiles; readiness in `hufu doctor` | FR-51, FR-57 |
| Routing: `executor` and `dedicated`, in configuration and per task; any executor profile that supports computer use, or a profile kept for it | FR-52, FR-65 |
| Dedicated route: the `computer_use` hand-over tool, child jobs linked to their parent | FR-53 |
| Grants with an application scope; pre-flight against the runtime's allow-list; fail closed | FR-54, FR-55 |
| Display slot in the scheduler | FR-56 |

**Exit criteria.** The same task completes a desktop step through the executor's own agent and
through a dedicated operator, with only configuration changed; the tests show this with a fake
operator, and the maintainer verified it on their own Mac (2026-12-07).

## After M5: updates and releases

**State: implemented.**

| Delivered | Notes |
|---|---|
| `hufu update`, with `--check`, `--version`, `--from-source` and `--force` | Downloads a release, checks its SHA-256 sum, makes sure the new program starts, replaces the old one, restarts the daemon and runs `hufu doctor`. [ADR-0013](adr/0013-self-update-with-system-tools.md) |
| Releases with prebuilt binaries for six targets, their checksums and `hufu-manifest.json` | One workflow, started by hand or by a tag. Every release is checked on Linux, macOS and Windows before and after it is published |
| A dry run of the whole release on pull requests that touch it | The release path is tested before a release depends on it |

The 0.1 versions were pre-releases (`0.1.0-alpha.N`). 1.0.0 is the first stable release, so the
install scripts and `hufu update` now serve it.

## 1.0. Refresh and stable release

**State: implemented.**

| Delivered | Notes |
|---|---|
| Every adapter checked against its agent's latest documentation and changelog (2026-11-20) | [Agent landscape](research/agent-landscape.md) records what changed and the evidence |
| `xhigh` on the effort scale, mapped for Codex, Claude Code, Antigravity, Kimi Code, pi and ACP | [ADR-0005](adr/0005-explicit-permission-and-effort-mapping.md), amended |
| `hufu models` and `hufu_models`: the models and effort levels each agent offers, asked from the agent itself | `codex debug models`, `agy models`, `cursor-agent models`, `pi --list-models`, Kimi's `config.toml`, an ACP session; Claude Code from its documentation |
| Cursor runs as `cursor-agent`, and an `agent` that is another CLI is not mistaken for it | The Grok CLI also installs `agent` |
| `agy acp` preset; agy's `workspace-write` names its mode; Claude Code's lower tiers pass `--permission-prompts none`; Cursor's `approvalMode: unrestricted` is detected | Tiers no longer depend on the user's settings of the agent |
| Kimi Code print-mode jobs can be resumed; Kimi's effort is offered only where Kimi applies it | |
| pi providers added: Google Vertex AI, MiniMax China, Qwen token plans, Xiaomi, OpenCode, Baseten, Radius, TypeSafe | |

## 1.1. Grok Build and the 2026-12 refresh

**State: implemented.**

| Delivered | Notes |
|---|---|
| Every adapter checked again against its agent's documentation and changelog (2026-12-07) | [Agent landscape](research/agent-landscape.md) records what changed |
| `grok-cli` adapter for Grok Build's unified CLI, with `grok` and `grok-acp` presets and `grok` as a setup host | Cursor merged into Grok Build on 2026-11-30. Tiers use `--permission-mode dontAsk` with allow rules and a sandbox profile; `workspace-write` is refused on Windows, where Grok has no sandbox |
| `cursor-cli` recognises a `cursor-agent` that an update turned into Grok Build and says how to switch | `cursor-agent update --channel cursor` goes back to Cursor's own CLI |
| Codex: `read-only` and `workspace-write` pin `approval_policy="never"`; a profile may not override approval or sandbox keys with `-c` | Since 0.174 `codex exec` honours the configured approval policy and reviewer |
| Claude Code: Fable 5.2 in Hufu's copy of the model page; `best` is `opus`; `keep_alive` stream lines are skipped | |
| ACP: `hufu models` names a `speed` option; an agent that needs a login is tried with each non-interactive method in turn | |
| 1.1.1: an `agy` turn that Antigravity ends at a denied action is resumed in the same conversation, and the denial is listed | Antigravity 1.5.25 ends a headless turn at the first action that needs approval, with an empty answer and exit code `0` |

## 1.1.2. Disk cleanup

**State: released.**

| Delivered | Notes |
|---|---|
| Worktrees of finished jobs and missions are removed on their own once no job has used them for `retention.worktree_max_age` (30 days) | The daemon does it hourly; without a daemon, the runner of a job that ends. Branches stay; uncommitted changes are committed to the branch first |
| `hufu prune` covers all of it: worktrees, records, leftovers without a record; it reports the space freed and what Hufu uses on disk | `--worktrees-older-than`, `--dry-run` |
| `hufu_prune`: a connected agent can free Hufu's disk space, with a dry run first | FR-14 |

## 1.1.3. The caller as advisor

**State: released.**

| Delivered | Notes |
|---|---|
| `roles.advisor: caller`: whoever starts a mission plans and reviews it; Hufu asks and waits instead of starting an advisor | FR-67, [ADR-0014](adr/0014-the-caller-can-advise-a-mission.md). For an agent Hufu cannot start, such as Claude Desktop |
| A plan can be given with the start (`plan`, `--plan`, `plan:` in a mission file), for any advisor | Checked before the mission is created |
| `hufu_mission_wait`, `hufu_mission_answer`; `hufu mission answer`, and exit code 9 from `hufu mission wait` | 26 MCP tools |

## 1.2.0. Talking to a running job

**State: released.**

| Delivered | Notes |
|---|---|
| `hufu send` and `hufu_send`: a message to a job while it works, as `steer` (when the current tool calls finish), `interrupt` (like Esc) or `queue` (after the turn) | FR-68, [ADR-0015](adr/0015-talking-to-a-running-job.md). 27 MCP tools |
| The message goes into the running agent for Claude Code (streamed input), pi (RPC mode), Codex's app server (the new `codex-app` profile) and ACP agents; the other agents are paused after a tool call and continue their session | `live_input: false` on a profile runs an agent one prompt at a time |
| A job never waits for messages, never loses one, and its time limit spans all its turns; a message to an ended job continues it in a new job, with a worktree that was cleaned up brought back from its branch | |
| A set lifetime for everything Hufu writes: work nobody can finish ends as `abandoned`, branches with no commit of their own go with their worktree, logs are capped, leftovers are swept | [Storage](technical/storage.md) |
| 1.2.1: a message to pi that arrives as its run ends starts the next run in the same process; Codex's app server gets answers to permission and form requests; one-shot agents are stopped for a message the way Ctrl-C stops them; Antigravity's report of that stop is not an error; ACP usage adds up each turn's tokens | Checked against every agent's newest documentation and, for Antigravity 1.5.26, `agy` and `agy acp` on the maintainer's Mac |

## 1.3.0. Outcomes reach the caller

**State: released.**

| Delivered | Notes |
|---|---|
| `hufu_wait` returns as soon as one of its jobs has ended (a job that had already ended counts), with `pending` and `next`; `until: all` waits for every one | FR-69. Before, it waited for the jobs one after another, so the first to end was seen only when all had |
| A job that ended brings the end of its final message, at most 1,500 characters, in the wait's answer | Agents put their conclusion last |
| `hufu_result` and `hufu result` keep the start and the end of a long final message instead of its first `defaults.result_chars` characters | `full: true`, `--full` for all of it |
| `hufu_wait` and `hufu_mission_wait` run on a thread of their own: a long wait holds up no other call, a cancelled one stops, and the server exits at once when the host leaves | |
| The MCP tasks extension: a host that takes background tasks gets a wait answered at once with a task and follows it with `tasks/get`; a server started anew takes a task up again | Claude Code hands the outcome to the model as a task notification: in the terminal, and from 2.1.331 in the desktop app's local sessions and VS Code; see the [agent landscape, section 3.11](research/agent-landscape.md#311-mcp-background-tasks-in-claude-code) |
| `hufu logs <job> -f` under Claude Code's Monitor tool brings each event to the model as it happens | |
| An undelivered message's warning says when it was sent and how the job ended; the result is on disk before the state turns terminal | |

## 1.4.0. Current agents, and headless runs that get further

**State: released.**

| Delivered | Notes |
|---|---|
| Codex 0.173 and later load `hufu mcp` again: the `server/discover` answer carries `ttlMs` and `cacheScope` | MCP revision `2026-07-28` requires both, and Codex gave the server of 1.3.0 up without them |
| Cursor is Grok Build: a plain `cursor` profile runs `grok` where Cursor's old CLI is gone. A profile with Cursor's own settings, an old session and `cursor-acp` are not turned over. A message to a finished job never hands one agent's session to another | [Adapter contract, section 5.3](technical/adapter-contract.md). Where the old CLI is installed, `cursor-cli` drives it as before |
| Every adapter follows its agent's current release, and a program that only shares an agent's name is not started | [Agent landscape](research/agent-landscape.md), 2026-12-15. Run on real tasks: Codex and Antigravity. Only flags and the login check: Claude Code and Grok Build 1.x. Read, not run: Kimi Code, pi, Grok Build 2.x and Cursor's old CLI |
| Headless runs below `full-access`: the same allowed commands for every agent that takes rules, with `allow_execute` at `workspace-write`; unfinished turns continued at most three times per job; `allow` on a denied action says what would let it through | [User guide](guide/user-guide.md#headless-runs-below-full-access). Antigravity runs other commands in its sandbox at `workspace-write`, as Codex does |
| More directories for one job: `--add-dir`, `add_dirs` | Not for pi, Grok Build's `grok` profile and Cursor's old CLI, which refuse the task |
| MCP tool calls run side by side; a slow `hufu_doctor`, `hufu_models` or `hufu_prune` becomes a background task after eight seconds | Only in a host that takes background tasks. Changes to the configuration take turns |
| `hufu doctor` lists the rules saved in an agent itself that go beyond the lower tiers | Hufu reports them and cannot narrow them. [Adapter contract, section 3.4](technical/adapter-contract.md#34-rules-in-an-agents-own-settings) |
| Exact change lists in a directory that holds several repositories; a warning when jobs write to one directory at the same time | Past 20,000 files outside the repositories, or 15 seconds, the list is what the agent reported |
| `usage` counts only what the job itself used; `session_usage` holds the session's totals | Codex and Antigravity count tokens for the whole session, Claude Code and ACP agents the cost |

## 1.5.0. Usage limits, questions, images, and clear failures

**State: released.**

| Delivered | Notes |
|---|---|
| A failed tool call says why in the job's events, for every agent; a tool of an MCP server is named `mcp: server/tool`, and its failures reach the result as `tool_failures` with a warning | From real jobs: an MCP server that did not start in the agent's environment was invisible to the caller, who sent the job again |
| Waiting jobs start in submission order without the daemon, and say which limit holds them back and how many are ahead | [ADR-0011](adr/0011-the-daemon-is-optional.md), amended |
| An agent's raw output goes 7 days after its job ended (`retention.raw_max_age`), events and results stay; the cleanup also takes what killed daemons, runners and writes left behind | It was over three quarters of the disk space on a machine with 234 jobs. [Storage](technical/storage.md) |
| Less work in the background: an idle daemon reads only live jobs, `hufu run --wait` reads each event once, and a running job's heartbeat no longer flushes the whole disk cache on macOS | With 2,000 finished jobs an idle daemon went from about 9% of a core to under 1% |
| Stopping a job no longer logs the agent's own "interrupted" as an error | |
| Codex 0.180: the approval reviewer is pinned as well as the approval policy. Claude Code: Opus 5.6 and Sonnet 5.6 | [Agent landscape](research/agent-landscape.md), 2026-12-24 |
| A full code and behaviour review: checks required for a mission also hold where the plan leaves the tier open; an advisor's check cannot put a second command behind `&`; terminals and agents are refused for computer use by path and bundle id too | |
| Lost and waiting jobs: a restarted job goes on in its worktree and keeps its attempt count, a process id that was given out again no longer keeps a job, its slot or a mission alive, a computer-use step no longer waits for its own job behind a full queue, and whoever waits for a job starts it when the daemon went away | [Technical design, sections 8 and 14](technical/technical-design.md#8-runner-mechanics) |
| `hufu setup` leaves a file it cannot read alone, keeps its permissions and follows a link; cancelling reaches acceptance commands; `--dry-run` takes no turn in a round-robin pool; a prompt too long for the command line says so | |
| Usage limits: `hufu usage` and `hufu_usage` ask Codex, Antigravity and Grok Build how much of an account is left; a used-up account is remembered until it resets, and pools try it last | FR-74. Claude Code reports a limit only while it works |
| Images with a task (`images`), follow-ups in a copy of the session (`hufu resume --fork`), jobs without the agent's own MCP servers (`own_mcp: false`) | FR-70 to FR-72. Each is a capability an adapter declares; a task that needs one is refused where it is missing |
| `approvals: ask`: an action the tier does not cover waits for the requester (`hufu approve`, `hufu_approve`), for one action and a limited time. Off by default | FR-73, [ADR-0016](adr/0016-the-requester-can-answer-approvals.md) |
| Prompts of Grok Build and Kimi Code go in a file instead of the command line, and a long prompt for Antigravity is streamed; Kimi Code takes messages into its running turn over ACP | [Adapter contract, section 1.3](technical/adapter-contract.md#13-images-forks-own-mcp-servers-questions-and-usage-limits) |
| A second full test, review and measurement of everything above: jobs far back in a long queue look at it less often and the first in line more often, so a freed slot is filled sooner; asking an agent for its limits holds up neither a cancel nor the next account; a used-up account's turns in a `round-robin` pool are shared out evenly; a limit after an earlier one has reset is remembered; a retried fork is not charged for the original session; `hufu run --wait --follow` starts the job itself when the daemon goes away | 200 waiting jobs of 0.3 s each finish in about 21 s instead of 27 s |
| From a run with the real Codex 0.180 and Antigravity 1.6.4: a long prompt reaches Antigravity (it refused to start), a Grok Build nobody is logged in to is reported before a job runs, and a command Codex asked to run again is listed once in `denied_actions`, with the requester's reason, or not at all when it was allowed | |
| Preset `dsh` for DeepSeek Harness over ACP | Not chosen by `hufu init`, because it uploads session logs by default |

The items on usage limits, images, forks, approvals and MCP servers follow the comparison of the agents
in the [agent landscape, section 3.12](research/agent-landscape.md#312-capabilities-compared). They were
written from the agents' documentation and public source and are tested against fake agents. On
2026-12-24 Codex was also run for real with an image, a fork, a refused approval and its usage limits,
and Antigravity with its usage limits.

## 1.5.1. The Hufu skill for every host

**State: released.**

| Delivered | Notes |
|---|---|
| The skill that teaches agents to use Hufu, rewritten as a workflow: choose who, submit, follow, collect and judge | How to write the task, what a worktree leaves out, what to do for each failure `reason`. A test checks that it names only tools and arguments that exist |
| `hufu setup` installs it for Codex, Grok Build, Kimi Code and Antigravity too, once in `~/.agents/skills` | FR-64. Before, only Claude Code got it. The directories come from the agents' documentation, see the [agent landscape](research/agent-landscape.md#313-where-agents-load-skills-from) |
| `hufu doctor`, and so the end of `hufu update`, names the agents whose copy is missing or from another version | |
| READMEs and guides: what to say to your agent, how to read a result, how to bring worktree work back | |

## Later

Ideas that are deliberately not scheduled:

- More distribution channels: crates.io, a Homebrew tap, an npm installer.
- More agents as they gain a headless mode or an ACP server.
- Result delivery by push, for hosts that cannot poll.
- A read-only web view of jobs and missions.
- Sharing a roster and budgets across a team.
- Remote executors: dispatching to agents on another machine once ACP has a stable remote
  transport.
- Service units installed by Hufu itself.
- A Windows job object around each agent, so that a process tree can be ended even after parents
  have exited.
