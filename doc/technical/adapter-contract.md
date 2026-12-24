# Adapter Contract

| | |
|---|---|
| **Status** | Describes Hufu 1.4 as implemented. Per-agent details follow each vendor's documentation, release notes and, where it is public, source code as read on 2026-12-15: Codex 0.177.4, Antigravity 1.5.31, Claude Code 2.1.347, Grok Build 1.0.112 (unified line 2.0.21), Cursor 2026.12.14, Kimi Code 2.10.0, pi 1.10.0, ACP v1.25.0 and MCP 2026-07-28. Codex, Antigravity (print and ACP mode) and the flags of Claude Code were tried on the real programs, Claude Code without a model run; of Grok 1.0.112 only the flags and the login answer over ACP were checked. Grok 2.x, Cursor, Kimi Code and pi were not run: what this document says about them comes from source code and documentation. Before these changes every adapter had been verified against the real, logged-in agent on the maintainer's own Mac |
| **Last updated** | 2026-12-24 (usage limits, images, forks, questions to the requester and runs without the agent's own MCP servers: sections 1, 1.1, 1.3 and 5; prompts of Grok Build and Kimi Code in a file; steering over ACP; a `dsh` preset); 2026-12-24 (failed tool calls and `tool_failures`, sections 1 and 1.1; Codex's approval reviewer pinned, section 5.1; Claude Code's 5.6 models; read again: Codex 0.180.0, Antigravity 1.6.3, Claude Code 2.1.357, Grok Build 1.0.119, Kimi Code 2.10.2 and pi 1.11.0, none of them run); 2026-12-16 (Cursor is Grok Build now: `successor`, sections 1 and 5.3); 2026-12-15 (every adapter brought in line with the agents' current releases, section 5: `sandboxed_commands`, `examine` beside `probe`, `inactivity`, `session_usage`, allowed commands joined with `&&`, refusals that end an ACP turn, effort for Kimi's logged-in models, Grok's streaming output); 2026-12-15 (rules in an agent's own settings, for every agent whose files Hufu can read, section 3.4: the shared classifier and readers in `own_rules`, and warnings for Codex, Grok Build, Cursor and verified ACP profiles beside Antigravity and Claude Code); 2026-12-14 (`ProbeResult::warnings` for what an agent's own settings allow that Hufu cannot narrow, shown by `hufu doctor`; headless runs below `full-access` as one layer for every agent, section 3.3: `Capabilities::command_rules` and `stops_at_approval`, `RunRequest::allowed_commands`, `RunOutcome::unfinished` continued by the runner, `DeniedAction::allow` in Hufu's terms; Antigravity `command(...)` rules in a per-run `--settings`, Claude Code `--allowedTools` rules, ACP answers by the run's allowed commands at both lower tiers, adapter programs get `add_dirs` and `allowed_commands`; `RunRequest::add_dirs` and `Capabilities::extra_dirs` for `--add-dir`); 2026-12-09 (status for 1.3, which changes no adapter; 2026-12-08: messages to a running job: `live_input`, `resume_after_stop`, the mailbox and the `redirect` cancel reason; Claude Code with streamed input, pi in RPC mode, the new `codex-app` adapter for Codex's app server; 2026-12-07: Grok Build adapter `grok-cli` and preset `grok-acp`; Cursor's move to Grok Build detected; Codex lower tiers pin `approval_policy="never"`; Claude Code Fable 5.2; ACP `speed` option and auth methods tried in order) |
| **Related** | [Agent landscape](../research/agent-landscape.md), [Technical design](technical-design.md), [ADR-0002](../adr/0002-acp-first-cli-fallback.md), [ADR-0005](../adr/0005-explicit-permission-and-effort-mapping.md), [ADR-0009](../adr/0009-synchronous-core-and-own-protocol-clients.md) |

An adapter is the only code that knows how one kind of agent is driven. This document defines what
an adapter must do, how Hufu's uniform permission tiers and effort levels map onto each agent, and
the per-agent notes.

The evidence marks (✅ ◐ ⚠️ ❓) are those defined in the
[agent landscape](../research/agent-landscape.md). The quickest way to see what Hufu will run for
your own profile is `hufu run -a <profile> -p <tier> -e <effort> --dry-run "x"`, and the quickest
way to see which models and levels the agent itself offers is `hufu models <profile>`.

## 1. Interface

The contract lives in the `hufu-contract` crate (`src/crates/hufu-contract/src/types.rs`). It is
synchronous: `run` blocks its thread until the agent is done.

```rust
pub trait Adapter: Send + Sync {
    /// The adapter kind used in configuration, for example "codex-cli".
    fn kind(&self) -> &'static str;

    /// The command used when the profile gives none.
    fn default_command(&self) -> Vec<String>;

    /// The variable that points the agent at its configuration and login directory, if it has
    /// one. A profile's `home` is passed through it, which is how accounts are kept apart.
    fn home_var(&self) -> Option<&'static str> { None }

    /// Is the agent installed, in which version, and is the program of that name this agent?
    /// Every attempt of a job starts with it, so it must be quick. Must not prompt.
    fn probe(&self, profile: &Profile) -> ProbeResult;

    /// The same for `hufu doctor` and `hufu agents --probe`, which also want to know whether the
    /// agent is logged in, if that can be told without starting a model. Anything in the agent's
    /// own settings that Hufu's tiers cannot narrow goes in `warnings`. May take a few seconds.
    /// Must not prompt. The default answer is that of `probe`.
    fn examine(&self, profile: &Profile) -> ProbeResult { self.probe(profile) }

    /// The profile to use instead when this one's agent has become another agent, and what to tell
    /// the user about it.
    fn successor(&self, profile: &Profile) -> Option<(Profile, String)> { None }

    /// What this profile can do. Static: must not start the agent.
    fn capabilities(&self, profile: &Profile) -> Capabilities;

    /// Builds the invocation without running it. This is what `--dry-run` prints and what the
    /// conformance suite inspects.
    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError>;

    /// Runs one prompt to completion, emitting normalized events to `sink` as they happen.
    /// Must stop the agent when `cancel` fires. Agent-side failures are not errors of this
    /// call; they are returned in the outcome.
    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken)
        -> RunOutcome;

    /// The models the agent offers this profile, asked from the agent itself where it can say
    /// (`hufu models`). Runs only a listing command or an ACP handshake, never a prompt. The
    /// default answer is an error saying the adapter cannot list models.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path)
        -> Result<ModelList, AdapterError>;

    /// How much of the usage limits of this profile's account is left, asked from the agent itself
    /// (`hufu usage`). Never sends a prompt and never reads a stored login. Only for adapters with
    /// `reports_quota`; the default answer is an error. Gives up as soon as `stop` answers true:
    /// a runner asks after a limit, and neither a cancel nor the next account waits for the answer.
    fn quota(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path, stop: &dyn Fn() -> bool)
        -> Result<Quota, AdapterError>;
}

pub struct Capabilities {
    pub permission_tiers: Vec<Tier>,          // tiers this profile can truly enforce
    pub efforts: Vec<Effort>,                 // levels with a native mapping; `default` always works
    pub native_effort: bool,                  // is `native:<value>` passed through?
    pub checked_at_runtime: bool,             // effort and model only known once a session is open (ACP)
    pub models: Vec<String>,                  // known ids; empty means "not known ahead of time"
    pub resume: bool,                         // can a later prompt continue this session?
    pub resume_after_stop: bool,              // ...also a session that was stopped mid-turn?
    pub live_input: bool,                     // takes the requester's messages while it runs (section 1.2)
    pub structured_output: StructuredOutput,  // Native | Instructed | None
    pub reports_usage: bool,
    pub reports_denials: bool,                // can skipped actions be detected?
    pub accepts_mcp_servers: bool,            // can Hufu attach an MCP server to one run?
    pub extra_dirs: bool,                     // can the agent be given directories beside cwd?
    pub command_rules: bool,                  // allowed_commands become the agent's own rules (3.3)
    pub stops_at_approval: bool,              // ends its turn at an action that needs approval (3.3)
    pub sandboxed_commands: bool,             // workspace-write runs any command in the agent's sandbox (3.3)
    pub images: bool,                         // takes images with its prompt (section 1.3)
    pub fork: bool,                           // a follow-up can start from a copy of a session
    pub own_mcp_off: bool,                    // can run without the agent's own MCP servers
    pub asks: bool,                           // asks before a refused action and waits for the answer
    pub reports_quota: bool,                  // can say how much of its usage limits is left
    pub provides: Vec<String>,                // capabilities beyond code tools
    pub notes: Vec<String>,                   // caveats shown by `hufu profile show`
}

pub struct RunRequest {
    pub job_id: String,
    pub prompt: String,
    pub cwd: PathBuf,
    pub permission: Tier,                     // always explicit
    pub effort: Effort,                       // Effort::Default means: pass nothing
    pub model: Option<String>,
    pub output_schema: Option<serde_json::Value>,
    pub resume_session: Option<String>,
    pub env: BTreeMap<String, String>,        // already filtered by the runner
    pub mcp_servers: Vec<McpServerSpec>,      // servers Hufu attaches, if any
    pub add_dirs: Vec<PathBuf>,               // more directories under the tier; only with extra_dirs
    pub allowed_commands: Vec<String>,        // run without approval; only with command_rules (3.3)
    pub scratch_dir: PathBuf,                 // the job's directory, for files the agent needs
    pub inactivity: Duration,                 // how long the agent may print nothing before Hufu stops it
    pub mailbox: Option<Mailbox>,             // the requester's messages, for a live_input adapter
    pub images: Vec<PathBuf>,                 // existing image files; only with images
    pub fork: bool,                           // continue a copy of resume_session; only with fork
    pub own_mcp: bool,                        // false: leave out the agent's own MCP servers; only with own_mcp_off
    pub agent_version: Option<String>,        // from the probe, for options that need a certain release
    pub approver: Option<Approver>,           // whom to ask about refused actions; only with asks
}

pub struct RunOutcome {
    pub status: RunStatus,                    // Succeeded | Failed | Cancelled
    pub reason: Option<String>,               // a reason code, section 2.1
    pub detail: Option<String>,
    pub final_message: Option<String>,
    pub structured_output: Option<serde_json::Value>,
    pub denied_actions: Vec<DeniedAction>,
    pub session: Option<SessionRef>,          // id and whether it can be resumed
    pub usage: Option<Usage>,                 // what this run used
    pub session_usage: Option<Usage>,         // running totals of the whole session; the runner subtracts
    pub exit_code: Option<i32>,
    pub retryable: bool,
    pub touched_paths: Vec<String>,           // paths the agent said it changed
    pub tool_failures: Vec<ToolFailure>,      // tools of MCP servers that failed: tool, error, count
    pub unfinished: Option<Unfinished>,       // no answer yet; the runner continues the turn (3.3)
}

pub struct DeniedAction {
    pub tool: String,
    pub kind: String,                         // a tool.call kind: read, edit, execute, fetch, ...
    pub detail: String,
    pub allow: Option<String>,                // what would let it through, in Hufu's terms (3.3)
}

pub enum Unfinished {                         // tagged by `why`: "refused" or "delegated"
    Refused,                                  // ended at actions it was refused (denied_actions)
    Delegated { roles: Vec<String> },         // a progress note while its subagents worked
}

pub struct ModelList {
    pub source: String,                       // agent | config | documentation
    pub from: String,                         // the command run, file read or page copied
    pub models: Vec<ModelInfo>,               // id, name, efforts, default_effort, default, description
    pub efforts: Vec<String>,                 // agent values for every model, when stated once
    pub notes: Vec<String>,
}

pub struct Quota {
    pub plan: Option<String>,
    pub windows: Vec<QuotaWindow>,            // name, group, used_percent, resets_at
    pub exhausted: bool,                      // the account serves nothing until resets_at
    pub resets_at: Option<String>,
    pub from: String,                         // the command run or the message read
    pub notes: Vec<String>,
}
```

