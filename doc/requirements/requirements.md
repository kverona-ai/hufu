# Requirements

| | |
|---|---|
| **Status** | Implemented in Hufu 1.5 (first in 0.1). How far each milestone has been verified is recorded in the [roadmap](../roadmap.md) |
| **Last updated** | 2026-12-24 (FR-70 to FR-74: images, forks, runs without the agent's own MCP servers, approvals by the requester, usage limits); 2026-12-09 (FR-69: outcomes reach the caller as soon as a job ends; 2026-12-08: FR-68: talking to a running job, and FR-13/FR-14 extended to a set lifetime for every job and file; FR-67: the caller as advisor; 2026-12-07: Grok Build among the agents; earlier: many executors and accounts, one advisor, computer use assigned to any capable executor, one-command setup, configuration over MCP, three platforms) |
| **Related** | [Research](../research/agent-landscape.md), [Architecture](../architecture/architecture.md), [Roadmap](../roadmap.md) |

## 1. Background

Developers now keep several coding agents installed side by side: Claude Code, Codex, Cursor,
Antigravity, Kimi Code, pi and others. Each has different strengths, quotas and prices. People want
one agent to plan and judge while others do the bulk work, and they want to choose that pairing
per task.

Today this is done with one-off glue: a shell snippet in `CLAUDE.md`, or a community bridge that
ties one host to one worker. That glue breaks in the same ways every time:

- **Each agent is driven differently.** Flags, output formats and exit codes all differ
  ([Agent landscape](../research/agent-landscape.md)).
- **Permission defaults are wildly different.** One agent defaults to read-only, another approves
  everything the moment it runs headless. Glue that relies on defaults is unsafe.
- **Long tasks die with the session.** A delegated task that takes twenty minutes is lost when the
  calling session ends, hits a tool timeout or is compacted.
- **The commander is hard-wired.** Existing bridges assume a fixed host. Swapping the planner for a
  different agent or model means starting over.

## 2. Product statement

> **Hufu is a multi-agent dispatch layer with a pluggable commander: any agent or model holds the
> tally, and dispatches any agent to do the work.**

It is a local scheduler. A caller hands it a task spec; Hufu runs the chosen agent with explicit
permissions, keeps the job alive and recorded on disk, and returns a result that can be checked
against the spec.

## 3. Goals and non-goals

### Goals

| ID | Goal |
|---|---|
| G1 | One task spec drives any supported agent, with the same commands and the same result format |
| G2 | Jobs outlive the caller: state and logs are on disk, and any later session can query them |
| G3 | The advisor role is configuration, not code: any agent or model can plan, dispatch and review |
| G4 | Permissions and reasoning effort are explicit in every run and never left to an agent's default |
| G5 | Adding an ACP-compliant agent is a configuration change, not a code change |
| G6 | Models on open APIs (OpenRouter, DeepSeek, Z.ai, Kimi) can be executors or advisors |
| G7 | Executors are plural: any number of agents and APIs, including several accounts of the same agent. The advisor is normally one |
| G8 | Setting up is one command, and any connected agent can configure Hufu for the user |
| G9 | Linux, macOS and Windows are equal targets |

### Non-goals

- **Not an agent.** Hufu has no model loop, no prompt engineering of its own and no tools for
  reading or editing code. It dispatches agents that do.
- **Not an IDE or dashboard.** The interface is a CLI and an MCP server. A UI may come from others.
- **Not a credential manager.** Hufu never stores, reads or forwards an agent's login. Each agent
  authenticates the way its vendor intends.
- **Not a hosted service.** Hufu runs on the user's machine, next to the agents it drives.
- **Not a ticket-to-PR pipeline.** Tracker integration is left to tools built for it.

## 4. Users

| Persona | Situation | What they need from Hufu |
|---|---|---|
| **Host-driven developer** | Works in Claude Code (or another agent) all day and wants it to hand heavy or parallel work to cheaper or faster agents | A few commands the host agent can call, results that come back compactly, jobs that survive session loss |
| **Mixer** | Wants a specific model as the planner, for example a strong reasoning model through OpenRouter, with Codex and Kimi as executors | To define an advisor and a roster in configuration and start a mission with one command |
| **Automator** | Runs agents from scripts, cron or CI | Stable exit codes, JSON output, timeouts, no prompts |
| **Adapter author** | Wants to add a new agent | A small, documented adapter contract and a conformance test suite |

## 5. Concepts

| Term | Meaning |
|---|---|
| **Agent** | An external coding agent that Hufu can launch, such as Codex or Kimi Code |
| **Adapter** | The code that knows how to drive one kind of agent. Two families: ACP and headless CLI |
| **Agent profile** | A named configuration: adapter, model, reasoning effort, default permission tier and, where there are several, the account. For example `codex-high`, `codex-work` or `or-deepseek` |
| **Pool** | A named set of profiles that can stand in for each other, typically several accounts of one agent. A task may name a pool wherever it may name a profile |
| **Role** | What a profile does in a given piece of work: **advisor** (plans, dispatches, reviews) or **executor** (does the task). A role belongs to the mission, not to the agent. A mission has one advisor and any number of executors |
| **Task** | A unit of work described by a task spec: prompt, workspace, profile, permission tier, effort, timeout, acceptance criteria |
| **Job** | One execution of a task by one agent. It has an id, a state, an event log and a result |
| **Mission** | A goal handed to an advisor, which breaks it into tasks, dispatches them and reviews the results |
| **Tally check** | The acceptance step that compares a job's result with the task's acceptance criteria |
| **Permission tier** | Hufu's uniform permission level: `read-only`, `workspace-write` or `full-access` |
| **Effort** | Hufu's uniform reasoning level: `off`, `low`, `medium`, `high`, `max`, or `default` |
| **Capability** | Something a profile can do beyond code tools. The first is **computer use**: operating a desktop or browser through its interface |
| **Grant** | A task's explicit permission to use a capability, with a scope such as a list of applications |

## 6. Scenarios

**S1. Delegate one task and keep working.** In Claude Code, the user asks for a large mechanical
refactor. Claude runs `hufu run --agent codex-high --permission workspace-write "<task>"`, gets a
job id back at once and continues the conversation. Later it runs `hufu result <id>` and reads a
short summary plus the list of changed files.

**S2. Fan out.** The host agent submits five independent tasks to three different agents, each in
its own git worktree, waits with `hufu wait`, and collects five results.

**S3. Survive a lost session.** A job is submitted, then the calling session crashes. A new session
runs `hufu status` and finds the job still running, or finished with its result intact.

**S4. Swap the commander.** The user defines an advisor profile that runs a reasoning model through
pi on OpenRouter, and a roster of Codex and Kimi. `hufu mission start --advisor planner "<goal>"`
makes the advisor produce a plan; Hufu dispatches the tasks; the advisor reviews each result and
either accepts it or sends a follow-up.

**S5. Refuse unsafe requests.** A task asks for `read-only` on an agent whose headless mode
approves everything. Hufu rejects the task before anything runs and says which tiers that profile
supports.

**S6. Add an agent by configuration.** A new ACP-compliant agent appears. The user adds six lines
to the configuration naming its launch command, runs `hufu doctor`, and uses it.

**S7. Unattended run.** A nightly script runs `hufu run --wait --json` with a timeout and uses the
exit code to decide whether to open a pull request.

**S8. One step on the desktop.** A coding task needs to check a rendered page in a
browser. The task grants computer use for that browser. Configuration says computer use goes to a
dedicated operator profile, so when the executor asks for it, Hufu runs the step on the operator as
a child job and returns the result. With a different configuration, the executor's own agent would
do the step itself.

**S9. Two accounts, one pool.** The user has a personal and a work Codex subscription. Each gets a
profile with its own login directory, and a pool `codex-any` over both. Tasks name the pool. When
the first account hits its rate limit, the job continues on the second without anyone noticing.

**S10. Set up by asking.** On a new machine the user runs the installer with `--up`. Hufu finds
Codex and Claude Code, writes a configuration, and registers itself with both. Later, inside Codex,
the user says "add my OpenRouter model to Hufu as an executor"; Codex calls Hufu's configuration
tools, and `hufu agents` shows the new profile.

## 7. Functional requirements

Priority: **P0** must have for the milestone named, **P1** should have, **P2** later.
Milestones are defined in the [roadmap](../roadmap.md). The project owner asked for every
requirement to be implemented in the first version, so the milestone column now only says which
theme a requirement belongs to; all of them are in Hufu 0.1 and later.

### 7.1 Tasks and jobs

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-01 | Submit a task from flags or from a YAML/JSON spec file. Submission validates the spec and returns a job id without waiting for the agent | P0 | M1 |
| FR-02 | Query one job or all jobs: state, profile, timings, last activity | P0 | M1 |
| FR-03 | Fetch a job's result: final message, structured output if requested, changed files, usage if reported, warnings | P0 | M1 |
| FR-04 | Read a job's event log, optionally following it live, in normalized or raw form | P0 | M1 |
| FR-05 | Cancel a running job. The agent is asked to stop, then terminated after a grace period | P0 | M1 |
| FR-06 | Block until one or more jobs finish, with a timeout (`hufu wait`, `hufu run --wait`) | P0 | M1 |
| FR-07 | Send a follow-up prompt to a finished job's session when the agent supports resuming | P1 | M1 |
| FR-08 | Enforce a per-job timeout in Hufu itself, independent of the agent | P0 | M1 |
| FR-09 | Request structured output against a JSON Schema where the agent supports it; validate the output | P1 | M2 |
| FR-10 | Retry policy per task: number of attempts and which failure classes are retried | P2 | M4 |

### 7.2 Durability

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-11 | Job spec, state, events and result are written to disk as the job runs | P0 | M1 |
| FR-12 | A job keeps running after the process that submitted it exits | P0 | M1 |
| FR-13 | A job whose runner died is detected and reported as `lost`, never left as `running` forever. Work that nobody can finish any more (a queued job without a runner, a paused or driverless mission) is ended as `abandoned` after the retention period, and nothing that has not ended is ever removed | P0 | M1 |
| FR-14 | Retention: old jobs can be listed and pruned by age or count; worktrees of finished work are removed on their own after a configurable time without use (30 days by default), by hand at any time, or by a connected agent. Branches that hold work are kept; a branch with no commit of its own goes with its worktree. Every file Hufu writes has a stated lifetime, and logs are capped | P1 | M2 |

### 7.3 Agents and adapters

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-15 | Headless CLI adapters for Antigravity (`agy`) and Codex | P0 | M1 |
| FR-16 | A generic ACP adapter that can drive any ACP agent from configuration | P0 | M2 |
| FR-17 | Ready-made profiles for Cursor and Kimi Code over ACP (`cursor-acp`, `kimi-acp`), next to headless adapters for both. pi has its own adapter (FR-18); `pi-acp` can be added by configuration. Verified against the real agents by the maintainer (2026-12-07) | P0 | M2 |
| FR-18 | A pi adapter that exposes open-API models (OpenRouter, DeepSeek, Z.ai, Kimi) as profiles | P0 | M2 |
| FR-19 | A Claude Code adapter, so that Claude Code can be an executor under another advisor | P1 | M2 |
| FR-20 | Each adapter declares its capabilities: models, effort levels, permission tiers, resume, structured output, usage reporting | P0 | M1 |
| FR-21 | A task that asks for something the profile cannot do fails validation with a specific message. Nothing is silently ignored or substituted | P0 | M1 |
| FR-22 | `hufu agents` lists profiles and their capabilities; `hufu doctor` checks that each agent is installed, reports its version and login state where it can be detected | P0 | M1 |
| FR-23 | Third-party adapters can be loaded without changing Hufu: an adapter can be any program that speaks a small JSON protocol (`adapter: external`) | P2 | M4 |
| FR-70 | **Images.** A task can carry image files, handed to each agent the way it takes them. A file that is not an image is refused at submission | P1 | M4 |
| FR-71 | **Forks.** A follow-up can start from a copy of a session and leave the session as it was, for every agent that can copy one | P2 | M4 |
| FR-72 | A job can run without the MCP servers of the agent's own configuration, which stays unchanged | P2 | M4 |

### 7.4 Permissions and reasoning

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-24 | Three permission tiers, `read-only`, `workspace-write`, `full-access`, each translated by the adapter into explicit agent flags or ACP permission answers | P0 | M1 |
| FR-25 | Every run states its tier explicitly. No run depends on the agent's default | P0 | M1 |
| FR-26 | `full-access` is never chosen implicitly; it must appear in the task or profile | P0 | M1 |
| FR-27 | Actions an agent skipped because permission was denied are reported in the result with a warning. A task can ask that any such action fails the job (`strict_permissions`), or make it an acceptance check (`no_denied_actions`). Failing by default was dropped: an agent that tries a command, is refused and still answers correctly is common at the `read-only` tier (see Q3) | P0 | M1 |
| FR-73 | **Approvals by the requester.** A task can ask that an action its tier does not cover waits for the requester's yes or no, for that one action and for a limited time. Off by default, never in a mission | P1 | M4 |
| FR-28 | One effort scale mapped per adapter. An unmappable level is an error unless the profile opts in to nearest-level fallback | P0 | M1 |
| FR-29 | Model selection per task or profile, validated against what the agent accepts where that can be known | P0 | M1 |

### 7.5 Workspaces and concurrency

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-30 | A task runs in a named working directory | P0 | M1 |
| FR-31 | Optional isolation: run the task in a fresh git worktree on its own branch and report the branch in the result | P0 | M2 |
| FR-32 | Limit how many jobs run at once, globally and per profile | P1 | M4 |
| FR-33 | Refuse, or warn about, two write-capable jobs in the same directory without isolation | P1 | M2 |

### 7.6 Roles and missions

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-34 | **External advisor.** Any agent that can run shell commands can act as the advisor by calling the CLI. A ready-made skill and a `CLAUDE.md` snippet are provided for Claude Code | P0 | M1 |
| FR-35 | **Managed advisor.** `hufu mission start --advisor <profile> "<goal>"` runs the advisor through the same adapter layer and asks it for a plan in a defined JSON format | P0 | M3 |
| FR-36 | The advisor is given the roster: which executor profiles exist and what each can do | P0 | M3 |
| FR-37 | Hufu validates the plan, then dispatches tasks in dependency order within the concurrency limit | P0 | M3 |
| FR-38 | **Tally check.** Each task may define acceptance checks: commands that must exit 0, limits on which paths may change, schema validation of structured output, and advisor review | P0 | M3 |
| FR-39 | The advisor receives each result with its check outcomes and returns a verdict: accept, revise with a follow-up, or abort | P0 | M3 |
| FR-40 | A mission has budgets: maximum rounds, wall-clock time and, where usage is reported, tokens or cost. It stops when one is exhausted | P0 | M3 |
| FR-41 | Any profile can be an advisor in one mission and an executor in another | P0 | M3 |
| FR-42 | A mission can be inspected, paused and resumed; its plan and every verdict are on disk | P1 | M3 |
| FR-68 | **Talking to a running job.** A message can be sent to a job while it works, as Claude Code takes input while it works: delivered when the agent's current tool calls finish (`steer`, the default), after stopping it like Esc (`interrupt`), or after its turn (`queue`), in the same job, session and workspace. Hufu adapts the delivery to each agent. A job never waits for messages, never loses one, and its time limit spans all its turns; a message to an ended job continues it in a new job | P1 | M4 |
| FR-67 | **Caller as advisor.** The advisor of a mission can be `caller`: whoever started it. Hufu then starts no advisor; it waits for the caller's plan and verdicts, given through MCP tools or the CLI, and checks them like an advisor's. An agent Hufu cannot start, such as Claude Desktop, can advise a mission this way | P1 | M3 |

### 7.7 Integration surfaces

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-43 | Every command supports `--json` with a documented, versioned output shape | P0 | M1 |
| FR-44 | Exit codes are documented and stable | P0 | M1 |
| FR-45 | An MCP server (`hufu mcp`) exposing submit, status, result, logs, wait, cancel and resume. Submit returns a job id immediately | P1 | M4 |
| FR-46 | An optional long-running daemon that starts queued jobs, restarts lost jobs whose retry policy allows it, and prunes. Limits and the order of submission hold without it. It can run under launchd, systemd or a scheduled task | P1 | M4 |
| FR-47 | Configuration in a global file and an optional per-project file, with the project overriding the global | P0 | M1 |
| FR-58 | The MCP server also exposes missions (start, status, pause, resume, abort), the agent list and the health check | P1 | M4 |
| FR-59 | Hufu can be configured through MCP tools: roles, limits and any other key, profiles, pools, the first configuration and host registration. A change is validated against the whole configuration before it is written; an invalid one changes nothing | P0 | M4 |
| FR-69 | **Outcomes reach the caller.** `hufu_wait` returns as soon as one of the jobs it follows has ended, with the end of that job's final message, where agents put their conclusion; a result keeps the start and the end of a long final message. A wait holds up no other MCP call and stops when the host cancels it, and through a host that takes background tasks (the MCP tasks extension) the outcome reaches the caller when a job ends, without the caller polling | P1 | M4 |

### 7.8 Observability

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-48 | A normalized event stream per job, the same shape for every adapter, alongside the raw agent output | P0 | M1 |
| FR-49 | Token usage and cost per job where the agent reports them, aggregated per mission | P1 | M3 |
| FR-50 | Summaries sized for an agent's context window: `hufu result` defaults to a compact form and offers the full form on request | P0 | M1 |

### 7.9 Capability routing

Background in the [computer-use study](../research/computer-use.md) and
[ADR-0008](../adr/0008-computer-use-is-a-routable-capability.md).

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-51 | A profile can declare capabilities it provides beyond code tools, starting with `computer_use`, and whether it is built in or comes from an attached runtime | P1 | M5 |
| FR-52 | Routing is configuration: computer use is served either by a **dedicated** profile or by the **executor's own** agent, set globally and overridable per task | P0 | M5 |
| FR-53 | With a dedicated route, an executor can hand over a computer-use step in the middle of a task. The step runs as a child job, recorded and budgeted under its parent | P0 | M5 |
| FR-54 | Computer use requires an explicit grant with an application scope. No permission tier implies it. Terminals and the agent's host application are always refused | P0 | M5 |
| FR-55 | Hufu never answers or bypasses a computer-use runtime's own approval. Applications not already allowed cause the task to be rejected before launch, with instructions | P0 | M5 |
| FR-56 | At most one computer-use job runs per display at a time | P0 | M5 |
| FR-57 | `hufu doctor` reports, per profile, whether a computer-use runtime is present and usable on this machine | P1 | M5 |
| FR-65 | The agent that performs computer use is chosen in configuration from the configured profiles: it can be any executor profile, or a profile configured only for computer use. In both cases the profile must declare that it supports computer use; one that does not is refused, as the dedicated agent and as an executor on the `executor` route | P0 | M5 |

### 7.10 Executors, accounts and pools

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-60 | Any number of executor profiles can be configured, mixing agents and API-backed models. The same agent can appear several times with different models, efforts or accounts. The default advisor is a single profile, or `caller`, and cannot be a pool | P0 | M4 |
| FR-61 | A profile selects an account without Hufu holding a credential: by the agent's own login directory (`home`), or by the names of environment variables to pass through or rename (`env`, `env_from`). A value that looks like a secret is refused in the configuration | P0 | M4 |
| FR-62 | Profiles can be grouped into a pool with a strategy: `failover`, `round-robin` or `least-busy`. When the chosen member is not installed, not logged in or rate limited, the job moves to the next member. Other failures do not cause a move | P0 | M4 |
| FR-74 | **Usage limits.** Hufu shows how much of each account's usage limits is left where the agent can say, remembers accounts that are used up until they reset, and lets a pool try those last. It reads no login and calls no vendor service itself | P1 | M4 |

### 7.11 Setup

| ID | Requirement | Pri | Milestone |
|---|---|---|---|
| FR-63 | One command (`hufu up`) takes a machine with agents installed to a working setup: it detects the agents, writes a first configuration with default roles, registers Hufu with the agents, starts the daemon and reports what is still missing. Running it again changes nothing that is in place | P0 | M4 |
| FR-64 | `hufu setup` registers Hufu's MCP server with any supported host (Claude Code, Codex, Grok Build, Cursor, Kimi Code, Antigravity), for the user or for one project, with a preview and a way back, and prints a snippet for any other host. Existing settings of the host are preserved and backed up. It also installs the Hufu skill for the hosts that load skills, and `hufu doctor` says when a copy is not this version's | P0 | M4 |
| FR-66 | Install scripts for macOS, Linux and Windows fetch a prebuilt binary, verify its checksum, and can run the setup in the same step | P0 | M4 |

## 8. Non-functional requirements

| ID | Area | Requirement |
|---|---|---|
| NFR-01 | Local-first | Works with no network service of its own. No telemetry |
| NFR-02 | Security | Never reads, copies or forwards an agent's stored credentials. Only invokes official agent binaries. Passes through only the environment variables a profile lists |
| NFR-03 | Security | Secrets never appear in job records. Environment values are not logged |
| NFR-04 | Safety | Least privilege by default: the default tier is `read-only`. Write access is always an explicit choice |
| NFR-05 | Reliability | State changes are atomic on disk. A crash at any point leaves every job in a readable, truthful state |
| NFR-06 | Reliability | "Exit 0" from an agent is never taken as success on its own |
| NFR-07 | Portability | Linux, macOS and Windows, on x86-64 and ARM64. The test suite runs on all three in CI |
| NFR-08 | Performance | Submitting a job returns in under 200 ms. Hufu's own overhead per running job stays below 20 MB of memory |
| NFR-09 | Scale | Tens of concurrent jobs and thousands of stored jobs on one machine. Not designed for clusters |
| NFR-10 | Extensibility | A new CLI adapter is one module of a few hundred lines and passes a shared conformance suite |
| NFR-11 | Compatibility | JSON outputs and the task spec carry a version. Breaking changes bump it |
| NFR-12 | Usability | Every validation error says what was wrong, which profile or field, and what would be accepted |
| NFR-13 | Licence | Apache-2.0. Dependencies must be compatible with it |
| NFR-14 | Distribution | A single self-contained binary per platform. Hufu itself needs no language runtime on the user's machine |
| NFR-15 | Ease of setup | From nothing to a first dispatched job in two commands: install, `hufu up`. Everything that can be configured by editing the file can also be configured by command and through MCP |

## 9. Constraints and assumptions

- The agents are installed and logged in by the user, on the same machine where Hufu runs.
  Subscription logins cannot be moved into CI or a cloud container.
- Agent CLIs change without notice. Adapters must check the installed version and fail clearly on
  one they do not understand.
- Whether a vendor permits its CLI to be driven by an outside orchestrator under a subscription
  plan is that vendor's decision. For Antigravity see the
  [agent landscape, section 3.4](../research/agent-landscape.md#34-antigravity-cli-agy).
- ACP governs the conversation, not the sandbox. Hufu cannot make an agent safer than the agent's
  own controls allow.

## 10. Success measures

| Measure | Target |
|---|---|
| Agents reachable through one task spec | At least six, including one open-API model through pi |
| Jobs that survive the death of their submitting session, in the durability test | 100% |
| Time for a new user to delegate a first task from Claude Code, with one agent already installed | Under ten minutes |
| Cases in the conformance suite where an unsupported tier or effort level is silently accepted | Zero |
| Adding a new ACP-compliant agent | Configuration only |

## 11. Questions and decisions

Q6, how results reach a host that cannot poll, is kept as an idea in the
[roadmap](../roadmap.md#later) ("result delivery by push").

| # | Question | Decision | Date |
|---|---|---|---|
| Q1 | Implementation language | **Rust.** The crate is `hufu-cli`, the command is `hufu` ([ADR-0007](../adr/0007-implement-in-rust.md)) | 2026-11-12 |
| Q2 | Which adapter comes first, `agy` or Codex | **Both ship in the first version** | 2026-11-12 |
| Q3 | A permission request outside the tier: reject, or pause and ask the advisor? | **Always reject.** The action is recorded as denied and shown in the result; `strict_permissions` turns it into a failure. An unattended job never waits for an answer. Since 2026-12-24 a task can opt in to asking its requester instead, for a limited time ([ADR-0016](../adr/0016-the-requester-can-answer-approvals.md)) | 2026-11-12 |
| Q4 | Does the advisor review every result? | **Configurable**: `review: always`, `on_failure` (default) or `never`. Automatic checks always outrank the advisor's opinion | 2026-11-12 |
| Q5 | Is Windows support wanted before 1.0? | **Yes.** The project owner asked for all platforms in the first version | 2026-11-12 |
| Q7 | Which surface carries computer use headlessly? | A hand-over tool served by Hufu over MCP to the executor (`hufu mcp --child-of <job>`), which runs the step as a child job on the operator profile. The runtime's own allow-list is checked before launch and never widened ([ADR-0008](../adr/0008-computer-use-is-a-routable-capability.md)) | 2026-11-12 |
| Q8 | Is the file-based job store acceptable? | **Built as proposed** ([ADR-0006](../adr/0006-file-based-job-store.md)) | 2026-11-12 |
| Q9 | Do the adapters hold against the real agents? | **Yes.** The maintainer verified every adapter against the real, logged-in agents on their own Mac | 2026-12-07 |
