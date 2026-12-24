<p align="center">
  <img src="doc/assets/hufu-banner.svg" alt="Hufu: any agent holds the tally, any agent does the work" width="100%">
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-d9931f"></a>
  <a href="https://github.com/kverona-ai/hufu/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/kverona-ai/hufu/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/kverona-ai/hufu/releases/latest"><img alt="Release: 1.5.1" src="https://img.shields.io/badge/release-1.5.1-2e7d32"></a>
  <a href="doc/deployment/deployment.md"><img alt="Linux, macOS, Windows" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-4b6bfb"></a>
  <a href="doc/adr/0007-implement-in-rust.md"><img alt="Written in Rust" src="https://img.shields.io/badge/built%20with-Rust-b7410e"></a>
  <a href="https://github.com/kverona-ai/hufu/issues"><img alt="Issues welcome" src="https://img.shields.io/badge/issues-welcome-8e44ad"></a>
</p>

# Hufu

**Hufu is a multi-agent dispatch layer with a pluggable commander.** Any coding agent or model can
act as the advisor that plans and reviews, and so can the agent you are talking to, even one Hufu
cannot start itself, such as Claude Desktop. Any other agent can be dispatched to do the work. One
task spec, one set of commands and one result format, whichever agents are on either side.

Hufu 1.5 drives Codex, Claude Code, Antigravity, Grok Build (which Cursor became on 30 November
2026), Kimi Code, pi (and through it OpenRouter, DeepSeek, Z.ai and other model APIs) and any agent
that speaks the Agent Client Protocol. It runs on Linux, macOS and Windows as one self-contained
program, every release comes with prebuilt binaries for six platforms, and it is in use on the
maintainer's own Mac, dispatching to real, logged-in agents.