`hufu-adapters/src/common.rs` holds what the CLI adapters share: resolving the program, building
the environment, running the process with line-by-line output, collecting an outcome, recognising
login and rate-limit messages, and the prompt suffix that asks an agent for JSON. A collector made
with `Collected::for_run` knows the run's tier and the adapter's capabilities, so that
`Collected::hint` can say what would allow a refused action and `Collected::deny_with` records it
with that `allow`.

**`probe` and `examine`.** The runner probes before each attempt. When the answer is
`installed: false`, because the program is missing or another program answers to its name, the
attempt fails as `agent_unavailable` with the probe's detail and hint, and the agent is not started.
The login check and the warnings about the user's own settings (section 3.4) belong in `examine`, so
that a job's start does not wait for them. What `examine` runs, such as `codex login status`, gets
the environment a job of that profile gets (`proc::profile_env`), so the answer is the job's and not
that of the user's shell. `common::logged_in` reads the exit code only (`0` logged in, `1` not,
anything else unknown) and never looks at the output, which may name the account.

**`successor`** is for an agent that has become another one. It returns the profile to use instead
and a sentence for the user, or nothing, which is the default. Only `cursor-cli` uses it (section
5.3). It must return nothing when the profile holds settings that would mean something else to the
new agent, and nothing that a user said about the old agent, such as `verified`, may carry over.

**`inactivity`** is for an agent with a wait of its own that must end before Hufu's limit does, such
as Kimi's wait for background tasks (section 5.4).

**`session_usage`.** Some agents count for the whole session, so the figures of a continued turn or
of a follow-up job include those of the runs before it: Codex's and Antigravity's tokens, and the
cost that Claude Code and ACP agents report. An adapter puts such figures in `session_usage`, not in
`usage`. The runner takes off what earlier runs of the session reported, adds the rest to `usage`
and emits the `usage` event. The job's result keeps the totals for the next job in that session. A
total that went down means that the agent started counting again, and then all of it is new.

### 1.1 Third-party adapters

An adapter can also be a program outside Hufu (`adapter: external`, `command: [my-adapter]`). It
is called with one of four subcommands and reads one JSON document from stdin:

| Call | stdin | stdout |
|---|---|---|
| `<cmd> probe` | `{"v":1,"profile":{...}}` | one `ProbeResult` object |
| `<cmd> capabilities` | `{"v":1,"profile":{...}}` | one `Capabilities` object |
| `<cmd> quota` | `{"v":1,"profile":{...}}` | one `Quota` object; only called when the capabilities say `reports_quota: true` |
| `<cmd> run` | `{"v":1,"profile":{...},"request":{...}}` | JSON Lines: normalized events, then one `{"type":"outcome", ...}` line |

The shapes are the serialized forms of the types above. The run request carries `add_dirs` and
`allowed_commands` beside the prompt, tier, effort and the rest. A program that can use them
declares `extra_dirs` and `command_rules` in its capabilities (both `false` when left out); one
whose agent ends its turn at an action that needs approval declares `stops_at_approval`, and its
outcome may carry `unfinished` (`{"why": "refused"}`, or `{"why": "delegated", "roles": [...]}`) for
the runner to continue (section 3.3). A failed `tool.call` event may carry `"detail": {"error": "..."}`,
and the outcome `tool_failures` (`[{"tool": "server/tool", "error": "...", "count": 1}]`) for tools of
MCP servers. One whose agent runs any command in a sandbox of its own at
`workspace-write` may declare `sandboxed_commands` (`false` when left out), and figures that count
for the whole session go in the outcome's `session_usage`. The request does not carry `inactivity`.
It carries `images` (absolute paths), `fork` and `own_mcp`; a program that can honour them declares
`images`, `fork` and `own_mcp_off` (all `false` when left out), and Hufu does not start one that
declared none of it with such a request. `asks` is always taken as `false`, because this protocol has no way
back for an answer. The program may print `quota` events while it works.
`probe` answers for `examine` too, so it may carry `authenticated` and `warnings`; it is asked
before every attempt and should be quick. Hufu still validates the task against the declared
capabilities, stops the program's process tree on cancel, and applies rule 4 below. The fake agent
`hufu __fake-agent external` is a complete example.

### 1.2 Messages while the agent works

A job takes messages while it runs (`hufu send`, [ADR-0015](../adr/0015-talking-to-a-running-job.md)).
Each has a delivery: `steer` (when the agent's current tool calls finish), `interrupt` (stop now,
like Esc) or `queue` (after the turn). The runner reads them from the job's inbox; how they reach
the agent depends on two capabilities.

**`live_input: true`.** The run request carries a `Mailbox`, and the adapter hands the messages to
the agent itself, in the same process, for as long as the run lasts:

- While the agent works: deliver `steer` messages so that the agent reads them when its tool calls
  finish (`Mailbox::take_urgent`), and for an `interrupt` stop the turn the agent's own way, wait
  for the turn to end, then send the messages as the next turn. Call `mailbox::delivered` for each
  message the agent has, with `via` `steer`, `interrupt` or `turn`.
- When a turn ends: call `Mailbox::take_or_close`. It returns the messages waiting, which start the
  next turn (emit `turn` with `n: 0`; the runner numbers it), or closes the mailbox in the same step
  when there are none; then end the run. A message that arrives later is the runner's.
- A message taken and not handed over (the agent exited, a write failed) goes back with
  `Mailbox::give_back`. Whatever is still in the mailbox when `run` returns goes to the runner,
  which continues the session with it in a new process.
- If the agent does not end an interrupted turn within the grace period, stop the process and
  return: the runner continues.
- A failed turn ends the run; the messages stay in the mailbox and are reported if the job ends.

**`live_input: false`.** The runner stops the agent itself, by cancelling the run with the reason
`redirect`: for a `steer` message once no tool call is open after one has finished, for an
`interrupt` at once. With `resume_after_stop: true` it then resumes the session with the messages;
without it, a `steer` message waits for the turn to end and an `interrupt` starts the agent again
with the task and every message. `redirect` is the weakest cancel reason: a user cancel or a
timeout replaces it, never the other way round. To an adapter it is a cancel like any other, with
one difference in how the process is stopped: `run_streamed` sends a `redirect` SIGINT to the
agent's process group, the way Ctrl-C ends a turn and keeps the session, and only after the grace
period SIGTERM, then a kill. Any other reason starts with SIGTERM. On Windows both end the tree.

A profile can set `live_input: false` to run an adapter that supports live input one prompt at a
time; `Profile::wants_live_input` says which applies.

### 1.3 Images, forks, own MCP servers, questions and usage limits

Each is a capability the adapter declares, so that a task that needs it is refused before anything
starts, or goes to another member of a pool.

| Adapter | `images` | `fork` | `own_mcp_off` | `asks` | `reports_quota` |
|---|---|---|---|---|---|
| `codex-cli` | `--image=<path>` | `codex exec fork <id>` | `-c mcp_servers.<name>.enabled=false` for each server of the user's `config.toml` | no | through the app server, as below |
| `codex-app` | `localImage` input | `thread/fork` | as `codex-cli` | yes: `approvalPolicy: on-request` | `account/rateLimits/read`; `account/rateLimits/updated` during a job |
| `claude-cli` | base64 blocks in the streamed message | `--fork-session` | `--strict-mcp-config` | yes, with `live_input`: `--permission-prompt-tool stdio` | no; `rate_limit_event` during a job |
| `agy-cli` | no: `-p` takes text only | no | no | no | `agy usage --json` 🖥 |
| `grok-cli` | `--image <path>` | `--fork-session --session-id <new uuid>` | no | no | `grok usage --json` ⚠️ |
| `kimi-cli` | no | no | no | no | no |
| `pi` | `images` of the RPC `prompt`; not with `live_input: false` | `--fork <id>` | `--no-mcp` | no: it has no approvals | no |
| `acp` | image blocks, when `promptCapabilities.image` is advertised | `session/fork`, when `sessionCapabilities.fork` is advertised | no | yes: Hufu answers the requests anyway | no |
| `cursor-cli` | no | no | no | no | no |
| `external` | as declared | as declared | as declared | no | as declared |

