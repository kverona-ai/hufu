# Adapter Contract

| | |
|---|---|
| **Status** | Describes Hufu 1.3 as implemented. Per-agent details follow each vendor's documentation as read on 2026-12-07 (the CLI checks date from 2026-11-20), checked against the installed Codex, Claude Code and Antigravity CLIs on one machine (help and model lists only). On 2026-12-07 the maintainer verified every adapter against the real, logged-in agents on their own Mac |
| **Last updated** | 2026-12-15 (rules in an agent's own settings, for every agent whose files Hufu can read, section 3.4: the shared classifier and readers in `own_rules`, and warnings for Codex, Grok Build, Cursor and verified ACP profiles beside Antigravity and Claude Code); 2026-12-14 (`ProbeResult::warnings` for what an agent's own settings allow that Hufu cannot narrow, shown by `hufu doctor`; headless runs below `full-access` as one layer for every agent, section 3.3: `Capabilities::command_rules` and `stops_at_approval`, `RunRequest::allowed_commands`, `RunOutcome::unfinished` continued by the runner, `DeniedAction::allow` in Hufu's terms; Antigravity `command(...)` rules in a per-run `--settings`, Claude Code `--allowedTools` rules, ACP answers by the run's allowed commands at both lower tiers, adapter programs get `add_dirs` and `allowed_commands`; `RunRequest::add_dirs` and `Capabilities::extra_dirs` for `--add-dir`); 2026-12-09 (status for 1.3, which changes no adapter; 2026-12-08: messages to a running job: `live_input`, `resume_after_stop`, the mailbox and the `redirect` cancel reason; Claude Code with streamed input, pi in RPC mode, the new `codex-app` adapter for Codex's app server; 2026-12-07: Grok Build adapter `grok-cli` and preset `grok-acp`; Cursor's move to Grok Build detected; Codex lower tiers pin `approval_policy="never"`; Claude Code Fable 5.2; ACP `speed` option and auth methods tried in order) |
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

    /// Is the agent installed? Which version? Is it logged in, if that can be told without
    /// starting a model? Anything in the agent's own settings that Hufu's tiers cannot narrow
    /// goes in `warnings`, which `hufu doctor` shows. Must not prompt.
    fn probe(&self, profile: &Profile) -> ProbeResult;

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
    pub mailbox: Option<Mailbox>,             // the requester's messages, for a live_input adapter
}