[Install](#install-and-start) · [What you can say](#what-you-can-say) ·
[Agents](#agents) · [The Hufu skill](#the-hufu-skill) ·
[User guide](doc/guide/user-guide.md) · [Release notes](doc/releases/v1.5.1.md)

## Why

Most developers now have several coding agents installed, each with its own strengths, quotas and
prices. Getting one to hand work to another is done with one-off glue, and the glue fails in the
same ways:

- **Every agent is driven differently.** Different flags, output formats and exit codes.
- **Permission defaults disagree wildly.** Run headless, one agent is read-only and the next
  approves everything. The same script is safe on one and dangerous on another.
- **Long tasks die with the session** that started them.
- **The commander is hard-wired.** Swapping the planner for a different agent means starting over.

Hufu replaces the glue with a small local scheduler: one binary, no service to run, nothing sent
anywhere except to the agents you already use.

## Install and start

### Let your agent install it

This is the main way to install Hufu. Paste this into the coding agent you already use (Claude
Code, Codex, Grok Build, Kimi Code, Antigravity, or any other agent that can run commands):

```text
Install and configure Hufu on this machine. Follow the guide at
https://raw.githubusercontent.com/kverona-ai/hufu/main/doc/guide/agent-install.md
and tell me what you changed and what is left for me to do.
```

The agent checks the machine, runs the installer and `hufu up`, verifies the result with
`hufu doctor`, and reports back. What is usually left for you:

- **log in** to any agent that is not logged in yet. Hufu installs no agents and logs in for nobody,
  so you need at least one agent CLI installed and logged in;
- **restart your agent**, so that it sees Hufu's tools.

How many agents you have matters:

| Agents installed | What `hufu up` does |
|---|---|
| None | Stops before changing anything, lists how to install and log in to each supported agent, and exits with code 10. Install one, then run `hufu up` again |
| One | Sets everything up, and tells you that this agent is both the advisor and the only executor: it plans, does and reviews the work by itself. Add a second agent, or a second account of the same one, to get what Hufu is for |
| Two or more | Sets everything up. The first agent found advises, and all of them execute |

After that, configuring Hufu is a conversation with any connected agent: "add my second Codex
account and make a pool of both", "make Claude the advisor", or "make yourself the advisor"
(`caller`, for an agent such as Claude Desktop that Hufu cannot start). API keys stay in your
shell; Hufu stores only the names of the variables.

The guide the agent follows is [doc/guide/agent-install.md](doc/guide/agent-install.md). An agent
that is only given this repository finds it through [AGENTS.md](AGENTS.md) and [llms.txt](llms.txt).

### Or install it by hand

```bash
# macOS and Linux
curl -fsSL https://raw.githubusercontent.com/kverona-ai/hufu/main/src/install/install.sh | sh -s -- --up
```

```powershell
# Windows (PowerShell)
$env:HUFU_UP = "1"; irm https://raw.githubusercontent.com/kverona-ai/hufu/main/src/install/install.ps1 | iex
```

The installer puts one file, `hufu`, on your machine. `--up` then runs **`hufu up`**, the one
command that sets everything up:

1. writes a first configuration from the agents it finds on your machine,
2. registers Hufu's MCP server with those agents, so that each of them can dispatch through Hufu,
3. starts the optional daemon,
4. checks the result and tells you what is still missing (for example a login).

`hufu up` asks no questions. It prints `ready` only when an agent can actually take work; with no
agent installed it stops at step 1 and says what to install.

Prefer to build it yourself? `cargo install --git https://github.com/kverona-ai/hufu hufu-cli --locked`
(Rust 1.89 or newer). More ways to install: [deployment guide](doc/deployment/deployment.md).

### Keep it up to date

```console
$ hufu update            # move to the newest release
$ hufu update --check    # only say whether there is a newer one
```

`hufu update` downloads the newest release, checks its SHA-256 sum, makes sure the new program
starts, and only then replaces the old one. It restarts the daemon if one was running and ends with
`hufu doctor`. Running jobs finish with the version they started with, and your configuration and
job records are not touched. Run `hufu setup` afterwards to bring the [Hufu skill](#the-hufu-skill) up to
date. `--version v1.0.0` installs a particular release, which is also the
way back to an older one. Or ask your agent: "update Hufu". Afterwards, restart the agents that
have Hufu connected, so that they pick up the new version.

## What you can say

You talk to the agent you already use; it calls Hufu. After the install and a restart of your agent,
try these:

| You say | What happens | More |
|---|---|---|
| "Have Codex review src/auth for race conditions." | Codex works in the background, read-only. Your agent reads the result and reports | [Who gets the work](#who-gets-the-work) |
| "Use gpt-6.2-sol at high effort for that." | Model and effort for this one job | [Model and effort](#choose-the-model-and-the-effort) |
| "Have Codex fix the auth tests in a worktree. It only counts when `npm test` passes." | The job works on a branch of its own, and Hufu runs the check itself | [Check the work](#check-the-work-and-bring-it-back) |
| "Ask Codex and Antigravity whether this migration is safe, and compare." | Two jobs side by side, one comparison | [Who gets the work](#who-gets-the-work) |
| "Tell it to leave the public API alone." | The message reaches the running job. No second job | [Talk to a job](#talk-to-a-job-while-it-works) |
| "Ask me before it does anything it may not do." | The job waits for your yes or no | [Let a job ask you](#let-a-job-ask-you) |
| "Give Codex this screenshot and have it fix the header." | The image goes with the task | [Images](#images-and-two-tries-from-one-session) |
| "How much of my Codex accounts is left?" | Each limit, how much is used and when it resets | [Usage limits](#see-what-is-left-of-each-account) |
| "Migrate the HTTP client to async/await. Claude plans and reviews, Codex and Antigravity do the work." | A mission: planned, carried out, checked and reviewed | [Missions](#missions) |
| "Add my second Codex account and make a pool of both." | Hufu's configuration changes, checked before it is written | [Pools](#pools-interchangeable-executors) |

### New in 1.5

- **[What is left of each account](#see-what-is-left-of-each-account)**: `hufu_usage` asks Codex,
  Antigravity and Grok Build 2.x, and a pool tries a used-up account last.
- **[A job can ask you](#let-a-job-ask-you)** before it does something its tier does not cover.
- **[Images with a task, and two tries from one session](#images-and-two-tries-from-one-session).**
- **[The Hufu skill](#the-hufu-skill)** (1.5.1), which teaches your agent to work with Hufu, is rewritten,
  and `hufu setup` installs it for Codex, Grok Build, Kimi Code and Antigravity, too.
- **Clearer trouble**: a failed tool call says why, and a waiting job says what it waits for.

Everything else, and the one default that changed: release notes of [1.5.0](doc/releases/v1.5.0.md) and
[1.5.1](doc/releases/v1.5.1.md).

## How it works

```mermaid
flowchart LR
    subgraph Callers["Who holds the tally"]
        A1["Any agent with MCP<br/>Claude Code, Codex, Grok Build, ..."]
        A2["Any agent or model<br/>as managed advisor"]
        A3["Scripts and CI"]
    end

    H["<b>Hufu</b><br/>validate · dispatch · record · check"]

    subgraph Executors["Who does the work"]
        E1["Codex"]
        E2["Antigravity"]
        E3["Grok Build"]
        E4["Kimi Code"]
        E5["Claude Code"]
        E6["pi → OpenRouter,<br/>DeepSeek, Z.ai, Kimi"]
        E7["Any ACP agent"]
    end

    A1 --> H
    A2 --> H
    A3 --> H
    H --> E1
    H --> E2
    H --> E3
    H --> E4
    H --> E5
    H --> E6
    H --> E7
    H <--> S[("Jobs on disk")]
```

1. A caller submits a **task**: a prompt, an agent profile, a permission tier, an effort level and
   optional acceptance checks.
2. Hufu validates it against what that agent can really do, then launches the agent with
   **explicit** flags, in a process that does not depend on the caller.
3. Everything is recorded on disk. Any later session can ask for the status or the result.
4. A **tally check** compares the result with the task's acceptance criteria before the work
   counts as done.

## Key ideas

| | |
|---|---|
| 🐯 **Pluggable commander** | Advisor and executor are roles set in configuration, not code. The same agent can plan one mission and execute in the next. The advisor can also be `caller`: the agent you talk to plans and reviews the mission itself while Hufu runs it. [Missions you advise yourself](#missions-you-advise-yourself) |
| 📜 **One task spec** | The same YAML drives Codex, Antigravity, Grok Build, Kimi Code, Claude Code, pi and any ACP agent |
| 👥 **Many executors, many accounts** | Any number of profiles, including several accounts of the same agent. Pools fail over or rotate between them. [Who gets the work](#who-gets-the-work) |
| 💬 **Talk to a running job** | Correct or add to a job while it works, the way you type into Claude Code while it works: the message joins the current turn, or interrupts it like Esc. No second job, nothing to explain again. [How](#talk-to-a-job-while-it-works) |
| 📊 **Knows what is left** | See how much of each account's usage limits is left before you hand out work. A pool tries a used-up account last until it resets. [How](#see-what-is-left-of-each-account) |
| 🙋 **Ask me first** | A job can wait for your yes or no when its agent needs something its tier does not cover, instead of going on without it. [How](#let-a-job-ask-you) |
| 💾 **Jobs outlive sessions** | State, logs and results live on disk. Lose the session, keep the work |
| 🧹 **Cleans up after itself** | Old worktrees, records and logs go on their own; branches with work on them stay. [Keep the disk tidy](#keep-the-disk-tidy) |
| 🔒 **Explicit permissions** | Three tiers, `read-only`, `workspace-write`, `full-access`, translated per agent. A tier an agent cannot honour is refused, never widened, and a read-only job that changed files is failed. [What each tier allows](#what-a-job-may-do) |
| 🎚️ **Model and effort per task** | Choose the model and the reasoning effort per task, per profile or as a default. One effort scale, `low` to `xhigh` and `max`, is mapped to each agent's own control; an unmappable level is an error, not a silent skip. Hufu asks each agent which models it offers. [How to set them](#choose-the-model-and-the-effort) |
| ✅ **Tally check** | Exit code `0` is not success. Acceptance checks decide whether work is accepted. [Check the work](#check-the-work-and-bring-it-back) |
| 🔌 **MCP in, ACP out** | Any agent that speaks MCP can drive Hufu and even configure it. Any agent that speaks ACP can be driven with a few lines of configuration |
| 🖥️ **Computer use, routed** | A task can be granted desktop control. The work goes to a dedicated operator profile or to any executor that supports it, always behind an explicit grant |
| 🦀 **One binary** | Written in Rust. A single self-contained `hufu` for Linux, macOS and Windows, with no runtime to install |

## Command line and configuration file

Everything an agent does through Hufu works on the command line, too. Hand a task to another agent and
keep working:

```console
$ hufu run --agent codex --permission workspace-write --isolation worktree \
    --accept "npm test" "Refactor the token refresh logic under src/auth and keep the tests green"
j_7k2m9x4qpd

$ hufu status j_7k2m9x4qpd
$ hufu wait j_7k2m9x4qpd
$ hufu result j_7k2m9x4qpd
```

Let any model be the commander of a whole mission:

```console
$ hufu mission start --advisor claude --executors codex,kimi-acp,agy \
    "Migrate the HTTP client from callbacks to async/await; keep the tests green"
```

Describe agents once, as profiles. Several accounts of one agent are just several profiles:

```yaml
roles:
  advisor: claude                  # one advisor: a profile, or `caller` to plan and review yourself
  executors: [codex-any, agy]      # any number of executors: profiles or pools

profiles:
  codex:
    adapter: codex-cli
    effort: high
  codex-work:                      # a second Codex account
    adapter: codex-cli
    account: work
    home: ~/.codex-work            # that account's own login directory
  or-reasoner:                     # any OpenRouter model, through the pi harness
    adapter: pi
    provider: openrouter
    model: vendor/model-slug
    env: [OPENROUTER_API_KEY]      # the variable's name; the value stays in your shell

pools:
  codex-any:
    members: [codex, codex-work]
    strategy: failover             # or round-robin, least-busy

capabilities:
  computer_use:
    route: dedicated               # or executor: the job's own agent operates the desktop
    agent: claude                  # any profile that declares it supports computer use
```

The same can be done without opening the file (`hufu profile add`, `hufu pool add`,
`hufu config set`), or by asking any connected agent to do it through Hufu's MCP tools.

More samples: [`doc/examples/`](doc/examples/). Every command and setting: [user guide](doc/guide/user-guide.md).

## Agents

| Agent | Adapter | How Hufu drives it | Tiers | Models listed by |
|---|---|---|---|---|
| Codex (OpenAI) | `codex-cli` | `codex exec --json` | all three | `codex debug models` |
| Codex, through its app server | `codex-app` | `codex app-server`, the protocol of Codex's IDE extension; messages join the running turn | all three | `codex debug models` |
| Claude Code (Anthropic) | `claude-cli` | `claude -p` with streamed JSON input and output | all three | Claude Code's model page, copied by Hufu |
| Antigravity (Google) | `agy-cli` | `agy -p --output-format stream-json` | all three | `agy models` |
| Grok Build (xAI), which Cursor became; the unified 2.x and the classic 1.x line | `grok-cli` | `grok -p --output-format streaming-json`, in `dontAsk` mode with explicit allow rules and Grok's sandbox | all three (`read-only` and `full-access` on Windows) | `grok models` |
| Kimi Code (Moonshot) | `kimi-cli` | print mode, resumable | `full-access` only | Kimi's `config.toml` |
| pi, and through it OpenRouter, DeepSeek, Z.ai, Kimi, Qwen, MiniMax and more | `pi` | RPC mode | `read-only`, `full-access` | `pi --list-models` |
| Kimi Code, Antigravity, Grok Build, Gemini CLI, OpenCode, Goose, Qwen Code and other ACP agents | `acp` | Agent Client Protocol v1; Hufu answers every permission request | `full-access` until the agent is marked verified, then all three | the session's model option |
| Cursor's old CLI, where it is still installed | `cursor-cli` | `cursor-agent -p --output-format stream-json` | all three | `cursor-agent models` |
| Anything else | `external` | your own adapter program, a small JSON protocol | what it declares | n/a |

Presets exist for each of them (`codex`, `codex-app`, `claude`, `agy`, `grok`, `kimi`, `pi`; over ACP
`kimi-acp`, `agy-acp`, `grok-acp` and `dsh`; for Cursor's old CLI `cursor` and `cursor-acp`), so an
installed agent works without configuration. `hufu agents` shows what your own profiles can do,
`hufu agents --probe` checks installation and login, and `hufu models <profile>` lists the models and
effort levels the agent itself offers.

`dsh` is DeepSeek Harness, a developer preview that uploads its session logs to deepseek.com until you
turn that off in its settings, so Hufu never picks it by itself.

**Cursor is Grok Build now.** The two merged on 30 November 2026, so the agent to use is `grok`. A plain
`cursor` profile goes on working: where Cursor's old CLI is gone, Hufu runs the job with Grok and says
so in the result. [The details](doc/guide/user-guide.md#2-the-ideas-in-one-minute).

**What a task can carry, and for whom.** A task that needs something its agent cannot do is refused
before it starts.

| | Codex | Claude Code | Antigravity | Grok Build | Kimi Code | pi | ACP agents |
|---|---|---|---|---|---|---|---|
| Images (`images`) | ✅ | ✅ | over ACP | ✅ | over ACP | ✅ | where the agent has it |
| A follow-up in a copy of the session (`fork`) | ✅ | ✅ | over ACP | ✅ | over ACP | ✅ | where the agent has it |
| Ask you about refused actions (`approvals: ask`) | with `codex-app` | ✅ | over ACP | over ACP | over ACP | | ✅ |
| Leave out the agent's own MCP servers (`own_mcp: false`) | ✅ | ✅ | | | | ✅ | |
| Usage limits (`hufu usage`) | ✅ | during a job | ✅ | ✅ (2.x) | | | |
| More directories beside the workspace (`add_dirs`) | ✅ | ✅ | ✅ | | ✅ | | where the agent has it |

**What was tried with real agents.** Every adapter was verified against the real, logged-in agent on
the maintainer's own Mac before 1.4.0, and follows its agent's documentation and public source
since. Of the changes of 1.4.0, Codex and Antigravity ran real tasks; of Claude Code and Grok Build
1.x only the flags and the login check were tried, and Kimi Code, pi and Grok Build 2.x were read,
not run. Of what is new in 1.5.0, Codex (usage limits, an image, a fork, a refused approval) and
Antigravity (usage limits) were tried for real on 24 December 2026; the rest is tested against fakes
of the agents. The evidence for each agent is in the [agent
landscape](doc/research/agent-landscape.md).

### What a job may do

| Tier | The agent may |
|---|---|
| `read-only` (default) | Read the workspace, with a few read-only commands (`ls`, `cat`, `grep`, `git status` and the like) where the agent takes such rules. A job that changed files fails |
| `workspace-write` | Also change files in the workspace. Codex and Antigravity run any command in their own sandbox; for the others, name what they may run in the profile's `allow_execute` (`npm test`) |
| `full-access` | Anything your user account can do. It has to be asked for |

- **Nothing is widened silently.** An agent that cannot keep to a tier refuses the task before it
  starts.
- **A refused action is listed** under `denied_actions`, with what would allow it next time. An agent
  that ends its turn there is told to go on without it, up to three times.
- **Your own rules in an agent apply on top.** What you allowed in the agent itself also holds in
  Hufu's runs. `hufu doctor` lists the rules that go beyond the lower tiers.
- **Every job lists the files it changed**, also in a folder that holds several repositories. Jobs
  that write to one folder at the same time are told so.
- **A failed MCP tool is named** under `tool_failures` with what it said, so you mend the server
  instead of sending the job again.

How each agent is held to its tier: [Permissions](doc/guide/user-guide.md#5-permissions-and-effort).

## Use it from any agent

`hufu setup` (part of `hufu up`) registers Hufu's MCP server with Claude Code, Codex, Grok Build, Kimi
Code, Antigravity and Cursor, and installs the [skill](#the-hufu-skill); `hufu setup --agent generic --print` shows the entry for any other host.
The connected agent then has 29 tools:

| For | Tools |
|---|---|
| Handing work off and following it | `hufu_agents`, `hufu_models`, `hufu_usage`, `hufu_submit`, `hufu_status`, `hufu_wait`, `hufu_result`, `hufu_logs`, `hufu_send`, `hufu_approve`, `hufu_resume`, `hufu_cancel` |
| Missions | `hufu_mission_start`, `hufu_mission_status`, `hufu_mission_wait`, `hufu_mission_answer`, `hufu_mission_pause`, `hufu_mission_resume`, `hufu_mission_abort` |
| Configuration | `hufu_config_get`, `hufu_config_set`, `hufu_profile_set`, `hufu_profile_remove`, `hufu_pool_set`, `hufu_pool_remove`, `hufu_init`, `hufu_setup` |
| Health and disk | `hufu_doctor`, `hufu_prune` |

### The Hufu skill

The tools say what an agent can call. The [skill](src/integrations/claude-code/SKILL.md) teaches it to
work with them: when to hand something off and to whom, what the prompt must contain, which tier and
checks to ask for, how to correct a running job, and what to read before it trusts a result.

`hufu setup` installs it: for Claude Code in `~/.claude/skills`, and for Codex, Grok Build, Kimi Code and
Antigravity once in `~/.agents/skills`, which all four read. Agents load it by themselves when a request
fits, in sessions started afterwards. You can also call it by name, for example `/hufu` in Claude Code
or `$hufu` in Codex.

**After an update, run `hufu setup` again**: `hufu update` leaves the skill alone. `hufu doctor` says
when a copy is not this version's. Other hosts: [user guide](doc/guide/user-guide.md#the-hufu-skill).

## Choose the model and the effort

Every executor runs with a model and a reasoning effort. Each can be set in three places, and the
first one that says something wins:

| | Where | Applies to |
|---|---|---|
| 1 | **The task**: `model` and `effort` on `hufu_submit` (`-m` and `-e` on `hufu run`, `model:` and `effort:` in a task file) | That one job |
| 2 | **The profile**: its `model` and `effort` | Every job of that profile |
| 3 | **`defaults.effort`** in the configuration (effort only) | Everything else |

When none of them says anything, the agent uses its own default model and effort.

### From inside your agent

This is the usual way. Say what you want to any agent that has Hufu connected (Claude Code, Codex,
Grok Build, ...), and it makes the tool call for you.

**Which models are there?**

> Which models can Hufu's Codex use, and at what effort?

```jsonc
// hufu_models
{ "agent": "codex" }
```

The agent is asked directly (here with `codex debug models`), so the answer lists the ids your
account really has, each with its effort levels and default level, and the effort values Hufu
accepts for that profile.

**For one task.**

> Have Codex review src/auth for race conditions. Use gpt-6.2-sol at high effort.

```jsonc
// hufu_submit
{
  "agent": "codex",
  "prompt": "Review src/auth for race conditions. Give the file and line of each finding.",
  "model": "gpt-6.2-sol",
  "effort": "high"
}
```

**For every task of one executor.** Give the combination a name, as a profile. Its description is
what your agent, or the advisor of a mission, later reads when it picks an executor:

> Add a Hufu profile "codex-deep": Codex with gpt-6.2-astra at xhigh effort, for hard design and
> debugging work.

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

**As the default for everything.**

> Make medium the default effort in Hufu.

```jsonc
// hufu_config_set
{ "key": "defaults.effort", "value": "medium" }
```

To see what would be passed before anything runs, ask for a dry run ("show me the command first"):
`hufu_submit` with `"dry_run": true` returns the exact command line and starts nothing. After a
job, the `agent` block of `hufu_result` names the profile, model and effort that really ran.

### The effort scale

There is one scale for every agent: `off`, `low`, `medium`, `high`, `xhigh`, `max`. `default`
passes nothing and lets the agent decide, and `native:<value>` passes the agent's own value
through, for example `native:ultra` for Codex (which hands the work to subagents) or
`native:ultracode` for Claude Code.

- **A level an agent does not have is an error**, raised before anything starts. With
  `effort_fallback: nearest` on the profile, Hufu takes the closest level it has and says so.
  `defaults.effort` is milder: an agent without that level uses its own default, with a warning.
- **A model can have fewer levels than its agent.** `hufu models` shows them where the agent lists them.
- **A model id is passed on as it is.** Hufu keeps no list of its own; the agent decides whether the id
  exists.

Which levels each agent has, and what Hufu passes for them:
[Model and effort](doc/guide/user-guide.md#model-and-effort).

### From the command line

```console
$ hufu models codex                                         # what the agent offers
$ hufu run -a codex -m gpt-6.2-sol -e high "Review src/auth for race conditions"
$ hufu profile add codex-deep --adapter codex-cli --model gpt-6.2-astra --effort xhigh \
    --description "Hard design and debugging work"
$ hufu profile set agy --effort-fallback nearest
$ hufu config set defaults.effort medium
$ hufu run -a codex -m gpt-6.2-sol -e high --dry-run "x"    # print the command line, start nothing
```

## Who gets the work

With several executors configured, Hufu does not spread tasks over them by itself. **Every task
names one profile or one pool**, and who writes that name depends on who is in command:

| Who is in command | Who picks the executor | How |
|---|---|---|
| Your agent, one task at a time (`hufu_submit`) | Your agent | It reads `hufu_agents` (what each profile can do, its model, its description) and names a profile or a pool in `agent` |
| A mission (`hufu_mission_start`) | The advisor: a profile, or your agent itself when the advisor is `caller` | It is given the roster of executors and writes a plan in which every task names one of them. Hufu checks the plan, then runs it |
| Either of them, when the name is a **pool** | Hufu | It picks one member of the pool by the pool's strategy |

`hufu run` without `-a` goes to the first entry of `roles.executors`. `hufu_submit` always names
its agent.

**Dispatching task by task.** You stay in charge through your agent:

> Have Codex fix the failing auth tests in a worktree, and at the same time have Antigravity
> update the API docs. Tell me when both are done.

Your agent makes two `hufu_submit` calls, one with `"agent": "codex"` and one with
`"agent": "agy"`, each with `"permission": "workspace-write"` and `"isolation": "worktree"`, and
then follows both with one `hufu_wait`:

```jsonc
// hufu_wait: returns as soon as the first of the two has ended
{ "jobs": ["j_7k2m9x4qpd", "j_3n8c5w1zte"] }
```

```console
$ hufu wait --any j_7k2m9x4qpd j_3n8c5w1zte
$ hufu logs j_3n8c5w1zte -f | grep --line-buffered -E 'state|answer|error'
```

**How the outcome reaches your agent.**

- **The first job that ends comes back at once**, with the end of its final message, where agents put
  their conclusion. The others are listed under `pending`, to wait for next.
- **In Claude Code the wait runs in the background.** Your agent goes on working and gets the outcome
  as a task notification; an idle agent starts on it unprompted. In other hosts the answer comes after
  at most `timeout_s` (50 s by default), and the agent calls again.
- **Live progress, if you want it.** Under Claude Code's Monitor tool, `hufu logs <job> -f` hands your
  agent each event line as it happens.

Details: [Hearing back from a job](doc/guide/user-guide.md#hearing-back-from-a-job).

### Pools: interchangeable executors

A pool is for profiles that can stand in for each other,
typically several accounts of one agent.

> Make a pool of my two Codex accounts that takes turns.

```jsonc
// hufu_pool_set
{ "name": "codex-any", "members": ["codex", "codex-work"], "strategy": "round-robin" }
```

- At submission Hufu orders the members: `failover` keeps the listed order, `round-robin` starts
  one member further with every job, `least-busy` puts the member with the fewest running jobs
  first.
- A member that cannot take the task as asked (a tier or an effort level it does not have) is left
  out, with a warning. The first member left runs the job.
- The job moves on to the next member only when the one running it is not installed, not logged in
  or rate limited. Work the agent got wrong is not repeated on another account.
- A member whose usage limit is known to be used up is tried last until the limit resets.
- A `model` or `effort` named on the task goes with the job to whichever member runs it. Otherwise
  each member uses its own.

### Missions

In a mission the advisor plans, assigns the tasks and reviews them.

> Start a Hufu mission: migrate the HTTP client to async/await and keep the tests green. Claude
> plans and reviews; codex-deep, codex-any and agy do the work.

```jsonc
// hufu_mission_start
{
  "goal": "Migrate the HTTP client from callbacks to async/await; keep the tests green",
  "advisor": "claude",
  "executors": ["codex-deep", "codex-any", "agy"]
}
```

- The roster is `executors`, or `roles.executors` when it is left out. For each entry the advisor
  sees its description, tiers, effort levels, model and account, and nothing outside the roster.
- In the plan every task names one roster entry, and may set a permission tier and an effort
  level. It cannot set a model: to let the advisor choose between models, make each model a
  profile, like `codex-deep` above, and say in its description what it is good at.
- Hufu validates the plan the way it validates `hufu run`. A plan that names an agent outside the
  roster, or asks for something the chosen agent cannot do, goes back to the advisor once; a
  second invalid plan fails the mission.
- Tasks start in plan order as soon as the tasks they depend on are accepted, up to
  `missions.max_parallel` at a time (default 1).
- A task the advisor sends back for changes returns to the same executor, in the same session
  where the agent can resume one. When a task fails, the tasks that depend on it are skipped.

### Missions you advise yourself

Your agent can be a mission's advisor even when Hufu cannot start it, as with Claude Desktop: set
the advisor to `caller`. Hufu then starts no agent to plan or review. It asks the agent that called
it, and does everything in between: it checks the plan, runs the tasks in order and side by side,
runs the acceptance checks, sends work back for another round and holds the budgets.

> Make yourself Hufu's advisor. Then start a mission to migrate the HTTP client to async/await:
> you plan it, codex-deep and agy do the work, and you review every task.

```jsonc
// hufu_config_set
{ "key": "roles.advisor", "value": "caller" }

// hufu_mission_start: the plan comes with it, or later through hufu_mission_answer
{
  "goal": "Migrate the HTTP client from callbacks to async/await; keep the tests green",
  "executors": ["codex-deep", "agy"],
  "review": "always",
  "plan": { "tasks": [
    { "id": "core", "title": "Port the client", "prompt": "...", "agent": "codex-deep", "permission": "workspace-write" },
    { "id": "docs", "title": "Update the docs", "prompt": "...", "agent": "agy", "permission": "workspace-write", "depends_on": ["core"] }
  ] }
}

// hufu_mission_wait returns once a task waits for your review; hufu_result shows the work.
// hufu_mission_answer
{ "mission": "m_...", "task": "core", "verdict": "revise", "follow_up": "Keep the callback API as a thin wrapper" }
```

- What the mission waits for is listed under `needs`. Started without a plan, it asks for one first,
  with the goal, the roster and the rules.
- A plan that cannot run is refused with every problem, and nothing starts.
- A verdict is `accept`, `revise` with a `follow_up` for the same executor, or `abort`. Failed
  acceptance checks still outrank an `accept`.
- `review` decides when you are asked: `on_failure` (the default), `always` or `never`.

On the command line: `hufu mission start --advisor caller --plan plan.yaml "<goal>"`,
`hufu mission wait <id>` (it exits with code 9 when the mission waits for you), and
`hufu mission answer <id> --plan <file>` or `--task <id> --verdict accept|revise|abort`.

**Limits apply in every case.** At most `limits.max_concurrent_jobs` jobs run at once (default 4),
and `limits.per_profile.<name>` caps one profile. A job over a limit waits as `queued`; it is not
moved to another executor. Waiting jobs start in the order they were submitted, and `hufu status`
says which limit holds one back and how many are ahead of it.

More in the user guide: [advising a mission yourself](doc/guide/user-guide.md#advising-a-mission-yourself),
[pools](doc/guide/user-guide.md#pools),
[model and effort](doc/guide/user-guide.md#model-and-effort) and
[missions](doc/guide/user-guide.md#7-missions).

## Check the work and bring it back

An agent that says "done" has not proved anything. Give a task checks, and Hufu runs them itself when
the agent is finished:

> Have Codex share one token refresh between concurrent callers, in a worktree. It may touch only
> src/auth and its tests, and the auth tests must pass.

```jsonc
// hufu_submit
{
  "agent": "codex",
  "prompt": "In src/auth/refresh.ts, make concurrent callers share one in-flight refresh. ...",
  "permission": "workspace-write",
  "isolation": "worktree",
  "acceptance": [
    { "command": "npm test -- auth" },
    { "paths": { "allow": ["src/auth/**", "test/auth/**"] } }
  ]
}
```

```console
$ hufu run -a codex -p workspace-write --isolation worktree \
    --accept "npm test -- auth" --allow-path "src/auth/**" --allow-path "test/auth/**" "..."
```

`hufu_result` (`hufu result <job>`) then answers, in this order:

| Field | The question it answers |
|---|---|
| `state` | Did the run finish? If not, `reason` says why, for example `auth_required` or `rate_limited` |
| `verdict` | Did the work pass? `accepted`, `rejected`, or `unchecked` when the task had no checks. A run can succeed and its work still be rejected; `tally` names the check that failed |
| `denied_actions`, `tool_failures`, `warnings` | What could the agent not do? |
| `changes` | Which files changed, and on which branch? |
| `final_message` | What does the agent say about it? |

**With `isolation: worktree`** the job works in a checkout of its own, on branch `hufu/<job>`, and
everything it changed is committed there. The checkout starts at your last commit, without uncommitted
changes and ignored files such as `node_modules`. Hufu merges nothing by itself: say "merge it", or run
`git diff HEAD...hufu/<job>` and `git merge hufu/<job>`.

**Not right yet?** Say what to change. The message goes to the same job's session, and the same checks
run again.

What to do about each `reason`:
[Reading the result](doc/guide/user-guide.md#reading-the-result). All checks:
[Acceptance checks](doc/guide/user-guide.md#6-acceptance-checks).

## Talk to a job while it works

Gave a job the wrong detail, or thought of one more thing? Tell the job, the way you type into
Claude Code while it works, instead of starting another one:

> Tell j_7k2m9x4qpd to use the blue theme. Then stop it: it should read the docs first.

```jsonc
// hufu_send: by default the agent gets the message as soon as its current tool calls finish
{ "job": "j_7k2m9x4qpd", "message": "Use the blue theme" }

// interrupt: the agent stops now, like Esc, keeps its session and work, and gets the message
{ "job": "j_7k2m9x4qpd", "message": "Stop, read the docs first", "mode": "interrupt" }
```

```console
$ hufu send j_7k2m9x4qpd "use the blue theme"
$ hufu send --interrupt j_7k2m9x4qpd "stop, read the docs first"
$ hufu send --queue j_7k2m9x4qpd "after that, update the changelog"
```

| Mode | In Claude Code | What happens |
|---|---|---|
| `steer` (the default) | typing while it works | the agent gets the message when its current tool calls finish, within its turn; if the turn ends first, the message starts the next one |
| `interrupt` | Esc, then typing | the agent stops now and gets the message; its session and the work in its files stay |
| `queue` | | the message waits until the agent finishes its turn |

The job stays one job: the same agent, session, workspace, model and tier, and one result and one
tally check at the end. This works with every agent. Claude Code, pi, ACP agents and Codex with the
`codex-app` profile take the message while they run; the others are stopped after their current tool
call and go on in the same session (Kimi Code in print mode starts over with every message), which costs a few seconds, so put everything into one message.

- A message to a job that has not started yet becomes part of its prompt. A message to a job that
  has ended continues it in a new job, in the same session and workspace (`continued_as`).
- No message is lost: one that could not be delivered is listed in the result's warnings.
- The time limit covers all turns together.

Details: [Talking to a running job](doc/guide/user-guide.md#talking-to-a-running-job).

## Let a job ask you

An action the job's tier does not cover is refused, and the agent goes on without it. When you would
rather decide yourself, say so:

> Let Claude Code fix the build in /work/app, and ask me before it does anything it may not do.

```jsonc
// hufu_submit
{ "agent": "claude", "cwd": "/work/app", "permission": "workspace-write", "approvals": "ask",
  "prompt": "Fix the build" }

// hufu_wait returns as soon as the job has a question
{ "ask": { "tool": "Bash", "kind": "execute", "detail": "npm install left-pad", "why": "..." } }

// hufu_approve: this one action, yes or no
{ "job": "j_7k2m9x4qpd", "allow": false, "reason": "no new dependencies" }
```

```console
$ hufu run -a claude -p workspace-write --approvals ask --wait "Fix the build"   # exit code 9: a question
$ hufu approve j_7k2m9x4qpd                        # or: --deny --reason "no new dependencies"
```

An answer holds for that one action. Without one within 10 minutes the action is refused, so a job
never hangs on a question. This is off unless you ask for it, and missions never ask. It works with
Claude Code, the `codex-app` profile and ACP agents. Details:
[Answering a job's questions](doc/guide/user-guide.md#answering-a-jobs-questions).

## Images, and two tries from one session

> Give Codex this screenshot and have it fix the header.

```jsonc
// hufu_submit
{ "agent": "codex", "permission": "workspace-write", "images": ["/work/shots/header.png"],
  "prompt": "The header overlaps the logo, see the screenshot. Fix it." }
```

> Take that job's analysis and try it once with a cache and once without.

```jsonc
// hufu_resume, twice: each goes on in its own copy of the session
{ "job": "j_7k2m9x4qpd", "prompt": "Solve it with a cache", "fork": true }
{ "job": "j_7k2m9x4qpd", "prompt": "Solve it without a cache", "fork": true }
```

Only the conversation is copied, not the files: both work in the first job's workspace, so let them
write one after the other. On the command line these are `hufu run --image <file>` and
`hufu resume --fork`. Details: [Images](doc/guide/user-guide.md#images-with-a-task),
[two ways from one session](doc/guide/user-guide.md#trying-two-ways-from-one-session).

## See what is left of each account

> How much of my Codex accounts and Antigravity is left?

```jsonc
// hufu_usage
{ "agents": ["codex-any", "agy"] }
```

```console
$ hufu usage codex-any agy
```

Hufu asks the agents themselves, without a prompt, and shows each limit, how much of it is used and
when it resets. Codex, Antigravity and Grok Build 2.x can say; Claude Code reports a limit only while it
works, and Hufu remembers it. An account that is used up is marked in `hufu agents`, and a pool tries it
last until it resets, instead of losing the start of every job to it. Hufu reads no login for this.
Details: [Usage limits](doc/guide/user-guide.md#usage-limits).

## Keep the disk tidy

A job or mission with `isolation: worktree` works in a git worktree of its own, a full checkout of
the repository under `~/.hufu/worktrees`. Hufu removes these on its own once no job has used them
for 30 days, together with job records older than 30 days. An agent's raw output, most of what a job
takes on disk, goes after 7 days; the job's events and result stay. You can clean up at any time, or let
your agent do it:

> How much disk is Hufu using? Clean up the worktrees nobody has touched for a week.

```jsonc
// hufu_prune, first as a dry run, then without it once you agree
{ "worktrees_older_than": "7d", "dry_run": true }
```

The answer lists what goes, the bytes freed and what Hufu uses on disk now. The same from the
command line:

```console
$ hufu prune --dry-run                    # what would go, and what Hufu uses on disk
$ hufu prune --worktrees-older-than 7d
$ hufu prune --raw-older-than 0s          # the agents' raw output of finished jobs, now
```

- Nothing that is still running is touched, nor the worktree it works in.
- The branch `hufu/<job>` stays whenever it holds work. Changes left uncommitted in a worktree are
  committed to it before the worktree goes.
- The cleanup runs once an hour, in the daemon or, without one, after a job ends.
  `retention.worktree_max_age` and `retention.raw_max_age` set the 30 and the 7 days; `off` keeps
  everything until you remove it.

Details: [Freeing disk space](doc/guide/user-guide.md#freeing-disk-space). Every file Hufu writes,
and when it goes: [storage](doc/technical/storage.md).

## Releases and roadmap

| Version | Theme | Status |
|---|---|---|
| **M0 to M5** | The core and the command line, many agents, missions and tally checks, the daemon, pools and the MCP server, computer-use routing, self-update | ✅ Implemented |
| **1.0** | Every adapter refreshed against its agent's latest release, `xhigh`, `hufu models`, first stable release | ✅ Released |
| **1.1** | Grok Build adapter (Cursor's CLI became Grok Build), Fable 5.2, Codex approvals pinned, ACP speed option | ✅ Released |
| **1.1.2** | Disk cleanup: old worktrees removed on their own, `hufu prune` for all of Hufu's disk use, `hufu_prune` for agents | ✅ Released |
| **1.1.3** | The caller as advisor: Claude Desktop, or any agent that calls Hufu, plans and reviews a mission itself | ✅ Released |
| **1.2.0** | Talk to a running job (`hufu send`, `hufu_send`), with input into the running agent for Claude Code, pi, Codex's app server and ACP; a set lifetime for every job and every file Hufu writes | ✅ Released |
| **1.3.0** | Outcomes reach your agent: a wait returns with the first job that ends and the end of its answer, long answers keep their conclusion, and Claude Code runs waits as background tasks | ✅ Released |
| **1.4.0** | Codex loads Hufu's MCP server again, a `cursor` profile runs Grok Build once Cursor's old CLI is gone, every adapter on its agent's current release; jobs below `full-access` get further on their own, and MCP tool calls run side by side | ✅ Released |
| **1.5.0** | What is left of each account (`hufu usage`), a job that asks before it goes beyond its tier (`approvals: ask`), images with a task, follow-ups in a copy of the session; failed tool calls say why, waiting jobs start in order, and an idle daemon uses far less CPU | ✅ Released |
| **1.5.1** | The Hufu skill rewritten, built in, and installed by `hufu setup` for every host that loads skills; `hufu doctor` says when a copy is out of date | ✅ Released |

Details: [doc/roadmap.md](doc/roadmap.md).

## Documentation

| Document | What it covers |
|---|---|
| [Agent install guide](doc/guide/agent-install.md) | The steps an agent follows to install, set up, configure and check Hufu for you |
| [User guide](doc/guide/user-guide.md) | Every command, the configuration reference, the MCP tools, recipes |
| [Hufu skill](src/integrations/claude-code/SKILL.md) | How an agent hands work off, follows it and judges the result |
| [Release notes](doc/releases/) | What is new, changed and fixed in each version |
| [Requirements](doc/requirements/requirements.md) | Goals, users, scenarios, functional and non-functional requirements |
| [Agent landscape](doc/research/agent-landscape.md) | How each agent can be driven headlessly; the Agent Client Protocol |
| [Prior art and naming](doc/research/prior-art.md) | Existing orchestrators and where Hufu differs |
| [Computer use study](doc/research/computer-use.md) | What Hufu learns from LCU for routing computer use |
| [Architecture](doc/architecture/architecture.md) | Components, roles, job and mission lifecycles, security model |
| [Technical design](doc/technical/technical-design.md) | Crates, configuration, task spec, job store, missions, testing |
| [Adapter contract](doc/technical/adapter-contract.md) | Adapter interface; permission and effort mapping per agent |
| [Storage](doc/technical/storage.md) | Every file Hufu writes, and when it is removed |
| [Deployment](doc/deployment/deployment.md) | Install, configure, connect hosts, operate, release |
| [Cloud environment](doc/deployment/cloud-environment.md) | What cloud development sessions need |
| [Decision records](doc/adr/README.md) | Why the design is the way it is |

Full index: [doc/README.md](doc/README.md).

## Repository layout

```text
hufu/
├── README.md            this file
├── README.zh-CN.md      Chinese version
├── AGENTS.md            where an agent should go: install, use, or change the code
├── llms.txt             the same as an index of links, for agents and crawlers
├── CONTRIBUTING.md
├── LICENSE              Apache-2.0
├── .github/workflows/   CI on Linux, macOS and Windows; the release workflow
├── doc/                 every document: requirements, research, architecture,
│                        technical design, user guide, deployment, decision records, examples
└── src/                 every line of code: a Cargo workspace with its tests,
                         the install scripts and the agent integrations
```

## The name

A *hufu* (虎符, tiger tally) was the token that authorised troop movements in ancient China. It was
cast in two halves: the ruler kept one, the commander in the field held the other, and an order was
valid only when the halves were brought together and matched.

Hufu the project borrows both ideas. **Whoever holds the tally commands**: the advisor is a role,
not a fixed program. And **work counts only when the halves match**: a task's spec and its result
are checked against each other before anything is accepted.

## Issues and contributions welcome

Your reports make the next release better. Please
[open an issue](https://github.com/kverona-ai/hufu/issues) for anything: a bug, an agent that
behaves differently from what Hufu expects, a model or effort level that is missing, a question, or
an idea. The most helpful report says which agent and version you ran (`hufu agents --probe`), what
you ran (`--dry-run` shows the exact command line), and what happened (`hufu logs <job> --raw`,
`hufu --json result <job>`), with anything private removed.

Pull requests are welcome too; [CONTRIBUTING.md](CONTRIBUTING.md) says where things go and what the
checks are.

## License

[Apache License 2.0](LICENSE)