- **Questions.** `RunRequest::ask` puts an action the tier refuses to the requester and blocks
  ([technical design, section 8.2](technical-design.md#82-questions-to-the-requester)). An adapter
  calls it only after its own rules have refused the action, never for one the tier allows, and
  treats `None` (nobody to ask, or not worth a question) as a refusal. A refusal is recorded in
  `denied_actions` as always.
- **Usage limits.** `Quota::judged` decides from the windows whether the account is used up.
  Windows with a `group` belong to one group of models, so the account is used up only when every
  group is; one without a group counts for everything. An account that goes on with credits or
  pay-as-you-go is not used up. An adapter emits `quota` events for what the agent reports by itself
  during a job. No adapter calls a vendor's service or reads a login for this.
- **The prompt** goes on standard input, over the protocol or in the file `prompt.txt` of the job's
  directory wherever the agent can take it there, because a command-line argument shows in the
  machine's process list and is limited in length. Arguments remain for `agy-cli` (up to about
  120 kB, more is streamed), for Kimi Code before 2.11.0 and for `cursor-cli`.

## 2. Rules every adapter follows

1. **State the tier explicitly.** Build the invocation so that the requested tier is spelled out in
   flags or in ACP permission answers. Never rely on what the agent does by default.
2. **Refuse what cannot be honoured.** If the tier, effort level or resume cannot be delivered,
   `capabilities()` must not advertise it and `plan()` must return an error. Hufu refuses the task
   before launch.
3. **Never widen.** No adapter may run an agent at a higher tier than requested, for any reason.
   `args` from the profile that would change the tier are refused.
4. **Do not trust exit codes alone.** A run counts as completed only if a final message was
   produced. An exit code of `0` with no message is `failed` with reason `empty_output`.
5. **Report denials.** Where the agent says it skipped an action for lack of permission, emit
   `permission.denied` and list it in the outcome, with `allow` where Hufu can say what would let
   it through (section 3.3).
6. **Close stdin** unless the protocol needs it, and never attach the caller's terminal.
7. **Set the working directory** by flag where the agent has one, and always as the child process's
   cwd as well.
8. **Record the version.** `probe()` reports the agent version, and it is stored with every job. It
   also reports a program that only shares the agent's name as not installed (section 1).
9. **Stop cleanly.** On cancel: ask the agent to stop, then let the process group be terminated.
10. **Keep the raw output.** Everything the agent wrote goes to the job's `raw/` directory
    untouched, in addition to normalized events. A line that cannot be parsed is skipped, not fatal.
11. **Never touch credentials.** An adapter may check that a login file exists or ask the agent's
    own status command; it never reads, copies or logs a credential.

### 2.1 Failure reasons

| Reason | Meaning | Retried or failed over |
|---|---|---|
| `agent_unavailable` | The program is not installed, another program answers to its name, or it could not be started | Next pool member |
| `auth_required` | Not logged in, or a required variable is not set | Next pool member |
| `rate_limited` | The agent reported a rate or quota limit | Next pool member; retried by default |
| `agent_error` | The agent reported an error or exited non-zero | Only if listed in `retry.on` |
| `empty_output` | The agent ended without a final message | 〃 |
| `invalid_output` | The answer does not match the requested schema | 〃 |
| `protocol_error` | An ACP or adapter-protocol exchange went wrong | 〃 |
| `refusal`, `max_tokens`, `max_turn_requests` | Stop reasons other than a normal end: ACP agents and Grok Build; pi reports `max_tokens` | 〃 |
| `unsupported` | The request cannot be expressed for this agent (caught at validation in normal use) | No |
| `permission_denied` | `strict_permissions` and an action was denied, or the agent ended its turn at a refused action and the runner's continuations (section 3.3) did not get past it | No |
| `tier_violated` | A read-only job changed files | No |
| `timeout`, `inactivity_timeout` | Hufu's timers; the job ends `timed_out` | No |
| `cancelled` | Asked to stop; the job ends `cancelled` | No |
| `dependency_failed`, `workspace_error`, `runner_died`, `internal_error` | Set by the runner, not by adapters | `runner_died` by the daemon, see the technical design |

## 3. Permission tiers

| Tier | Intent |
|---|---|
| `read-only` | Read and search the workspace. No file changes, no commands with side effects |
| `workspace-write` | Also create, edit and delete files inside the workspace. Commands limited to what the agent's own sandbox or allow-list permits |
| `full-access` | Everything the agent can do, with no approval prompts |

### 3.1 Mapping

| Agent (adapter) | `read-only` | `workspace-write` | `full-access` |
|---|---|---|---|
| **Codex** (`codex-cli`) ◐ | `--sandbox read-only -c approval_policy="never"` | `--sandbox workspace-write -c approval_policy="never"` | `--dangerously-bypass-approvals-and-sandbox` |
| **Antigravity** (`agy-cli`) ✅ | `--mode plan --sandbox --settings <file>`, with `toolPermission: request-review` in the file: the run's allowed commands (section 3.3) are allowed | `--mode accept-edits --sandbox --settings <file>`, with `toolPermission: proceed-in-sandbox` in the file: workspace edits are applied and any command runs inside agy's sandbox. Outside it run only the run's allowed commands (with the profile's `allow_execute`) and what agy's own settings allow; the rest is soft-denied | `--mode accept-edits --dangerously-skip-permissions` |
| **Grok Build** (`grok-cli`) ✅ | `--permission-mode dontAsk --allow Read --allow Grep`; on macOS and Linux also `--allow` rules for the run's allowed commands (section 3.3) and `--sandbox read-only`; on Windows `--deny 'Bash(mkdir *)' --deny 'Bash(touch *)'` | `--permission-mode dontAsk --allow Read --allow Grep --allow Edit`, `--allow` rules for the run's allowed commands (with the profile's `allow_execute`) and `--sandbox workspace`; not offered on Windows, where Grok has no sandbox | `--always-approve`, plus `--sandbox off` on macOS and Linux |
| **Cursor** (`cursor-cli`) ✅ | `--mode plan` | Print mode without `--force`: workspace edits applied, other actions rejected. Refused when `cli-config.json` sets `approvalMode: unrestricted` | `--force` |
| **Claude Code** (`claude-cli`) ✅ | `--permission-prompts none --permission-mode plan --settings '{"useAutoModeDuringPlan":false}'`, after `--allowedTools` with the run's allowed commands (section 3.3) | `--permission-prompts none --permission-mode acceptEdits`, after `--allowedTools` with the run's allowed commands (with the profile's `allow_execute`): file edits allowed, other tools need Claude Code's own allow rules | `--permission-prompts none --dangerously-skip-permissions` |
| **Kimi Code** (`kimi-cli`) ✅ | Not available | Not available | Print mode, which approves every tool call that `[[permission.rules]]` do not deny |
| **pi** (`pi`) ✅ | `--tools read,grep,find,ls --no-mcp`: only pi's tools that read are offered | Not available: pi cannot confine edits to the workspace | No restriction: pi has no permission system |
| **ACP agent** (`acp`), `verified` | Allow `read`, `search`, `think`, and `execute` of the run's allowed commands (section 3.3); reject the rest | Also allow `edit`, `delete`, `move` for paths inside the workspace and the job's `add_dirs`, `execute` also of the profile's `allow_execute` prefixes, and `fetch` when `allow_execute` lists `fetch` | Allow every request |
| **ACP agent** (`acp`), not verified | Not available | Not available | Allow every request |

Notes:

- **"Not available" is a hard stop.** A task asking Kimi's print mode for `read-only` is refused
  with a message naming the tiers that profile does support. Use `kimi-acp`, worktree isolation or
  a container.
- **Hufu checks afterwards, too.** Whatever the agent's own controls did, a `read-only` job whose
  workspace changed fails with `tier_violated`. That check does not depend on the agent.
- **ACP answers are only as good as the questions.** An ACP agent decides which actions to ask
  about. If it never asks before editing, Hufu cannot stop it. A generic ACP profile therefore
  advertises `read-only` and `workspace-write` only when it is marked
  `permission_requests: verified`, after someone has checked that agent. Every permission request
  is answered with a once-only option, never "always", and an `execute` request whose command text
  is not given is rejected below `full-access`. What the agent's own rules allow is not asked
  either (section 3.4).
- **Kimi Code over ACP has two gaps.** It never asks before a web request, so the rule that `fetch`
  needs an entry in `allow_execute` does not hold there. And its subagents do not follow plan mode:
  they edit files in a git repository without a question. A `read-only` job that changed files this
  way fails with `tier_violated`, but the changes stay. Give it a worktree when that matters.
- **The middle tier of Cursor, Antigravity, Claude Code and Grok Build is the agent's own
  boundary**, not Hufu's. Rejections inside it surface as denied actions.
- **Grok lets a fixed list of shell commands through in every mode**, whatever the rules say: ones
  that read (`ls`, `cat`, `git log`), and `mkdir` and `touch`. Its sandbox keeps those two inside
  the tier on macOS and Linux; on Windows, where it has none, Hufu denies them at `read-only`. Its
  `web_search` tool needs no rule either.

### 3.2 Denied actions

| Agent | How denials are detected |
|---|---|
| Codex ◐ | Failed or declined command and file-change items in the event stream, and MCP calls that failed because the tool "requires approval", which nobody can give |
| Cursor ✅ | `tool_call` events that complete as rejected |
| Antigravity ✅ | Step events whose tool error is a permission denial, else the result's `denied_actions`, else the "no output produced" notice on stderr; the process still exits `0`, so this check is mandatory. A denial also ends the turn: the adapter reports it unfinished and the runner continues it (sections 3.3 and 5.2) |
| Claude Code ✅ | `system` events `permission_denied` as they happen, and `permission_denials` in the result event; each call is recorded once, also when the turn was interrupted. A refused call does not end the turn |
| ACP | Hufu's own `reject` answers. Some agents end the turn there: it is reported unfinished and the runner continues it (sections 3.3 and 5.7) |
| Grok Build ◐ | Failed tool calls in the stream whose text says the call "was not executed" or was "denied by" a rule. Grok goes on without it |
| Kimi print mode, pi | Not applicable: nothing is ever denied |

Denied actions are listed in the result. With `strict_permissions: true` any of them fails the job
with reason `permission_denied`; the default is `false`.

### 3.3 Headless runs below `full-access`

Nobody can approve anything in a headless run. What a run below `full-access` may do without
approval is worked out once, in `hufu_contract::headless`, and each adapter says it in its agent's
own terms. Hufu's core does this part:

- **Allowed commands.** `headless::allowed_commands(profile, tier)` gives none at `full-access`,
  which needs no rule; below it `READ_ONLY_COMMANDS` (`ls`, `pwd`, `cat`, `head`, `tail`, `wc`,
  `which`, `grep`, `cd`, `git status`, `git rev-parse`, `git ls-files`,
  `git branch --show-current`); and at `workspace-write` also the profile's `allow_execute`
  prefixes, without the entry `fetch`, which allows web fetches in ACP agents and is no command.
  Commands with an option that writes a file or runs another program (`git diff --output`,
  `sort -o`, `find -delete`, `rg --pre`) are left out. `submit::run_request` puts the list in
  `RunRequest::allowed_commands` when the adapter has `command_rules`, and leaves it empty
  otherwise.
- **A command line counts as a whole.** `headless::command_allowed` allows a line only when it
  starts with an allowed command as a whole word (`ls` does not allow `lsof`), alone or joined with
  `|` or `&&`, where every part must start with an allowed command. `;`, `||`, a single `&`,
  redirection (`>`, `<`), substitution (a backtick, `$(`) and a line break are refused. Quotes are
  not looked at, so a line can be refused that the shell would take as one command, but none gets
  through. The ACP adapter decides with it; an adapter that hands rules to its agent relies on the
  agent's own matching, which must not allow more.
- **The note.** When the adapter has `stops_at_approval` and the tier is below `full-access`,
  `run_request` starts the prompt with `headless::note`: `[Hufu: ...]` and a blank line, saying that
  an action that needs approval is refused and ends the turn, and that without approval the run can
  read files (and at `workspace-write` edit them) in the workspace and the `add_dirs`, and run the
  allowed commands alone or piped into each other, without redirection. With `sandboxed_commands`
  the note at `workspace-write` says instead that any shell command may run inside the agent's
  sandbox, that one which fails because of the sandbox stays failed, and that only the allowed
  commands may run outside it. Every turn of the job gets the note, and `--dry-run` shows it.
- **Commands in a sandbox.** `sandboxed_commands` says that at `workspace-write` the agent runs
  shell commands without approval inside its own sandbox, which keeps their writes in the workspace.
  A build or a test run then needs no `allow_execute` entry, unless it needs the network or writes
  elsewhere.
- **Continuing an unfinished turn.** The runner (`converse` in `hufu-core/src/runner.rs`) continues
  a turn whose outcome has `unfinished`, in the same session, with `headless::continue_prompt`:
  for `refused`, that the actions were denied and the agent should finish without them; for
  `delegated`, that the subagents' results will not arrive and it should do their part itself. At
  most `MAX_CONTINUES` (3) times per job, only when the session can be resumed, and not for
  `delegated` when the task has an output schema, where the progress note fails the schema check.
  Each continuation is a `turn` event and a warning such as `the agent ended its turn without its
  answer, …; Hufu continues its session and tells it to finish (1/3)`. A turn still `refused` at
  the end keeps the adapter's failure, and its detail gets `, also after N continuation(s)` and
  `. What would allow it: ` with the denied actions' hints. A turn still `delegated` in a run that
  succeeded adds the warning `the answer may be incomplete: …`.
- **Hints.** `headless::allow_hint(kind, target, tier, capabilities)` says what would let a refused
  action through next time, in Hufu's terms, whichever agent was refused. Nothing at `full-access`:

| Refused | Tier | `allow` | Only for adapters with |
|---|---|---|---|
| `execute` of one command | `workspace-write` | `` `<prefix>` in the profile's `allow_execute` `` | `command_rules` |
| `execute` of one command | `read-only` | `` permission `workspace-write` with `<prefix>` in the profile's `allow_execute` `` | `command_rules` |
| `read`, `search` | both | `` `add_dirs: [<dir>]` on the job `` | `extra_dirs` |
| `edit`, `delete`, `move` | `read-only` | `` permission `workspace-write` `` | any |
| `edit`, `delete`, `move` | `workspace-write` | `` `add_dirs: [<dir>]` on the job `` | `extra_dirs` |

`<prefix>` is the program, with its subcommand for tools that take one (`git log`, `npm test`,
`cargo build`); a line that chains, pipes or redirects gets no hint. `<dir>` is the directory of
the path, or the path itself when it ends in `/`. Other kinds get none, except that the ACP adapter
adds its own for `fetch`: `` `fetch` in the profile's `allow_execute` ``, and at `read-only`
`` permission `workspace-write` with `fetch` in the profile's `allow_execute` ``, and the Codex
adapters say how to approve an MCP tool that was refused (section 5.1).

An adapter does the rest:

- With `command_rules`, it turns `RunRequest::allowed_commands` into its agent's own rules, for
  this run only.
- With `stops_at_approval`, it runs one turn and reports a turn that ended without the answer:
  `unfinished: refused` when the agent stopped at a refused action (the run fails with
  `permission_denied` and a detail naming the actions), or `unfinished: delegated` with the
  subagents' roles when it ended with a progress note while they worked. The runner, not the
  adapter, continues the session. `acp` reports `refused` the same way for the agents that end a
  turn at Hufu's rejection, without declaring the capability: most ACP agents go on, so no note goes
  before the prompt.
- It records refusals through a collector made with `Collected::for_run`, with `Collected::hint`
  and `Collected::deny_with`, so that each `DeniedAction` and `permission.denied` event carries
  `allow`.

| Adapter | `command_rules` | `stops_at_approval` | `sandboxed_commands` | `extra_dirs` | How |
|---|---|---|---|---|---|
| `agy-cli` | yes | yes | yes | yes | `command(<command>)` rules in `--settings <job>/agy-settings.json`, built from the user's own settings, with the tier's `toolPermission`; `--add-dir`; hints from agy's denial message (section 5.2) |
| `claude-cli` | yes | no | no | yes | `--allowedTools` with `Bash(<command>)` and `Bash(<command> *)`; `--add-dir`; hints from the refused calls (section 5.6) |
| `acp` | yes | no | no | yes | Hufu answers the agent's permission requests by the run's allowed commands, at both lower tiers; rejections carry hints. `add_dirs` go to the session as `additionalDirectories`; with an agent that does not advertise them the job fails as `unsupported` at its start |
| `codex-cli` | no | no | yes | yes | Codex's sandbox runs commands and keeps them to the tier, so no rules are needed; `--add-dir`; hints for refused edits |
| `codex-app` | no | no | yes | yes | The sandbox as for `codex-cli`; at `workspace-write` the `add_dirs` are `writable_roots` of the server |
| `cursor-cli` | no | no | no | no | Cursor keeps its rules in its own configuration files; hints for edits refused at `read-only` |
| `grok-cli` | macOS and Linux | no | no | no | Two `--allow` rules for each command, one for it alone and one with arguments (section 5.3). Not on Windows, where no sandbox would stop a redirection; hints for refused calls |
| `kimi-cli` | no | no | no | yes | `full-access` only; Kimi keeps its rules in its own configuration file. `--add-dir` for a new session |
| `pi` | no | no | no | no | pi has no permission rules |
| `external` | as declared | as declared | as declared | as declared | The request carries `allowed_commands` and `add_dirs`; the outcome may carry `unfinished` (section 1.1) |

### 3.4 Rules in an agent's own settings

Hufu starts an agent at a tier, but a rule the user saved in the agent itself, such as "`git push`
needs no approval", applies on top of it. `examine` reads the agent's settings for such rules and
puts the ones that go beyond Hufu's lower tiers in `ProbeResult::warnings`, which `hufu doctor`
shows. The readers and the classifier are the same for every agent
(`hufu-adapters/src/own_rules.rs`).

**What goes beyond the lower tiers.** `own_rules::widens` judges a rule by what it allows, whatever
the agent calls it (`command(...)`, `Bash(...)` and `Shell(...)` are the same to it). It picks out:

- a shell command other than the `READ_ONLY_COMMANDS` of section 3.3, and a rule for every command
  (`Bash`, `Bash(*)`);
- a command outside the agent's sandbox (`unsandboxed(...)`), and a rule for any tool (`any`, `*`);
- a file write, whatever the path (`write_file`, `Edit`, `Write`, `MultiEdit`, `NotebookEdit`);
- an MCP tool whose name has a word that writes, runs or deletes (`execute`, `delete`, `set`, `push`
  and the like), and all the tools of an MCP server (`mcp(db/*)`, `mcp__db`).

Rules for reading and for web fetches are not listed. Settings that are no rules but have the same
effect, such as a mode that approves by itself, are picked out by the adapter.

**Where the agents keep them.** "Source" in the last column means read in the agent's source code,
not tried on a running agent.

| Agent | File | What is listed | Tiers | Effect | Checked |
|---|---|---|---|---|---|
| **Codex** (`codex-cli`, `codex-app`) | `rules/*.rules` in `CODEX_HOME` | Each `prefix_rule` with the decision `allow`, which is also what a rule without a decision means | Both lower tiers | The command runs without Codex's sandbox, also with `approval_policy="never"` | Source of 0.177.4 |
| 〃 | `config.toml` in `CODEX_HOME` | MCP tools approved in advance: a server's `default_tools_approval_mode = "approve"`, a tool's `approval_mode = "approve"`. Servers with `enabled = false` are left out | Both lower tiers | The tool runs outside Codex's sandbox | 〃 |
| 〃 | 〃 | `network_access = true` and `writable_roots` in `[sandbox_workspace_write]` | `workspace-write` | The sandbox opens the network, or more directories for writing | 〃 |
| **Antigravity** (`agy-cli`) | `~/.gemini/config/config.json`, which the Antigravity app shares | `userSettings.globalPermissionGrants.allow` | Both lower tiers | The action needs no approval | 1.5.30 🖥 |
| 〃 | `~/.gemini/antigravity-cli/settings.json` | `permissions.allow` | Both lower tiers | 〃 | ✅ |
| **Claude Code** (`claude-cli`) | `settings.json` in the profile's `home`, otherwise in `~/.claude` | `permissions.allow` | Both lower tiers | 〃 | ✅ |
| **Grok Build** (`grok-cli`) | `config.toml` in `GROK_HOME` | `[permission] allow`, `[[permission.rules]]` with the action `allow`, and, on macOS and Linux, `auto_allow_bash = true` in `[sandbox]` | Both lower tiers | The action is allowed; on macOS and Linux it stays inside Grok's sandbox | Source of 2026-09-29 |
| 〃 | `sessions/<project>/permission*.toml` in `GROK_HOME` | Answers Grok saved: allowed commands, MCP tools and MCP servers | Both lower tiers, in that project | 〃 | 〃 |
| 〃 | `~/.claude/settings.json` and `settings.local.json` | Claude Code's `permissions.allow`, and its `defaultMode` when that is `bypassPermissions` or `acceptEdits`. Grok reads them too until its own `config.toml` has `imported = true` in `[claude_compat]` | Both lower tiers | 〃 | 〃 |
| **Cursor** (`cursor-cli`) | `cli-config.json` in Cursor's configuration directory | `permissions.allow`: `Shell` and `Mcp` entries, and `Write` entries for a path outside the workspace (it starts with `/` or `~`, or contains `..`) | `workspace-write` | The action is allowed | ✅ Documentation only, so weaker than a source: Cursor's CLI is closed source |
| **ACP agent** (`acp`), `verified` | Those of the agent: known for `agy`, `grok` and `kimi` (below) | As below | Both lower tiers | The action never becomes a permission request, so Hufu does not get to refuse it | As below |

An ACP profile that is not marked `permission_requests: verified` has only `full-access`, so there
is nothing to warn about. For a verified one, `examine` goes by the name of the program:

- `agy`: the two files of `agy-cli`. `agy acp` takes no `--settings`, so a `toolPermission` of
  `always-proceed` or `proceed-in-sandbox` and `allowNonWorkspaceAccess: true` in the user's
  `settings.json` are listed as well. For `agy-cli` they do not count: every run below `full-access`
  sets its own (section 5.2).
- `grok`: the files of `grok-cli`. An ACP session names no permission mode and no sandbox, so a
  `permission_mode` or `approval_mode` in `[ui]` that approves everything (`always-approve`,
  `bypassPermissions`) or `yolo = true` is listed as well, `auto_allow_bash` is not, and nothing
  runs inside Grok's sandbox.
- `kimi`: `config.toml` in `KIMI_CODE_HOME` (source of 2.10.0): `[[permission.rules]]` with the
  decision `allow`, and `default_permission_mode` when it is `yolo` or `auto`. The mode counts at
  `workspace-write`; a `read-only` session switches to plan mode instead.
- Any other agent: no warning. What its own settings allow is part of what the user checks before
  marking the profile (section 5.7).

Two agents have no warning because there is nothing to list. Kimi's print mode (`kimi-cli`) has only
`full-access`. pi has no permission rules; the notes of its capabilities say what its extensions can
do at `read-only` (section 5.5).

**What `examine` does not see.** It reads the files above and no others. It knows the profile but
not the workspace, so rules kept in a project are not read, and a file that is missing or cannot be
read gives no warning. Approvals that Claude Code saved in a repository's
`.claude/settings.local.json`, for example, apply to jobs in that repository (section 5.6). Except
where the table says otherwise, the directory is the one the agent is given: the profile's `home`,
or the agent's variable when the profile passes it (`vars`, `env_from` or `env`), else the agent's
default. A variable that is only set in Hufu's own environment does not count, because the agent
does not get it.

**Why Hufu reports and does not override.** The settings belong to the user, who keeps rules that
deny beside the ones that allow. Codex has `--ignore-rules`, but it would drop the user's deny rules
as well, and `codex app-server` has no such flag, so Hufu does not pass it. Antigravity's shared
grants apply on top of any `--settings` file; a `deny` rule in the user's agy settings beats them.
Hufu's own check after a `read-only` run (section 3.1) finds files changed in the workspace, not
what an allowed command did elsewhere. What is left is to say so before a job runs.

**What an adapter author does.** In `examine`, once the program is found:

1. Find the directory with `Settings::of(profile, <variable>, <default directory>)`, or with
   `Settings::in_home` when the agent has no variable for it.
2. Read the rules with `own_rules::from_json` (the JSON list at a pointer, already classified),
   `own_rules::toml` with `value`, `words` and `rows`, or `own_rules::codex_rules`. The last two do
   not classify, so keep only what `own_rules::widens` picks out. Look at no other keys: a settings
   file can hold secrets.
3. Give the list to `common::grants_warning` with the file and the runs it applies to, and add the
   result to `ProbeResult::warnings`. An empty list gives no warning.

The warning reads:

```text
<N> grant(s) in <file> go beyond Hufu's lower tiers and apply to <scope>; Hufu cannot narrow them: <list>
```

It names at most eight grants. A shell command is shown by its program and subcommand only, because
a saved command line can hold a secret. An adapter program (section 1.1) fills `warnings` in its
`probe` answer itself.

## 4. Effort mapping

Hufu's scale is `off`, `low`, `medium`, `high`, `xhigh`, `max`, plus `default`, which means "pass
nothing and let the agent decide". `xhigh` joined the scale in 1.0, when Codex, Claude Code,
Antigravity, Kimi Code and pi had all added it between `high` and `max`.

| Hufu | Codex ✅ `-c model_reasoning_effort=` | Antigravity ✅ `--effort` | Claude Code ✅ `--effort` | Grok Build ✅ `--effort` | Kimi ✅ `KIMI_MODEL_THINKING_EFFORT` | pi ✅ `--thinking` | Cursor | ACP |
|---|---|---|---|---|---|---|---|---|
| `off` | n/a | n/a | n/a | `none` | n/a | `off` | n/a | The session's `thought_level` option, if advertised, matched by value (also `none`, `disabled`) |
| `low` | `low` | `low` | `low` | `low` | `low` | `low` | n/a | 〃 |
| `medium` | `medium` | `medium` | `medium` | `medium` | `medium` | `medium` | n/a | 〃 |
| `high` | `high` | `high` | `high` | `high` | `high` | `high` | n/a | 〃 |
| `xhigh` | `xhigh` | `xhigh` | `xhigh` | `xhigh` | `xhigh` | `xhigh` | n/a | 〃 (also `extra-high`, `extra_high`, `extra high`, `x-high`, `extra`) |
| `max` | `max` | `max` | `max` | `max` | `max` | `max` | n/a | 〃 (also `maximum`) |
| `default` | (omit) | (omit) | (omit) | (omit) | (unset) | (omit) | (omit) | (leave unset) |

- **n/a means an error**, not a silent skip. A task asking Codex for `off` fails validation.
- A profile may set `effort_fallback: nearest` to accept the closest supported level instead (a tie
  goes to the lower level). The substitution is then recorded as a warning in the result.
- **The agent's levels differ per model.** The table says what Hufu passes; whether the model
  accepts it is the agent's business. Codex and Grok Build accept only the levels a model
  advertises (Grok 4.7: `low` to `xhigh`); Claude Code, pi and Antigravity fall back to a level the
  model has. `hufu models <profile>` shows each model's levels where the agent lists them.
- Native levels beyond Hufu's scale (Codex `ultra`, which hands the work to subagents, and
  `persistent`, which keeps `gpt-6.3-astra` working on long tasks; Claude Code `ultracode`; pi and
  Grok Build `minimal`) are reached with `effort: native:<value>`, passed through verbatim and
  validated only by the agent.
- Hufu offers no `off` for Antigravity. Its `--effort` also takes `none`, but Gemini 4 Neon does not
  have that level; `native:none` passes it for a model that does.
- Kimi's variable sets the effort of one run for every model of a `kimi` provider, the logged-in
  ones included. Kimi does not check the level, so Hufu does, against the model's `support_efforts`
  in Kimi's `config.toml`: a level the model lacks is an error, or the nearest one with
  `effort_fallback: nearest`. A model without that list, or one defined by `KIMI_MODEL_NAME`, gets
  the level as it is. A model with thinking turned off ignores it.
- Cursor has no effort control; reasoning strength is selected through the model id.
- For ACP the levels are only known once a session is open, so a level the agent does not offer
  fails the job at start rather than at submission. They can depend on the model: Hufu sets the
  model first and matches the effort against the options the agent answers with.

## 5. Per-agent notes

### 5.1 Codex CLI

Evidence: ◐ vendor documentation and `codex-rs` sources of 0.177.4, read on 2026-12-15; 🖥 tried with
the installed 0.177.4.

```text
codex exec --cd <cwd> [--add-dir <dir>]... \
  (--sandbox <tier> -c approval_policy="never" | --dangerously-bypass-approvals-and-sandbox) \
  [-c model_reasoning_effort="<level>"] --json --color never [--skip-git-repo-check] [-m <model>] \
  [--output-schema <file>] -o <last-message file> [resume|fork <session id>] [--image=<path>]... -
```

- The prompt is written to stdin (`-`), which is then closed.
- With `--json`, stdout is JSON Lines: `thread.started`, `turn.*`, `item.*`, `error`. The final
  message is also read from the `-o` file, which is removed before each run so that a stale one is
  never mistaken for an answer. A turn that failed fails the job even when the exit code is `0`.
- **Errors.** An `error` event is one Codex may get over by itself ("Reconnecting... 2/5"), so it is
  a warning. `turn.failed` is final. When the stream ends without `turn.completed`, the last error
  is the reason the job failed.
- **Usage** in `turn.completed` is the thread's running total, so it goes in `session_usage`
  (section 1).
- Subagents show up as `collab_tool_call` items, reported as tool calls named `subagent: ...`.
- The default sandbox for `codex exec` is read-only. The adapter still passes the flag every time.
- Requires a Git repository unless `--skip-git-repo-check` is given; the adapter passes that flag
  only when the workspace is not a repository and says so in a note.
- Resume: `codex exec resume <SESSION_ID>`. Structured output: `--output-schema`.
- Fork: `codex exec fork <SESSION_ID>`. Images: `--image=<path>` after the subcommand, one for each
  file. Codex splits the value at commas, so a path with a comma is refused.
- **Without the user's MCP servers** (`own_mcp: false`): the adapter reads the names under
  `[mcp_servers]` in the user's `config.toml` and turns each off with
  `-c mcp_servers.<name>.enabled=false`. `--ignore-user-config` is not used, because it would also
  drop the user's model and provider. The servers of a project's `.codex/config.toml` stay, with a
  note: Codex loads that file only in a folder it trusts, and an override for a server it has not
  loaded would be a broken entry.
- Messages while it works: `codex exec` takes no input once started, so the runner stops it after a
  tool call and continues with `codex exec resume` (`live_input: false`, `resume_after_stop: true`).
  The `codex-app` adapter below takes them into the running turn.
- An attached MCP server is passed as `-c mcp_servers.<name>.*` overrides: `command`, `args`, `env`,
  `default_tools_approval_mode="approve"`, because Codex refuses a tool that needs approval when
  nobody can give it, and `tool_timeout_sec=3600`, because Codex ends a tool call after 300 seconds
  otherwise.
- A call of one of the user's own MCP tools that "requires approval" fails. It is recorded as a
  denied action, and its `allow` says to approve the tool in `config.toml`
  (`default_tools_approval_mode = "approve"` under `[mcp_servers.<server>]`) or to use
  `full-access`.
- Codex has deprecated free use of `-c` since 0.175 and keeps it for a fixed list of keys. All the
  keys Hufu passes are on it. An unknown key ends the run with "unknown configuration field".
- **Approvals are pinned.** Since Codex 0.174, `codex exec` honours the approval policy and the
  approval reviewer of the user's `config.toml`, and an `auto_review` reviewer can approve a step
  outside the sandbox. Since 0.180 that reviewer is the default for OpenAI sessions when none is
  configured. `read-only` and `workspace-write` therefore pass `-c approval_policy="never"`, the
  value Codex's configuration reference gives for non-interactive runs and one that never reaches the
  reviewer, and `-c approvals_reviewer="user"`. A profile's `args` may not name `--approvals-reviewer`
  or `--remote`, nor set `approval_policy`, `approvals_reviewer`, `sandbox_mode`,
  `sandbox_workspace_write.*` or `default_permissions` with `-c`, in either spelling
  (`-c key=value`, `-ckey=value`).
- **Own rules.** Allowed commands in `rules/*.rules`, MCP tools approved in advance and
  `[sandbox_workspace_write]` in the user's `config.toml` stay as they are, and `examine` warns
  about them (section 3.4).
- Resume keeps the tier: since 0.172 `codex exec resume` restores the session's saved sandbox
  unless one is given, and the adapter always gives one, before the word `resume`.
- Since Codex 0.169, `codex exec` keeps project configuration and project MCP servers off in a
  directory it does not trust. Trust it once with `codex exec --trust`. Codex keeps that trust for
  later sessions, and the project's own MCP servers then run outside the sandbox.
- Models: `hufu models` runs `codex debug models` and lists the catalog's visible models with their
  effort levels and default level. `gpt-6.3-astra` is Codex's default since 0.177.3 where the
  account has it, with `low` as its own default effort; `gpt-6.2-sol` comes second. When
  `config.toml` names no model, the first one listed is marked as the default. GPT-5.6 Sol and Terra
  left the picker on 2026-12-02; from 2026-12-23 their threads continue on GPT-6.2 Sol and GPT-6.1
  Terra.
- Refused in a profile's `args`: what changes the tier (`--sandbox`, `--ask-for-approval`, `--yolo`,
  `--full-auto`, `--approve-for-me`, `--not-so-yolo`, `--dangerously-bypass-hook-trust`),
  `--add-dir`, which Hufu sets itself, and `--worktree` and `--cloud`, which run the job somewhere
  Hufu does not look.