pub struct RunOutcome {
    pub status: RunStatus,                    // Succeeded | Failed | Cancelled
    pub reason: Option<String>,               // a reason code, section 2.1
    pub detail: Option<String>,
    pub final_message: Option<String>,
    pub structured_output: Option<serde_json::Value>,
    pub denied_actions: Vec<DeniedAction>,
    pub session: Option<SessionRef>,          // id and whether it can be resumed
    pub usage: Option<Usage>,
    pub exit_code: Option<i32>,
    pub retryable: bool,
    pub touched_paths: Vec<String>,           // paths the agent said it changed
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
```

`hufu-adapters/src/common.rs` holds what the CLI adapters share: resolving the program, building
the environment, running the process with line-by-line output, collecting an outcome, recognising
login and rate-limit messages, and the prompt suffix that asks an agent for JSON. A collector made
with `Collected::for_run` knows the run's tier and the adapter's capabilities, so that
`Collected::hint` can say what would allow a refused action and `Collected::deny_with` records it
with that `allow`.

### 1.1 Third-party adapters

An adapter can also be a program outside Hufu (`adapter: external`, `command: [my-adapter]`). It
is called with one of three subcommands and reads one JSON document from stdin:

| Call | stdin | stdout |
|---|---|---|
| `<cmd> probe` | `{"v":1,"profile":{...}}` | one `ProbeResult` object |
| `<cmd> capabilities` | `{"v":1,"profile":{...}}` | one `Capabilities` object |
| `<cmd> run` | `{"v":1,"profile":{...},"request":{...}}` | JSON Lines: normalized events, then one `{"type":"outcome", ...}` line |

The shapes are the serialized forms of the types above. The run request carries `add_dirs` and
`allowed_commands` beside the prompt, tier, effort and the rest. A program that can use them
declares `extra_dirs` and `command_rules` in its capabilities (both `false` when left out); one
whose agent ends its turn at an action that needs approval declares `stops_at_approval`, and its
outcome may carry `unfinished` (`{"why": "refused"}`, or `{"why": "delegated", "roles": [...]}`)
for the runner to continue (section 3.3). Hufu still validates the task against the declared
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
8. **Record the version.** `probe()` reports the agent version, and it is stored with every job.
9. **Stop cleanly.** On cancel: ask the agent to stop, then let the process group be terminated.
10. **Keep the raw output.** Everything the agent wrote goes to the job's `raw/` directory
    untouched, in addition to normalized events. A line that cannot be parsed is skipped, not fatal.
11. **Never touch credentials.** An adapter may check that a login file exists or ask the agent's
    own status command; it never reads, copies or logs a credential.

### 2.1 Failure reasons

| Reason | Meaning | Retried or failed over |
|---|---|---|
| `agent_unavailable` | The program is not installed or could not be started | Next pool member |
| `auth_required` | Not logged in, or a required variable is not set | Next pool member |
| `rate_limited` | The agent reported a rate or quota limit | Next pool member; retried by default |
| `agent_error` | The agent reported an error or exited non-zero | Only if listed in `retry.on` |
| `empty_output` | The agent ended without a final message | 〃 |
| `invalid_output` | The answer does not match the requested schema | 〃 |
| `protocol_error` | An ACP or adapter-protocol exchange went wrong | 〃 |
| `refusal`, `max_tokens`, `max_turn_requests` | ACP stop reasons other than a normal end | 〃 |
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
| **Antigravity** (`agy-cli`) ✅ | `--mode plan --sandbox --settings <file>`: the run's allowed commands (section 3.3) are allowed | `--mode accept-edits --sandbox --settings <file>`: workspace edits are applied; the run's allowed commands (with the profile's `allow_execute`) are allowed, other commands need an allow rule in agy's own settings or are soft-denied | `--dangerously-skip-permissions` |
| **Grok Build** (`grok-cli`) ✅ | `--permission-mode dontAsk --allow Read --allow Grep`, plus `--sandbox read-only` on macOS and Linux | `--permission-mode dontAsk --allow Read --allow Grep --allow Edit --sandbox workspace`; not offered on Windows, where Grok has no sandbox | `--always-approve`, plus `--sandbox off` on macOS and Linux |
| **Cursor** (`cursor-cli`) ✅ | `--mode plan` | Print mode without `--force`: workspace edits applied, other actions rejected. Refused when `cli-config.json` sets `approvalMode: unrestricted` | `--force` |
| **Claude Code** (`claude-cli`) ✅ | `--permission-mode plan --permission-prompts none`, after `--allowedTools` with the run's allowed commands (section 3.3) | `--permission-mode acceptEdits --permission-prompts none`, after `--allowedTools` with the run's allowed commands (with the profile's `allow_execute`): file edits allowed, other tools need Claude Code's own allow rules | `--dangerously-skip-permissions` |
| **Kimi Code** (`kimi-cli`) ✅ | Not available | Not available | Print mode, which approves every tool call that `[[permission.rules]]` do not deny |
| **pi** (`pi`) ✅ | `--tools read --no-mcp`: only pi's `read` tool is offered | Not available: pi cannot confine edits to the workspace | No restriction: pi has no permission system |
| **ACP agent** (`acp`), `verified` | Allow `read`, `search`, `think`, and `execute` of the run's allowed commands (section 3.3); reject the rest | Also allow `edit`, `delete`, `move` for paths inside the workspace, `execute` also of the profile's `allow_execute` prefixes, and `fetch` when `allow_execute` lists `fetch` | Allow every request |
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
- **The middle tier of Cursor, Antigravity, Claude Code and Grok Build is the agent's own
  boundary**, not Hufu's. Rejections inside it surface as denied actions, except Grok's: `dontAsk`
  denies silently and its JSON result does not list denials, so a `grok` job's denials are not
  reported. Hufu does not allow Grok's shell tool below `full-access`; a rule in the user's own
  settings can (section 3.4).

### 3.2 Denied actions

| Agent | How denials are detected |
|---|---|
| Codex ◐ | Failed or declined command items in the `--json` event stream |
| Cursor ✅ | `tool_call` events that complete as rejected |
| Antigravity ✅ | Step events whose tool error is a permission denial, else the result's `denied_actions`, else the "no output produced" notice on stderr; the process still exits `0`, so this check is mandatory. A denial also ends the turn: the adapter reports it unfinished and the runner continues it (sections 3.3 and 5.2) |
| Claude Code ◐ | `permission_denials` in the result event. A refused call does not end the turn |
| ACP | Hufu's own `reject` answers |
| Grok Build | Not reported: `dontAsk` denies without a word, and the JSON result has no list of denials |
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
  starts with an allowed command as a whole word (`ls` does not allow `lsof`), alone or piped into
  other allowed commands. A line that chains, redirects or substitutes (`;`, `&`, `>`, `<`, a
  backtick, `$(`) is refused. The ACP adapter decides with it; an adapter that hands rules to its
  agent relies on the agent's own matching, which must not allow more.
- **The note.** When the adapter has `stops_at_approval` and the tier is below `full-access`,
  `run_request` starts the prompt with `headless::note`: `[Hufu: ...]` and a blank line, saying
  that an action that needs approval is refused and ends the turn, and that without approval the
  run can read files (and at `workspace-write` edit them) in the workspace and the `add_dirs`, and
  run the allowed commands alone or piped into each other, without redirection. Every turn of the
  job gets it, and `--dry-run` shows it.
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
`` permission `workspace-write` with `fetch` in the profile's `allow_execute` ``.

An adapter does the rest:

- With `command_rules`, it turns `RunRequest::allowed_commands` into its agent's own rules, for
  this run only.
- With `stops_at_approval`, it runs one turn and reports a turn that ended without the answer:
  `unfinished: refused` when the agent stopped at a refused action (`agy-cli` also fails the run
  with `permission_denied` and a detail naming the actions), or `unfinished: delegated` with the
  subagents' roles when it ended with a progress note while they worked. The runner, not the
  adapter, continues the session.
- It records refusals through a collector made with `Collected::for_run`, with `Collected::hint`
  and `Collected::deny_with`, so that each `DeniedAction` and `permission.denied` event carries
  `allow`.

| Adapter | `command_rules` | `stops_at_approval` | `extra_dirs` | How |
|---|---|---|---|---|
| `agy-cli` | yes | yes | yes | `command(<command>)` rules in `--settings <job>/agy-settings.json`, built from the user's own settings; `--add-dir`; hints from agy's denial message (section 5.2) |
| `claude-cli` | yes | no | yes | `--allowedTools` with `Bash(<command>)` and `Bash(<command> *)`; `--add-dir`; hints from `permission_denials` (section 5.6) |
| `acp` | yes | no | no | Hufu answers the agent's permission requests by the run's allowed commands, at both lower tiers; rejections carry hints |
| `codex-cli` | no | no | yes | Codex's sandbox runs commands and keeps them to the tier, so no rules are needed; `--add-dir`; hints for refused edits |
| `codex-app` | no | no | no | The sandbox as for `codex-cli`; the app server takes its workspace from the thread |
| `cursor-cli` | no | no | no | Cursor keeps its rules in its own configuration files; hints for edits refused at `read-only` |
| `grok-cli` | no | no | no | A per-run `--allow` rule without `*` matches any command that starts with the same letters, so `ls` would also allow `lsof`; shell commands stay refused below `full-access` |
| `kimi-cli` | no | no | no | `full-access` only; Kimi keeps its rules in its own configuration file |
| `pi` | no | no | no | pi has no permission rules |
| `external` | as declared | as declared | as declared | The request carries `allowed_commands` and `add_dirs`; the outcome may carry `unfinished` (section 1.1) |

### 3.4 Rules in an agent's own settings

Hufu starts an agent at a tier, but a rule the user saved in the agent itself, such as "`git push`
needs no approval", applies on top of it. `probe` reads the agent's settings for such rules and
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
is nothing to warn about. For a verified one, `probe` goes by the name of the program:

- `agy`: the two files of `agy-cli`.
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

**What `probe` does not see.** It reads the files above and no others. It knows the profile but not
the workspace, so rules kept in a project are not read, and a file that is missing or cannot be read
gives no warning. Except where the table says otherwise, the directory is the one the agent is
given: the profile's `home`, or the agent's variable when the profile passes it (`vars`, `env_from`
or `env`), else the agent's default. A variable that is only set in Hufu's own environment does not
count, because the agent does not get it.

**Why Hufu reports and does not override.** The settings belong to the user, who keeps rules that
deny beside the ones that allow. Codex has `--ignore-rules`, but it would drop the user's deny rules
as well, and `codex app-server` has no such flag, so Hufu does not pass it. Antigravity's shared
grants apply on top of any `--settings` file. Hufu's own check after a `read-only` run (section 3.1)
finds files changed in the workspace, not what an allowed command did elsewhere. What is left is to
say so before a job runs.

**What an adapter author does.** In `probe`, once the program is found:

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
| `off` | n/a | n/a | n/a | `none` | n/a | `off` | n/a | The session's `thought_level` option, if advertised, matched by value |
| `low` | `low` | `low` | `low` | `low` | `low` | `low` | n/a | 〃 |
| `medium` | `medium` | `medium` | `medium` | `medium` | `medium` | `medium` | n/a | 〃 |
| `high` | `high` | `high` | `high` | `high` | `high` | `high` | n/a | 〃 |
| `xhigh` | `xhigh` | `xhigh` | `xhigh` | `xhigh` | `xhigh` | `xhigh` | n/a | 〃 (also `extra-high`, `extra_high`) |
| `max` | `max` | `max` | `max` | `max` | `max` | `max` | n/a | 〃 (also `maximum`) |
| `default` | (omit) | (omit) | (omit) | (omit) | (unset) | (omit) | (omit) | (leave unset) |

- **n/a means an error**, not a silent skip. A task asking Codex for `off` fails validation.
- A profile may set `effort_fallback: nearest` to accept the closest supported level instead (a tie
  goes to the lower level). The substitution is then recorded as a warning in the result.
- **The agent's levels differ per model.** The table says what Hufu passes; whether the model
  accepts it is the agent's business. Codex and Grok Build accept only the levels a model
  advertises (Grok 4.7: `low` to `xhigh`); Claude Code, pi and Antigravity fall back to a level the
  model has. `hufu models <profile>` shows each model's
  levels where the agent lists them.
- Native levels beyond Hufu's scale (Codex `ultra`, which hands the work to subagents; Claude
  Code `ultracode`; pi and Grok Build `minimal`) are reached with `effort: native:<value>`, passed through verbatim
  and validated only by the agent.
- Kimi's variable applies only to a model the profile defines with `KIMI_MODEL_NAME`. Other Kimi
  print-mode profiles have no per-run effort: the level comes from `[thinking] effort` in Kimi's
  `config.toml`, or use `kimi-acp`, which sets it per session.
- Cursor has no effort control; reasoning strength is selected through the model id.
- For ACP the levels are only known once a session is open, so a level the agent does not offer
  fails the job at start rather than at submission.

## 5. Per-agent notes

### 5.1 Codex CLI

Evidence: ◐ vendor documentation and `codex-rs/exec` sources.

```text
codex exec --cd <cwd> --sandbox <tier> [-m <model>] [-c model_reasoning_effort="<level>"] \
  --json --color never [--skip-git-repo-check] [--output-schema <file>] -o <last-message file> -
```

- The prompt is written to stdin (`-`), which is then closed.
- With `--json`, stdout is JSON Lines: `thread.started`, `turn.*`, `item.*`, `error`. The final
  message is also read from the `-o` file, which is removed before each run so that a stale one is
  never mistaken for an answer. A turn that failed fails the job even when the exit code is `0`.
- The default sandbox for `codex exec` is read-only. The adapter still passes the flag every time.
- Requires a Git repository unless `--skip-git-repo-check` is given; the adapter passes that flag
  only when the workspace is not a repository and says so in a note.
- Resume: `codex exec resume <SESSION_ID>`. Structured output: `--output-schema`.
- Messages while it works: `codex exec` takes no input once started, so the runner stops it after a
  tool call and continues with `codex exec resume` (`live_input: false`, `resume_after_stop: true`).
  The `codex-app` adapter below takes them into the running turn.
- An attached MCP server is passed as `-c mcp_servers.<name>.command=...` overrides.
- **Approvals are pinned.** Since Codex 0.174, `codex exec` honours the approval policy and the
  approval reviewer of the user's `config.toml`, and an `auto_review` reviewer can approve a step
  outside the sandbox. `read-only` and `workspace-write` therefore pass
  `-c approval_policy="never"`, the value Codex's configuration reference gives for
  non-interactive runs, and a profile's `args` may not set `approval_policy`,
  `approvals_reviewer`, `sandbox_mode`, `sandbox_workspace_write.*` or `default_permissions`
  with `-c`.
- **Own rules.** Allowed commands in `rules/*.rules`, MCP tools approved in advance and
  `[sandbox_workspace_write]` in the user's `config.toml` stay as they are, and `probe` warns about
  them (section 3.4).
- Resume keeps the tier: since 0.172 `codex exec resume` restores the session's saved sandbox
  unless one is given, and the adapter always gives one, before the word `resume`.
- Since Codex 0.169, `codex exec` keeps project configuration and project MCP servers off in a
  directory it does not trust. Trust it once with `codex exec --trust`, or add `--trust` to the
  profile's `args`.
- Models: `hufu models` runs `codex debug models` and lists the catalog's visible models with their
  effort levels and default level. `gpt-6.2-sol` is Codex's default; `gpt-6.2-astra` is meant for
  demanding work. GPT-5.6 Sol and Terra left the picker on 2026-12-02; from 2026-12-23 their
  threads continue on GPT-6.2 Sol and GPT-6.1 Terra.
- `--approve-for-me` and `--not-so-yolo` change approvals and are refused in a profile's `args`.
- Account: `home` becomes `CODEX_HOME`. Auth: saved login, or `CODEX_API_KEY` if the profile passes
  it through.

### 5.1a Codex through its app server (`codex-app`)

Evidence: ◐ vendor documentation of the app server (JSON-RPC over stdio, as Codex's IDE extension
uses it); run against a fake of the protocol in CI.

```text
codex [-c mcp_servers.<name>.command=...] -c sandbox_mode="<sandbox>" -c approval_policy="never" app-server
```

The tier is given twice: as the server's defaults on the command line, and per thread below, so a
thread is never looser than its job.

- Messages are JSON-RPC 2.0 without the `jsonrpc` field, one per line. The adapter sends
  `initialize` (client `hufu`) and `initialized`, then `thread/start` with `cwd`, `model`,
  `approvalPolicy: "never"` and `sandbox` (`read-only`, `workspace-write`, `danger-full-access` for
  the three tiers), or `thread/resume` with the same settings and `threadId` for a follow-up. The
  thread id is the session.
- Each turn is `turn/start` with the prompt as a text input, the effort as `effort` and the schema
  as `outputSchema`. `item/started` and `item/completed` are read like `codex exec`'s items;
  `thread/tokenUsage/updated` gives the thread's running totals; `turn/completed` ends the turn
  (`completed`, `interrupted` or `failed` with an error).
- A `steer` message is `turn/steer` with `expectedTurnId`; it counts as delivered once the server
  accepts it, and one the server refuses because the turn just ended starts the next turn. An
  `interrupt` is `turn/interrupt`, then `turn/start` with the message once the turn has ended.
  When nothing waits at the end of a turn, stdin is closed and the server exits.
- Approval requests (`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`)
  should not come with `approvalPolicy: never`; if one does, it is declined below `full-access`,
  and the declined item is recorded as a denied action. A request for more than the sandbox allows
  (`item/permissions/requestApproval`) is granted for the turn at `full-access`; below it nothing is
  granted (`permissions: {}`) and the request is recorded as a denied action of the tool
  `permissions`. An MCP server's form (`mcpServer/elicitation/request`) is declined, since nobody is
  there to fill it in. Any other request from the server is answered with "method not found".
- Probe, models and the profile's `args` rules are those of `codex-cli`, the warnings about the
  user's own rules included (section 3.4). The preset `codex-app` uses this adapter with the `codex`
  program.

### 5.2 Antigravity (`agy`) CLI

Evidence: ✅ vendor documentation; 🖥 output of the installed 1.5.25 where marked.

```text
agy -p <note + prompt> --output-format stream-json \
  [--mode plan|accept-edits --sandbox --settings <job>/agy-settings.json | --dangerously-skip-permissions] \
  [--add-dir <dir>]... [--model <slug>] [--effort <level>] [--json-schema <file>] [--conversation <id>]
agy acp                                                      # preset `agy-acp`
```

- Two surfaces: the headless CLI (preset `agy`) and, since `agy acp` appeared, ACP (preset
  `agy-acp`) when permission answers per action are wanted.
- Every tier names its mode, because the mode a run gets without `--mode` follows the user's
  `agentMode` setting. `--settings` and `--add-dir` are refused in `args`: Hufu sets them.
- The adapter declares `command_rules`, `stops_at_approval` and `extra_dirs` (section 3.3).
- **Per-run settings below `full-access`.** The run gets `--settings <job>/agy-settings.json`:
  the user's `~/.gemini/antigravity-cli/settings.json` as it is, with a `command(<command>)` rule
  added to `permissions.allow` for each of the run's allowed commands. Carrying the whole file
  keeps the user's settings whether agy lays `--settings` over them or replaces them; their `deny`
  and `ask` rules stay. agy 1.5.30 🖥: the rules hold in plan mode too, the shared grants of
  `~/.gemini/config/config.json` still apply on top, a rule matches the start of the command line,
  and a line with any part that is not allowed is refused (`ls > f`, `ls; touch f`).
- **Probe warnings** (section 3.4) cover the shared grants of `~/.gemini/config/config.json` and the
  user's own `permissions.allow`, one warning for each file. They name every tier, because the
  shared grants hold in plan mode too.
- **A note before the prompt.** Because the adapter declares `stops_at_approval`, the prompt it
  gets below `full-access` already starts with Hufu's note (section 3.3), and goes to agy with `-p`.
- **`add_dirs`** become `--add-dir <dir>`, which adds the directory to agy's workspace: read at
  `read-only`, edits allowed at `workspace-write` (1.5.30 🖥: `read_file` there succeeds).
- Models: `hufu models` runs `agy models` (one `slug<TAB>name` line each). A slug that ends in a
  level (`gemini-4-neon-high`) already picks the effort; `--effort` switches the current model to
  its variant, `xhigh` and `max` only where the model publishes them, and Orchestrator models take
  none.
- **No cwd flag.** The adapter sets the child process's working directory.
- **stdin is closed.** An open stdin pipe is reported to hang some versions.
- **Empty stdout without a TTY** is a reported bug
  ([#76](https://github.com/google-antigravity/antigravity-cli/issues/76)) ⚠️. The adapter treats
  "exit 0, no result event" as `empty_output`. Hufu does not run `agy` under a pseudo-terminal; if
  an installed version is affected, the job fails clearly and upgrading `agy` is the fix.
- **Soft denial ends the turn.** Without `--dangerously-skip-permissions`, an action that needs
  approval is denied, and `agy` then ends the turn at once: the result says `SUCCESS` with an empty
  `response` and lists the action under `denied_actions`, stderr says "no output produced", and
  the process exits `0` (seen with 1.5.25 🖥). The adapter records the denial, fails the run with
  `permission_denied` and a detail naming the actions, and reports the turn `unfinished: refused`.
  The runner continues the conversation (`--conversation <id>`, same flags) and tells the agent to
  finish without the action, at most three times per job (section 3.3). Usage is added up over the
  turns.
- **Hints in Hufu's terms.** A denial taken from a tool step names what was refused in its first
  line, `permission check failed for <kind> "<target>"`. The adapter maps the kind to a `tool.call`
  kind (`command` to `execute`; `read_file`, `view_file` and `list_dir` to `read`, the last with
  the directory as target; `write_file` to `edit`; `execute_url` to `fetch`; anything else, `mcp`
  included, to `other`) and asks `headless::allow_hint` (section 3.3), so a refused command gets
  `` `git log` in the profile's `allow_execute` `` rather than an agy rule. `fetch` and `other` get
  no hint, and neither do denials taken from the result's `denied_actions` or the stderr notice.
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
- Auth: cached login from an interactive session. If absent, the run fails with `auth_required`.
- `agy` has no documented variable for its configuration directory, so `home` is not available;
  a second account needs a variable the vendor documents, passed with `vars` or `env_from`.
- Terms of use for subscription accounts: see the
  [agent landscape](../research/agent-landscape.md#34-antigravity-cli-agy).

### 5.3 Grok Build (and Cursor)

Evidence: ✅ vendor documentation (docs.grok.com, 2026-12-07); ⚠️ for the JSON result, whose fields
come from a community guide.

```text
grok -p <prompt> --output-format json --no-auto-update --cwd <cwd> \
  (--permission-mode dontAsk --allow Read --allow Grep [--allow Edit] [--sandbox read-only|workspace] \
   | --always-approve [--sandbox off]) \
  [--model <id>] [--effort <level>] (--session-id <new uuid> | --resume <id>)
grok agent stdio                                             # preset `grok-acp`
```

- **Cursor became Grok Build on 2026-11-30.** Grok Build's unified CLI (version 2) keeps Grok's
  terminal interface and runs Cursor's agent harness, and an update points `grok`,
  `cursor-agent` and `agent` at the same program (`grok --version` prints, for example,
  `grok 2.0.5 (…) [unified]`). The `cursor-cli` adapter notices this and reports Cursor's CLI as
  not installed, with a hint to use the `grok` profile or `cursor-agent update --channel cursor`.
- **Tiers never rely on Grok's default permission mode.** `dontAsk` silently denies every tool
  call that no allow rule names; the lower tiers allow the read tools, and `workspace-write` adds
  `Edit`. Shell commands are not allowed below `full-access`. On macOS (Seatbelt) and Linux
  (Landlock) the lower tiers also run in Grok's own sandbox profile; Windows has no Grok sandbox,
  so `workspace-write` is refused there. `--always-approve`, `--yolo`,
  `--dangerously-skip-permissions`, `--permission-mode`, `--sandbox` and `--allow` are refused in a
  profile's `args`; `--deny` only narrows and is allowed.
- **Own rules.** Grok adds the allow rules of its `config.toml`, the answers it saved and Claude
  Code's rules to the ones Hufu passes; `probe` warns about them (section 3.4).
- **Sessions.** Hufu names each new session with `--session-id <uuid>`, so a follow-up can
  `--resume` it even when the result does not carry `sessionId`.
- **Output.** `--output-format json` prints one object at the end, read for `text`, `sessionId`,
  `stopReason`, an optional `usage` and an `error`. No tool events stream while the job runs, and
  denials are not reported. `streaming-json` exists, but its events are not documented yet.
- **Effort.** `--effort` takes `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`; Hufu's
  `off` is `none`. Each model accepts only the levels it advertises: Grok 4.7 has `low` to `xhigh`
  and defaults to `high`.
- Models: `hufu models` runs `grok models`. The plan decides which third-party models (Claude,
  GPT, Gemini) are available.
- MCP servers cannot be attached per run; Grok reads them from its `config.toml` (where
  `hufu setup --agent grok` registers Hufu) and also from Claude Code's and Cursor's files.
- `--no-auto-update` keeps a job from updating Grok in the background.
- Account: `home` becomes `GROK_HOME`. Auth: `XAI_API_KEY` if passed through, or a saved
  `grok login`.
- ACP: `grok agent stdio` (preset `grok-acp`), with the auth methods `xai.api_key` and
  `cached_token`; Hufu tries them in that order when the session needs a login.

#### Cursor's own CLI (`cursor-cli`)

Evidence: ✅ vendor documentation as of 2026-11-20; Cursor's CLI pages now redirect to Grok Build's.

```text
cursor-agent -p --output-format stream-json --workspace <cwd> --trust [--mode plan | --force] \
  [--model <id>] [--resume <chatId>] <prompt>
```

- **The program is `cursor-agent`.** Cursor installs the same binary as `agent` too, but other
  CLIs (the Grok CLI) also install an `agent`. Without a `command` in the profile, Hufu runs
  `cursor-agent` when it is on PATH and otherwise `agent`, and `probe` reports an `agent` whose
  `--version` names another CLI as not installed.
- Both surfaces work: the headless CLI (preset `cursor`), and ACP (`cursor-agent acp`, preset
  `cursor-acp`) when permission answers per action are wanted.
- `workspace-write` is refused when Cursor's `cli-config.json` sets `approvalMode: unrestricted`,
  which makes print mode run everything as `--force` does. Entries of `permissions.allow` in the
  same file that go beyond the tier are a warning of `probe` (section 3.4).
- Stream events: `system`, `user`, `assistant`, `tool_call`, `result`. Thinking is not emitted.
  The `result` event's `usage` (with `reasoningTokens`) is reported.
- Structured output is by instruction. Models: `hufu models` runs `cursor-agent models`.
- Account: `home` becomes `CURSOR_CONFIG_DIR`. Auth: `CURSOR_API_KEY` if passed through, or a saved
  `cursor-agent login`.

### 5.4 Kimi Code

Evidence: ✅ vendor documentation.

```text
kimi -p <prompt> --output-format stream-json [-m <model>]      # preset `kimi`, full-access only
kimi acp                                                       # preset `kimi-acp`
```

- Print mode always approves, so it supports only `full-access`. ACP is the way to lower tiers.
- Over ACP, what `[[permission.rules]]` or `default_permission_mode` in Kimi's `config.toml` allow
  is done without asking Hufu; `probe` warns about it once the profile is marked verified (section
  3.4).
- Effort is set through `KIMI_MODEL_THINKING_EFFORT`, which Kimi reads only for a model defined by
  `KIMI_MODEL_NAME`. A profile that does not define its model that way offers no effort levels:
  Kimi takes the level from `[thinking] effort` in its `config.toml`.
- The stream ends with a `session.resume_hint` line carrying the session id; a follow-up runs
  `kimi -S <id> -p ...`. Exit code `4` (session held by another process) fails the job with a
  clear message.
- Print mode reads MCP servers only from its own settings file; over ACP Hufu attaches them.
- Models: `hufu models` reads the `[models."<alias>"]` tables and `default_model` of Kimi's
  `config.toml`, with each model's `support_efforts`.
- `kimi acp` not logged in answers `AUTH_REQUIRED` (`-32000`), mapped to `auth_required` with the
  hint `kimi login`.
- Account: `home` becomes `KIMI_CODE_HOME`.

### 5.5 pi

Evidence: ✅ vendor documentation.

```text
pi --mode json [--tools read --no-mcp] [--provider <name>] [--model <id>] [--thinking <level>] \
  [--session <id>] <prompt>
```

- pi is Hufu's route to open-API models. A profile names a provider and a model; the API key
  reaches pi through an environment variable the profile lists in `env` or renames with `env_from`.
  `hufu doctor` knows the usual variable of each common provider and says when it is not set.
- `full-access` is unrestricted; pi's own advice is to run it in a container. `read-only` limits pi
  to its `read` tool.
- pi has no permission rules, so `probe` has no warning (section 3.4). At `read-only` the extensions
  the user installed still load and run their own code, and one that registers a tool named `read`
  takes that tool's place; a capability note says so.
- Non-interactive modes show no project trust prompt.
- `--thinking` with a level the model lacks is clamped by pi to one it has.
- Models: `hufu models` runs `pi --list-models <provider>`.
- Resume: `--session <id>`. Account: `home` becomes `PI_CODING_AGENT_DIR`.
- Messages while it works: pi runs in RPC mode (`--mode rpc`) instead of `--mode json`, with the
  same flags. The prompt is a `prompt` command on stdin, followed by `get_state` for the session
  id; the events are those of JSON mode. A `steer` message is a `prompt` with
  `streamingBehavior: steer`: pi queues it while it streams and reads it after its current tool
  calls, and starts a run with it when it has just gone idle (the response says `started`, which
  makes it the next turn). pi's own `steer` command is not used, because sent to an idle pi it
  waits for a prompt that never comes. An `interrupt` is `abort`, answered once pi is idle, then a
  new `prompt`; queued messages become a new `prompt` (with `streamingBehavior: followUp`, so that
  it waits if pi is still at work). A prompt pi refuses goes back to the mailbox and is tried again
  a second later. pi is done when it
  reports `agent_settled`, or, for a pi without that event, when `get_state` after `agent_end`
  says it is neither streaming nor holding messages. Then stdin is closed and pi shuts down. The
  error event of the aborted stream is not counted as a failure.
- pi itself requires Node.js ≥ 22.19. Hufu does not.

### 5.6 Claude Code

Evidence: ✅ vendor documentation and `claude --help` (2.1.328).

```text
claude -p --output-format stream-json --verbose [--input-format stream-json] [--add-dir <dir>]... \
  [--allowedTools Bash(<command>) Bash(<command> *) ...] \
  (--permission-mode <plan|acceptEdits> --permission-prompts none | --dangerously-skip-permissions) \
  [--model <alias or id>] [--effort <level>] [--resume <id>] [--json-schema <schema>] [--mcp-config <json>]
```

- `--permission-prompts none` needs Claude Code 2.1.259 or later; it makes a call that would need
  approval a denial instead of a prompt, whatever mode a print-mode run would otherwise start in.
- **Allowed commands.** The adapter declares `command_rules` and `extra_dirs` (section 3.3). Below
  `full-access` each of the run's allowed commands becomes two `--allowedTools` rules:
  `Bash(<command>)` for the bare command and `Bash(<command> *)` with arguments, where the space
  keeps `lsof` out of `ls`. Claude Code checks each part of a compound command on its own.
  `add_dirs` become `--add-dir <dir>`. Both options take several values, so the tier's option
  comes right after them and ends the list. `--allowedTools`, `--allowed-tools`, `--add-dir` and
  `--settings` are refused in `args`.
- A refused call does not end the turn: Claude Code goes on without it. Each entry of the result's
  `permission_denials` gets its `allow` hint from the call's `command`, `file_path`,
  `notebook_path` or `path`.
- **Probe warnings** (section 3.4) come only from `permissions.allow` of `settings.json` in the
  profile's `home`, otherwise in `~/.claude`.
- Models: an alias (`best`, `fable`, `opus`, `sonnet`, `haiku`, `opus[1m]`, `sonnet[1m]`,
  `opusplan`) or a full id. `fable` is Fable 5.2 (`claude-fable-5-2`, default effort `medium`) and
  `best` is now the same as `opus`. Claude Code cannot list models, so `hufu models` shows Hufu's
  copy of its model configuration page (checked 2026-12-07).
- Since 2.1.333 `stream-json` carries `keep_alive` lines while background work finishes; the
  adapter ignores them.

- The prompt goes to stdin as the first streamed user message (`--input-format stream-json`), with
  `session_id: "default"` as the Agent SDK sends it, and stdin stays open. A `steer` message is written as another user message at once; Claude Code
  reads it when its current tool calls finish, or answers it in a turn of its own if the turn ends
  first. Each user message carries a `uuid`, and each `result` lists the ones it answered in
  `user_message_uuids`, so the adapter knows when nothing is outstanding. An `interrupt` is an
  `interrupt` control request; the stopped turn ends with an `error_during_execution` result,
  which is not a failure, and the messages follow it. When a turn ends with nothing outstanding and
  nothing waiting, stdin is closed and Claude Code exits. In streamed mode `usage` is per turn and
  is added up, while `total_cost_usd` is a running total, so the latest is taken. With
  `live_input: false` the prompt is written to stdin as before and stdin is closed.
- Present so that Claude Code can be an executor, or the advisor of a mission, under any caller.
- Login is checked with `claude auth status`. Account: `home` becomes `CLAUDE_CONFIG_DIR`. Auth:
  saved login, or `ANTHROPIC_API_KEY` if the profile passes it through.
- Denials come from the result event; usage and cost are reported.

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
   capabilities, so the agent uses its own tools.
3. `authenticate` up front with the method named by the profile's `auth_method`, if any.
   Otherwise, when opening the session answers "authentication required", try the agent's
   non-interactive methods in the order it lists them until one is accepted. Hufu never performs
   an interactive login; an agent that needs one fails with `auth_required`.
4. `session/new` with the workspace as `cwd` and any MCP servers Hufu attaches, or `session/load`
   / `session/resume` for a follow-up, depending on what the agent advertises.
5. Read `configOptions`. Set the option of category `model` and the option of category
   `thought_level` with `session/set_config_option` when the task asks for them. An option without
   a category is matched by its id (`model`; `thinking`, `effort`, `reasoning_effort` or
   `reasoning` for the thought level). Where the agent advertises a plan-like mode, select it for
   `read-only` as a second control.
6. `session/prompt`. Translate `session/update` notifications into normalized events; chunks of the
   answer are joined into the final message.
7. Answer every `session/request_permission` from the tier policy in [section 3.1](#31-mapping).
   An `execute` request is matched against the run's allowed commands with
   `headless::command_allowed` ([section 3.3](#33-headless-runs-below-full-access)), at both lower
   tiers. A rejection is recorded as a denied action with its `allow` hint.
8. Map `stopReason`: `end_turn` is completed; `cancelled` is cancelled; `refusal`, `max_tokens` and
   `max_turn_requests` are failed with the reason recorded. Usage is the sum of the `usage` each
   `session/prompt` result carries (end-turn usage: `totalTokens`, `inputTokens`, `outputTokens`,
   `thoughtTokens`, `cachedReadTokens`). A `usage_update` gives only the session's running cost
   (`cost.amount`): its `used` and `size` say how full the context window is, not what was spent.
9. On cancel: send `session/cancel`, give the agent the grace period, then stop the process tree.
10. Messages while it works: ACP v1 has no input during a prompt, so the client sends
    `session/cancel` (at once for an `interrupt`, once no tool call is open for a `steer` message)
    and, when the prompt ends as `cancelled`, prompts the same session again with the messages, in
    the same process. Queued messages are the next prompt after `end_turn`.

**Before marking a profile `verified`**, check the agent's own settings as well as its requests. An
action that its own rules or its own mode allow never becomes a `session/request_permission`, so
step 7 does not apply to it. `probe` knows the files of `agy`, `grok` and `kimi` and warns about
them (section 3.4); for any other agent the check is the user's. Goose and OpenCode approve nearly
everything by default, and Qwen Code starts in a mode that approves by itself in a trusted folder
(not tried on a running agent).

`hufu models` runs steps 1 to 4 without a prompt and lists the values of the `model` option (or the
older `models` field of the `session/new` answer) and of the `thought_level` option, then ends the
agent. An option of the `speed` category (stable since 2026-11-26: a fast-mode switch or speed
selector) is named in the listing's notes; Hufu does not change it.

Agents expected to work through this profile with no adapter code: Gemini CLI, OpenCode, Goose,
Qwen Code, Grok Build (`grok agent stdio`), Cursor, Kimi Code, Antigravity (`agy acp`), pi (through `pi-acp`), Codex (through
`codex-acp`), Claude (through `claude-agent-acp`). Antigravity (`agy acp` 1.5.26) has run against
this client on the maintainer's Mac, including messages while it works.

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
