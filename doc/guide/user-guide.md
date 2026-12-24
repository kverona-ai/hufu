# Hufu User Guide

| | |
|---|---|
| **Status** | Describes Hufu 1.5 as implemented. The examples in it are checked by the test suite where they are files under `doc/examples/` |
| **Last updated** | 2026-12-24. What changed in each version is in the [release notes](../releases/) |
| **Related** | [Agent install guide](agent-install.md), [Deployment](../deployment/deployment.md), [Technical design](../technical/technical-design.md), [Adapter contract](../technical/adapter-contract.md) |

Everything you can do with Hufu, from the first command to missions and computer use.
For why it works this way, see the [architecture](../architecture/architecture.md); for how it is
built, the [technical design](../technical/technical-design.md).

- [1. Install and set up](#1-install-and-set-up)
- [2. The ideas in one minute](#2-the-ideas-in-one-minute)
- [3. Jobs](#3-jobs) ([reading the result](#reading-the-result), [bringing the work back](#bringing-worktree-work-back),
  [talking to a running job](#talking-to-a-running-job), [images](#images-with-a-task),
  [answering its questions](#answering-a-jobs-questions), [freeing disk space](#freeing-disk-space))
- [4. Agents, accounts and pools](#4-agents-accounts-and-pools)
- [5. Permissions and effort](#5-permissions-and-effort) (and the [model](#model-and-effort))
- [6. Acceptance checks](#6-acceptance-checks)
- [7. Missions](#7-missions)
- [8. Computer use](#8-computer-use)
- [9. Using Hufu from another agent (MCP)](#9-using-hufu-from-another-agent-mcp) ([the Hufu skill](#the-hufu-skill),
  [what to say](#what-to-say-and-the-call-it-becomes))
- [10. The daemon](#10-the-daemon)
- [11. Configuration reference](#11-configuration-reference)
- [12. Task files](#12-task-files)
- [13. Exit codes and JSON output](#13-exit-codes-and-json-output)
- [14. Where things are stored](#14-where-things-are-stored)
- [15. Troubleshooting](#15-troubleshooting)
- [16. Known limits](#16-known-limits)

## 1. Install and set up

The usual way is to let the coding agent you already use do it: give it the
[agent install guide](agent-install.md) and it installs, sets up and checks Hufu, then tells you
what is left for you (normally a login and a restart of the agent). The same steps by hand:

```bash
# macOS and Linux
curl -fsSL https://raw.githubusercontent.com/kverona-ai/hufu/main/src/install/install.sh | sh
```

```powershell
# Windows
irm https://raw.githubusercontent.com/kverona-ai/hufu/main/src/install/install.ps1 | iex
```

Then one command sets everything up:

```console
$ hufu up
```

`hufu up` does four things, and each of them is also a command of its own:

| Step | Command | What it does |
|---|---|---|
| 1 | `hufu init` | Looks for agents on your `PATH` and writes `~/.hufu/config.yaml` naming them, with a default advisor and default executors. An existing file is kept. With no agent found, no file is written |
| 2 | `hufu setup` | Registers Hufu's MCP server with the agents it found, so that each of them can dispatch through Hufu, and installs [the Hufu skill](#the-hufu-skill). Skip with `--no-setup` |
| 3 | `hufu daemon start` | Starts the optional daemon. Skip with `--no-daemon` |
| 4 | `hufu doctor` | Checks installation, logins and configuration, and lists what to do next |

Run `hufu up` again at any time: it changes nothing that is already in place.

`hufu up` asks no questions, and its last line says where you stand:

- **`ready. Try: hufu run -a <profile> ...`** Everything is set up.
- **`hufu: not ready: no supported agent is installed`** (exit code 10). Hufu found no agent to
  hand work to, so it stopped before changing anything: no configuration file, no registration, no
  daemon. The output lists how to install and log in to each supported agent. Install one, then
  run `hufu up` again.
- **`only one agent is in use`**, under "next steps". With a single agent, that agent is both the
  advisor and the only executor: it plans, does and reviews the work by itself. That works, but
  Hufu is built to hand work to other agents. Install a second agent, or add a second account of
  the same one ([section 4](#4-agents-accounts-and-pools)), and name it as an executor:
  `hufu config set roles.executors "[codex, claude]"`.
- **`no agent that could host Hufu was found`**. None of the agents that can call Hufu over MCP is
  installed. The entry to add to any other MCP-capable agent is printed with it.

`hufu doctor` checks the login of a Codex, Claude Code, Antigravity (1.5.28 or later), Cursor or pi
profile by asking the agent itself, with the variables and the `home` a job of that profile gets. So
it can say "not logged in" although the same agent works in your shell: the profile then does not
pass the key on. For Kimi Code, ACP agents and a Grok Build profile without `XAI_API_KEY` only a job
can tell.

`hufu doctor --self-test` goes one step further and runs real jobs against agents that are built
into the binary. It needs no account and no network, and it proves that background jobs, permission
enforcement and cancellation work on your machine.

Other ways to install, and how to uninstall, are in the [deployment guide](../deployment/deployment.md).

### Updating

```console
$ hufu update              # move to the newest release
$ hufu update --check      # only say whether there is a newer one
```

`hufu update` replaces the installed program with the newest release:

1. It reads the release's manifest, `hufu-manifest.json`, to learn the newest version. When that
   is the installed one, it says so and stops.
2. It downloads the archive for this platform and compares its SHA-256 sum with the manifest.
3. It starts the new program once, to make sure that it runs on this machine and is the version
   the release names.
4. It puts the new program in the place of the old one, with a rename.
5. It restarts the daemon if one was running, and runs `hufu doctor` with the new program.

When step 1, 2 or 3 fails, nothing was changed, and the message says so.

| Flag | Meaning |
|---|---|
| `--check` | Report the installed and the newest version. Nothing is downloaded or changed |
| `--version <v>` | Install that release, written `v0.2.0` or `0.2.0`, instead of the newest one. This is also how to go back to an older release |
| `--from-source` | Build with cargo instead of downloading: the main branch, or the tag given with `--version`. Needs Rust 1.89 or newer |
| `--force` | Install even when that version is already installed |

What an update leaves alone:

- **Configuration and job records.** Only the program file changes.
- **Running jobs.** They finish with the program they started with.
- **Agents that have Hufu connected.** Each keeps its old MCP server until that agent is
  restarted. Jobs it submits in the meantime already run with the new program. Restart the agent
  to get new tools.
- **The Hufu skill.** `hufu setup` wrote it, and `hufu update` does not rewrite it. Run `hufu setup`
  (with `--project` for a project's copy) to bring it up to date; `hufu doctor` says when that is due.

When there is no release to download (none is published where Hufu looks, or it has no binary for
this platform), `hufu update` builds from source with cargo instead and says that it does.

The download uses `curl` (or `wget`) and `tar` from your system; Hufu checks the result itself.
Windows has both since Windows 10 version 1803; on an older Windows, run the install script again
instead. On a network that cannot reach GitHub, set `HUFU_DOWNLOAD_BASE` to a URL or a local
directory that holds the files of one release, the manifest and the archives side by side.

`hufu --json update --check` prints `current`, `latest`, `update_available` and `release_found`.
`hufu --json update` prints `updated`, `from`, `to`, `method` (`release` or `source`), the state
of the daemon and the `doctor` report. The exit code is `0` also when there was nothing to do, `1`
when the download or a check failed, and `2` for a version that does not exist. When the update
went in but `hufu doctor` then reports a problem, the document says `"updated": true,
"doctor_ok": false` and the exit code is the one of `hufu doctor`.

## 2. The ideas in one minute

- A **profile** is one agent configured one way: an adapter, perhaps a model, an effort level, an
  account. Presets exist for every supported agent (`codex`, `agy`, `grok`, `claude`, `kimi`,
  `pi`, `kimi-acp`, `agy-acp`, `grok-acp`), so an installed agent works without writing anything.
  Cursor became Grok Build on 2026-11-30, so its agent is `grok`; `cursor` and `cursor-acp` are for
  Cursor's old CLI. Where that is gone and `grok` is installed, a `cursor` profile that sets no
  `home`, `model`, `command`, arguments or variables of its own runs `grok`, with Grok's login,
  models, effort levels and tiers, and the job's `warnings` say so. The result names the adapter
  that ran (`grok-cli`). A session from the old CLI cannot be continued in Grok: `hufu resume` refuses, and
  `hufu send` to such a finished job starts a new session with the task and every message. `cursor-acp` is not
  turned over, because "verified" was said of another program: use `grok-acp`.
- A **pool** is a set of profiles that can stand in for each other, typically several accounts.
- A **task** is what you ask for. Once submitted it is a **job**, which runs in the background and
  is recorded on disk.
- **Roles** say who does what by default: one `advisor` and any number of `executors`. The
  advisor is a profile, or `caller`: the agent or person that starts the mission.
- A **mission** is a goal the advisor breaks into tasks, hands to executors and reviews.
- A **tally check** decides whether finished work is accepted.

## 3. Jobs

```console
$ hufu run -a codex "Explain what src/auth/refresh.ts does"
j_7k2m9x4qpd
```

`hufu run` returns at once with a job id. The job keeps running if you close the terminal.

| Command | What it does |
|---|---|
| `hufu run [options] "<prompt>"` | Start a job. `-` reads the prompt from stdin, `--prompt-file` from a file, `-f` takes a [task file](#12-task-files) |
| `hufu status [job]` | One job, or the active jobs plus the most recent ones. `--all`, `--state <s>`, `--mission <id>`, `--limit <n>` |
| `hufu wait <job>...` | Block until the jobs have ended. `--timeout 10m` gives up waiting (the jobs go on), `--any` returns on the first one to end (one that had already ended counts) |
| `hufu result <job>` | The final message, changed files, denied actions, check outcomes, usage. A final message longer than `defaults.result_chars` keeps its start (a quarter) and its end (three quarters), where agents put their conclusion; `--full` prints all of it |
| `hufu logs <job>` | Normalized events. `-f` prints each event as it happens and exits when the job ends, `--raw` prints the agent's own output, `--raw --stderr` its stderr |
| `hufu cancel <job>...` | Stop the agent and everything it started. `--force` skips the grace period |
| `hufu send <job> "<message>"` | Tell a job something while it works, the way you type into Claude Code while it works. `--interrupt` stops the agent first (Esc), `--queue` waits for its turn to end, `-w` waits for the result. See [Talking to a running job](#talking-to-a-running-job) |
| `hufu resume <job> "<prompt>"` | A follow-up in the same agent session, as a new job. It keeps the workspace, the tier and the checks of the first job. `--fork` goes on in a copy of the session, see [Trying two ways from one session](#trying-two-ways-from-one-session) |
| `hufu approve <job>` | Answer the question a job waits with: allow that one action, or refuse it with `--deny --reason "..."`. See [Answering a job's questions](#answering-a-jobs-questions) |
| `hufu prune` | Free disk space: old worktrees and records of finished work, see [Freeing disk space](#freeing-disk-space). `--worktrees-older-than 7d`, `--raw-older-than 1d`, `--older-than 30d`, `--keep 100`, `--worktrees`, `--dry-run` |

The most used options of `hufu run`:

| Option | Meaning |
|---|---|
| `-a, --agent <name>` | A profile or a pool. Default: the first of `roles.executors` |
| `-p, --permission <tier>` | `read-only` (default), `workspace-write`, `full-access` |
| `-e, --effort <level>` | `default`, `off`, `low`, `medium`, `high`, `xhigh`, `max`, or `native:<value>`. See [Model and effort](#model-and-effort) |
| `-m, --model <id>` | A model id, passed to the agent as it is. Default: the profile's model |
| `-C, --cwd <dir>` | The workspace. Default: the current directory |
| `--add-dir <dir>` | Another directory the agent may use under its tier, for example a sibling repository it has to read. Repeatable. For Antigravity, Claude Code, Codex, Kimi Code, ACP agents that support it and adapter programs that declare `extra_dirs`; other profiles refuse the task |
| `--image <file>` | An image the agent sees with the prompt, such as a screenshot or a design. Repeatable. See [Images with a task](#images-with-a-task) |
| `--no-own-mcp` | Run without the MCP servers of the agent's own configuration. See [Without the agent's own MCP servers](#without-the-agents-own-mcp-servers) |
| `--approvals ask` | Ask you about an action the tier does not cover, instead of refusing it. See [Answering a job's questions](#answering-a-jobs-questions) |
| `-t, --timeout <d>`, `--inactivity-timeout <d>` | Limits such as `30m`, `2h`. Defaults: 30 minutes, and 10 minutes of silence |
| `--isolation worktree` | Run in a git worktree of its own, on branch `hufu/<job>` |
| `--accept "<command>"`, `--allow-path <glob>`, `--deny-path <glob>`, `--strict` | [Acceptance checks](#6-acceptance-checks) |
| `--schema <file>` | A JSON Schema the final answer must match; the parsed answer is in the result |
| `--depends-on <job>` | Start only after that job has succeeded |
| `--retry <n>` | Total attempts for retryable failures (rate limits by default) |
| `--computer-use <apps>` | Grant desktop control of these applications, see [computer use](#8-computer-use) |
| `-w, --wait`, `--follow`, `--wait-timeout <d>` | Wait for the result, print events meanwhile |
| `--dry-run` | Validate and print the exact command line that would run. Nothing is started |

`--dry-run` is the quickest way to see what Hufu will really do with an agent:

```console
$ hufu run -a codex -p workspace-write -e high --dry-run "do it"
would run profile `codex` (adapter codex-cli) at workspace-write in /work/app

codex exec --cd /work/app --sandbox workspace-write -c model_reasoning_effort="high" --json ...
(the prompt is sent on stdin)
```

A job is in one of these **states**: `queued`, `starting`, `running`, then one of `succeeded`,
`failed`, `cancelled`, `timed_out`, `lost`. A finished job also has a **verdict**: `unchecked`,
`accepted` or `rejected`. A failed job carries a **reason** such as `auth_required`,
`agent_unavailable`, `rate_limited`, `agent_error`, `empty_output`, `invalid_output`,
`tier_violated`, `dependency_failed` or `runner_died`; [Reading the result](#reading-the-result)
says what to do about each.

### Reading the result

`hufu result <job>`, or `hufu_result` from an agent, gives the whole outcome of a finished job:

```jsonc
// hufu_result
{ "job": "j_7k2m9x4qpd" }

// the answer, shortened
{
  "state": "succeeded",
  "verdict": "rejected",
  "agent": { "profile": "codex", "adapter": "codex-cli", "effort": "high", "permission": "workspace-write" },
  "final_message": "The refresh is shared now. ...",
  "changes": { "files": ["src/auth/refresh.ts"], "branch": "hufu/j_7k2m9x4qpd",
               "base": "4ac53b2...", "worktree": "/home/you/.hufu/worktrees/j_7k2m9x4qpd" },
  "tally": [ { "check": "command", "description": "npm test -- auth", "passed": false, "detail": "exit 1: ..." } ],
  "denied_actions": [], "warnings": []
}
```

Read it in this order:

| Field | The question it answers |
|---|---|
| `state` | Did the run finish? |
| `verdict` | Did the work pass its checks? `unchecked` means that there were none. A job can succeed and still be `rejected`, as above; `tally` names the check that failed |
| `denied_actions`, `tool_failures`, `warnings` | What could the agent not do? With entries here the work is often incomplete, whatever the final message says |
| `changes` | Which files changed, and on which branch? |
| `final_message` | What does the agent say about it? |
| `agent`, `usage`, `turns` | Which profile, model and effort really ran, and what did it take? |

When a job failed, `reason` says why and `detail` says more:

| `reason` | What happened | What to do |
|---|---|---|
| `auth_required` | The agent is not logged in | Log in with the command `hufu doctor` names |
| `agent_unavailable` | Its program is not installed | Install it, or name another profile |
| `rate_limited` | The account's limit is used up | `hufu usage` says when it resets. A pool goes on to its next member by itself |
| `permission_denied` | The agent stopped at an action its tier does not cover | `allow` in `denied_actions` says what would let it through |
| `tier_violated` | A `read-only` job changed files | Look at `changes`; run it again at `workspace-write` if it was meant to write |
| `invalid_output` | The answer does not match the output schema | Send the job a message that says what is wrong |
| `agent_error`, `empty_output`, `protocol_error` | The agent failed, or ended without an answer | `hufu logs <job>`, then `hufu logs <job> --raw --stderr` |
| `refusal`, `max_tokens`, `max_turn_requests` | The model declined, or ran into a limit of its own | Word the task differently, or make it smaller |
| `timeout`, `inactivity_timeout` | It ran, or was silent, for too long | Send it a message to go on, or run it again with a longer `--timeout` |
| `dependency_failed` | A job it depends on did not succeed | Mend that one first |
| `workspace_error` | The directory or the worktree could not be used | `detail` names the cause |
| `runner_died` | The runner process ended, for example at a reboot | Send it a message, or run it again |

Work that is not good enough does not need a new job: `hufu send <job> "..."` (`hufu_send`)
goes on in the same session and workspace, with the same checks.

### Bringing worktree work back

A job with `isolation: worktree` works on a branch of its own, `hufu/<job>`, in a separate checkout.
Your own working tree is not touched. The branch starts at your last **commit**, so changes you have
not committed, and files git ignores (`node_modules`, `.env`), are not in that checkout.

When the job ends, everything it changed is committed on the branch. Ask your agent: "Show me what
the Codex job changed, and merge it if the tests pass." Or by hand:

```console
$ hufu result j_7k2m9x4qpd                       # names the branch and the files
$ git diff HEAD...hufu/j_7k2m9x4qpd              # what it changed
$ git merge hufu/j_7k2m9x4qpd                    # take it
```

Hufu merges nothing by itself. The worktree goes after 30 days without use; the branch stays as long
as it holds work ([Freeing disk space](#freeing-disk-space)).

### Talking to a running job

A job does not have to be right the first time. While it runs, `hufu send` (or `hufu_send` from an
agent) gives the agent a message in the same job, the way you type into Claude Code while it
works, instead of starting another job that would have to learn everything again:

```console
$ hufu send j_7k2m9x4qpd "use the blue theme"                    # steer, the default
$ hufu send --interrupt j_7k2m9x4qpd "stop, read the docs first"  # like Esc, then typing
$ hufu send --queue j_7k2m9x4qpd "after that, update the changelog"
```

| Mode | What happens |
|---|---|
| `steer` (default) | The agent gets the message as soon as its current tool calls finish, within its turn. When the turn ends first, the message starts the next turn |
| `interrupt` | The agent stops now and gets the message. Its session and the work in its files stay |
| `queue` | The message waits until the agent finishes its turn, then starts the next one |

The answer says what became of the message: `status` is `sent`, or `continued` with the id of a new
job in `continued_as`, and `how` says in one sentence how this agent will get it. Each message is
recorded as `requester.message` events (`received`, `delivered` with `via`, or `undelivered`), each
new turn as a `turn` event, and the result counts the turns in `turns`.

How the message reaches the agent depends on what the agent can do:

| Agent | Delivery |
|---|---|
| Claude Code (`claude-cli`) | Claude Code runs with streamed input (`--input-format stream-json`). A steer message is written to it at once and Claude reads it when its tool calls finish; an interrupt is Claude Code's own `interrupt` request, then the message. One process for the whole job |
| pi (`pi`) | pi runs in RPC mode: a prompt that steers for a steer message (pi reads it after its current tool calls), `abort` and then a new prompt for an interrupt, a new prompt for a queued one. One process |
| Codex through its app server (`codex-app`) | `turn/steer` adds the message to the running turn, `turn/interrupt` stops it, `turn/start` begins the next. One process, one thread |
| ACP agents (`acp`) | ACP v1 cannot add input to a running prompt, so Hufu cancels the prompt (`session/cancel`), at once for an interrupt and after the current tool calls for a steer message, and prompts the session again with the message. An agent with the steering extension, as Kimi Code has since 2.11.0 (`kimi-acp`), takes a steer message into the running turn instead. One process. Antigravity (`agy-acp`) then also stops the subagents and background commands of that session |
| Codex (`codex-cli`), Antigravity, Grok Build, Cursor's old CLI | These run one prompt per process. Hufu stops the agent after its current tool call (at once for an interrupt) the way Ctrl-C does, and continues its session with the message |
| Kimi Code (`kimi-cli`) | Kimi's print mode cannot continue a session it was stopped in. A steer or queued message waits for the turn to end; an interrupt starts the agent again with the task and every message so far. The files it changed stay |

Whatever the agent, one that cannot take input while it works (`live_input: false` under its
capabilities in `hufu agents`) is started again in its session for each message, stopped first or
after its turn as the table says: the start costs a few seconds and the conversation is read again. Send one message with everything
rather than several in a row.

To run an agent that can take input while it works one prompt at a time instead, set
`live_input: false` on its profile (`hufu config set profiles.claude.live_input false`); messages
then reach it the way they reach `codex-cli`.

What a message never changes: the agent, the model, the effort, the tier, the workspace, the
acceptance checks and the output schema. For any of those, start a new job.

**The lifecycle of a job you talk to.**

- A message to a job that is still queued becomes part of its prompt.
- A job never waits for messages. When the agent finishes a turn and nothing waits, the job closes
  its inbox and ends. A message that arrives at that very moment is either taken into one more
  turn or handed back to the sender, whose `hufu send` then continues the job in a new one; it is
  never accepted and dropped.
- A message to a job that has ended starts a continuation: a new job in the same session and
  workspace, which waits for the ended job to be fully finished first. If the worktree was
  removed in the meantime, it is brought back from the job's branch. A continuation of a job
  without a resumable session starts again with the task and every message so far.
- The job's `timeout` covers all of its turns together; `inactivity_timeout` applies per turn. A
  job takes up to 50 messages of up to 64 KiB each.
- An interrupt never overrides a cancel or a timeout: `hufu cancel` and the time limits always win.
  Before a new turn starts, the previous agent process and everything it started have exited.
- When the job ends with a message the agent never took (the job failed, was cancelled or ran
  out of time, perhaps while the message waited behind a turn that failed), the message is
  reported as `undelivered`, and a warning in the result says when it was sent and how the job
  ended, for example:

  ```text
  message <id>, sent <time>, was not delivered: the job ended (failed) before the agent took it; send it again to continue the session in a new job
  ```
- If the runner dies, the job is `lost` and its inbox closes. A job the daemon retries gets its
  inbox back, with every message folded into its prompt.

### Images with a task

A task can carry images: the screenshot of a bug, a design to build, a chart to read. In your agent:
"Give Codex this screenshot and have it fix the overlap in the header."

```jsonc
// hufu_submit
{ "agent": "codex", "permission": "workspace-write", "cwd": "/work/app",
  "prompt": "The header overlaps the logo, see the screenshot. Fix it.",
  "images": ["/work/shots/header.png"] }
```

```console
$ hufu run -a codex -p workspace-write --image shots/header.png "The header overlaps the logo. Fix it."
```

PNG, JPEG, GIF and WebP files, up to 20 per task and 10 MiB each. Relative paths are resolved like
`cwd`. The files are read when the job starts, so leave them where they are until then. The agents
that take images are Codex, Claude Code, Grok Build, pi, ACP agents that support it and adapter
programs that declare it (`images: true` under the capabilities in `hufu agents --json`). A task with images for any other profile is
refused, and a pool leaves that member out. Images belong to the first prompt; a follow-up in the
same session still knows them.

### Trying two ways from one session

`hufu resume` goes on in the session of a finished job. With `--fork` (`"fork": true` on
`hufu_resume`) the follow-up gets a copy of that session, and the session itself stays as it is, so
you can go on from the same point more than once: "Take the analysis of j_7k2m9x4qpd and try it once
with a cache and once without."

```jsonc
// hufu_resume, twice
{ "job": "j_7k2m9x4qpd", "prompt": "Solve it with a cache", "fork": true }
{ "job": "j_7k2m9x4qpd", "prompt": "Solve it without a cache", "fork": true }
```

Only the conversation is copied. Both follow-ups work in the first job's workspace, so let them
write one after the other. Codex, Claude Code, Grok Build, pi and ACP agents that support it can do
this (`fork: true` under the capabilities).

### Answering a job's questions

By default nobody is asked anything while a job runs: an action the tier does not cover is refused,
and the agent goes on without it. With `approvals: ask` such an action waits for you instead. "Let
Claude Code fix the build, and ask me before it does anything beyond the workspace":

```jsonc
// hufu_submit
{ "agent": "claude", "permission": "workspace-write", "approvals": "ask", "prompt": "Fix the build" }

// hufu_wait returns early, with the question
{ "jobs": [ { "job": "j_7k2m9x4qpd", "state": "running",
    "ask": { "tool": "Bash", "kind": "execute", "detail": "npm install left-pad",
             "why": "the job's tier does not cover it", "expires_at": "2026-12-24T10:20:00Z" /* , ... */ } } ] }

// hufu_approve: this one action, yes or no
{ "job": "j_7k2m9x4qpd", "allow": false, "reason": "no new dependencies" }
```

```console
$ hufu run -a claude -p workspace-write --approvals ask --wait "Fix the build"
# prints the question and exits with code 9
$ hufu approve j_7k2m9x4qpd                                  # allow it
$ hufu approve j_7k2m9x4qpd --deny --reason "no new dependencies"
$ hufu wait j_7k2m9x4qpd
```

- An answer holds for that one action. The next one is a new question.
- Without an answer within `defaults.approval_timeout` (10 minutes) the action is refused and the
  agent goes on. The job's `timeout` runs on while it waits; `inactivity_timeout` does not.
- Cancelling the job, or a message with `--interrupt`, ends the question with a refusal.
- At `read-only` you are not asked about edits, because a read-only job that changed files fails
  whoever allowed them. At `full-access` there is nothing to ask.
- It works with agents that ask and wait: Claude Code, Codex through its app server (`codex-app`)
  and ACP agents (`asks: true` under the capabilities). Others are refused with `approvals: ask`.
- `approvals: ask` on a profile makes it the default for its jobs. Missions and computer-use steps
  never ask, since nobody follows their single jobs.

### Without the agent's own MCP servers

An agent starts the MCP servers of its own configuration for every job, also those the task has no
use for, and each costs time and context. `"own_mcp": false` on `hufu_submit` (`--no-own-mcp`,
`own_mcp: false` in a task file or on a profile) leaves them out for that job. Your configuration
stays as it is, and servers Hufu attaches itself still work. Claude Code, Codex, pi and adapter
programs that declare it can do this (`own_mcp_off: true` under the capabilities); for others the
task is refused. For Codex it covers the servers of your own `config.toml`; when a project's
`.codex/config.toml` sets more, the job says so.

### Freeing disk space

Jobs and missions with `isolation: worktree` leave a git worktree under `~/.hufu/worktrees`, a full
checkout of the repository; their records and logs are under `~/.hufu/jobs` and
`~/.hufu/missions`. Hufu cleans these up by itself, and you or your agent can clean up at any time.

**From your agent.** "How much disk is Hufu using? Clean up the worktrees nobody has touched for a
week."

```jsonc
// hufu_prune, first as a dry run
{ "worktrees_older_than": "7d", "dry_run": true }
// then, once you agree, for real
{ "worktrees_older_than": "7d" }
```

The answer lists the worktrees, jobs and missions removed (or that would be), `freed_bytes`, and
`disk`: what Hufu uses now, split into worktrees, jobs (with `raw_bytes`, the agents' raw output, within them), missions and the rest. `last_automatic`
says when the automatic cleanup last ran, how long it took and what it removed. `"worktrees_older_than": "0s"`
takes every worktree of finished work.

**From the command line.**

```console
$ hufu prune --dry-run                        # what would go, and what Hufu uses on disk
$ hufu prune                                  # apply retention now
$ hufu prune --worktrees-older-than 0s        # every worktree of finished work, now
$ hufu prune --raw-older-than 0s              # the agents' raw output of finished jobs, now
$ hufu prune --older-than 7d --worktrees      # records older than a week, with their worktrees
```

**On its own.** Once an hour Hufu applies `retention`: worktrees no job has used for
`retention.worktree_max_age` (30 days) are removed, and so are records of finished jobs and
missions older than `retention.max_age` (30 days), beyond `retention.max_jobs` (2000). An agent's
untouched output, which is most of what a job takes on disk, goes after `retention.raw_max_age` (7
days); the job's events and result stay. The daemon
does this; without a daemon, the runner of a job does it when its job ends.

What is safe:

- A job that has not ended, and a mission that has not ended (paused ones included), is never
  touched, nor is the worktree it works in. That includes a worktree a follow-up job went on in.
- A worktree's age is the time since a job last finished in it, so a follow-up keeps it young.
- The branch `hufu/<id>` stays whenever it holds work, so `git merge hufu/<id>` still works
  afterwards. Changes left uncommitted in a worktree, for example edited by hand, are committed to
  its branch before the worktree is removed. A branch with no commit of its own (every commit on it
  is on another branch too) is deleted together with its worktree.
- A job keeps its record while its worktree stays, so that every worktree can be traced to the
  job that made it. `--worktrees` removes both together.
- Worktrees whose record is gone, and record directories left half-written by a crash, are
  removed too.

Work that nobody can finish any more is ended, so that it is not kept forever: a queued job whose
runner is gone, and a mission that is paused or whose driver has stopped, untouched for longer than
`retention.max_age`, end as `abandoned`. Their records then stay one more `retention.max_age`
before they go like any other.

The daemon writes a dated line to `run/daemon.log` for each thing it does: when it starts and stops,
each queued job it starts and how long that job waited, each lost job it queues again, and each
cleanup with how long it took and what it removed. That is where to look when a queued job seems to
start late. Hufu's own files are capped too: `run/daemon.log` is moved to `run/daemon.log.1` when the daemon
starts and the log is over 5 MiB, and a job keeps at most 64 MiB of an agent's raw output in
`raw/` (set `HUFU_RAW_LOG_LIMIT` in bytes to change it); `events.ndjson` keeps every event.
Leftovers of `hufu doctor --self-test` and of `hufu update` older than a day, round-robin state
of pools that no longer exist, and what a killed daemon or runner left in `run/` are removed by the
same cleanup. The full list of what Hufu writes
and when each file goes is in [storage](../technical/storage.md).

`hufu config set retention.worktree_max_age off` keeps worktrees until you remove them;
`retention.worktree_max_age 7d` removes them sooner. `retention.raw_max_age off` keeps raw output as
long as the job's record.

## 4. Agents, accounts and pools

```console
$ hufu agents            # profiles and pools, their tiers and effort levels, and the roles
$ hufu agents --probe    # also: is it installed, is it logged in
$ hufu models codex      # the models and effort levels the agent behind one profile offers
$ hufu usage             # how much of each account's usage limits is used
```

### Adding an agent

```console
$ hufu profile add codex-high --adapter codex-cli --model gpt-6.2-sol --effort high
$ hufu profile add or-reasoner --adapter pi --provider openrouter --model vendor/model-slug \
    --env OPENROUTER_API_KEY
$ hufu profile add my-agent --adapter acp --command my-agent,acp    # any ACP agent
```

`hufu profile set <name> ...` changes some fields, `hufu profile show <name>` prints one profile
with its capabilities, `hufu profile remove <name>` takes it out. Add `--project` to write to
`.hufu/config.yaml` of the current project instead of your user-wide file.

**DeepSeek Harness** has a preset, `dsh`, which drives it over ACP with `DEEPSEEK_API_KEY` from your
shell. It is a developer preview, and by default it uploads its session logs to deepseek.com. Turn
that off in `dsh` under Settings > General > Upload Session Log before you give it private code.
Because of this `hufu init` and `hufu up` do not make it an executor by themselves; name it with
`-a dsh` or add it to `roles.executors`. Like every ACP profile it has only `full-access` until you
mark it verified.

Hufu stores the **names** of environment variables, never their values. A setting that looks like
a secret is refused.

### Several accounts of one agent

A second account is a second profile. There are two ways to keep the accounts apart:

```console
# An agent that logs in interactively: give the account its own login directory.
$ hufu profile add codex-work --adapter codex-cli --account work --home ~/.codex-work
$ CODEX_HOME=~/.codex-work codex login          # log that account in once

# An agent that takes an API key: read the key from a differently named variable.
$ hufu profile add or-team --adapter pi --provider openrouter --model vendor/model-slug \
    --account team --env-from OPENROUTER_API_KEY=OPENROUTER_API_KEY_TEAM
```

`--home` becomes the agent's own variable for its configuration directory:

| Adapter | Variable set from `home` |
|---|---|
| `codex-cli` | `CODEX_HOME` |
| `claude-cli` | `CLAUDE_CONFIG_DIR` |
| `grok-cli` | `GROK_HOME` |
| `cursor-cli` | `CURSOR_CONFIG_DIR` |
| `kimi-cli` | `KIMI_CODE_HOME` |
| `pi` | `PI_CODING_AGENT_DIR` |
| `agy-cli`, `acp`, `external` | none; use `env_from` or `vars` with the variable that agent documents |

Claude Code accounts with a subscription can be kept apart the second way, too: run
`claude setup-token` with the other account and pass the token on as `CLAUDE_CODE_OAUTH_TOKEN`, for
example `--env-from CLAUDE_CODE_OAUTH_TOKEN=CLAUDE_TOKEN_WORK`. A Claude Code profile with its own
`home` does not load your instructions from `~/.claude` (since Claude Code 2.1.347). To keep them,
put the line `@~/.claude/CLAUDE.md` in the `CLAUDE.md` of that directory.

### Pools

```console
$ hufu pool add codex-any --member codex,codex-work --strategy failover
$ hufu run -a codex-any "..."
```

A pool is for profiles that can stand in for each other. When a task names a pool, Hufu picks the
member, in three steps:

1. **Order the members**, at submission, by the pool's strategy.

   | Strategy | Order |
   |---|---|
   | `failover` (default) | As listed in the pool |
   | `round-robin` | As listed, starting one member further with every job |
   | `least-busy` | The member with the fewest running jobs first; ties keep the listed order |

2. **Leave out members that cannot take the task as asked**: a permission tier or an effort level
   the member does not have, or a tier different from the one the first usable member would run
   at. Each one left out is a warning on the job. When no member is left, the task is refused
   before anything starts.
3. **Run the job on the first member left.** The job moves on to the next one only when the member
   running it is not installed, not logged in or rate limited. A job that failed because the agent
   got the task wrong is not repeated on another account.

Within that order, a member whose account is known to be used up goes last until its limit resets,
with a warning on the job. It is not left out, since what Hufu knows can be out of date.

A `model` or `effort` named on the task goes with the job to whichever member runs it; otherwise
each member uses its own. The job's status and result name the profile that really ran, and a
switch to another member is recorded as a warning.

### Usage limits

"How much of my Codex and Antigravity plans is left?" The agent calls `hufu_usage`, on the command
line it is `hufu usage`, with the names of profiles or pools if you want only some:

```jsonc
// hufu_usage
{ "agents": ["codex-any", "agy"] }
```

It asks the agents themselves, without a prompt, so it costs nothing: Codex, Antigravity (since
1.5.22), Grok Build 2.x and adapter programs that declare `reports_quota`. Claude Code cannot be asked, but says
during a job when a limit comes near; `hufu usage claude` shows the last thing it said. The others
say nothing beforehand.

Hufu keeps the last report of each profile and updates it when an agent reports its limits during a
job and when a job ends with `rate_limited`. When the agent does not say when the limit resets, Hufu
counts the account as used up for 15 minutes. `hufu agents` marks such an account, a pool tries it
last, and the next job it finishes clears the mark. Submitting a job never asks an agent; it only
reads what is known.

### Roles

```console
$ hufu config set roles.advisor claude
$ hufu config set roles.executors "[codex-any, agy, kimi-acp]"
```

There is one advisor, and it is a profile, not a pool. Executors can be any number of profiles and
pools. Both are only defaults: `hufu run -a` and `hufu mission start --advisor/--executors`
override them.

The advisor can also be `caller` instead of a profile:

```console
$ hufu config set roles.advisor caller
```

Then whoever starts a mission plans and reviews it: the agent that called Hufu through MCP, or you
on the command line. This is how an agent that Hufu cannot start, such as Claude Desktop, takes the
advisor's part. See [Advising a mission yourself](#advising-a-mission-yourself). `caller` can only
be the advisor; no profile or pool may have that name.

### Who gets a task

With several executors configured, Hufu does not spread tasks over them by itself. Every task
names one profile or one pool, and who writes that name depends on who is in command:

| Who is in command | Who picks the executor | How |
|---|---|---|
| You, on the command line | You | `hufu run -a <profile-or-pool>`. Without `-a`: the first entry of `roles.executors` |
| An agent that has Hufu connected, one task at a time | That agent | It reads `hufu_agents` and names a profile or a pool in the `agent` argument of `hufu_submit`, which is required. See [section 9](#9-using-hufu-from-another-agent-mcp) |
| A mission | The advisor, a profile; or you, through your agent, when the advisor is `caller` | It gets the roster and writes a plan in which every task names one entry. See [section 7](#how-a-mission-hands-out-tasks) |
| Any of them, when the name is a pool | Hufu | By the pool's strategy, see [Pools](#pools) |

In every case the limits hold: at most `limits.max_concurrent_jobs` jobs run at once (default 4),
and `limits.per_profile.<name>` caps one profile. A job over a limit stays `queued` until a slot
is free; it is not moved to another executor. Jobs start in the order they were submitted, except
that one held back by its own profile's limit lets the next one go first. `hufu status` shows what a
waiting job waits for, for example `waiting for a free slot (limits.max_concurrent_jobs is 4, 2 job(s)
ahead)`.

## 5. Permissions and effort

Every job runs at one of three tiers, and Hufu passes the matching flags to the agent explicitly.

| Tier | The agent may |
|---|---|
| `read-only` | Read the workspace. Nothing else |
| `workspace-write` | Also change files inside the workspace |
| `full-access` | Do anything your user account can do |

Rules that hold for every agent:

- The default is `read-only`.
- A tier the agent cannot enforce is **refused** before anything starts. Hufu never widens or
  narrows a tier silently. `hufu agents` shows what each profile supports.
- `full-access` has to be asked for on the task (`-p full-access`). It can be a profile's default
  only together with `allow_full_access: true`, and never the global default.
- After a `read-only` job Hufu compares the workspace with how it was before. If files changed, the
  job fails with `tier_violated`, whatever the agent said.
- The same comparison gives every job its list of changed files. In a repository it is git's view.
  In a directory that is not one, the repositories inside it are read through git, side by side,
  and the other files are compared by size and time, leaving out what tools generate
  (`node_modules`, `__pycache__`, `.venv`, `.gradle`, `.next`, `.cache` and the like, and any
  directory with a `CACHEDIR.TAG`). Past 20,000 such files or 15 seconds, the list is what the agent
  reported instead. A directory that holds several repositories, such as a checkout of a whole
  system, therefore gets an exact list too.
- Jobs that write to the same directory at the same time, without `isolation: worktree`, share one
  workspace and so one change list: each is warned with the other's id. A read-only job in that
  situation is not failed for changes it may not have made.
- Actions the agent skipped for lack of permission are listed in the result as denied actions.
  `--strict` turns any of them into a failure.
- With `--add-dir <dir>` (`add_dirs` in a task file or on `hufu_submit`) the agent may also use that
  directory, under the same tier: read it at `read-only`, and change files in it at
  `workspace-write`. The read-only check and the list of changed files cover the workspace only.
  Antigravity, Claude Code, Codex, Kimi Code and adapter programs that declare `extra_dirs` take it;
  other profiles refuse the task. An ACP agent takes it when it supports such directories, which
  Hufu knows once the session opens; if not, the job fails at its start with `unsupported`. Kimi
  Code (`kimi`) takes the directories for a new session only, and a follow-up keeps them.

#### Headless runs below `full-access`

Nobody can approve anything in a headless run. Below `full-access` Hufu works out once what a run
may do without approval, the same for every agent, and each adapter tells its agent in the agent's
own terms.

- **A few read-only commands are allowed.** `ls`, `pwd`, `cat`, `head`, `tail`, `wc`, `which`,
  `grep`, `cd`, `git status`, `git rev-parse`, `git ls-files` and `git branch --show-current`, at
  both lower tiers. At `workspace-write` the profile's `allow_execute` prefixes are added
  (`allow_execute: ["npm test"]`). A command line is allowed only as a whole: alone, or joined with
  other allowed commands by `|` or `&&` (`git status && npm test`). `ls > f`, `ls; rm f`,
  `ls || rm f` and `ls $(rm f)` are refused. Commands with an option that writes or runs another
  program (`git diff --output`, `sort -o`, `find -delete`) are not on the list. This needs an
  adapter that can allow commands for one run; the table below says which can.
- **Codex and Antigravity run any command at `workspace-write`**, inside their own sandbox: it can
  write in the workspace and by default has no network. Builds and tests need no `allow_execute`
  entry there. For Antigravity an entry lets a command run outside the sandbox as well, for example
  one that needs the network; Codex has no such rules. On a machine where Antigravity has no sandbox
  it refuses commands that are not allowed.
- **An agent that stops at approvals is told what it may do.** Antigravity ends its turn as soon
  as it is refused an action. For such an agent every turn's prompt starts with a short
  `[Hufu: ...]` note: an action that needs approval is refused and ends the turn, and these are the
  files and commands it may use instead. `--dry-run` shows it.
- **An unfinished turn is continued.** When the agent ends its turn without its answer, at a refused
  action (Antigravity, and over ACP OpenCode, Grok Build and Qwen Code) or with a short progress
  note while subagents it started are still working (their results never arrive once the turn is
  over), Hufu continues the same session and tells it to finish: without that action, or doing the
  subagents' part itself. At most three times per job, each with a warning. A turn still refused
  after that fails the job with `permission_denied`; a progress note still there ends the job with
  the warning `the answer may be incomplete`. A task with an output schema is not continued for a
  progress note: the note fails the schema check instead.
- **A refused action says what would allow it.** Where Hufu can say, each denied action in the
  result (and its `permission.denied` event) has an `allow` field in Hufu's terms, whichever agent
  was refused, for example `` `git log` in the profile's `allow_execute` ``,
  `` `add_dirs: [/data/other]` on the job `` or `` permission `workspace-write` ``. A command is
  named this way only for an agent that takes command rules, a directory only for one that takes
  `add_dirs`.

| Profile | Allowed commands | A refused action | `add_dirs` |
|---|---|---|---|
| Antigravity (`agy`) | Yes: `command(...)` rules in a `--settings` file for the run. At `workspace-write` any other command runs inside its sandbox | Ends the turn; Hufu continues the session. Has `allow` | `--add-dir` |
| Claude Code (`claude`) | Yes: `--allowedTools` with `Bash(<command>)` and `Bash(<command> *)` | Claude Code goes on without it. Has `allow` | `--add-dir` |
| ACP agents marked verified (`acp`) | Yes: Hufu answers the agent's permission requests by them | Hufu rejects it. The agent goes on, or ends the turn and Hufu continues the session. Has `allow` | `additionalDirectories`, when the agent supports it |
| Codex (`codex`) | No rules: commands run in Codex's sandbox, which holds them to the tier | Codex goes on without it. A refused edit has `allow`, and so has an MCP tool that needs approval | `--add-dir` |
| Codex app server (`codex-app`) | No rules: as `codex` | Codex goes on without it | More writable directories for the sandbox |
| Cursor (`cursor`) | No: Cursor takes its rules from its own configuration files only | Cursor goes on without it. An edit refused at `read-only` has `allow` | No |
| Grok Build (`grok`) | On macOS and Linux: two `--allow` rules for each command. Grok also runs a fixed list of its own without a rule: commands that read, and `mkdir` and `touch` | Grok goes on without it. Has `allow` | No |
| Kimi Code (`kimi`) | No: its print mode is `full-access` only | Nothing is denied | `--add-dir`, for a new session |
| pi (`pi`) | No: at `read-only` it has only its tools that read (`read`, `grep`, `find`, `ls`) | Nothing is denied | No |
| Adapter programs (`external`) | In the request as `allowed_commands`, when the program declares `command_rules` | As the program reports it; it may report the turn unfinished | In the request, when it declares `extra_dirs` |

Antigravity's `--settings` file is your own `~/.gemini/antigravity-cli/settings.json` with the
rules added to `permissions.allow`. Your own rules, `deny` and `ask` included, stay as they are. Two
settings are the tier's and not yours in such a run: `toolPermission`, which decides what asks, and
`allowNonWorkspaceAccess`.

Claude Code asks before every `mv` since 2.1.340, so a job at `workspace-write` is refused it. Add
`mv` to the profile's `allow_execute` if a job should rename files that way.

**Your own rules in an agent apply on top.** What you allowed in the agent itself, for example that
`git push` needs no approval, also holds when Hufu runs that agent below `full-access`, and Hufu
cannot narrow it. `hufu doctor` lists the rules that go beyond the lower tiers: shell commands other
than the read-only ones above, file writes, MCP tools whose names say they write, run or delete, and
rules for all the tools of an MCP server. It also lists settings with the same effect, such as a
mode that approves by itself. Of a command it shows only the program and its subcommand, because a
saved command line can hold a password. It looks in these places:

| Agent | Where | What such a rule does to a run |
|---|---|---|
| Codex (`codex`, `codex-app`) | `rules/*.rules` and `config.toml` in `~/.codex` | An allowed command, or an MCP tool approved in advance, runs outside Codex's sandbox, at `read-only` too. `[sandbox_workspace_write]` can open the network or more directories to `workspace-write` |
| Antigravity (`agy`) | `~/.gemini/config/config.json`, which the Antigravity app shares, and `~/.gemini/antigravity-cli/settings.json` | Allowed at every tier, MCP tools included |
| Claude Code (`claude`) | `settings.json` in `~/.claude` | Allowed in Hufu's runs as in your own sessions |
| Grok Build (`grok`) | `config.toml` and the answers saved under `sessions` in `~/.grok`; also Claude Code's `settings.json` and `settings.local.json` in `~/.claude`, which Grok reads too | Allowed at both lower tiers. On macOS and Linux it still runs inside Grok's sandbox |
| Cursor (`cursor`) | `cli-config.json`, usually in `~/.cursor` | Allowed at `workspace-write` |
| ACP agents marked verified (`acp`) | The files above for Antigravity and Grok Build, and `~/.kimi-code/config.toml` for Kimi Code. For Antigravity also `toolPermission` and `allowNonWorkspaceAccess` | The agent acts without asking Hufu |

For Codex, Grok Build and Kimi Code this was read in the agent's source code, not tried on a running
agent. Cursor's CLI is closed source, so for Cursor it comes from the documentation only. When a
profile gives the agent another directory, with `home` or with the agent's own variable in `vars`,
`env_from` or `env`, `hufu doctor` looks there instead.

What to do about a rule it lists:

- Remove it in the agent when you do not need it there. An MCP tool that changes data, a database
  write for example, is the first to go.
- Or keep it for your own sessions and give Hufu a profile with its own `home` that does not have
  the rule ([Several accounts of one agent](#several-accounts-of-one-agent)). That directory needs
  its own login. An ACP profile has no `home`; set the agent's variable in its `vars` instead
  (`KIMI_CODE_HOME`, `GROK_HOME`). Antigravity has no such directory, and Grok reads Claude Code's rules
  from `~/.claude` whatever its `home` is, until its `config.toml` has `imported = true` under
  `[claude_compat]`.
- Or leave it, if you are content that a run below `full-access` can do this.
- For Antigravity's shared grants there is one more way: a `deny` rule in your
  `~/.gemini/antigravity-cli/settings.json` beats them.

On Linux `hufu doctor` also warns when `bwrap` (bubblewrap) is missing, because Grok Build then
cannot run below `full-access`.

`hufu doctor` does not read rules kept in a project, and it cannot tell that an MCP tool with a
harmless name changes data. One such place is a repository's `.claude/settings.local.json`, where
Claude Code saves "Yes, don't ask again"; those rules apply to jobs there. A profile with
`args: ["--setting-sources", "user"]` leaves the project's settings out. Kimi Code's print mode
(`kimi`) has only `full-access`, so there is nothing to list. pi has no such rules, but at
`read-only` the extensions you installed in it still load and run their own code, and one that
registers a tool named like one of pi's (`read`, `grep`, `find`, `ls`) takes that tool's place.

An ACP agent asks Hufu before an action that needs approval, and Hufu answers by tier. Because that
only protects you if the agent really asks, an ACP profile supports `full-access` only until you
mark it as checked: `hufu profile set <name> --verified`. A verified ACP agent may run the read-only
commands above at both lower tiers, and at `workspace-write` also the commands listed under the
profile's `allow_execute`; `fetch` in that list allows web fetches at `workspace-write`.

What the agent's own rules allow, or a mode in which it approves by itself, never reaches Hufu. So
before you use `--verified`, check two things: that the agent asks before it edits a file and before
it runs a command, and that its own settings have no allow rules and no such mode that you do not
want in a job. For Antigravity, Grok Build and Kimi Code `hufu doctor` reads those settings once the
profile is marked; for every other ACP agent you have to look yourself. Goose and OpenCode approve
nearly everything by default, and Qwen Code starts in a mode that approves by itself in a trusted
folder.

Three ACP agents do not fit the lower tiers even then. Gemini CLI does not say which command it
wants to run, and Goose does not say what kind of action it asks about, so leave both at
`full-access`, with `isolation: worktree`. Kimi Code asks about its main agent's edits and commands,
but not before a web request (unless an `ask` rule in Kimi's `config.toml` says so), and its
subagents edit files in a git repository without asking, at `read-only` too. Such a `read-only` job
fails with `tier_violated`, but the changes stay.

Over ACP Hufu logs in only when that needs nobody: with a key the profile passes on, or with a login
the agent has saved. It never starts a login that opens a browser. Such a job fails with
`auth_required` and names the methods the agent offers; log in with the agent itself, then run it
again. `auth_method` on the profile names one method to call in any case.

### Model and effort

Every job runs with a model and a reasoning effort. Each can be set in three places, and the first
one that says something wins:

| | Where | Applies to |
|---|---|---|
| 1 | The task: `-m` and `-e` on `hufu run`, `model:` and `effort:` in a [task file](#12-task-files), `model` and `effort` on `hufu_submit` | That one job |
| 2 | The profile: `model` and `effort` (`hufu profile add/set --model --effort`) | Every job of that profile |
| 3 | `defaults.effort` in the configuration (effort only; there is no default model) | Everything else |

When none of them says anything, the agent uses its own default model and effort.

```console
$ hufu run -a codex -m gpt-6.2-sol -e high "Review src/auth for race conditions"
$ hufu profile add codex-deep --adapter codex-cli --model gpt-6.2-astra --effort xhigh \
    --description "Hard design and debugging work"
$ hufu config set defaults.effort medium
```

**Effort** is one scale for every agent: `off`, `low`, `medium`, `high`, `xhigh`, `max`, plus
`default` (pass nothing and let the agent decide) and `native:<value>` (pass the agent's own value
through, for example `native:ultra` for Codex, which hands the work to subagents, or
`native:ultracode` for Claude Code).

| Agent | Levels it has | What Hufu passes for `xhigh` | Model |
|---|---|---|---|
| Codex | `low` to `max` | `-c model_reasoning_effort="xhigh"` | `-m <id>`, for example `gpt-6.2-sol` |
| Claude Code | `low` to `max` | `--effort xhigh` | `--model <alias or id>`, for example `opus` |
| Antigravity | `low` to `max` | `--effort xhigh` | `--model <slug>`, as `agy models` lists it |
| Grok Build | `off` to `max`; `off` is Grok's `none`, and `native:minimal` passes Grok's own value | `--effort xhigh` | `--model <id>`, as `grok models` lists it, for example `grok-4.7` |
| Kimi Code | `low` to `max` | the variable `KIMI_MODEL_THINKING_EFFORT=xhigh` | `-m <alias>`, for example `kimi-code/k3` |
| pi | `off` to `max` | `--thinking xhigh` | `--model <id>` |
| Cursor's old CLI | none | nothing: pick reasoning strength through the model id | `--model <id>` |
| ACP agents | what the agent offers when the session opens | a session option | a session option |

The levels a **model** accepts can be fewer than its agent's. Codex and Grok Build accept only the
levels a model advertises (Grok 4.7: `low` to `xhigh`); Claude Code, Antigravity and pi use the next
level the model has. For Kimi Code Hufu checks the level against the model's `support_efforts` in
Kimi's `config.toml` (`low`, `high` and `max` for K3), and a level that is not there is an error.
With no effort named, Kimi takes the one from `[thinking] effort` in that file.

**Which models and levels exist?** Ask the agent through Hufu:

```console
$ hufu models codex
codex (codex-cli): asked the agent, `codex debug models`
MODEL            ABOUT          AGENT EFFORTS                           DEFAULT EFFORT
gpt-6.2-sol      GPT-6.2-Sol    low, medium, high, xhigh, max, ultra    low
gpt-6.2-astra    GPT-6.2-Astra  low, medium, high, xhigh, max, ultra    medium
...
hufu effort for this profile: default, low, medium, high, xhigh, max, or native:<agent value>
```

It runs only the agent's own listing command (`codex debug models`, `agy models`, `grok models`,
`cursor-agent models`, `pi --list-models`), reads Kimi's `config.toml`, or opens an ACP session
without a prompt. Claude Code has no listing command, so for it Hufu shows its copy of Claude Code's
model page and says so. From another agent the same list is `hufu_models`.

`hufu agents` lists the levels of each of your profiles. The rules:

- **A level asked for on the task or the profile that the agent does not have is an error**,
  raised before anything starts. `hufu profile set <name> --effort-fallback nearest` makes that
  profile use the closest level it has instead; the substitution is a warning on the job.
- **`defaults.effort` is milder.** For an agent without that level, the agent's own default is
  used, with a warning. The same goes for a Kimi Code model whose `config.toml` entry does not list
  the level; Hufu reads those entries before the job starts.
- **For an ACP agent** the levels and models are only known once its session is open, so one it
  does not offer fails the job at its start, not at submission.
- **A model id is passed on as it is.** Hufu keeps no list of models of its own; the agent decides
  whether the id exists, and `hufu models` shows what the agent offers.

`--dry-run` prints the exact command line a combination leads to, see [section 3](#3-jobs). After
a job, `hufu result` names the profile, model and effort that really ran.

## 6. Acceptance checks

Exit code `0` from an agent is not proof of anything. A task can carry checks, and the job is
`accepted` only when all of them pass. A `rejected` job exits with code 8.

| Check | Flag | In a task file |
|---|---|---|
| A command exits 0, run in the job's workspace | `--accept "cargo test"` | `- command: cargo test` (optional `timeout: 5m`) |
| Only these paths changed | `--allow-path "src/**"` | `- paths: {allow: ["src/**"]}` |
| These paths did not change | `--deny-path "**/*.lock"` | `- paths: {deny: ["**/*.lock"]}` |
| The answer matches a JSON Schema | `--schema out.json` | `output: {schema: {...}}` |
| Nothing was denied | `--strict` | `- no_denied_actions: true` |

## 7. Missions

A mission is the managed loop: the advisor plans, executors do the work, the advisor reviews.

```console
$ hufu mission start "Migrate the HTTP client to async/await; keep the tests green"
m_4h8s2k9d

$ hufu mission status m_4h8s2k9d
$ hufu mission wait m_4h8s2k9d
$ hufu mission report m_4h8s2k9d
```

| Command | What it does |
|---|---|
| `hufu mission start "<goal>"` | Start. `--advisor <profile>\|caller`, `--executors a,b`, `--plan plan.yaml`, `-C`, `--isolation worktree`, `--review always\|on_failure\|never`, `--max-tier`, `--max-tasks`, `--allow-command "<prefix>"`, `-f mission.yaml`, `-w` |
| `hufu mission status [id]`, `hufu mission list` | State and tasks, and what the mission waits for when its advisor is `caller` |
| `hufu mission wait <id>` | Block until the mission ends, pauses or waits for you. `--timeout` |
| `hufu mission answer <id>` | When the advisor is `caller`: `--plan <file>`, or `--task <id> --verdict accept\|revise\|abort --reason "..." [--follow-up "..."]` |
| `hufu mission report <id>` | What was done, task by task |
| `hufu mission pause <id>` | Let running jobs finish, start no new ones |
| `hufu mission resume <id>` | Continue a paused mission, or one interrupted by a restart. Finished tasks are not repeated |
| `hufu mission abort <id>` | Stop now and cancel running jobs. Finished work is kept |

What keeps a mission in bounds:

- **The roster.** The advisor can only dispatch to the executors you named.
- **`max_tier`.** No task may ask for more than this tier (default `workspace-write`).
- **Acceptance commands.** A check the advisor writes may only run commands that start with one of
  `missions.acceptance_commands` (or `--allow-command`), and may not chain, redirect or put
  anything in the background.
- **Required checks.** `acceptance` in the mission file is added to every task that may write, also
  when the plan leaves the tier to the task's profile or to `defaults.permission`.
- **Grants.** The advisor can request computer use for a task only for the applications listed in
  `missions.allowed_grants`.
- **Budgets.** `max_tasks`, `max_rounds_per_task`, `max_wall_clock`, and `max_tokens` / `max_cost`
  where agents report usage.
- **Checks outrank the advisor.** A task whose checks fail is not accepted because the advisor
  liked it.

A mission file holds the same settings, and may carry the plan; see
[`doc/examples/mission.yaml`](../examples/mission.yaml). A plan given with `--plan` or in the file
is checked before the mission is created: one that cannot run is refused with every problem, and
the advisor then only reviews.

### How a mission hands out tasks

1. **The roster.** It is `--executors`, or `roles.executors` when that is left out: profiles and
   pools. For every entry the advisor is told its description, adapter, permission tiers, effort
   levels, model and account, whether it can take follow-ups and whether it can operate desktop
   applications. It is told about nothing outside the roster.
2. **The plan.** The advisor answers with a list of tasks. Each task has a prompt, names one roster
   entry as its agent, lists the tasks it depends on, and may set a permission tier and an effort
   level. It cannot set a model. To let the advisor choose between models, make each one a
   profile and say in its `description` what it is good at:

   ```console
   $ hufu profile add codex-deep --adapter codex-cli --model gpt-6.2-astra --effort xhigh \
       --description "Hard design and debugging work"
   $ hufu mission start --advisor claude --executors codex-deep,codex-any,agy "..."
   ```

3. **The check.** Hufu validates every task the way it validates `hufu run`, within the mission's
   bounds. A plan that names an agent outside the roster, asks for a tier above `max_tier`, or for
   an effort level the chosen agent does not have, goes back to the advisor once with the list of
   problems. A second invalid plan fails the mission with `plan_invalid`.
4. **The order.** Tasks start in the order of the plan, each as soon as the tasks it depends on are
   accepted. `missions.max_parallel` (default 1) says how many run side by side.
5. **Pools.** A task assigned to a pool goes to one of its members by the rules in
   [Pools](#pools).
6. **Rounds.** A task the advisor sends back for changes returns to the same executor, in the same
   session where the agent can resume one, up to `max_rounds_per_task` rounds. It is not handed
   to a different executor. When a task fails, the tasks that depend on it are skipped.

`hufu mission status <id>` shows which executor each task went to, and `hufu mission report <id>`
keeps that on record.

### Advising a mission yourself

With `--advisor caller` (or `roles.advisor: caller`), Hufu starts no agent to plan or review. It
asks whoever started the mission and waits for the answer; everything else runs as usual: the plan
is checked, tasks run in order and side by side, acceptance checks run, work goes back for more
rounds, budgets hold. This is how an agent Hufu cannot start, such as Claude Desktop, advises a
mission, and also how you advise one yourself from the command line.

```console
$ hufu mission start --advisor caller --executors codex-deep,agy --review always \
    "Migrate the HTTP client to async/await; keep the tests green"
m_4h8s2k9d
mission started: advisor `caller`, executors codex-deep, agy. Follow with: hufu mission status m_4h8s2k9d   hufu mission wait m_4h8s2k9d
it waits for your plan: `hufu mission status m_4h8s2k9d` shows the brief; answer with: hufu mission answer m_4h8s2k9d --plan <file>

$ hufu mission answer m_4h8s2k9d --plan plan.yaml
$ hufu mission wait m_4h8s2k9d          # exit code 9: a task waits for your review
$ hufu result j_...                     # look at the work
$ hufu mission answer m_4h8s2k9d --task core --verdict revise --follow-up "Keep the callback API as a thin wrapper"
$ hufu mission wait m_4h8s2k9d
```

A plan file, JSON or YAML, in the shape an advisor answers with:

```yaml
summary: Port the client first, then the docs
tasks:
  - id: core
    title: Port the client
    prompt: Port src/http to async/await and keep the tests green.
    agent: codex-deep
    permission: workspace-write
  - id: docs
    title: Update the docs
    prompt: Update docs/http.md to the async API.
    agent: agy
    permission: workspace-write
    depends_on: [core]
```

- **What it waits for.** `hufu mission status` lists it under `needs`. Without a plan it asks for
  one first, with the brief a managed advisor gets: the goal, the roster and the rules. A plan can
  also come with the start (`--plan`, `plan:` in a mission file, `plan` on `hufu_mission_start`),
  and then nothing is asked before the first review.
- **The plan is checked at once.** `hufu mission answer --plan` refuses a plan that cannot run,
  with every problem, and changes nothing; fix it and answer again.
- **Reviews.** `review` decides when you are asked: `on_failure` (the default) only when a task
  fails, `always` after every task, `never` not at all. A verdict is `accept`, `revise` (the
  `--follow-up` goes to the same executor, in the same session where it can resume one) or `abort`
  (the mission stops). Failed acceptance checks outrank an `accept`.
- **Waiting.** `hufu mission wait` returns as soon as the mission waits for you, with exit code 9.
  A pause does not wait for you: the mission pauses once its running jobs are done, and an open
  review keeps until it is resumed. The time a mission waits for you counts toward
  `max_wall_clock`.
- **On record.** The ledger and the report say that `caller` planned and reviewed, with each
  verdict and reason.

## 8. Computer use

A task can be granted control of named desktop applications. Nothing touches the desktop without a
grant, and the grant lists exactly which applications.

```console
$ hufu run -a codex -p workspace-write --computer-use "Figma,Notes" \
    "Export the 'Login' frame from Figma as PNG into assets/"
```

Who operates the desktop is a matter of configuration:

1. **Say which profiles can do it.** Any profile whose agent supports computer use, an executor you
   already use or a profile kept only for this:

   ```console
   $ hufu profile set claude --computer-use native    # the agent's own computer use
   $ hufu profile add desk --adapter codex-cli --computer-use lcu   # through the LCU runtime
   ```

2. **Choose the route.**

   ```console
   $ hufu config set capabilities.computer_use.route dedicated
   $ hufu config set capabilities.computer_use.agent desk
   ```

   | Route | Who operates the desktop |
   |---|---|
   | `dedicated` | The profile in `capabilities.computer_use.agent`. The job's own agent hands over one step at a time and gets back what was done and seen |
   | `executor` | The job's own agent, which must itself declare computer use |

   A profile that does not declare computer use is refused in either position.
   `when_unavailable: executor` falls back to the job's own agent when the dedicated one cannot be
   used; the default is to fail.

3. **Override per task** with `--computer-use-agent <profile>` or `--computer-use-route <route>`.

Only one job at a time holds the display (`capabilities.computer_use.max_concurrent`, default 1);
others wait in the queue. For `via: lcu`, Hufu reads which applications LCU already allows and
refuses a grant that goes beyond them, telling you what to allow first. Hufu never widens what the
desktop runtime permits; a person does that.

## 9. Using Hufu from another agent (MCP)

```console
$ hufu setup                     # every agent found on this machine
$ hufu setup --agent codex       # one of: claude, codex, grok, cursor, kimi, agy, generic
$ hufu setup --agent claude --project    # only for the current project
$ hufu setup --print             # show what would be written, change nothing
$ hufu setup --remove            # take the registration out again
```

| Host | What `hufu setup` changes |
|---|---|
| Claude Code | Runs `claude mcp add --scope user hufu`, and installs a `hufu` skill. With `--project`: `.mcp.json` and `.claude/skills/hufu` in the project |
| Codex | A marked block in `~/.codex/config.toml` |
| Grok Build | A marked block in `~/.grok/config.toml`. With `--project`: `.grok/config.toml` in the project |
| Cursor | `~/.cursor/mcp.json`. With `--project`: `.cursor/mcp.json` |
| Kimi Code | `~/.kimi-code/mcp.json` |
| Antigravity | `~/.gemini/config/mcp_config.json` |
| Any other | `--agent generic --print` prints the snippet: command `hufu`, argument `mcp` |

Existing files are edited in place, other entries are left alone, and a backup of the original is
kept next to it. Codex, Grok Build, Kimi Code and Antigravity also get the skill, see
[The Hufu skill](#the-hufu-skill).

The connected agent gets these tools:

| Group | Tools |
|---|---|
| Dispatch | `hufu_agents`, `hufu_models`, `hufu_usage`, `hufu_submit`, `hufu_status`, `hufu_wait`, `hufu_result`, `hufu_logs`, `hufu_cancel`, `hufu_send`, `hufu_resume`, `hufu_approve` |
| Missions | `hufu_mission_start`, `hufu_mission_status`, `hufu_mission_wait`, `hufu_mission_answer`, `hufu_mission_pause`, `hufu_mission_resume`, `hufu_mission_abort` |
| Configuration | `hufu_config_get`, `hufu_config_set`, `hufu_profile_set`, `hufu_profile_remove`, `hufu_pool_set`, `hufu_pool_remove`, `hufu_init`, `hufu_setup` |
| Health and disk | `hufu_doctor`, `hufu_prune` |

So configuration can be a conversation: "add my work Codex account under `~/.codex-work`, pool it
with the personal one, and make that pool the first executor". Every change is validated before it
is written; an invalid one is refused and nothing changes.

Calls run side by side. A host that sends several tool calls at once (Claude Code does when the
model asks for several) gets each answer as soon as that call is done, in any order; a slow one,
such as `hufu_doctor` or `hufu_models` waiting on an agent, holds up no other. Up to eight run at
once besides waits, and changes to the configuration take turns, so two made at the same moment
both land. A call the host cancels (`notifications/cancelled`, Esc in Claude Code) gets no answer.
In a host that takes background tasks, a `hufu_doctor`, `hufu_models` or `hufu_prune` that is still
running after eight seconds is answered with a task, like a wait, and its result comes when it is
done.

### The Hufu skill

The tools tell an agent what it can call. The skill tells it how to work with them: when to hand
something off and to whom, what a prompt must contain, which tier and checks to ask for, how to follow
and correct a job, what to read before it trusts a result, and what to do when a job fails. It is one
file, [`src/integrations/claude-code/SKILL.md`](../../src/integrations/claude-code/SKILL.md).

| Agent | Where `hufu setup` puts it | With `--project` |
|---|---|---|
| Claude Code | `~/.claude/skills/hufu/SKILL.md` | `.claude/skills/hufu/SKILL.md` |
| Codex, Grok Build, Kimi Code, Antigravity | `~/.agents/skills/hufu/SKILL.md`, one copy that all four read | `.agents/skills/hufu/SKILL.md` |
| Any other agent, Cursor included | Not installed. Copy [the file](https://raw.githubusercontent.com/kverona-ai/hufu/main/src/integrations/claude-code/SKILL.md) to the agent's own skills directory, or paste the short [snippet](../../src/integrations/claude-code/CLAUDE.snippet.md) into its instructions | |

The skill is part of the program, so it always fits the installed version:

- **After `hufu update`, run `hufu setup`.** The update leaves the skill alone. `hufu doctor` lists the
  agents whose copy is missing or from another version, with the command that mends it.
- `hufu setup` overwrites its copies. To change what an agent does with Hufu, write that into the
  agent's own instructions, not into this file.
- `hufu setup --remove` takes the skill out. With `--agent codex --remove`, the shared copy stays as long
  as another agent that reads it has Hufu registered.

Start a new session after the setup. The agent loads the skill by itself when a request fits it. You
can also call it by name: `/hufu` in Claude Code and Grok Build, `$hufu` in Codex, `/skill:hufu` in Kimi
Code.

### What to say, and the call it becomes

You talk to the agent; the agent calls the tools. In short:

| You say | The call | More |
|---|---|---|
| "Have Codex review src/auth." | `hufu_submit` | below |
| "... with gpt-6.2-sol at high effort." | `model`, `effort` | [Model and effort](#model-and-effort) |
| "... in its own worktree, and it only counts when the tests pass." | `isolation`, `acceptance` | [Acceptance checks](#6-acceptance-checks) |
| "Give it this screenshot." | `images` | [Images with a task](#images-with-a-task) |
| "Ask me before it does anything it may not do." | `approvals: ask`, then `hufu_approve` | [Answering a job's questions](#answering-a-jobs-questions) |
| "Ask Codex and Antigravity the same thing and compare." | `hufu_submit` twice, one `hufu_wait` | below |
| "Tell it to leave the public API alone." | `hufu_send` | [Talking to a running job](#talking-to-a-running-job) |
| "What came out of it?" | `hufu_result` | [Reading the result](#reading-the-result) |
| "Try it once with a cache and once without." | `hufu_resume` with `fork`, twice | [Trying two ways](#trying-two-ways-from-one-session) |
| "How much of my Codex plan is left?" | `hufu_usage` | [Usage limits](#usage-limits) |
| "Carry this out on your own: ..." | `hufu_mission_start` | [Missions](#7-missions) |
| "Clean up Hufu's disk space." | `hufu_prune` | [Freeing disk space](#freeing-disk-space) |

These are the calls behind some of them.

**Which models are there?** "Which models can Hufu's Codex profile use, and at what effort?"

```jsonc
// hufu_models
{ "agent": "codex" }
```

The answer lists each model's id, its effort levels and default level as the agent reports them,
where the list came from (`source`: `agent`, `config` or `documentation`), and the effort values
Hufu accepts for that profile (`hufu_efforts`).

**One task, with a model and an effort.** "Have Codex review src/auth for race conditions. Use
gpt-6.2-sol at high effort."

```jsonc
// hufu_submit
{
  "agent": "codex",
  "prompt": "Review src/auth for race conditions. Give the file and line of each finding.",
  "model": "gpt-6.2-sol",
  "effort": "high"
}
```

`agent` and `prompt` are required. `model` and `effort` override the profile for this job only;
see [Model and effort](#model-and-effort). With `"dry_run": true` the call returns the command
line it would run (`launch`), the profile, tier and effort it resolved to, and any warnings, and
starts nothing. The answer is otherwise a job id; the agent follows it with `hufu_wait` (see
[Hearing back from a job](#hearing-back-from-a-job)) or `hufu_status` and reads `hufu_result`,
whose `agent` block names the profile, model and effort that really ran.

**Two tasks side by side, on different executors.** "Have Codex fix the failing auth tests in a
worktree, and at the same time have Antigravity update the API docs."

```jsonc
// hufu_submit, twice
{ "agent": "codex", "prompt": "...", "permission": "workspace-write", "isolation": "worktree" }
{ "agent": "agy",   "prompt": "...", "permission": "workspace-write", "isolation": "worktree" }
// then one hufu_wait: it returns as soon as the first of the two has ended
{ "jobs": ["j_...", "j_..."] }
```

The agent is the commander here: it chose who gets which task, from what `hufu_agents` told it.
It reports the job that ended first and waits again for the one in `pending`.

**A change that has to pass its checks.** "Have Codex share one token refresh between concurrent
callers. It should touch only src/auth and its tests, and the auth tests must pass."

```jsonc
// hufu_submit
{
  "agent": "codex",
  "cwd": "/work/app",
  "prompt": "In src/auth/refresh.ts, make concurrent callers share one in-flight refresh. Keep the public API of src/auth/index.ts unchanged. Add a test for two callers at once. Run `npm test -- auth` and report the result and anything left open.",
  "permission": "workspace-write",
  "isolation": "worktree",
  "acceptance": [
    { "command": "npm test -- auth" },
    { "paths": { "allow": ["src/auth/**", "test/auth/**"] } }
  ]
}
```

Hufu runs the checks itself when the agent is done. `verdict: accepted` means that all of them
passed; `rejected`, that at least one did not, whatever the agent says about its work.

**A second opinion.** "Ask Codex and Antigravity whether this migration is safe, and compare what they
say." The agent submits the same read-only prompt twice, tells neither what the other said, reads both
results and gives you the differences.

**A correction while it works.** "Tell the Codex job to leave the public API alone." Then, a
minute later: "Stop it, it is on the wrong file; it should start with src/auth/session.ts."

```jsonc
// hufu_send: steer, the default, reaches the agent when its current tool calls finish
{ "job": "j_...", "message": "Leave the public API alone." }
// interrupt: the agent stops now, like Esc, and gets the message; its session and work stay
{ "job": "j_...", "message": "Wrong file: start with src/auth/session.ts.", "mode": "interrupt" }
```

The answer has `status` (`sent`, or `continued` with `continued_as` when the job had ended), `how`
the agent will get the message, and the job's state. The agent should send to the job it already
started rather than submit a new one, so the executor keeps its context; see
[Talking to a running job](#talking-to-a-running-job).

**A named combination.** "Add a Hufu profile codex-deep: Codex with gpt-6.2-astra at xhigh effort,
for hard design and debugging work."

```jsonc
// hufu_profile_set
{
  "name": "codex-deep",
  "profile": {
    "adapter": "codex-cli",
    "model": "gpt-6.2-astra",
    "effort": "xhigh",
    "description": "Hard design and debugging work"
  }
}
```

Fields that are not named are kept (`"merge": false` replaces the profile). To change one field of
a profile that exists only as a preset, name its `adapter` too, as in
`{"name": "agy", "profile": {"adapter": "agy-cli", "effort_fallback": "nearest"}}`.

**A default.** "Make medium the default effort."

```jsonc
// hufu_config_set
{ "key": "defaults.effort", "value": "medium" }
```

**A pool.** "Make a pool of my two Codex accounts that takes turns."

```jsonc
// hufu_pool_set
{ "name": "codex-any", "members": ["codex", "codex-work"], "strategy": "round-robin" }
```

**A mission.** "Start a mission: migrate the HTTP client to async/await and keep the tests green.
Claude plans and reviews; codex-deep, codex-any and agy do the work."

```jsonc
// hufu_mission_start
{
  "goal": "Migrate the HTTP client from callbacks to async/await; keep the tests green",
  "advisor": "claude",
  "executors": ["codex-deep", "codex-any", "agy"]
}
```

Now the advisor is the commander, see
[How a mission hands out tasks](#how-a-mission-hands-out-tasks). The agent follows the mission
with `hufu_mission_wait` and `hufu_mission_status`.

**A mission your agent advises itself.** "Make yourself Hufu's advisor, then start a mission:
migrate the HTTP client to async/await. You plan it, codex-deep and agy do the work, and you review
every task." This is the way for an agent Hufu cannot start, such as Claude Desktop.

```jsonc
// hufu_config_set
{ "key": "roles.advisor", "value": "caller" }
// hufu_mission_start: without `plan`, the answer's `needs` asks for one, with the brief
{ "goal": "...", "executors": ["codex-deep", "agy"], "review": "always" }
// hufu_mission_answer: the plan, checked at once
{ "mission": "m_...", "plan": { "tasks": [ { "id": "core", "title": "Port the client", "prompt": "...", "agent": "codex-deep", "permission": "workspace-write" } ] } }
// hufu_mission_wait: returns when a task waits for review; needs[0] names the task and its job
{ "mission": "m_...", "timeout_s": 50 }
// hufu_mission_answer: the verdict, after reading the job with hufu_result
{ "mission": "m_...", "task": "core", "verdict": "accept", "reason": "tests pass, API unchanged" }
```

See [Advising a mission yourself](#advising-a-mission-yourself).

**Disk space.** "Clean up Hufu's old worktrees." The agent calls `hufu_prune` with `"dry_run": true`,
tells you what would go and how much space that frees, and calls it again without `dry_run` once
you agree. See [Freeing disk space](#freeing-disk-space).

### Hearing back from a job

"Tell me when the Codex job or the Antigravity job is done." The agent waits with `hufu_wait`:

```jsonc
// hufu_wait: `job` or `jobs`; `until` is "any" (the default) or "all"; `timeout_s`
{ "jobs": ["j_7k2m9x4qpd", "j_3n8c5w1zte"] }

// the answer, as soon as j_7k2m9x4qpd has ended
{
  "wait_timed_out": false,
  "jobs": [
    { "job": "j_7k2m9x4qpd", "state": "succeeded", "verdict": "accepted", "elapsed_s": 412,
      "final_message": "All 214 tests pass. The token refresh now lives in src/auth/refresh.ts, with a test for the expired-token race.",
      "final_message_chars": 111 /* , title, agent, profile, permission */ },
    { "job": "j_3n8c5w1zte", "state": "running", "verdict": "unchecked", "elapsed_s": 415,
      "last_activity": "edit docs/api/auth.md [completed]" /* , ... */ }
  ],
  "pending": ["j_3n8c5w1zte"],
  "next": "hufu_result gives a finished job's whole outcome: final message, changed files, checks; 1 job is still running, not failed: call hufu_wait with {\"jobs\":[\"j_3n8c5w1zte\"]}"
}
```

- **The first job that ends comes back at once.** With `until: any`, the default, the wait
  returns as soon as one of its jobs has ended. A job that had already ended counts, so a
  finished job never waits unseen behind a longer one. `"until": "all"` waits for every one.
- **What the answer holds.** `jobs` shows each job the way `hufu_status` does. A job that ended
  also brings `final_message`: the end of its final message, at most 1,500 characters, because
  agents put their conclusion last, with `final_message_chars` for its whole length and
  `final_message_clipped: true` when it was cut. `pending` lists the jobs still running, and
  `next` says what to call next.
- **A question comes back at once, too.** When a job started with `approvals: ask` waits for an
  answer, the wait returns with it in `ask`; see
  [Answering a job's questions](#answering-a-jobs-questions).
- **The timeout.** `timeout_s` is 50 seconds by default and at most 600. `wait_timed_out: true`
  means that nothing the call waited for happened in that time: the jobs are still running, not
  failed.
- **The whole outcome is in `hufu_result`.** A final message longer than `defaults.result_chars`
  (4000 characters) keeps its first quarter and its last three quarters there, around a line that
  says how many characters were left out, with `final_message_clipped`, `final_message_chars` and
  a `note`. `"full": true` gives all of it.
- **Other calls go on.** A wait runs on a thread of its own, so the agent's other calls are
  answered while it waits. A host that gives up the call (`notifications/cancelled`) stops
  the wait, and the call gets no answer; the jobs go on. When the host disconnects, the server
  stops its waits and exits at once. `hufu_mission_wait` works the same way.

**In Claude Code, a background task.** A host that supports MCP background tasks (the tasks
extension, `io.modelcontextprotocol/tasks`) gets `hufu_wait` and `hufu_mission_wait` as a task: Hufu
answers the call at once, and the host follows the task with `tasks/get` until the wait is over.
Claude Code does this in the terminal and, from version 2.1.331, in the desktop app's local sessions
and the VS Code extension. It moves the call to the background at once and, when a job ends, hands
the answer to your agent as a task notification. Your agent goes on working instead of polling, and
if it is idle when the answer arrives, it starts on it unprompted. Claude Code does this for calls
of the main conversation and, in recent versions, of its subagents, not in a one-shot `claude -p`
run, and not for a server configured in Claude Desktop's `claude_desktop_config.json`; details are
in the [agent landscape](../research/agent-landscape.md#311-mcp-background-tasks-in-claude-code).

- As a task, a wait lasts until what it waits for happens (one job ended, or all of them with
  `until: all`), whatever `timeout_s` says.
- While it runs, `tasks/get` says what it waits for: each job's state, how many minutes it has
  been running and its last activity.
- Cancelling the task (`tasks/cancel`; in Claude Code, TaskStop or stopping it in `/tasks`, not
  Esc) stops the wait, not the jobs.
- The task's id names what it waits for, such as `hufu_wait.any.j_7k2m9x4qpd~0`. A Hufu MCP server
  started anew, for example after Claude Code was restarted and resumed its session, takes the task
  up again.

A host without the extension gets the answers described above.

**Watching a job live.** "Watch the Codex job and tell me as soon as it hits an error."
`hufu logs <job> -f` prints each event as it happens and exits when the job ends. Run under
Claude Code's Monitor tool, each line it prints reaches the agent as a notification;
`grep --line-buffered` keeps only the lines that matter:

```console
$ hufu logs j_7k2m9x4qpd -f | grep --line-buffered -E 'state|answer|denied|error|warning'
```

A line reads `<seq>  <time>  <event>`, and the event starts with what it is: `state`, `says`,
`answer` (the final message), `thinks`, a tool kind such as `edit` or `execute`, `permission`,
`denied`, `plan`, `usage`, `message`, `turn`, `warning` or `error`. With `--json`, each event is
one JSON line.

`hufu mcp` speaks MCP over stdio and accepts the protocol revisions `2025-11-25`, `2025-06-18`,
`2025-03-26` and `2024-11-05`, as well as the handshake-free revision `2026-07-28` with the tasks
extension.

## 10. The daemon

Hufu works without a daemon: every job has its own background runner, and the limits on concurrent
jobs hold either way, as does the order: waiting jobs start in the order they were submitted. The
daemon adds two things:

- a job whose runner died is started again when its retry policy has attempts left (a job with
  `isolation: worktree` goes on in its worktree, with what it did there),
- once an hour, old worktrees and records are cleaned up according to `retention` (without a
  daemon, the runner of a job does this when its job ends; see
  [Freeing disk space](#freeing-disk-space)).

```console
$ hufu daemon start | stop | status
$ hufu daemon run          # in the foreground, for a service manager
```

Stopping the daemon does not touch running jobs. If the daemon dies, jobs left in its queue start
themselves the next time anyone asks for their status.

## 11. Configuration reference

Hufu reads `~/.hufu/config.yaml` and then `.hufu/config.yaml` of the project you are in, which
overrides it key by key. `hufu config path` prints both, `hufu config get [key]` the merged result,
`hufu config validate` every problem at once.

```console
$ hufu config set limits.max_concurrent_jobs 6
$ hufu config set defaults.timeout 45m --project
$ hufu config unset limits.per_profile.codex
```

Values are read as YAML: `4`, `true`, `[a, b]`, `{k: v}`.

| Key | Default | Meaning |
|---|---|---|
| `defaults.permission` | `read-only` | `read-only` or `workspace-write` |
| `defaults.effort` | `default` | |
| `defaults.timeout` | `30m` | Per attempt |
| `defaults.inactivity_timeout` | `10m` | Stop a job whose agent has been silent this long |
| `defaults.approval_timeout` | `10m` | How long a question of a job with `approvals: ask` waits before the action is refused |
| `defaults.isolation` | `none` | Or `worktree` |
| `defaults.result_chars` | `4000` | How much of the final message `hufu result` and `hufu_result` show without `--full` (`full`): a longer one keeps its first quarter and its last three quarters |
| `defaults.retry` | `{max_attempts: 1, on: [rate_limited], backoff: 15s}` | |
| `limits.max_concurrent_jobs` | `4` | Across all agents |
| `limits.per_profile.<name>` | none | Jobs of one profile at a time |
| `roles.advisor` | none | A profile, or `caller`: whoever starts the mission plans and reviews it |
| `roles.executors` | none | Profiles and pools; the first is the default for `hufu run` |
| `profiles.<name>` | presets | See below |
| `pools.<name>` | none | `members`, `strategy`, `description` |
| `capabilities.computer_use` | `{route: dedicated, when_unavailable: error, max_concurrent: 1}` | Plus `agent` |
| `missions.review` | `on_failure` | `always`, `on_failure`, `never` |
| `missions.max_tier` | `workspace-write` | |
| `missions.max_parallel` | `1` | Independent tasks side by side |
| `missions.acceptance_commands` | none | Command prefixes for advisor-written checks |
| `missions.allowed_grants` | none | For example `[{capability: computer_use, apps: [Figma]}]` |
| `missions.budgets` | `{max_tasks: 12, max_rounds_per_task: 3, max_wall_clock: 3h}` | Plus `max_tokens`, `max_cost` |
| `retention.max_age` | `30d` | Records of finished jobs and missions older than this are removed |
| `retention.max_jobs` | `2000` | At most this many finished jobs are kept |
| `retention.raw_max_age` | `7d` | The untouched output of agents (`hufu logs --raw`) goes this long after a job ended; its events and result stay for `retention.max_age`. `off` keeps it as long as the record |
| `retention.worktree_max_age` | `30d` | Worktrees of finished work that no job has used this long are removed, branches stay; `off` keeps them. See [Freeing disk space](#freeing-disk-space) |

A profile:

| Field | Meaning |
|---|---|
| `adapter` | `codex-cli`, `agy-cli`, `grok-cli`, `cursor-cli`, `claude-cli`, `kimi-cli`, `pi`, `acp`, `external` |
| `command` | The argv that starts the agent. Needed for `acp` and `external`; optional elsewhere |
| `model`, `provider` | The default model, passed to the agent as it is; a task can override it. `provider` is for `pi` |
| `effort`, `effort_fallback` | Default effort; `effort_fallback: nearest` uses the closest level the agent has instead of an error (`--effort-fallback`) |
| `permission`, `allow_full_access` | Default tier; `full-access` needs `allow_full_access: true` |
| `account` | A label shown in listings |
| `home` | The agent's login directory for this profile |
| `env` | Names of variables to pass through |
| `env_from` | `{AGENT_VAR: SHELL_VAR}`: pass a variable under another name |
| `vars` | Literal, non-secret variables |
| `args` | Extra arguments for the agent |
| `provides` | `{computer_use: {via: native}}` or `{via: lcu}` |
| `permission_requests`, `allow_execute`, `auth_method` | ACP only, except `allow_execute`: `verified` once checked; command prefixes allowed at `workspace-write` for every agent that takes command rules (Antigravity, Claude Code, Grok Build on macOS and Linux, ACP, adapter programs that declare `command_rules`), and `fetch` for web fetches in ACP, see [Headless runs below `full-access`](#headless-runs-below-full-access); the login method to call |
| `live_input` | `false` runs an agent that can take input while it works (Claude Code, pi, `codex-app`, ACP) one prompt at a time instead; see [Talking to a running job](#talking-to-a-running-job) |
| `own_mcp` | `false` runs this profile's jobs without the MCP servers of the agent's own configuration (`--own-mcp false`); see [Without the agent's own MCP servers](#without-the-agents-own-mcp-servers) |
| `approvals` | `ask` puts actions the tier does not cover to you instead of refusing them (`--approvals ask`); see [Answering a job's questions](#answering-a-jobs-questions) |
| `description` | Shown in listings, and to an advisor choosing an executor |

A full sample: [`doc/examples/config.yaml`](../examples/config.yaml).

Agent processes get a small, fixed set of environment variables (such as `PATH`, `HOME`, locale and
proxy settings) plus the ones a profile names. Nothing else from your shell reaches them.

## 12. Task files

Anything `hufu run` takes as flags can be written down. Flags override the file.

```yaml
version: 1
title: Share one in-flight token refresh
prompt: |
  Refactor the token refresh logic under src/auth so that concurrent callers
  share a single in-flight refresh request.
agent: codex-any
permission: workspace-write
effort: high
timeout: 45m
isolation: worktree
acceptance:
  - command: npm test -- auth
  - paths: {allow: ["src/auth/**", "test/auth/**"], deny: ["**/*.lock"]}
strict_permissions: false
depends_on: []
retry: {max_attempts: 2}
grants:
  - {capability: computer_use, apps: [Figma]}
computer_use: {route: dedicated, agent: desk}
labels: {area: auth}
```

Other keys: `images` (a list of image files, resolved like `cwd`), `approvals` (`deny` or `ask`), `own_mcp` (`false` leaves out the agent's own MCP servers), `cwd`, `add_dirs` (a list of directories; relative ones are taken from the task file's directory, like `cwd`), `model`, `inactivity_timeout`, `output: {schema: ...}`.

## 13. Exit codes and JSON output

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Internal error |
| 2 | Usage or configuration error; nothing was started |
| 3 | The job failed |
| 4 | Cancelled |
| 5 | Timed out |
| 6 | `wait` gave up; the job is still running |
| 7 | Lost: the runner died |
| 8 | Rejected by an acceptance check |
| 9 | Something waits for you: `hufu mission wait` with `caller` as the advisor, or `--wait` and `hufu wait` on a job with `approvals: ask` that has a question |
| 10 | The agent is not installed or not logged in. From `hufu up` and `hufu init`: no supported agent is installed at all |

`--json`, before the command, prints one JSON document with `"v": 1` instead of text:
`hufu --json status j_...`. An error is then a document too: `{"v": 1, "error": {"kind": ..., "message": ...}}`.

## 14. Where things are stored

Everything is under `~/.hufu` (or `$HUFU_HOME`):

```text
~/.hufu/
├── config.yaml
├── jobs/j_<id>/        spec.json, state.json, events.ndjson, result.json, raw/stdout.log, raw/stderr.log;
│                       inbox/ and messages/ for what you sent with `hufu send`, inbox.closed once it ended;
│                       asks/ for your answers, prompt.txt for an agent that reads its prompt from a file
├── missions/m_<id>/    mission.json, plan.json, ledger.ndjson, report.md; caller-*.json while an answer of yours waits to be taken up
├── worktrees/          git worktrees of isolated jobs and missions
└── run/                slots of running jobs, the daemon's pid file and log, prune.json (the last automatic cleanup),
                        quota/ (the last report on each profile's usage limits)
```

What finished work leaves here is cleaned up by itself; see [Freeing disk space](#freeing-disk-space).
Every file, who writes it and when it goes: [storage](../technical/storage.md).

Files are plain JSON and text, so that you can read them, and so that any session can pick up a
job another one started. Prompts and agent output are stored here unencrypted; keep the directory
private.

## 15. Troubleshooting

| What you see | What to do |
|---|---|
| `hufu up` ends with `not ready: no supported agent is installed` (exit 10) | No agent is installed, so nothing was set up. Install and log in to one of the agents the output lists, then run `hufu up` again |
| `only one agent is in use` | Not an error: your one agent is both advisor and only executor. Add a second agent or account, then `hufu config set roles.executors "[<first>, <second>]"` |
| `configuration kept`, but the file names no agent | The file was written before any agent was installed. `hufu init --force` rewrites it from the agents found |
| Exit 10, `agent_unavailable` | The agent's program is not on `PATH`, or another program answers to its name. `hufu agents --probe` shows which program is looked for |
| Exit 10, `auth_required` | Log the agent in, or export the variable named in the message and list it in the profile's `env`. `codex-app` does not read `CODEX_API_KEY`: save the key once with `codex login --with-api-key` |
| `cannot enforce permission ...` | That agent has no such tier. Pick another tier or another profile; `hufu agents` lists them |
| `effort ... has no mapping` | Use a level `hufu agents` lists for that profile, or `hufu profile set <name> --effort-fallback nearest` |
| A result warns that calls to MCP tools failed | `tool_failures` (in `hufu result`: "MCP tools that failed for the agent") names each server and tool with what it said. The server is the agent's own: mend its entry in that agent's MCP configuration. A server that starts in your terminal but not here often needs the full path of its program, or a variable the profile does not pass on (`env`) |
| The agent rejects a model id, or a level for that model | `hufu models <profile>` lists the ids the agent offers and each model's levels |
| A job's warnings say `Cursor became Grok Build` | The `cursor` profile ran `grok`, because Cursor's old CLI is gone. Nothing is wrong; name `grok` in your configuration to lose the warning |
| A `cursor` profile reports that its program is Grok | The program behind `cursor-agent` or `agent` is Grok, and the profile sets something of Cursor's own (`home`, `model`, `command`, `args`, variables), so Hufu does not turn it over. Use a `grok` profile with Grok's settings, or run `cursor-agent update --channel cursor` to get Cursor's old CLI back |
| A `grok` job does not do all that was asked | In `read-only` and `workspace-write` Grok denies every tool call the tier does not allow and goes on without it. The result lists them under `denied_actions`, each with what would allow it, for example the command in the profile's `allow_execute` (macOS and Linux) |
| A `grok` job ignores the project's `AGENTS.md`, skills or MCP servers | Grok loads them only in a folder you trust. Open the folder in Grok once and trust it |
| An `agy` job fails with `permission_denied` after `continues its session` warnings | Antigravity ended its turn at an action that needs approval (at `read-only` usually a shell command, at `workspace-write` a web request, an MCP tool or a command that has to leave its sandbox), and did so again after three continuations. The detail says `also after 3 continuation(s)` and, where Hufu can tell, `What would allow it: …`, as each denied action's `allow` does: put the command in the profile's `allow_execute` (at `workspace-write`), pass `--add-dir` for a file outside the workspace, add a rule to `permissions.allow` of `~/.gemini/antigravity-cli/settings.json` (Hufu adds that file to every run), give the task `full-access`, or resume the conversation with other instructions |
| An `agy` answer is only a note such as "waiting for the subagent" | Antigravity handed the work to a subagent and ended its turn. Hufu continues its session up to three times; if the warning `the answer may be incomplete` is in the result, resume the job yourself and ask for the answer, or give the task to another profile |
| `grok` refuses `workspace-write` on Windows | Grok's sandbox exists on macOS and Linux only, so Hufu cannot keep writes inside the workspace there. Use `read-only`, or `full-access` with care |
| A Codex profile is refused for `-c approval_policy` | Since 1.1 the lower tiers pin `approval_policy="never"`, so that an approval reviewer in `config.toml` cannot widen the sandbox; set `permission` instead |
| A Codex job ignores the project's `.codex/config.toml` or its MCP servers | Codex 0.169 and later keep them off in a directory Codex does not trust. Run `codex exec --trust` there once. Codex remembers it, and the project's MCP servers then run outside the sandbox |
| A `kimi` job runs on after its answer | Kimi's print mode waits for background tasks, such as a server it started. Hufu ends that wait shortly before the job's inactivity limit; `KIMI_CODE_BACKGROUND_PRINT_WAIT_CEILING_S` in the profile's `vars` sets another limit, in seconds |
| `the prompt is too long for this agent`, or `too long for the command line` | The agent takes its prompt as a command-line argument, and the system limits those (128 KiB on Linux, about 32,000 characters on Windows). This concerns Kimi Code before 2.11.0, where updating it is enough, and Cursor's old CLI. Put the long part in a file in the workspace and name it in the prompt, or use an agent that reads its prompt from standard input, such as Codex or Claude Code. A pool goes on to its next member by itself |
| `tier_violated` | A read-only job changed files. The changes are listed in the result |
| `hufu wait` ends with code 9, or `hufu status` shows a question | The job has `approvals: ask` and waits for you: `hufu approve <job>`, or add `--deny` |
| `hufu agents` says an account's usage limit is used up, and it is not | The mark comes from the last report. `hufu usage <name>` asks again; for an agent that cannot be asked it goes with the next job the account finishes |
| A job stays `queued` | It waits for a free slot (`hufu status <job>` says so; see `limits`), for a job it depends on, or for the display |
| `lost` | The runner process died, for example at a reboot. `hufu resume` or run it again; with the daemon and `--retry` this is automatic |
| `hufu update` says `cannot write next to ...` | The program was installed by another user or by a package manager. Run the update as that user, or run the install script again |
| `hufu update` says `checksum mismatch` | The download is damaged or is not what the release published. Nothing was changed. Try again; if it repeats, do not install the file |
| `hufu update` builds from source, or says `building from source needs Rust` | There is no release with a binary for this platform where Hufu looked. Install Rust from <https://rustup.rs>, or check `HUFU_DOWNLOAD_BASE` |
| After `hufu update`, an agent still shows the old tools | Its MCP server was started before the update. Restart that agent. `hufu setup` brings the Hufu skill up to date |
| `hufu doctor` says the Hufu skill is missing or from another version | Run the `hufu setup` command it names, then start a new session of that agent |
| Nothing works | `hufu doctor`, then `hufu doctor --self-test` |

## 16. Known limits

- **Kimi Code print mode and pi cannot be sandboxed** by their own means: Kimi supports only
  `full-access`, pi only `read-only` and `full-access`. `kimi-acp` has all tiers once you mark it
  verified, with the gaps named in [section 5](#5-permissions-and-effort).
- **Grok Build on Windows** has no sandbox, so `workspace-write` is not offered there, and allowed
  commands do not apply.
- **Antigravity on Windows** takes a rule for a command in PowerShell or cmd only when it matches
  the whole line, so an allowed command with arguments is refused there.
- **Kimi Code reports no tokens over ACP**, and what a background subagent has not finished when the
  turn ends is lost.
- **Timeouts are per attempt.** A job with `--retry 3` can run three times its timeout.
- **A lost job's agent process is not killed automatically.** Hufu will not kill by a process id
  that may have been reused. `hufu cancel --force <job>` does it on request.
- **A host without MCP background tasks has to ask again.** There `hufu_wait` answers after at most
  `timeout_s` (600 seconds at most), and the agent calls it again while the jobs run; Hufu sends
  nothing on its own when a job ends.
- **Windows.** A cancelled agent is stopped by ending its process tree at once, since there is no
  polite signal to send. Processes that outlived their parent are not found by that.