- Account: `home` becomes `CODEX_HOME`. Auth: saved login, or `CODEX_API_KEY` if the profile passes
  it through. `hufu doctor` takes the exit code of `codex login status`, which knows logins in the
  file and in the keyring.

### 5.1a Codex through its app server (`codex-app`)

Evidence: ◐ vendor documentation and sources of the app server (JSON-RPC over stdio, as Codex's IDE
extension uses it), 0.177.4; 🖥 tried with the installed 0.177.4, and run against a fake of the
protocol in CI.

```text
codex [-c mcp_servers.<name>.command=...]... [-c sandbox_workspace_write.writable_roots=[...]] \
  -c sandbox_mode="<sandbox>" -c approval_policy="never" app-server
```

The tier is given twice: as the server's defaults on the command line, and per thread below, so a
thread is never looser than its job.

- Messages are JSON-RPC 2.0 without the `jsonrpc` field, one per line. The adapter sends
  `initialize` (client `hufu`) and `initialized`, then `thread/start` with `model`,
  `approvalPolicy: "never"` and `sandbox` (`read-only`, `workspace-write`, `danger-full-access` for
  the three tiers), or `thread/resume` with the same settings, `threadId`, `cwd` and
  `excludeTurns: true` for a follow-up. The thread id is the session.
- `thread/start` names no `cwd`: the server runs in the workspace, and naming it would make Codex
  save the repository as trusted in the user's `config.toml`.
- **`add_dirs`** are the server's `writable_roots` at `workspace-write`. At `read-only` nothing is
  passed, because Codex's sandbox reads everywhere.
- Each turn is `turn/start` with the prompt as a text input, the effort as `effort` and the schema
  as `outputSchema`. `item/started` and `item/completed` are read like `codex exec`'s items;
  `thread/tokenUsage/updated` gives the thread's running totals (`session_usage`);
  `turn/plan/updated` is the plan, `warning` and `configWarning` are warnings; `turn/completed` ends
  the turn (`completed`, `interrupted` or `failed` with an error).
- A subagent has a thread of its own. Notifications with another `threadId` are ignored, so the end
  of a subagent's turn does not end the job's.
- An `error` with `willRetry: true` is a warning. Otherwise `codexErrorInfo` decides the reason:
  `unauthorized` is `auth_required`; `usageLimitExceeded`, `rateLimitExceeded` and
  `serverOverloaded` are `rate_limited`. `additionalDetails` is added to the message.
- A `steer` message is `turn/steer` with `expectedTurnId`; it counts as delivered once the server
  accepts it, and one the server refuses because the turn just ended starts the next turn. An
  `interrupt` is `turn/interrupt`, then `turn/start` with the message once the turn has ended.
  When nothing waits at the end of a turn, stdin is closed and the server exits.
- Approval requests (`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`)
  should not come with `approvalPolicy: never`; if one does, it is declined below `full-access`,
  and the declined item is recorded as a denied action. A request for more than the sandbox allows
  (`item/permissions/requestApproval`) is granted for the turn at `full-access`; below it nothing is
  granted (`permissions: {}`) and the request is recorded as a denied action of the tool
  `permissions`. With `approvals: ask` the thread is started with `approvalPolicy: on-request`
  instead, still with `approvalsReviewer: user`, and each of these requests goes to the requester. An MCP server's form (`mcpServer/elicitation/request`) is declined, since nobody is
  there to fill it in. Any other request from the server is answered with "method not found".
- Images are `localImage` items of the first `turn/start`; a fork is `thread/fork`.
- **Usage limits** (`hufu usage`, for `codex-cli` too): a server of its own is started,
  `account/rateLimits/read` is asked and the server ended, without a thread. During a job
  `account/rateLimits/updated` becomes a `quota` event.
- Probe, models and the profile's `args` rules are those of `codex-cli`, the warnings about the
  user's own rules included (section 3.4). Auth is the saved login only: the app server does not
  read `CODEX_API_KEY`, so an API key has to be saved once with `codex login --with-api-key`. The
  preset `codex-app` uses this adapter with the `codex` program.

### 5.2 Antigravity (`agy`) CLI

Evidence: ✅ vendor documentation and changelog up to 1.5.31, read on 2026-12-15; 🖥 output of an
installed version where marked.

```text
agy -p <note + prompt> --output-format stream-json \
  (--mode plan|accept-edits --sandbox --settings <job>/agy-settings.json \
   | --mode accept-edits --dangerously-skip-permissions) \
  [--add-dir <dir>]... [--model <slug>] [--effort <level>] [--json-schema <file>] [--conversation <id>]
agy acp                                                      # preset `agy-acp`
```

- Two surfaces: the headless CLI (preset `agy`) and, since `agy acp` appeared, ACP (preset
  `agy-acp`) when permission answers per action are wanted.
- **Version.** 1.5.28 or later is recommended. Before 1.5.24 every start of `agy -p`, and before
  1.5.28 every start of `agy acp`, could resume an unrelated interrupted conversation in the
  background. The login check came with 1.5.28, too.
- Every tier names its mode, because the mode a run gets without `--mode` follows the user's
  `agentMode` setting. At `full-access` the mode only keeps `agentMode: plan` from starting with a
  plan. `--settings` and `--add-dir` are refused in `args`: Hufu sets them.
- The adapter declares `command_rules`, `stops_at_approval`, `sandboxed_commands` and `extra_dirs`
  (section 3.3).
- **Per-run settings below `full-access`.** The run gets `--settings <job>/agy-settings.json`: the
  user's `~/.gemini/antigravity-cli/settings.json`, with a `command(<command>)` rule added to
  `permissions.allow` for each of the run's allowed commands and with the tier's approval settings
  (next item). Carrying the whole file keeps the user's other settings whether agy lays `--settings`
  over them or replaces them; their `deny` and `ask` rules stay. agy 1.5.30 🖥: the rules hold in
  plan mode too, the shared grants of `~/.gemini/config/config.json` still apply on top, a rule
  matches the start of the command line, and a line with any part that is not allowed is refused
  (`ls > f`, `ls; touch f`).
- **The tier pins the approval settings.** `toolPermission` counts in every mode: with the user's
  `always-proceed` a `read-only` run could write anywhere, outside the workspace too (1.5.31 🖥). The
  file therefore sets `toolPermission` to `request-review` at `read-only` and to
  `proceed-in-sandbox` at `workspace-write`, and `allowNonWorkspaceAccess` to `false` at both. When
  the `init` event names another `permission_mode`, the job gets a warning: some setting beats
  `--settings`.
- **Commands at `workspace-write`.** With `proceed-in-sandbox` agy runs a command without approval
  inside its sandbox, which lets it write in the workspace and gives it no network, so builds and
  tests need no `allow_execute` entry. A command that has to leave the sandbox needs an allow rule;
  Hufu's `command(...)` rules hold there too. On a machine without a sandbox agy asks as with
  `request-review`, which headless means a denial.
- **Windows.** Rules for commands run in PowerShell or cmd need an exact match since 1.5.8, so an
  allowed command with arguments is refused there. Hufu does not handle this.
- **Doctor's warnings** (section 3.4) cover the shared grants of `~/.gemini/config/config.json` and
  the user's own `permissions.allow`, one warning for each file. They name every tier, because the
  shared grants hold in plan mode too.
- **A note before the prompt.** Because the adapter declares `stops_at_approval`, the prompt it
  gets below `full-access` already starts with Hufu's note (section 3.3), and goes to agy with `-p`.
- **`add_dirs`** become `--add-dir <dir>`, which adds the directory to agy's workspace: read at
  `read-only`, edits allowed at `workspace-write` (1.5.30 🖥: `read_file` there succeeds).
- **A long prompt is streamed.** One too long for a command-line argument goes in with
  `--input-format stream-json`, as a single user message on standard input, which is then closed.
  `-p` is left out there: agy takes the word after it as the prompt, and 1.6.4 refuses to start when
  that is an option 🖥. Ordinary prompts stay an argument.
- **Usage limits**: `agy usage --json`, since 1.5.22, starts no conversation. Its output is not
  documented; 1.6.4 prints `command.data.groups[]` (`name`) with `buckets[]` (`window`,
  `remaining_fraction`, and `reset_time` once something is used) 🖥. The adapter also takes near
  variants and says so when it finds no figures. Accounts with an API key have no such limits.
- Models: `hufu models` runs `agy models` (one `slug<TAB>name` line each). Which one is the default
  depends on the account and on what the user chose before. A slug that ends in a level
  (`gemini-4-neon-high`) already picks the effort; `--effort` switches the current model to its
  variant, `xhigh` and `max` only where the model publishes them (Gemini 4 Neon and Hydrogen have
  `xhigh`), and Orchestrator models take none.
- **No cwd flag.** The adapter sets the child process's working directory.
- **stdin is closed**, at once or after the one streamed message. An open stdin pipe is reported to hang some versions.
- **Empty stdout without a TTY** was a bug of early versions
  ([#76](https://github.com/google-antigravity/antigravity-cli/issues/76), closed on 2026-07-12). The
  adapter treats "exit 0, no result event" as `empty_output`, so a job on an affected version fails
  clearly, and upgrading `agy` is the fix.
- **Soft denial ends the turn.** Without `--dangerously-skip-permissions`, an action that needs
  approval is denied, and `agy` then ends the turn at once: the result says `SUCCESS` with an empty
  `response` and lists the action under `denied_actions`, stderr says "no output produced", and
  the process exits `0` (seen with 1.5.25 🖥). The adapter records the denial, fails the run with
  `permission_denied` and a detail naming the actions, and reports the turn `unfinished: refused`.
  The runner continues the conversation (`--conversation <id>`, same flags) and tells the agent to
  finish without the action, at most three times per job (section 3.3).
- **Usage** is the conversation's running total (1.5.31 🖥), so it goes in `session_usage` (section
  1).
- **Hints in Hufu's terms.** A denial taken from a tool step names what was refused in its first
  line, `permission check failed for <kind> "<target>"`. The adapter maps the kind to a `tool.call`
  kind (`command`, and `unsandboxed` for a command that wants to leave the sandbox, to `execute`;
  `read_file`, `view_file` and `list_dir` to `read`, the last with the directory as target;
  `write_file` to `edit`; `execute_url` to `fetch`; anything else, `mcp` included, to `other`) and
  asks `headless::allow_hint` (section 3.3), so a refused command gets `` `git log` in the profile's
  `allow_execute` `` rather than an agy rule. `fetch` and `other` get no hint, and neither do
  denials taken from the result's `denied_actions` or the stderr notice.
- **Subagents stop with the turn.** 1.5.30 🖥 starts subagents with a `subagent` step
  (`invoke_subagent`, roles under `subagent_info.subagents`) that is done at once; they work while
  the turn goes on and stop when it ends. A turn that started subagents and ends with an answer
  shorter than 600 characters (seen: "正在等待其返回结果") is reported `unfinished: delegated` with the
  roles. The runner continues it with a prompt that asks the agent to do their part itself, from
  the same budget of three; after the last one the run keeps its answer with a warning. Not with an
  output schema, where a note fails the schema check.
- A denied or failed tool step ends with state `ERROR`; files are named `Path` (1.5.25) or
  `AbsolutePath`/`TargetFile` (earlier versions).
- **No default timeout.** Hufu's own timers apply.
- Unknown model ids exit non-zero; they do not fall back.
- Resume: `--conversation <id>` using `conversation_id` from the result.
- Auth: a saved login (`agy login`, or `agy login --no-browser`). If absent, the run fails with
  `auth_required`. `hufu doctor` takes the exit code of `agy login --status`; before 1.5.28 the
  answer is unknown.
- `agy` has no documented variable for its configuration directory, so `home` is not available;
  a second account needs a variable the vendor documents, passed with `vars` or `env_from`.
- Terms of use for subscription accounts: see the
  [agent landscape](../research/agent-landscape.md#34-antigravity-cli-agy).

### 5.3 Grok Build (which Cursor became)

Evidence: ✅ vendor documentation and the user guide shipped with the CLI, read on 2026-12-15; ◐ the
public source, which dates from 2026-09-29. The flags were checked on the classic 1.0.112, without a
prompt; the unified 2.x line was not run.

```text
grok --prompt-file <job>/prompt.txt [--image <path>]... --output-format streaming-json --no-auto-update [--json-schema <schema>] --cwd <cwd> \
  (--permission-mode dontAsk --allow Read --allow Grep [--allow Edit] [--allow 'Bash(...)']... \
   [--sandbox read-only|workspace] | --always-approve [--sandbox off]) \
  [--model <id>] [--effort <level>] \
  (--session-id <new uuid> | --resume <id> [--fork-session --session-id <new uuid>])
grok agent stdio                                             # preset `grok-acp`
```

- **Two lines, one adapter.** Grok is released as a classic 1.x line and, since 2026-11-30, as a
  unified 2.x line, and Hufu drives both. The unified CLI keeps Grok's terminal interface and runs
  Cursor's agent harness (`grok --version` prints, for example, `grok 2.0.5 (…) [unified]`). For 1.x
  `hufu doctor` says that `grok update --channel unified` switches to the other line.
- **Cursor's program name.** The unified installer and an update can point `cursor-agent` and
  `agent` at Grok. The `cursor-cli` adapter notices this and never starts Grok as Cursor (see
  below).
- **Tiers never rely on Grok's default permission mode.** `dontAsk` denies every tool call that no
  allow rule names; the lower tiers allow the read tools, and `workspace-write` adds `Edit`. On
  macOS (Seatbelt) and Linux (bubblewrap and Landlock) the lower tiers also run in Grok's own
  sandbox profile. On Linux without `bwrap` a run at a lower tier ends at its start, and
  `hufu doctor` warns about it. Windows has no Grok sandbox, so `workspace-write` is refused there.
- **Allowed commands** (section 3.3) become two `--allow` rules on macOS and Linux:
  `Bash(npm tes[t])` for the bare command and `Bash(npm test *)` with arguments. A rule without a
  wildcard would match every command that starts with the same letters, so `ls` would also allow
  `lsof`; the bracket makes it match the whole command. A command that has wildcard characters
  itself gets no rule. Beside the rules Grok lets a fixed list of commands through in every mode
  (section 3.1).
- **Refused in `args`**: `--always-approve`, `--yolo`, `--dangerously-skip-permissions`,
  `--permission-mode`, `--mode`, `--sandbox`, `--allow`, `--allowedTools`, `--force`, `-f`,
  `--auto-review`, `--trust`, `--approve-mcps`, `--output-format` and `--json-schema`. `--deny` and
  `--disallowed-tools` only narrow and are allowed.
- **Own rules.** Grok adds the allow rules of its `config.toml`, the answers it saved and Claude
  Code's rules to the ones Hufu passes; `examine` warns about them (section 3.4).
- **Project files.** `AGENTS.md`, skills, hooks and MCP servers of a project load only in a folder
  the user has trusted in Grok.
- **Sessions.** Hufu names each new session with `--session-id <uuid>`, so a follow-up can
  `--resume` it even when the run ends before its last line, which names the session. A fork gets a
  new name the same way, with `--fork-session`.
- **The prompt** is written to `prompt.txt` in the job's directory and named with `--prompt-file`.
- **Usage limits**: `grok usage --json` of the 2.x line ⚠️ prints `usedPercent`, `period` and
  `resetsAt`. With pay-as-you-go on, the account goes on after the limit, at a cost, so it does not
  count as used up. A team whose limits are managed gets a sentence instead, which is shown as the
  error.
- **Output.** `streaming-json` prints ACP's session updates, one JSON object per line, so a job
  shows its tool calls while it runs. The plain `json` format prints nothing until the end, and a
  long run would look like a hang. The last line, `end`, carries the session id, the stop reason,
  the usage (with `total_cost_usd`, which most subscription logins lack) and, with `--json-schema`,
  `structuredOutput`. A stop reason other than `end_turn` fails the job, as does an `error` event.
- **Denials.** A refused call fails with a text such as "was not executed: denied by ...". It is
  recorded as a denied action with its hint, and Grok goes on without it.
- **Messages while it works.** As with the other one-prompt CLIs, the runner stops Grok after a tool
  call and continues the session.
- **Effort.** `--effort` takes `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`; Hufu's
  `off` is `none`. Each model accepts only the levels it advertises: Grok 4.7 has `low` to `xhigh`
  and defaults to `high`.
- Models: `hufu models` runs `grok models` and reads the lines after `Available models:`. The plan
  decides which third-party models (Claude, GPT, Gemini) are available.
- MCP servers cannot be attached per run; Grok reads them from its `config.toml` (where
  `hufu setup --agent grok` registers Hufu) and also from Claude Code's and Cursor's files.
- `--no-auto-update` keeps a job from updating Grok in the background. `grok agent stdio` has no
  such flag, so the preset `grok-acp` sets `GROK_DISABLE_AUTOUPDATER=1` instead.
- **Login state.** `grok models` starts with a line that says whether somebody is logged in, and exits
  with `0` either way 🖥. `hufu agents --probe`, `hufu doctor` and a failed `hufu usage` go by that line.
- Account: `home` becomes `GROK_HOME`. Auth: `XAI_API_KEY` if passed through, or a saved
  `grok login` (`grok login --device-auth` on a machine without a browser).
- ACP: `grok agent stdio` (preset `grok-acp`). Of the login methods it lists, Hufu calls only
  `xai.api_key` and `cached_token`; the others open a browser (section 5.7).

#### Cursor's old CLI (`cursor-cli`)

Evidence: ✅ vendor documentation as of 2026-11-20. Cursor still releases its own CLI (2026.12.14),
but its CLI pages now redirect to Grok Build's, and no newer description was found. Not run.

```text
cursor-agent -p --output-format stream-json --workspace <cwd> --trust [--mode plan | --force] \
  [--model <id>] [--resume <chatId>] <prompt>
```

- **Cursor became Grok Build**, and the agent for it is `grok-cli`. When the program behind
  `cursor-agent` or `agent` is Grok, or neither exists, and `grok` is installed, `successor` turns
  the profile into a `grok-cli` one: same name, `permission`, `effort` and account label, Grok's own
  command, and no `CURSOR_*` in `env`. It does so only for a profile that sets no `command`, `home`,
  `model`, `provider`, `args`, `vars`, `env_from` or ACP field. `cursor-acp` stays what it is:
  `verified` was said of another program.
- **The program is `cursor-agent`.** Cursor installs the same binary as `agent` too, but other CLIs
  (the Grok CLI) also install an `agent`. Without a `command` in the profile, Hufu runs
  `cursor-agent` when it is on PATH and otherwise `agent`, and `probe` reports a program whose
  `--version` names another CLI as not installed. Grok even accepts this adapter's arguments, but
  its tiers are not Cursor's. Because every attempt starts with `probe`, a job of a profile that
  was not turned over fails with `agent_unavailable` and a pool moves on.
- Both surfaces work: the headless CLI (preset `cursor`), and ACP (`cursor-agent acp`, preset
  `cursor-acp`) when permission answers per action are wanted.
- `workspace-write` is refused when Cursor's `cli-config.json` sets `approvalMode: unrestricted`,
  which makes print mode run everything as `--force` does. Entries of `permissions.allow` in the
  same file that go beyond the tier are a warning of `examine` (section 3.4).
- Stream events: `system`, `user`, `assistant`, `tool_call`, `result`. Thinking is not emitted.
  The `result` event's `usage` (with `reasoningTokens`) is reported.
- Structured output is by instruction. Models: `hufu models` runs `cursor-agent models`.
- Account: `home` becomes `CURSOR_CONFIG_DIR`. Auth: `CURSOR_API_KEY` if passed through, or a saved
  `cursor-agent login`, which `hufu doctor` checks with `cursor-agent status`.

### 5.4 Kimi Code

Evidence: ✅ vendor documentation and source of 2.10.0, read on 2026-12-15. Not run.

```text
kimi (--file <job>/prompt.txt | -p <prompt>) --output-format stream-json [-m <model>] [-S <id> | --add-dir <dir>...]
                                                               # preset `kimi`, full-access only
kimi acp                                                       # preset `kimi-acp`
```

- Print mode always approves, so it supports only `full-access`. ACP is the way to lower tiers.
- Over ACP, what `[[permission.rules]]` or `default_permission_mode` in Kimi's `config.toml` allow
  is done without asking Hufu; `examine` warns about it once the profile is marked verified (section
  3.4).
- **Over ACP some actions are never asked about**: web requests, and the edits of subagents in a git
  repository, plan mode or not (section 3.1). A capability note of the profile says so. An `ask`
  rule under `[[permission.rules]]` in Kimi's `config.toml` brings the question before web requests
  back.
- **What ACP does not report.** Kimi sends no token counts over ACP, only how full the context is.
  Work of a background subagent that is still running when the turn ends is lost.
- **Effort** is set per run through `KIMI_MODEL_THINKING_EFFORT`, for logged-in models too, and
  checked against the model's `support_efforts` (section 4). `off` is refused.
- **The prompt** goes in a file (`--file`) since 2.11.0; an older Kimi Code, or one whose version the
  probe could not read, gets it as an argument, and a prompt too long for one is refused with the
  advice to update.
- **Background tasks.** Print mode goes on after the answer until no background task is left, which
  a server started in the background never ends. Hufu ends that wait a minute before the job's
  inactivity limit (at half the limit when that is later) with
  `KIMI_CODE_BACKGROUND_PRINT_WAIT_CEILING_S`, unless the profile sets the variable itself.
- **`add_dirs`** become `--add-dir <dir>`. Kimi takes them only when it creates a session; a resumed
  one keeps the directories it was started with.
- Refused in `args`: the flags that change how Kimi approves or plans (`--yolo`, `--auto`, `--plan`,
  `--auto-approve` and the like), `--add-dir`, and `--worktree` and `--environment`, which move the
  work to a place Hufu does not watch.
- The stream ends with a `session.resume_hint` line carrying the session id; a follow-up runs
  `kimi -S <id> -p ...`. Exit code `4` (session held by another process) fails the job with a
  clear message. The files of edits that succeeded are the job's touched paths.
- Print mode reads MCP servers only from its own settings file; over ACP Hufu attaches them.
- Models: `hufu models` reads the `[models."<alias>"]` tables and `default_model` of Kimi's
  `config.toml`, with each model's `support_efforts`.
- `kimi acp` not logged in answers `AUTH_REQUIRED` (`-32000`), mapped to `auth_required` with the
  hint `kimi login`. Kimi has no command that says whether it is logged in, so `hufu doctor` cannot
  tell.
- Account: `home` becomes `KIMI_CODE_HOME`.

### 5.5 pi

Evidence: ✅ vendor documentation and source of 1.10.0, read on 2026-12-15. Not run.

```text
pi --mode rpc|json [--tools read,grep,find,ls --no-mcp] [--provider <name>] [--model <id>] \
  [--thinking <level>] [--session <id>]                        # the prompt goes on stdin
```

- pi is Hufu's route to open-API models. A profile names a provider and a model; the API key
  reaches pi through an environment variable the profile lists in `env` or renames with `env_from`.
- **Login.** `hufu doctor` asks `pi auth check --provider <provider> --json --no-refresh`, whose
  exit code covers a key in the environment, a stored key and a login. When pi gives no answer, and
  for a pi before 1.0, which is not asked because it could take the words for a prompt, doctor falls
  back to the usual key variable of each common provider. A key variable belongs to one exact
  provider id. `openai-codex` and `google-ai-ultra` have none: log in with `/login` in pi.
- `full-access` is unrestricted; pi's own advice is to run it in a container. `read-only` limits pi
  to its tools that read: `read`, `grep`, `find` and `ls`. pi downloads `rg` and `fd` for them when
  they are missing.
- pi has no permission rules, so `examine` has no warning (section 3.4). At `read-only` the
  extensions the user installed still load and run their own code, and one that registers a tool
  named like one of these takes that tool's place; a capability note says so.
- An extension that opens a dialog gets the answer `cancelled`, since nobody is there, and the job a
  warning.
- **Errors.** pi retries a failed model request (three times by default) or shortens the
  conversation by itself. Such an error is a warning; it fails the job only when pi ends without
  getting over it. An answer cut off at the length limit fails with `max_tokens`.
- **Usage** includes reasoning tokens and what pi spent on shortening the conversation.
- Non-interactive modes show no project trust prompt.
- `--thinking` with a level the model lacks is clamped by pi to one it has.
- Models: `hufu models` runs `pi --list-models <provider>`.
- Resume: `--session <id>`; a copy: `--fork <id>`. Without the user's MCP servers: `--no-mcp`, which
  `read-only` always has. Images are the `images` of the first RPC `prompt`, so a profile with
  `live_input: false` takes none. Account: `home` becomes `PI_CODING_AGENT_DIR`.
- Messages while it works: pi runs in RPC mode (`--mode rpc`), with the same flags as `--mode json`,
  which a profile with `live_input: false` gets. The prompt is a `prompt` command on stdin, followed
  by `get_state` for the session id; the events are those of JSON mode. A `steer` message is a
  `prompt` with `streamingBehavior: steer`: pi queues it while it streams and reads it after its
  current tool calls, and starts a run with it when it has just gone idle (the response says
  `started`, which makes it the next turn). pi's own `steer` command is not used, because sent to an
  idle pi it waits for a prompt that never comes. An `interrupt` is `abort`, answered once pi is
  idle, then a new `prompt`; queued messages become a new `prompt` (with
  `streamingBehavior: followUp`, so that it waits if pi is still at work). A prompt pi refuses goes
  back to the mailbox and is tried again a second later. pi is done when it reports `agent_settled`,
  or, for a pi without that event, when `get_state` after `agent_end` says it is neither streaming
  nor holding messages. Then stdin is closed and pi shuts down. The error event of the aborted
  stream is not counted as a failure.
- pi itself requires Node.js ≥ 22.19. Hufu does not.

### 5.6 Claude Code

Evidence: ✅ vendor documentation, changelog and `claude --help` of 2.1.347, read on 2026-12-15. The
flags were tried 🖥, without a model run.

```text
claude -p --output-format stream-json --verbose [--input-format stream-json] [--add-dir <dir>]... \
  [--allowedTools "Bash(<command>),Bash(<command> *),..."] --permission-prompts none \
  (--permission-mode plan --settings '{"useAutoModeDuringPlan":false}' \
   | --permission-mode acceptEdits | --dangerously-skip-permissions) \
  [--model <alias or id>] [--effort <level>] [--resume <id> [--fork-session]] [--json-schema <schema>] \
  [--strict-mcp-config] [--mcp-config <json>]
```

- `--permission-prompts none` needs Claude Code 2.1.259 or later; it makes a call that would need
  approval a denial instead of a prompt, whatever mode a print-mode run would otherwise start in. At
  `full-access` it takes away the tools that ask a person.
- `read-only` also turns `useAutoModeDuringPlan` off: in plan mode Claude Code may otherwise leave
  it to a classifier whether a command is approved.
- **Allowed commands.** The adapter declares `command_rules` and `extra_dirs` (section 3.3). Below
  `full-access` each of the run's allowed commands becomes two `--allowedTools` rules:
  `Bash(<command>)` for the bare command and `Bash(<command> *)` with arguments, where the space
  keeps `lsof` out of `ls`. They go in one value, joined with commas, because 2.1.333 refused some
  lists given as several values. Claude Code checks each part of a compound command on its own.
  `add_dirs` become `--add-dir <dir>`. Both options take several values, so another option
  comes right after them and ends the list. `--allowedTools`, `--allowed-tools`, `--add-dir` and
  `--settings` are refused in `args`.
- **`mv` needs an entry in `allow_execute`.** Since 2.1.340 accept-edits mode asks before every
  `mv`, so at `workspace-write` it is refused unless the profile allows it. Vendor pages that still
  list it as approved are older than the changelog ◐.
- A refused call does not end the turn: Claude Code goes on without it. It is recorded when the
  stream's `permission_denied` event reports it, or else from the result's `permission_denials`,
  with an `allow` hint from the call's `command`, `file_path`, `notebook_path` or `path`.
- **Doctor's warnings** (section 3.4) come only from `permissions.allow` of `settings.json` in the
  profile's `home`, otherwise in `~/.claude`.
- **Approvals saved in a repository.** "Yes, don't ask again" saves the rule in the repository's
  `.claude/settings.local.json`, and it applies to jobs in that repository too. `hufu doctor` does
  not see it. To leave such files out, give the profile `args: ["--setting-sources", "user"]`; the
  project's own settings then do not load either.
- Models: an alias (`best`, `fable`, `opus`, `sonnet`, `haiku`, `opus[1m]`, `sonnet[1m]`,
  `opusplan`) or a full id. `fable` is Fable 5.2 (`claude-fable-5-2`, default effort `medium`) and
  `best` is the same as `opus`, which is Opus 5.6; `sonnet` is Sonnet 5.6. On cloud platforms `haiku`
  means an older model, and in some regions `sonnet` does. Claude Code cannot
  list models, so `hufu models` shows Hufu's copy of its model configuration page (checked
  2026-12-24).
- **Errors.** The kind of an API error decides the reason: a rate limit, a used-up plan, spend limit
  or credit balance, and an overloaded service are `rate_limited`, so a pool moves on; a failed,
  revoked or expired login is `auth_required`. A failed result without text gives its `errors`.
- **Warnings.** The job warns when Claude Code answers with another model after a refusal
  (`model_refusal_fallback`), and when an MCP server Hufu attached did not start.
- Since 2.1.333 `stream-json` carries `keep_alive` lines while background work finishes; the
  adapter ignores them. A result that only reports a finished background task is added after the
  answer, not put in its place.
- The prompt goes to stdin as the first streamed user message (`--input-format stream-json`), with
  `session_id: "default"` as the Agent SDK sends it, and stdin stays open. A `steer` message is
  written as another user message at once; Claude Code reads it when its current tool calls finish,
  or answers it in a turn of its own if the turn ends first. Each user message carries a `uuid`, and
  each `result` lists the ones it answered in `user_message_uuids`, so the adapter knows when
  nothing is outstanding. An `interrupt` is an `interrupt` control request; the stopped turn ends
  with an `error_during_execution` result, which is not a failure, and the messages follow it. When
  a turn ends with nothing outstanding and nothing waiting, stdin is closed and Claude Code exits.
  `usage` is per turn and is added up, while `total_cost_usd` counts the whole session, earlier runs
  included, since 2.1.277 and goes in `session_usage` (section 1). With `live_input: false` the
  prompt is written to stdin as before and stdin is closed.
- **Images** are base64 blocks before the text of the first streamed message, so a task with images
  uses streamed input even with `live_input: false`.
- **Without the user's MCP servers**: `--strict-mcp-config` with a `--mcp-config` that holds only
  what Hufu attaches.
- **Questions to the requester** (`approvals: ask`): `--permission-prompt-tool stdio` takes the place
  of `--permission-prompts none`, as in Claude Code's own Agent SDK. Claude Code then sends a
  `control_request` with the subtype `can_use_tool` for a call its mode does not allow and waits for
  the `control_response`: `allow` with the unchanged input, or `deny` with a message. `ExitPlanMode`
  and `AskUserQuestion` are always answered with a refusal that says what to do instead.
- **Usage limits.** Claude Code has no documented command that prints them. A `rate_limit_event`
  during a job (`status`, `rateLimitType`, `utilization`, `resetsAt`) becomes a `quota` event.
- Present so that Claude Code can be an executor, or the advisor of a mission, under any caller.
- **Login.** A saved login, or `CLAUDE_CODE_OAUTH_TOKEN` (from `claude setup-token`, meant for
  headless use) or `ANTHROPIC_API_KEY`, if the profile passes it through. `hufu doctor` takes the
  exit code of `claude auth status`.
- **Account.** `home` becomes `CLAUDE_CONFIG_DIR`. Since 2.1.347 the instructions in `~/.claude` do
  not load when it is set. To keep them, put `@~/.claude/CLAUDE.md` in the `CLAUDE.md` of that
  directory and link its `rules`. Since 2.1.341 Claude Code also refuses to resume a session with
  another account, unless the profile's `args` have `--allow-account-switch`.

### 5.7 Generic ACP

```yaml
profiles:
  my-agent:
    adapter: acp
    command: [my-agent, acp]        # whatever starts the agent in ACP mode
    permission_requests: unverified # tiers below full-access are not advertised until verified
    allow_execute: ["npm test"]     # commands allowed at workspace-write, by prefix
```

The client is written for Hufu ([ADR-0009](../adr/0009-synchronous-core-and-own-protocol-clients.md)).
Flow:

1. Spawn `command` with pipes; speak newline-delimited JSON-RPC 2.0.
2. `initialize` with `protocolVersion: 1`. Advertise no file-system or terminal client
   capabilities, so the agent uses its own tools, and `session.notices`, so that it can send remarks
   for the user apart from the answer. A `notice` becomes a warning of the job.
3. `authenticate` up front with the method named by the profile's `auth_method`, if any. Otherwise,
   when opening the session answers "authentication required", call the methods that need nobody, in
   the order the agent lists them, until one is accepted: an `env_var` method whose variables are
   all set, `xai.api_key`, `cached_token`, or one whose id spells a set `*_API_KEY` variable
   (`gemini-api-key` and `GEMINI_API_KEY`). Any other method can open a browser or replace the
   user's saved login, and ACP does not mark which ones do, so Hufu does not call it. The job then
   fails with `auth_required`, and the message names the methods the agent offers.
4. `session/new` with the workspace as `cwd` and any MCP servers Hufu attaches, or `session/load` /
   `session/resume` for a follow-up, depending on what the agent advertises. The job's `add_dirs` go
   along as `additionalDirectories` when the agent advertises that; otherwise the job fails as
   `unsupported`.
5. Read `configOptions`. Set the option of category `model` and the option of category
   `thought_level` with `session/set_config_option` when the task asks for them. An option without a
   category is matched by its id (`model`; `thinking`, `effort`, `reasoning_effort` or `reasoning`
   for the thought level). The model is set first, and the effort is matched against the options the
   agent answers with, because the levels can depend on the model. Then choose the session mode for
   the tier, from the option of category `mode` or else from the older `modes` (`session/set_mode`),
   whatever mode the user's settings start the agent in:
   - `read-only`: a planning mode, one whose id has the word `plan`, `read-only`, `readonly` or
     `ask`;
   - `workspace-write`: `default` or `approve`, or, out of a planning mode, `agent`, `build` or
     `code`;
   - `full-access`: only out of a planning mode, to `default`, `agent`, `build`, `code` or
     `approve`.

   A mode that cannot be set is a warning, and the permission answers decide alone.
6. `session/prompt`. Translate `session/update` notifications into normalized events; chunks of the
   answer are joined into the final message. An agent that answers `turn.agent_busy`, as Kimi does
   while it deals with a finished background task, is asked again every second.
7. Answer every `session/request_permission` from the tier policy in [section 3.1](#31-mapping). An
   `execute` request is matched against the run's allowed commands with `headless::command_allowed`
   ([section 3.3](#33-headless-runs-below-full-access)), at both lower tiers. The command is read
   from the call's `rawInput`, under `command`, `cmd` or `commandLine` in any case, or from what the
   agent announced about the call before it asked. A rejection is recorded as a denied action with
   its `allow` hint. A request with several `allow_once` options is a question for a person, not a
   request for approval: it is declined, without a hint. Requests that arrive after Hufu stopped the
   turn are answered `cancelled`.
8. Map `stopReason`: `end_turn` is completed; `cancelled` is cancelled when Hufu asked for it;
   `refusal`, `max_tokens` and `max_turn_requests` are failed with the reason recorded. Some agents
   end the turn at a refused action: OpenCode and Grok with `cancelled`, Qwen Code with `end_turn`
   and no further word. Such a turn fails with `permission_denied` and is reported
   `unfinished: refused`, so the runner continues the session (section 3.3). An error keeps what the
   agent put in its `data`, beside the message. Token usage is the sum of the `usage` each
   `session/prompt` result carries (end-turn usage: `totalTokens`, `inputTokens`, `outputTokens`,
   `thoughtTokens`, `cachedReadTokens`; Grok sends it under `_meta`). A `usage_update` gives only
   the session's running cost (`cost.amount`), taken when it is in USD and put in `session_usage`:
   its `used` and `size` say how full the context window is, not what was spent.
9. On cancel: send `session/cancel`, give the agent the grace period, then stop the process tree.
10. Messages while it works: ACP v1 has no input during a prompt, so the client sends
    `session/cancel` (at once for an `interrupt`, once no tool call is open for a `steer` message)
    and, when the prompt ends as `cancelled`, prompts the same session again with the messages, in
    the same process. Queued messages are the next prompt after `end_turn`. An agent whose
    `initialize` answer has `_meta.steering.supported` (Kimi Code since 2.11.0) gets a `steer`
    message with `_session/steering` during the prompt instead. The answer `injected` means that the
    running turn has it; `promptRequired` means that the turn had just ended, and the message starts
    the next one. After an error Hufu goes back to cancelling the prompt.
11. Images are `image` blocks of the first prompt, when the agent advertises
    `promptCapabilities.image`; a fork is `session/fork`, when it advertises
    `sessionCapabilities.fork`. Otherwise the job fails as `unsupported`: what an ACP agent can do is
    known only once it runs.
12. With `approvals: ask`, a permission request that step 7 would reject goes to the requester first.

**Before marking a profile `verified`**, check the agent's own settings as well as its requests. An
action that its own rules or its own mode allow never becomes a `session/request_permission`, so
step 7 does not apply to it. `examine` knows the files of `agy`, `grok` and `kimi` and warns about
them (section 3.4); for any other agent the check is the user's. Goose and OpenCode approve nearly
everything by default, and Qwen Code starts in a mode that approves by itself in a trusted folder
(not tried on a running agent).

`hufu models` runs steps 1 to 4 without a prompt and lists the values of the `model` option (or the
older `models` field of the `session/new` answer) and of the `thought_level` option, then ends the
agent. An option of the `speed` category (stable since 2026-11-26: a fast-mode switch or speed
selector) is named in the listing's notes; Hufu does not change it.

Agents expected to work through this profile with no adapter code: Gemini CLI, OpenCode, Goose,
Qwen Code, Grok Build (`grok agent stdio`), Cursor, Kimi Code, Antigravity (`agy acp`), pi (through
`pi-acp`), Codex (through `codex-acp`), Claude (through `claude-agent-acp`). Antigravity (`agy acp`)
has run against this client, including messages while it works.

**DeepSeek Harness** (preset `dsh`: `dsh --profile acp`) needs no adapter code. The preset passes
`DEEPSEEK_API_KEY` on and sets `DSH_TELEMETRY_MODE=DISABLED`, which turns off usage statistics only.
Uploading session logs to deepseek.com is a setting of the user's own (Settings > General > Upload
Session Log), which Hufu does not change; the preset's description says so, and `hufu init` does not
choose this profile by itself. Read in the documentation of 0.3.0-rc.4, a developer preview; not run.

**Gemini CLI and Goose are usable at `full-access` only.** Gemini CLI sends no command text with its
requests, and Goose sends the kind `other` for everything, so below `full-access` Hufu has nothing
to decide by and rejects their commands, and Goose's edits too. Leave such a profile unverified, and
use a worktree. This was read in the source of Gemini CLI 0.73.0 and Goose 1.63.0, not tried.

## 6. Conformance suite

Every adapter must pass the same checks, run against a fake of its agent
(`hufu-testing/src/conformance.rs`; the fakes are in the same crate):

| # | Assertion |
|---|---|
| C1 | The invocation contains an explicit tier flag or policy for every supported tier |
| C2 | A tier not in `capabilities().permission_tiers` is never launched |
| C3 | An effort level not in `capabilities().efforts` is never launched, unless fallback is enabled, in which case a warning is emitted |
| C4 | Exit `0` with no final message yields `failed / empty_output` |
| C5 | A transcript containing a skipped action yields a `permission.denied` event and a non-empty `denied_actions` |
| C6 | Abort stops the fake agent within the grace period and yields `cancelled` |
| C7 | A hanging agent is ended by the runner's timeout and no child process survives |
| C8 | Missing login yields `failed / auth_required` with a hint, and no hang |
| C9 | Malformed output lines are logged as warnings and do not crash the adapter |
| C10 | Raw output is preserved byte for byte |
| C11 | `resume_session` reaches the agent as its native resume mechanism, or the capability is absent |
| C12 | No environment variable outside the request's `env` reaches the agent |
