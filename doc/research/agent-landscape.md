# Agent Landscape: How Coding Agents Can Be Driven Headlessly

| | |
|---|---|
| **Status** | Research snapshot, refreshed on 2026-12-24 for the agents' current releases, with Claude Code's MCP background tasks for 1.3 (section 3.11); the flags each adapter passes are in the [adapter contract](../technical/adapter-contract.md) |
| **Verified on** | 2026-12-24, read and not run: Codex 0.180.0 (release notes and source), Claude Code 2.1.357, Antigravity 1.6.3, Grok Build 1.0.119, Kimi Code 2.11.0, pi 1.11.0 and DeepSeek Harness 0.3.0-rc.4 (changelogs, documentation and public source), with a comparison by capability (section 3.12); 2026-12-15 against vendor documentation, release notes and, where it is public, source code: Codex 0.177.4, Claude Code 2.1.347, Antigravity 1.5.31, Grok Build 1.0.112 and 2.0.21, Cursor 2026.12.14, Kimi Code 2.10.0, pi 1.10.0, ACP v1.25.0, MCP 2026-07-28. Codex, Antigravity (print and ACP mode) and Claude Code's flags were tried on the installed programs, Claude Code without a model run; of Grok 1.0.112 only the flags were checked. Grok 2.x, Cursor, Kimi Code and pi were not run. 2026-12-09 for Claude Code's MCP background tasks (section 3.11), against its MCP documentation and changelog, the tasks extension's specification and the Claude Code 2.1.337 binary bundled with the Claude desktop app; 2026-12-08 for messages while an agent works (section 3.10), against the newest documentation and changelogs (Antigravity 1.5.26, Kimi Code 2.9.1) and the open protocol sources; 2026-12-07, against vendor documentation and changelogs (Codex 0.174.0, Claude Code 2.1.337, Antigravity 1.5.20, Kimi Code 2.9.0, pi 1.8.0, Grok Build 2.x). On 2026-11-20, on one macOS machine, the installed CLIs were asked for `--version`, `--help` and their model lists only: Codex 0.170.0, Claude Code 2.1.328, Antigravity 1.5.12. Kimi Code, pi, Cursor and Grok Build 2.x were not installed there. On 2026-12-07 the maintainer verified every adapter against the real, logged-in agents on their own Mac (section 6), and Hufu's job logs there showed Antigravity 1.5.25's `stream-json` output |
| **Feeds into** | [Requirements](../requirements/requirements.md), [Adapter contract](../technical/adapter-contract.md), [ADR-0002](../adr/0002-acp-first-cli-fallback.md) |

Hufu drives other coding agents as subprocesses. This document records what each target agent
actually offers for non-interactive use, which claims were checked against primary sources, and
how each was confirmed. Agent CLIs change quickly, so every table below carries its evidence level.

**Evidence levels used in this document**

| Mark | Meaning |
|---|---|
| ✅ | Read in the vendor's own documentation or package registry on the date above |
| 🖥 | Seen in the output of the installed CLI on the date above |
| ◐ | Read in vendor documentation through a summarised fetch; confirm against `--help` before relying on it |
| ⚠️ | Only third-party or community sources; treat as a lead, not a fact |
| ❓ | Looked for and not found |

## 1. Two integration surfaces

Every agent we care about exposes at least one of these:

1. **Agent Client Protocol (ACP)**. A client launches the agent as a subprocess and speaks
   newline-delimited JSON-RPC 2.0 over stdin/stdout. One client implementation covers every
   compliant agent.
2. **Headless CLI**. A one-shot, non-interactive invocation such as `codex exec` or `agy -p`.
   Flags, output formats, permission defaults and exit-code semantics differ per vendor, so each
   one needs a thin adapter.

Hufu uses both: ACP where it is solid, a CLI adapter where ACP is missing or less capable. The
rationale is recorded in [ADR-0002](../adr/0002-acp-first-cli-fallback.md).

## 2. Agent Client Protocol

All facts in this section are ✅ from `agentclientprotocol.com` (protocol v1 pages, v1.25.0 of
2026-12-11).

| Topic | Finding |
|---|---|
| Transport | stdio is the only defined transport. The client launches the agent as a subprocess. A Streamable HTTP / WebSocket transport exists only as an RFD (draft). |
| Framing | JSON-RPC 2.0, UTF-8, one message per line, no embedded newlines. The agent may log to stderr but must not write non-protocol data to stdout. |
| Version | `protocolVersion` is an integer naming the major version. Stable is `1`. A v2 has been a draft since 2026-07-20 and "can, and will, change before stabilization": prompt responses return a message id instead of ending the turn, diffs become structured file changes, and permission requests gain a `title` and a `subject`. Since 2026-11-20 v2 is in **Preview** (no longer a draft): background work, subagents in the baseline, and replay and retry rules were added. The newest preview is `2.0.0-beta.7` (2026-12-11); none of the agents read for this document requires v2. Hufu still speaks v1 and refuses another version. |
| Governance | Jointly governed by Zed and JetBrains, with a stated goal of moving to an independent foundation. Apache-2.0. |
| Baseline methods | `initialize`, `session/new`, `session/prompt`, `session/cancel` (notification), `session/update` (notification from the agent). |
| Optional, capability-gated | `authenticate`, `session/load` (replays history), `session/resume` (no replay), `session/list`, `session/close`, `session/delete`, `fs/read_text_file`, `fs/write_text_file`, `terminal/*`, `elicitation/create`. |
| Model and reasoning selection | `session/set_config_option` with agent-advertised `configOptions`. The reserved categories are `mode`, `model`, `model_config` (context size or speed, stabilised 2026-06-24) and `thought_level`; names starting with `_` are custom. Some agents leave `category` out, so Hufu also matches an option by its id (`model`, or `thinking`, `effort`, `reasoning_effort` for the thought level). Older agents answer `session/new` with a `models` field (`availableModels`, `currentModelId`) instead. There is no `session/set_model` in v1. |
| Session modes | `session/set_mode` still exists but is marked legacy and slated for removal in favour of config options. |
| Permissions | The agent calls `session/request_permission` with options of kind `allow_once`, `allow_always`, `reject_once`, `reject_always`. The client answers `selected` or `cancelled`. Clients may answer automatically from policy. What an agent does after a rejection is its own choice: Kimi Code and Gemini CLI go on, OpenCode and Grok end the turn as `cancelled`, Qwen Code ends it as `end_turn` without another word (read in their source). |
| Login | `initialize` lists `authMethods`. A method may have the `type` `terminal` or `env_var` (with the variables it needs); nothing marks one that opens a browser or replaces the user's saved login. Antigravity's `oauth-personal` and Grok's `grok.com` open a browser, so Hufu calls only methods that need nobody. |
| Directories beside the workspace | `additionalDirectories` on `session/new`, `session/load` and `session/resume`, when the agent advertises it under `sessionCapabilities` (stable since 2026-06-01). |
| Turn result | `session/prompt` returns a `stopReason`: `end_turn`, `max_tokens`, `max_turn_requests`, `refusal` or `cancelled`. |
| Streaming | `session/update` variants include `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, `plan`, `usage_update`, `config_option_update`. `usage_update` carries `used` and `size` (tokens in the context window, not tokens spent) and an optional cumulative `cost` (`amount`, `currency`). Tokens spent come with each `session/prompt` result as `usage` (`totalTokens`, `inputTokens`, `outputTokens`, optional `thoughtTokens`, `cachedReadTokens`, `cachedWriteTokens`), from the draft RFD "End-Turn Token Usage"; `agy acp` reports it per turn 🖥. |
| Recent stable additions | Boolean config options (2026-07-06), elicitation (2026-07-22), tool-call names (2026-09-17), client-provided system prompts (2026-11-06), subagent sessions as child sessions and plan operations (2026-11-20, opt-in for v1 clients), and the `speed` config category for fast-mode switches and speed selectors (2026-11-26). An agent may also send a `notice`, a remark for the user beside the answer, to a client that advertises `session.notices`. Hufu names a `speed` option in `hufu models` and shows notices as warnings; none of the others changes what Hufu sends. |
| Tool kinds | `read`, `edit`, `delete`, `move`, `search`, `execute`, `think`, `fetch`, `switch_mode`, `other`. |

**SDKs** (✅ registries and library pages)

| Language | Package | Note |
|---|---|---|
| TypeScript | `@agentclientprotocol/sdk` (npm, 2.15.0, Apache-2.0) | Reference implementation; Gemini CLI's ACP code is built on it |
| Rust | `agent-client-protocol` (crates.io, 5.2.0) | Not used: Hufu has a small client of its own for the subset it needs ([ADR-0009](../adr/0009-synchronous-core-and-own-protocol-clients.md)) |
| Python | `agent-client-protocol` (PyPI) | |
| Kotlin, Java | Library pages exist | Package names not checked |
| Go | ❓ | No official page found |

**Registry.** The ACP Registry is a curated list of agents that support authentication, published as
JSON at `cdn.agentclientprotocol.com/registry/v1/latest/registry.json`. It listed 46 agents on
2026-12-15.

**What ACP does not give us.** It standardises the conversation, not the sandbox. An agent decides
which actions it asks permission for, and it owns "remember this decision". A client can only say
yes or no to what it is asked. Hufu therefore treats ACP permission answers as one control among
several, alongside workspace isolation (see [Architecture, section 8](../architecture/architecture.md#8-security-model)).

## 3. Per-agent findings

### 3.1 Summary matrix

| Agent | Headless CLI | ACP | Model selection | Reasoning control | Permission default when headless |
|---|---|---|---|---|---|
| **Codex** (OpenAI) | `codex exec` ✅ 🖥 | Via `codex-acp` adapter ✅ | `-m/--model` ✅; `codex debug models` prints the catalog 🖥 | `-c model_reasoning_effort="low…max"`, plus `ultra` (subagents) and, for `gpt-6.3-astra`, `persistent` ✅ | Read-only sandbox ✅ |
| **Grok Build** (xAI; successor of Cursor's CLI since 2026-11-30) | `grok -p` ✅ | `grok agent stdio` ✅ | `-m/--model`; `grok models` ✅ | `--effort none…max`, per model ✅ | `dontAsk` denies what no allow rule names; `--always-approve`; sandbox profiles on macOS and Linux ✅ |
| **Cursor** (its own CLI, still released; an update or Grok's installer can replace it with Grok Build) | `cursor-agent -p` (also installed as `agent`) ✅ | `cursor-agent acp` ✅ | `--model`; `cursor-agent models` lists ids ✅ | ❓ none in the CLI | Edits inside the workspace are applied; other actions rejected, unless `approvalMode: unrestricted` ✅ |
| **Antigravity** (Google) | `agy -p` ✅ 🖥 | `agy acp` 🖥 | `--model <slug>`; `agy models` lists slugs ✅ 🖥 | `--effort low…max`, per model ✅ | Ask-only actions are soft-denied and the run still exits `0` ✅; the turn then ends without an answer 🖥 |
| **Kimi Code** (Moonshot) | `kimi -p` ✅ | `kimi acp` ✅ | `-m/--model <alias>` from `config.toml` ✅ | `[thinking] effort` in `config.toml`; per run `KIMI_MODEL_THINKING_EFFORT`, for every model of a `kimi` provider ✅ | Runs tools without asking; `[[permission.rules]]` apply ✅ |
| **pi** | `pi -p`, `--mode json`, `--mode rpc`, SDK ✅ | Via `pi-acp` adapter ✅ | `--provider`, `--model provider/id`; `--list-models` ✅ | `--thinking off…max`, clamped to the model ✅ | No permission system at all ✅ |
| **Claude Code** (Anthropic) | `claude -p` ✅ 🖥 | Via `claude-agent-acp` adapter ✅ | `--model <alias or id>` ✅ | `--effort low…max`, `ultracode` ✅ 🖥 | Calls that need approval are denied; `--permission-prompts none` makes it explicit ✅ |
| **Gemini CLI**, **OpenCode**, **Goose**, **Qwen Code** | Not checked | Listed as ACP agents ✅; source read at 0.73.0, 2.5.1, 1.63.0 and 0.30.0, not run | Through ACP config options; Gemini CLI still uses the older `models` field | Through ACP config options | Through ACP permission requests. Gemini CLI sends no command text and Goose the kind `other` for everything, so Hufu can judge neither below `full-access` |
| **DeepSeek Harness** (`dsh`, developer preview) | `dsh --profile headless` ✅ | `dsh --profile acp` ✅ | ACP config option `model` ✅; no headless flag | ACP config option `reasoning_effort` ✅; no headless flag | Preset `workspace-write`: writes confined to the workspace and temporary directories, reads and network open ✅ |
| **ZCode** (Z.ai) | ❓ no CLI documented | ❓ | In-app only | ❓ | ❓ |

### 3.2 Codex CLI

Source: `learn.chatgpt.com/docs/non-interactive-mode`, `…/models`, `…/developer-commands`,
`…/config-file/config-reference` and `…/changelog?type=codex-cli` (the former
`developers.openai.com/codex/*` pages redirect here), the release notes, and the `codex-rs` sources
at 0.177.4 and 0.180.0. Latest release 0.180.0 (2026-12-23). Evidence ✅ unless marked.

- **Changes 0.179.0 to 0.180.0 that matter to Hufu.** `codex exec` gained flags of its own, among
  them `--effort`, `--verbosity`, `--approvals-reviewer` and `--remote`; `-c model_reasoning_effort`
  still works, on older versions too, so Hufu keeps it. The automatic approval reviewer is the default
  for OpenAI sessions that configure none. In the source it is asked only under the policies
  `on-request` and `granular`, not under `never`, which Hufu pins; Hufu also pins the reviewer to
  `user`. `mcp_tool_call` items report progress on `item.updated`.

- **Changes 0.175 to 0.177.4 that matter to Hufu.** `-c/--config` is deprecated (0.175) and accepts
  a fixed list of keys; any other key ends the run with "unknown configuration field". Every key
  Hufu uses is on the list. `codex exec --json` shows subagents as `collab_tool_call` items (0.176),
  and fails at once when nobody is logged in (0.176). `gpt-6.3-astra` is the catalog's default
  (0.177.3).
- **As an MCP host**, Codex asks a local server `server/discover` first since 0.173 and needs
  `ttlMs` and `cacheScope` in the answer, which the MCP revision `2026-07-28` requires (source).
  Hufu's answer carries them.

- **Changes 0.172 to 0.174 that matter to Hufu.** `codex exec resume` restores the session's saved
  sandbox, working directory and workspace roots unless they are given again (0.172); `codex exec`
  honours the configured approval policy and approval reviewer for new chats, declines requests
  that need interactive approval, and resume and fork inherit the saved policy (0.174); read-only
  chats keep their restrictions across resumes (0.174). `approvals_reviewer = "auto_review"`
  routes approval prompts to a reviewer subagent, and the configuration reference names
  `approval_policy = "never"` as the value for non-interactive runs, so Hufu pins it below
  `full-access`. Also new: `codex --cloud` / `codex resume --cloud` with `--env <ID>` (Cloud
  chats), and reasoning-summary display (`/config`, not effort).

- `codex exec "<prompt>"`; `codex exec -` reads the prompt from stdin. Progress goes to stderr and
  only the final agent message goes to stdout. With `--json`, stdout becomes JSON Lines with events
  `thread.started`, `turn.started`, `turn.completed`, `turn.failed`, `item.*` and `error`.
  `turn.completed` carries `input_tokens`, `cached_input_tokens`, `output_tokens` and
  `reasoning_output_tokens`. Only `agent_message` and `command_execution` are named as item types in
  the documentation; the adapter also reads `reasoning`, `file_change`, `mcp_tool_call`,
  `collab_tool_call`, `web_search` and `todo_list` from the `codex-rs/exec` sources ◐. From the same
  sources: an `error` event can be one that Codex retries by itself ("Reconnecting... 2/5"), only
  `turn.failed` is final; the usage in `turn.completed` is the thread's running total, so a resumed
  thread counts its earlier turns again.
- `--output-schema <file>`, `-o/--output-last-message <file>`, `--cd/-C`, `--skip-git-repo-check`,
  `--profile/-p`, `--ephemeral`, `--ignore-user-config`, `--trust`, and since 0.171 `--remote
  <ADDR>` (run on an existing app server). `--approve-for-me` and `--not-so-yolo` are new approval
  shortcuts; Hufu forbids them in a profile's `args` because they change the tier.
- `--sandbox read-only | workspace-write | danger-full-access`. **`codex exec` defaults to
  read-only.** `--dangerously-bypass-approvals-and-sandbox` (alias `--yolo`) removes the sandbox and
  all approvals. `--full-auto` is no longer supported.
- **Untrusted directories (0.169).** `codex exec` keeps project configuration and project MCP
  servers disabled in a directory Codex does not trust, even with `--sandbox workspace-write`.
  `codex exec --trust` saves the trust "for this project and future chats", and the project's MCP
  servers then run outside the sandbox. Servers given with `-c mcp_servers.…` are session settings
  and are not affected (source). The app server saves the same trust when `thread/start` names a
  `cwd` (source), so Hufu names none.
- **MCP tools that need approval** fail in a run where nobody can approve: "MCP tool call requires
  approval, but approval policy is never". `default_tools_approval_mode = "approve"` on the server
  lets them through, and `tool_timeout_sec` replaces the limit of 300 seconds per call (source).
- **Models.** GPT-5.6 Sol and Terra left the picker for most users on 2026-12-02; from 2026-12-23
  their threads switch to GPT-6.2 Sol and GPT-6.1 Terra on the next message. `gpt-6.3-astra` is the
  first model of the catalog, and so the default, since 0.177.3, for accounts that have it; its
  default effort is `low`. `gpt-6.2-sol` ("fast, go-to model for coding and everyday work") is
  second. Also listed: `gpt-6.2-astra`, `gpt-6.1-sol`, `gpt-6.1-terra`, `gpt-6-astra`, `gpt-6-luna`.
  `gpt-5.5` left Codex for ChatGPT sign-in on 2026-10-14 and `gpt-5.3-codex-spark` on 2026-09-14;
  API-key sessions are not affected.
- **`codex debug models`** 🖥 prints the model catalog of the current login as JSON:
  `{"models": [{"slug", "display_name", "description", "default_reasoning_level",
  "supported_reasoning_levels": [{"effort", "description"}], "visibility": "list" | "hide",
  "priority", …}]}`. On the macOS check it listed 12 models; `--bundled` skips the refresh. There is
  no top-level `codex models` command. `hufu models` reads this catalog.
- **Effort.** `-c model_reasoning_effort="<level>"` (TOML, so the string needs its quotes). Values:
  `low`, `medium`, `high`, `xhigh`, `max`, `ultra`; which ones a model accepts depends on the
  model. `ultra` is not a deeper single-agent level: it "uses subagents to handle separate parts of
  a complex task in parallel". `gpt-6.3-astra` adds `persistent`, "Keep working on long-running
  tasks". GPT-6 Luna goes up to `max`; GPT-6.2 Sol's catalog entry lists all six and defaults to
  `low`. `plan_mode_reasoning_effort` overrides the level in plan mode.
- `codex exec resume <SESSION_ID>` and `codex exec resume --last`. Options that are not global
  (`--sandbox`, `--cd`, `-c`, `--add-dir`) must come before the word `resume`.
- MCP servers: `[mcp_servers.<name>]` in `config.toml`, or the same keys per run with `-c`. The
  configuration directory is `CODEX_HOME`, default `~/.codex`. `default_permissions` (`:read-only`,
  `:workspace`, `:danger-full-access`) is a new config key; how it interacts with `--sandbox` is not
  documented ❓.
- Exit codes are not documented. In the source `codex exec` exits `1` for a failed or interrupted
  turn and `0` otherwise ◐. The adapter decides success from the event stream.
- Auth: the saved CLI login (a file or the system's keyring), or `CODEX_API_KEY` per run, which
  `codex exec` reads and the app server does not (source). `codex login status` exits `0` or `1`.

### 3.3 Cursor CLI

Source: `cursor.com/docs/cli/headless`, `…/reference/parameters`, `…/acp`, `…/changelog` as they
were on 2026-11-20, Cursor's forum, and the install script, which names the current version
(2026.12.14). Evidence ✅ unless marked.

**Cursor is Grok Build now** ✅ (read on 2026-12-16): `cursor.com/changelog` is headed "Cursor is now
Grok Build", the CLI's documentation redirects to `docs.grok.com`, and `docs.grok.com/build/whats-new`
gives `cursor-agent update --channel grok` as the way over. No page names an end of support for the
old CLI.

**Cursor still releases its old CLI.** Grok Build 2 is its successor and the documentation moved
there, but `cursor.com/install` installs a Cursor CLI built on 2026-12-14. No official description
of its changes after 2026-11-20 was found, the program is closed source, and it was not run.

**Cursor became Grok Build on 2026-11-30** ✅. Cursor's forum announced that Cursor and xAI's coding
products merged under the name Grok Build: the desktop app is Grok Build, and its terminal companion
is Grok Build's TUI "with Cursor's agent harness and third-party models built in". Cursor's CLI
documentation pages now redirect to `docs.grok.com/build`. The forum says scripts that call `agent`
"will keep working as written"; a user report (⚠️, 2026-12-01) shows an automatic update replacing
`cursor-agent`, `agent` and `grok` with one program whose `--version` prints
`grok 2.0.5 (…, public 1.0.96) [unified]` and whose `--help` says "Grok Build TUI". Grok Build's own
page names the way back: `cursor-agent update --channel cursor` (and `grok update --legacy-stable`
for the old Grok CLI). Hufu's `cursor-cli` adapter keeps working with Cursor's own CLI, checks the
version before every run, and reports a `cursor-agent` that is Grok as not installed; section 3.9
covers Grok Build. What follows describes Cursor's own CLI as it was on 2026-11-20.

- **The program has two names.** The installer puts the same binary on PATH as `agent` and as
  `cursor-agent`. Other tools install an `agent` too: the Grok CLI does, and on the macOS check
  `agent` was Grok 1.0.89 🖥, so a dispatcher that ran `agent` would have started Grok. Cursor's
  staff recommend `cursor-agent` for that reason (forum, July 2026 ⚠️). Hufu runs `cursor-agent`
  when it exists and otherwise checks that `agent --version` is not Grok's.
- `-p/--print` is the non-interactive mode. **Print mode writes to files in the workspace without
  `--force`**, and rejects writes outside it, shell commands, MCP tools and web fetches that are
  not allow-listed. `--force` (alias `--yolo`) runs everything except what `permissions.deny` and
  team policy block. `approvalMode: unrestricted` in `cli-config.json` makes print mode behave like
  `--force`; Hufu reads that setting and then refuses `workspace-write`. A team can disable
  headless mode altogether.
- `--output-format text | json | stream-json`. Stream events: `system` (init), `user`,
  `assistant`, `tool_call` (started/completed), `result`. Since v2026.10.28 `result` carries
  `usage`, including `reasoningTokens` when the model reasoned.
- `--mode plan | ask` (`plan` blocks code changes; hardened in v2026.11.04), `--resume [chatId]`,
  `--continue`, `--workspace <path>`, `--sandbox enabled | disabled`, `--trust` (headless only),
  `--approve-mcps`, `-w/--worktree [name]`.
- **Models.** `cursor-agent models` ("available models for this account") and `--list-models`.
  The documentation gives display names only (Composer 2.5, GPT-5.6 Sol, Claude Opus 5, Grok 4.7,
  Gemini Pro and others), not ids. There is **no effort control** in the CLI; effort exists only in
  the IDE's model picker.
- Auth: `CURSOR_API_KEY` or `--api-key`, `CURSOR_AUTH_TOKEN`, or an interactive
  `cursor-agent login`. The configuration directory is `CURSOR_CONFIG_DIR`, default `~/.cursor`.
- ACP: `cursor-agent acp`, auth method `cursor_login`, modes `agent`, `plan`, `ask`. Dashboard MCP
  servers are not available in ACP mode.

### 3.4 Antigravity CLI (`agy`)

Source: `antigravity.google/docs/cli/headless`, `…/docs/models?app=cli`,
`…/docs/cli/commands/effort`, the CLI changelog, and `agy --help` 🖥 (version 1.5.31). Latest release
1.6.3. Evidence ✅ unless marked.

- **Changes 1.5.32 to 1.6.3 that matter to Hufu.** An `ask` rule of the user now always beats an
  `allow` rule (1.6.2), so a command the user wants to be asked about is refused in a headless run even
  when Hufu allows it. An MCP tool is allowed with `mcp(<server>/<tool>)` (1.6.2). Up to 16 tool calls
  run at once (1.6.2). `agy -p` no longer keeps background tasks and pipes open at its end (1.6.1), and
  several hangs of print mode were fixed (1.6.2). Errors say whether a retry can help, and an
  unavailable model, TLS and time-out errors are named clearly (1.6.3).
- **MCP tools** are all called through one tool, `call_mcp_tool`, whose parameters name the server and
  the tool (`ServerName`, `ToolName`) 🖥. A server that did not start or a tool it does not offer
  fails that step with the reason in `tool_info.error.message`; the turn goes on 🖥.

- **Changes 1.5.21 to 1.5.31 that matter to Hufu.** Before 1.5.24 every start of `agy -p` could
  resume an unrelated interrupted conversation in the background, and `agy acp` until 1.5.28, so
  1.5.28 is the version to have. `agy login --status` says by its exit code whether somebody is
  logged in (1.5.28). A `--model` of another family starts at that family's own default effort, no
  longer at `medium` (1.5.31). The allow rules saved in agy count in `agy acp` since 1.5.30.

- **Changes 1.5.13 to 1.5.20** (Antigravity's CLI changelog in its GitHub repository) ✅. `-r` and
  `--resume` became aliases of `--conversation` (1.5.16); `agy acp` forwards subagent permission
  requests to the client (1.5.16) and answers `-32002` for an unknown session (1.5.15); an unknown
  `--conversation` id now exits non-zero instead of `0` (1.5.20); custom models accept `xhigh` and
  `max` (1.5.20); `-p --mode auto` says why when the terminal sandbox is unavailable (1.5.19); auto
  mode reads outside the workspace without asking (1.5.14) and creates or appends files outside it
  in a version-controlled repository (1.5.16). The headless page now says that since 1.5.7 `agy -p`
  runs in `auto` mode when `agentMode` is not set, which is why Hufu names a mode on every tier.
- `agy -p "<prompt>"` (aliases `--print`, `--prompt`). Runs are stateless by default;
  `--continue/-c` and `--conversation <id>` resume.
- `--output-format text | json | stream-json`. The JSON envelope carries `conversation_id`,
  `status`, `response`, `error`, `duration_seconds`, `num_turns`, `structured_output` and `usage`.
  `--json-schema` requests structured output. `stream-json` prints one object per line with an
  `event` of `init`, `step_update` or `result`. The usage is the conversation's running total,
  earlier runs included 🖥 (1.5.31).
- **`toolPermission`** in the user's `settings.json` decides what asks, in every mode:
  `request-review`, `proceed-in-sandbox` (a command that stays in the sandbox runs without
  approval), `strict` (everything asks) and `always-proceed`. With `always-proceed` a run in plan
  mode could write anywhere 🖥 (1.5.31). `allowNonWorkspaceAccess` opens files outside the workspace.
  The sandbox lets a command write the workspace, temporary directories and build caches, and gives
  it no network. Where there is no sandbox, `proceed-in-sandbox` asks like `request-review` (1.4.4).
  Hufu sets both keys in the `--settings` file of every run below `full-access`.
- **Rules** are evaluated in the order deny, ask, allow, whatever file they are in. A `command(...)`
  rule holds inside and outside the sandbox. On Windows a rule for a command run in PowerShell or
  cmd needs an exact match (1.5.8).
- **Permissions.** `--dangerously-skip-permissions` approves everything. Otherwise actions that
  would need a prompt are **soft-denied: the documentation says the run continues, exits `0` and
  prints a notice on stderr**. What 1.5.25 does 🖥 is end the turn at the first denied action: the
  tool step ends with state `ERROR` and a `TOOL_ERROR` "permission check failed … user denied
  permission to run command", the result says `SUCCESS` with an empty `response` and
  `denied_actions: [{"action": "command", "display_name": "Bash"}]`, stderr says "no output
  produced — a tool required the "command" permission that headless mode cannot prompt for, so
  it was auto-denied", and the exit code is `0`. Resuming the conversation with `--conversation`
  lets the agent finish without the action. A third-party report shows the same result fields
  and notice on 1.4.12 ⚠️. Allow rules live in `~/.gemini/antigravity-cli/settings.json` (`permissions.allow`, for
  example `command(git)` or `write_file(src/)`). `--sandbox` turns on terminal sandbox
  restrictions. `--mode accept-edits | auto | plan` 🖥: the mode a run gets without it depends on
  the user's `agentMode` setting and the version, so Hufu always names one. `--settings` takes
  per-run settings, including permissions, so Hufu forbids it in a profile's `args`.
- **Models.** `agy models` 🖥 prints one `slug<TAB>display name` line per model on stdout and
  "Fetching available models..." on stderr, exit `0`. The macOS check listed 27 models: Gemini 4
  Neon, Carbon, Argon and Hydrogen in level variants (`gemini-4-neon-high`, `gemini-4-neon-xhigh`,
  …), three Orchestrator models, Gemini 3.8 Flash, Claude Opus 5.5 and Sonnet 5.5 variants, and
  GPT-OSS 120B. The default depends on the account: Gemini 4 Neon, or Hydrogen for Free, Plus and
  trial accounts, and a model the user chose before is kept. An unknown model exits `1`.
- **Effort.** `--effort low | medium | high | xhigh | max`, applied to the current model by
  switching to that model's variant. `xhigh` and `max` exist only for models that publish them:
  Gemini 4 Neon and Hydrogen have `xhigh`; no model lists `max` yet. Orchestrator models take no
  effort. `--effort` lasts for one invocation. The flag also accepts `none`, which the effort page
  does not list and Gemini 4 Neon does not have.
- **ACP.** `agy acp` 🖥 starts an ACP server over stdio (with `--dangerously-skip-permissions`,
  `--add-dir`, `--agent` and a `--login` that logs in interactively and exits). It has no
  `--settings`. Its login methods include `oauth-personal`, which opens a browser. A prompt sent
  while a turn runs steers that turn; cancelling a prompt stops the session's subagents and
  background tasks. Hufu cancels, as ACP v1 provides. Hufu ships it as the `agy-acp` preset.
- MCP servers are read from `~/.gemini/config/mcp_config.json`, or `.agents/mcp_config.json` in the
  workspace; there is no per-run flag. No flag or variable moves the configuration directory, so a
  second account needs a second operating-system user or home directory.
- `--print-timeout` defaults to `0s` (no limit). No working-directory flag; the adapter sets the
  child process's cwd. Without cached credentials the run exits with "authentication required"
  instead of hanging.
- Exit codes: `0` success; non-zero when no response was produced (`1` for an unknown model); `2`
  for stream-input control events and CLI-handled slash commands; `3` for a failed headless turn.

**Former problem: empty stdout without a TTY** ⚠️. Issue
[google-antigravity/antigravity-cli#76](https://github.com/google-antigravity/antigravity-cli/issues/76)
reported that `agy -p` can complete a full round trip and print nothing when stdout is a pipe, and
can hang when stdin is an open pipe (versions 1.0.0 to 1.0.16). It was closed on 2026-07-12. The Hufu
adapter still closes stdin and treats "exit 0 with empty output" as a failure.

**Terms of use** ⚠️. Whether an external orchestrator may invoke `agy -p` under a personal
subscription is still not answered by Google. Re-check before recommending unattended use on
subscription accounts.

### 3.5 Kimi Code CLI

Source: the Kimi Code documentation under `www.kimi.com/code/docs/en/` (command reference,
configuration files, environment variables, models, changelog) and the source at tag 2.10.0. Latest
release with notes 2.11.0 (2026-12-23). Not run. Evidence ✅ unless marked.

- **Changes in 2.11.0 that matter to Hufu.** `kimi acp` takes a message while a turn runs, through the
  extension method `_session/steering` (`{sessionId, prompt}`): it answers `{outcome: "injected"}`, or
  `{outcome: "promptRequired", reason: "noRunningTurn"}` when no turn runs. A second `session/prompt`
  is still refused with `turn.agent_busy`. `kimi -p` reads its prompt from standard input with
  `--stdin` and from a UTF-8 file with `--file`. Background commands lost their default limit of ten
  minutes.

- **Changes 2.10.1 and 2.10.2.** Fixes for context compaction and background commands; a changed MCP
  configuration applies by itself. Print mode did not change.

- **Changes 2.9.1 and 2.10.0.** Over ACP, MCP servers and background commands are stopped on exit,
  and a cancel right after a prompt works (2.10.0). No flag and no exit code that Hufu uses changed.

- **Changes 2.7.3 to 2.9.0.** `kimi -w` starts a session in its own Git worktree and `/worktree`
  manages them (2.9.0); MCP tools load on demand (2.9.0); sessions whose model became unavailable
  open again (2.7.3, 2.8.0). Nothing changed in print mode, its flags, output or exit codes. The
  model page now lists `k3.1-pro` as fully rolled out and adds `k3.1-pro-highspeed`; for
  third-party tools Kimi maps `medium` to `high` and `xhigh` to `max`, and an unknown model id
  falls back silently to K2.8 Preview without thinking.

- `kimi -p "<prompt>"` is the non-interactive mode. It cannot be combined with `--yolo`, `--auto`
  or `--plan`. Print mode **runs file operations and shell commands without asking**; since 2.6.0
  the `[[permission.rules]]` of `config.toml` (`deny`, `ask`, `allow`, with `deny` winning) apply in
  print mode too. There is no read-only print mode, so Hufu offers print mode `full-access` only
  and points lower tiers at `kimi acp`. After the answer it waits until no background task is left,
  which a server started in the background never ends;
  `KIMI_CODE_BACKGROUND_PRINT_WAIT_CEILING_S` limits that wait (source).
- `--output-format text | stream-json`. Each stdout line is an assistant reply, tool call or tool
  result; thinking and progress go to stderr. **The stream ends with a
  `{"type": "session.resume_hint", "session_id": …}` line**, and `kimi -S <id> -p "…"` continues
  that session, so print-mode jobs can be resumed. There is no result line and no usage.
- Exit codes: `0` done; `1` invalid arguments, model not ready or an execution error; `4` the
  session is held by another process (`KIMI_CODE_SESSION_LOCK=0` turns the lock off).
- **Models.** `-m/--model` takes an alias defined in `config.toml` (`[models."kimi-code/k3"]`
  with `model = "k3"`, `support_efforts` and `default_effort`), and `default_model` names the
  default. The model table lists `k3.1-pro`, `k3.1-pro-highspeed`, `k3`, `k3-256k`,
  `kimi-for-coding` and `kimi-for-coding-highspeed`. `hufu models` reads the aliases from
  `config.toml`.
- **Effort.** There is no flag. `[thinking] effort = "low" | "medium" | "high" | "xhigh" | "max"` in
  `config.toml`, per-model `support_efforts`, and `/effort` interactively. K3.1 Pro, K3 and
  `kimi-for-coding` accept `low`, `high` and `max`; thinking cannot be turned off on K3.1 Pro.
  **`KIMI_MODEL_THINKING_EFFORT` sets the level of one run for every model of a `kimi` provider**,
  the logged-in ones included, unless thinking is off (source and environment variables page). Kimi
  does not check it against `support_efforts`, so Hufu does.
- `kimi acp` starts an ACP server over stdio. Not logged in returns `AUTH_REQUIRED` (`-32000`).
  Swarms are off in print mode unless `KIMI_CODE_SWARM=1` is set (2.9.0).
- **What `kimi acp` asks about** (source). Edits and commands of the main agent. Not web requests
  (`FetchURL`, `WebSearch`), and not the edits of subagents in a git repository, which do not follow
  plan mode either. It answers a prompt with `turn.agent_busy` while a turn of its own runs, such as
  one that a finished background task started. The prompt's result carries no token usage, and
  `usage_update` only the size of the context.
- MCP servers: `mcp.json` in the data directory, or `.kimi-code/mcp.json` in a trusted project
  (`KIMI_CODE_TRUST_WORKSPACE=1` trusts it for one process). The data directory is
  `KIMI_CODE_HOME`, default `~/.kimi-code`.
- Auth: `kimi login`. Provider keys are read from `config.toml`, not from shell variables, except
  `KIMI_MODEL_*` and `api_key_env`.

### 3.6 pi

Source: `docs.pi.dev/latest` (CLI, providers, JSON events, environment variables, quickstart) and
`pi.dev/changelog`, and the source at tag 1.10.0. Latest release 1.11.0 (2026-12-21). Not run.
Evidence ✅.

- **Changes in 1.11.0.** Claude Opus 5.6 and Sonnet 5.6 with the levels `low` to `max`, and fixes for
  tool paths. The flags Hufu passes did not change.

- **Changes 1.9.0 to 1.10.0.** New provider `google-ai-ultra`, a plan login without an API key
  (1.9.0); GPT-6.3 Astra on `openai` and `openai-codex`, without the levels `off` and `minimal`
  (1.10.0). RPC mode, JSON mode and print mode did not change.

- **Changes 1.6.1 to 1.8.0.** `--agent-dir <dir>` is the flag form of `PI_CODING_AGENT_DIR` (1.7.0;
  Hufu keeps setting the variable, which every version reads); install telemetry was removed
  (1.7.0); pi speaks the stateless MCP revision `2026-07-28` when `mcp.json` asks for it (1.8.0);
  `openrouter-images` was renamed `openrouter-chat-images` (1.8.0); OpenCode's default model is now
  `kimi-k3.1-pro`. The CLI flags Hufu passes did not change.

- Install: `curl -fsSL https://pi.dev/install.sh | sh` (macOS, Linux),
  `powershell -c "irm https://pi.dev/install.ps1 | iex"` (Windows), or
  `npm install -g --ignore-scripts @earendil-works/pi-coding-agent` with Node.js 22.19 or newer.
- Modes: `-p/--print`, `--mode json` (JSON Lines events), `--mode rpc` and an SDK. The JSON stream
  starts with `{"type": "session", "id": …}` and runs through `agent_start`, `turn_*`, `message_*`
  (with `usage` and `cost`), `tool_execution_*`, `agent_end` and `agent_settled`.
- `--provider <name>` (needs `--model`), `--model <provider/id[:thinking]>`,
  `--thinking off | minimal | low | medium | high | xhigh | max`. **A level the model lacks is
  clamped to one it has**, not refused; GPT-6.2 models have no `off` or `minimal`.
  `--list-models [search]` lists models, optionally filtered; its output format is not documented.
- By design it has no permission prompts and no plan mode. A run is limited by its tool list
  instead: `--tools read,grep,find,ls --no-mcp` leaves an agent that can read, search and list. pi
  downloads `rg` and `fd` when they are missing. `-a/--approve` trusts project-local configuration
  for one process.
- **Errors.** pi retries a failed model request three times by default and shortens a conversation
  that got too long, and reports both as events (`auto_retry_*`, `compaction_*`). An answer with
  `stopReason: length` was cut off (source).
- **Extensions** can ask the user something; in RPC mode that is an `extension_ui_request`, which
  waits for an answer.
- `--session <path|id>` resumes; `--no-session`, `--fork`, `--session-dir` also exist.
- Provider keys come from the environment, for example `OPENROUTER_API_KEY`, `DEEPSEEK_API_KEY`,
  `ZAI_API_KEY`, `ZAI_CODING_CN_API_KEY`, `KIMI_API_KEY`, `MOONSHOT_API_KEY`,
  `MINIMAX_API_KEY`/`MINIMAX_CN_API_KEY`, `XAI_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_CLOUD_API_KEY`
  (Vertex AI), `XIAOMI_API_KEY`, `OPENCODE_API_KEY`, `BASETEN_API_KEY`, `RADIUS_API_KEY`,
  `TYPESAFE_API_KEY` and the `QWEN_TOKEN_PLAN_*` family. `openai-codex` and `google-ai-ultra` have
  no key; `/login` in pi signs in. `pi auth check --provider <name> --json --no-refresh` says by its
  exit code whether the provider is ready (`0`) or not (`1`), or the question was invalid (`2`); it
  came with 0.84.1. The configuration directory is `PI_CODING_AGENT_DIR`, default `~/.pi/agent`.
- Default models moved to GPT-6.2 Sol (OpenAI, Azure, Codex) and `claude-opus-5-5` (Anthropic).

**Why pi matters to Hufu.** OpenRouter and similar APIs are model endpoints, not agents: they have
no loop that reads files or runs commands. pi turns "a model slug on some provider" into an agent,
so one adapter covers OpenRouter, DeepSeek, Z.ai's and Kimi's coding plans, and more.

### 3.7 Claude Code

Source: `code.claude.com/docs/en/cli-reference`, `…/headless`, `…/model-config`, `…/changelog`,
and `claude --help` 🖥 (version 2.1.347). Latest release 2.1.357. Evidence ✅ unless
marked.

- **Changes 2.1.348 to 2.1.357 that matter to Hufu.** Opus 5.6 and Sonnet 5.6 (`claude-opus-5-6`,
  `claude-sonnet-5-6`, default effort `medium`) are what `opus`, `best` and `sonnet` mean now. A chat
  started on a Claude plan needs `--allow-account-switch` or `--fork-session` to go on with a Console
  API key (2.1.348). Print mode ends subagents that still work ten minutes after the answer and says so
  on stderr.

- **Changes 2.1.338 to 2.1.347 that matter to Hufu.** Accept-edits mode asks before every `mv`, so a
  headless run needs an allow rule for it (2.1.340; two documentation pages still list `mv` as
  approved). `claude -p --resume` stops when the account differs from the session's, unless
  `--allow-account-switch` is given (2.1.341). With `CLAUDE_CONFIG_DIR` set, the instructions in
  `~/.claude` no longer load (2.1.347).

- **Changes 2.1.329 to 2.1.337.** Fable 5.2 arrived: the `fable` alias resolves to it
  (`claude-fable-5-2`, default effort `medium`), and `best` is now simply the same as `opus`.
  `stream-json` carries `keep_alive` lines while background work finishes (2.1.333);
  `--allowedTools` and `--tools` take their list in one value (2.1.333); `claude -p` ends with
  `is_error: true` and exit `1` when auto mode could not check an action (2.1.337); `--restricted`
  removes the tools that run commands, for evaluation harnesses. `--permission-prompts none` and the
  permission modes Hufu passes are unchanged.

- `claude -p` is the non-interactive mode; the prompt can be piped on stdin.
  `--output-format text | json | stream-json`; `stream-json` needs `--verbose`.
- **Permissions.**
  `--permission-mode default | acceptEdits | plan | auto | dontAsk | bypassPermissions | manual`
  (`manual` is an alias of `default`), and `--dangerously-skip-permissions`.
  `--permission-prompts host | none` (2.1.259 or later): with `none`, a call that would need
  approval is denied and Claude is told not to retry. The documentation disagrees on the mode a
  print-mode run gets when none is set (2.1.302), so Hufu always names the mode and passes
  `--permission-prompts none`. In plan mode, where auto mode is available, a classifier approves
  shell commands instead of a prompt, unless `useAutoModeDuringPlan` is off; Hufu turns it off for
  read-only runs. "Yes, don't ask again" saves a rule in the repository's
  `.claude/settings.local.json`, and print mode applies it.
- **Models.** `--model` takes an alias (`default`, `best`, `fable`, `opus`, `sonnet`, `haiku`,
  `opus[1m]`, `sonnet[1m]`, `opusplan`) or a full id such as `claude-opus-5-6`, `claude-haiku-5-5`
  or `claude-fable-5-2`. On the Anthropic API `opus` is Opus 5.6, `sonnet` Sonnet 5.6 and `haiku`
  Haiku 5.5. `default` is Opus 5.6 (Opus 5.5 on Enterprise, Sonnet 5.6 on Microsoft Foundry); `best`
  is the same as `opus` (until 2026-11 it meant Fable where the account had it). On cloud platforms
  `haiku` is an older model, and in some regions `sonnet` is. When a request is refused, Claude Code may go on with
  another model and reports it (`model_refusal_fallback`). Claude Code has **no command that lists
  models**, so `hufu models` shows Hufu's copy of the model configuration page. `--fallback-model`
  takes a comma-separated list.
- **Effort.** `--effort low | medium | high | xhigh | max | ultracode` (`ultracode` is `xhigh` with
  ultracode on, 2.1.203 or later). Fable 5.2 and 5.1, Opus and Sonnet 5.6 and 5.5, Haiku 5.5, Opus 5, Sonnet 5,
  Opus 4.8 and 4.7 have all five levels; Opus 4.6 and Sonnet 4.6 have no `xhigh`. A missing level
  falls back to the highest one below it. Defaults: `medium` for Fable 5.2 and the 5.5 and 5.6 models,
  `xhigh` for Opus 4.7, `high` for most others.
- `--resume <id>`, `--json-schema`, `--mcp-config`, `--strict-mcp-config`, `--add-dir`,
  `--max-turns`, `--max-budget-usd`, `--no-session-persistence`, `--worktree`, `--bare`. There is
  no working-directory flag.
- The final `result` message carries `session_id`, `total_cost_usd`, `usage`, `modelUsage`,
  `structured_output` and `permission_denials`; `permission_denied` system messages arrive during
  the run. Since 2.1.277 `total_cost_usd` counts the whole session, earlier runs included. A result
  that ended in an error has `errors` instead of `result`, and an API error carries its kind
  (`rate_limit`, `billing_error`, `authentication_failed` and others) and `api_error_status`.
- `claude auth status` prints JSON and exits `0` or `1`, for the environment it runs in. For
  headless use `claude setup-token` gives a token for `CLAUDE_CODE_OAUTH_TOKEN`. The configuration
  directory is `CLAUDE_CONFIG_DIR`. `claude -p` exits non-zero on failure; SIGTERM gives `143`.
- As a host: `claude mcp add [--scope local|project|user] <name> -- <command>` registers an MCP
  server, and skills live in `~/.claude/skills/<name>/SKILL.md`.

### 3.8 ZCode and DeepSeek Harness

- **ZCode** ❓. `zcode.z.ai` describes an Electron desktop development environment (version 3.17.2
  at the time of reading). We found no documented command-line or headless entry point, and no ACP
  support. Until one is confirmed, Hufu reaches GLM models through pi's ZAI provider or through the
  community `glm-acp-agent` listed in the ACP registry.
- **DeepSeek Harness** ✅ (`dsh`, npm `@deepseek-ai/dsh` 0.3.0-rc.4 of 2026-12-17, MIT) is DeepSeek's
  own open-source agent, a developer preview whose README announces breaking changes. Not run.
  - `dsh --profile headless "<task>"` answers one task; `-` or no task reads standard input. `--json`
    prints events, one per line: `session` first, then `status`, `text`, `thinking`, `tool_call` and
    `tool_result`, and `final` last, with `sessionId`, `reason` and the answer. It exits `0` for a
    completed task and `1` otherwise. `--session-id <id>` resumes, from the same directory only.
  - `--permission-mode <preset>`: `workspace-write` (sandboxed, asks) and `danger-full-access` ship;
    there is no read-only preset. `--approval-policy never` refuses what would ask. `--add-dir` adds a
    writable directory.
  - `dsh --profile acp` is an ACP v1 server without a login step. It has `session/list`,
    `session/resume` and `session/close`, the options `model` and `reasoning_effort`, permission
    requests with once-only answers, stdio and HTTP MCP servers, and images where the model takes
    them; no fork and no additional directories. Hufu's generic ACP adapter fits it by configuration.
  - The headless profile takes the key from the environment (`DEEPSEEK_API_KEY`) or a `.env` file and
    ignores a sign-in saved by its app.
  - **It uploads session logs by default**: with DeepSeek's own model API, complete session logs go
    to `deepseek.com` until the setting is turned off.

### 3.9 Grok Build CLI (`grok`)

Source: `docs.grok.com/build` (overview, what's new, headless and scripting, CLI reference, modes
and commands, permissions, sandbox, settings reference, MCP servers, enterprise, models), the user
guide shipped with the CLI (`docs/user-guide` in `GROK_HOME`), the public source of 2026-09-29 and
the Cursor forum's announcement, read on 2026-12-07 and 2026-12-15. Evidence ✅ unless marked.

- **Two lines are maintained**: the classic 1.x (1.0.119, 2026-12-22) and the unified 2.x. The notes for 1.0.113 to 1.0.119 change
  nothing in headless runs.
  `grok update --channel unified` switches from the first to the second. The flags Hufu passes were
  checked on 1.0.112 🖥; 2.x was not run.

- **What it is.** xAI's coding agent. Since 2026-11-30 its unified CLI (version 2) "combines the
  best of the two CLIs, the Grok CLI and the Cursor CLI": Grok's terminal interface over Cursor's
  agent harness, with third-party models. `grok --version` starting with `2.` means the unified
  CLI. Install: `curl -fsSL https://x.ai/cli/unified/install.sh | bash`, or
  `irm https://x.ai/cli/unified/install.ps1 | iex` on Windows. Auth: `grok login`
  (`--device-auth` on a machine without a browser) or `XAI_API_KEY`. Configuration lives in
  `GROK_HOME` (default `~/.grok`), `config.toml` there and `.grok/config.toml` in a project.
- **Headless.** `-p, --single <PROMPT>`, `-m/--model`, `-s/--session-id <UUID>` (start a new session
  with this id), `-r/--resume <ID>`, `-c/--continue`, `--cwd <PATH>`,
  `--output-format plain | json | streaming-json`, `--always-approve`, `--no-auto-update`. Headless
  runs are saved as sessions. `json` is "a single JSON object" printed when the response is
  complete, and nothing before. `streaming-json` prints one event per line: `text`, `thought`,
  `tool_call`, `tool_call_update`, `usage`, `end` and `error`. The result has `stopReason`,
  `sessionId`, `usage` and `total_cost_usd` (often missing for subscription logins), and with
  `--json-schema` a `structuredOutput`. `max_tokens` and `refusal` still exit `0`. Exit codes are
  `0`, `1`, `130` and `143`. A prompt that starts with `-` is read as options unless it is given as
  `--single=<prompt>` 🖥.
- **Common flags** (CLI reference): `--effort <LEVEL>`, `--always-approve` (alias `--yolo`),
  `--allow <RULE>`, `--deny <RULE>`, `--sandbox <PROFILE>`, `--tools`, `--disallowed-tools`,
  `--max-turns`, `-w/--worktree`, `--no-plan`, `--no-subagents`, `--no-memory`,
  `--disable-web-search`, and Claude Code's names where they overlap (`--allowedTools`,
  `--disallowedTools`, `--append-system-prompt`, `--system-prompt`,
  `--dangerously-skip-permissions`). Subcommands include `grok models`, `grok mcp add|list|remove`,
  `grok agent stdio` (ACP), `grok update` and `grok inspect`.
- **Permissions.** Permission modes `ask`, `auto` (a classifier approves safe tools) and
  `always-approve` (deny rules and hooks still apply). For headless and CI use the enterprise
  page gives `--permission-mode dontAsk`, which "silently denies anything without an explicit allow
  rule", and `acceptEdits`, which approves edits and prompts for shell commands; its example
  combines `dontAsk` with `--allow 'Read'`, `--allow 'Grep'`, `--allow 'Bash(git *)'` and
  `--sandbox strict`. Rules name the tools `Bash`, `Edit`, `Read`, `Grep`, `MCPTool`, `WebFetch`
  and `WebSearch`; `deny` always wins. A rule without a wildcard is a prefix; one that ends in ` *`
  matches whole words, and every part of a chained command has to match. In `dontAsk` mode a fixed
  list of commands runs without a rule: ones that read (`ls`, `cat`, `head`, some of `git`), `mkdir`
  and `touch`, and so does `web_search`. What a plain `grok -p` does with a call that needs
  approval is not documented ❓, so Hufu always names the mode. `-f` and `--force` turn approval
  prompts off.
- **Trusted folders.** `AGENTS.md`, project rules, skills, hooks and project MCP servers load only
  in a folder the user has trusted in Grok.
- **Sandbox.** Profiles `off` (default), `workspace` (writes only to the working directory,
  `~/.grok` and temp), `devbox`, `read-only` (writes only to `~/.grok` and temp, child network
  blocked) and `strict`, with Seatbelt on macOS and bubblewrap and Landlock on Linux. Without
  `bwrap` on Linux a run with `read-only` or `workspace` ends at its start. Child network blocking
  works on Linux only, and Windows is not mentioned, so Hufu treats it as unsandboxed. Also settable
  with `GROK_SANDBOX` and `[sandbox] profile`.
- **Models and effort.** `grok models` lists the account's models after a line `Available models:`;
  the lines before it name the login and the default model (source). Grok 4.7 (`grok-4.7`) has
  `low`, `medium`, `high` (default) and `xhigh`; the plan decides whether third-party models (Claude
  Fable 5.2 and the 5.5 models, GPT-6.x, Gemini 4, Muse) are available. `--effort` takes `none`,
  `minimal`, `low`, `medium`, `high`, `xhigh` and `max`, and a model accepts only the levels it
  advertises. `grok-build-0.1` reached end of life on 2026-11-19.
- **MCP.** `grok mcp add <name> -- <command>` or `[mcp_servers.<name>]` tables (`command`,
  `args`, `env`) in `config.toml`, the same shape as Codex's. Grok also reads `~/.claude.json`,
  `.cursor/mcp.json` and `.mcp.json` at lower priority.
- **ACP.** `grok agent stdio` speaks ACP over stdio, with the auth methods `xai.api_key` and
  `cached_token` when it has what they need. Its list always ends with `grok.com` or `oidc`, which
  open a browser (source). Token usage is in `_meta.usage` of the prompt's result. It updates itself
  in the background unless `GROK_DISABLE_AUTOUPDATER=1` is set.

### 3.10 Messages while an agent works

Checked on 2026-12-08 for `hufu send` ([ADR-0015](../adr/0015-talking-to-a-running-job.md)): what
each agent accepts after its prompt, while it works. 🖥 marks what Hufu's jobs with the real
Antigravity 1.5.26 showed on the maintainer's Mac the same day (steer, interrupt and queue with
`agy`, steer and interrupt with `agy acp`). Checked again the same day against each
vendor's newest documentation and, where the protocol is open source, against the source: the
Codex app-server protocol (`codex-rs/app-server-protocol`, v2), the Claude Agent SDK for Python
(`query.py`, `types.py`, `subprocess_cli.py`) and pi's RPC mode (`rpc-mode.ts`,
`agent-session.ts`).

| Agent | Input while it works | Stop and keep the session | Evidence |
|---|---|---|---|
| Claude Code | `--input-format stream-json`: user messages at any time. "A message you send during tool calls reaches Claude after those tool calls finish"; if the turn ends first, Claude starts a new turn for it. Each message may carry a `uuid`, and each `result` lists the ones it answered (`user_message_uuids`). The SDK sends each message with `session_id: "default"`; Claude Code keeps its own session id. A background task's notification can start a turn after a `result` | An `interrupt` control request: the turn ends with an `error_during_execution` result, the session goes on, and messages it had not read follow (the `interrupt_receipt_v1` capability reports which are still queued). In print mode, SIGINT ends the turn properly; SIGTERM leaves it without a result | ✅ |
| Claude Code, cost | In streamed mode each turn has its own `result`: `usage` covers that turn, `total_cost_usd` is the running total of the session, since 2.1.277 with the runs before it | | ✅ |
| Codex | `codex exec`: none (Ctrl-C interrupts the turn). `codex app-server`: `turn/steer` with `threadId`, `input` and `expectedTurnId` adds input to the active turn, answers `{turnId}`, and fails when no turn is active or the id does not match. While a turn runs the server may ask the client: command and file-change approvals (`decision`), `item/permissions/requestApproval` (answered with the granted `permissions` and a `scope`), `mcpServer/elicitation/request` (`accept`, `decline` or `cancel`) and `item/tool/requestUserInput` | `turn/interrupt`; the turn ends with `turn/completed`, status `interrupted`. The server exits when its input closes | ✅ |
| pi | RPC mode (`--mode rpc`, JSONL commands): `prompt` with `streamingBehavior: "steer"` is queued while pi streams (delivered after the current tool calls, before the next model call) and starts a run when pi is idle; the response says `started` or `queued`. The `steer` and `follow_up` commands only queue: sent to an idle pi, the message waits for the next prompt | `abort`, answered once the session is idle; it does not clear queued messages. `agent_settled` says pi will not go on by itself; `get_state` reports `sessionId`, `isStreaming`, `pendingMessageCount`. Closing stdin shuts pi down in order | ✅ |
| ACP v1 agents | None during `session/prompt` in the protocol; `kimi acp` has its own method for it, `_session/steering` (2.11.0) | `session/cancel`; the prompt ends with `stopReason: cancelled` and the session can be prompted again. A permission request still open must be answered `cancelled`. `kimi acp` refuses a second prompt while one runs (`turn.agent_busy`) | ✅ |
| Antigravity | `agy --input-format stream-json` (without `-p`, which would take the next word as the prompt 🖥) reads prompts from stdin and runs one turn per message in one conversation, each after the previous `result`: no input during a turn. In `agy acp` a prompt sent while a turn runs steers that turn (1.5.0); how the two open prompts are answered is not said | SIGINT ends a print-mode run: 1.5.26 prints its `result` within a fraction of a second, with `status: ERROR` and `error: "interrupted"`, and exits a few seconds later 🖥; `--conversation` resumes the conversation. In `agy acp`, `session/cancel` ends the prompt as `cancelled` and the session takes the next prompt 🖥; it also stops the session's subagents and background tasks | ✅, 🖥, ❓ for ACP steering |
| Grok Build, Cursor (headless) | None: one prompt per process | Stopping the process and resuming the session (`--resume`) is how Hufu continues. The session id is known from the start: Grok takes `--session-id`, Cursor prints it in its first event. The vendors document resume, not resume after a stop | ❓ for the stop |
| Kimi Code print mode | None | The session id is printed only when the run ends, so a stopped run cannot be resumed | ✅ |

What Hufu does with this: Claude, pi and the Codex app server take a message into the running turn;
an ACP agent gets `session/cancel` and then the message as its next prompt; a one-shot agent whose
session can be resumed is stopped the way Ctrl-C stops it (SIGINT to its process group; SIGTERM
after the grace period, then a kill) and resumed with the message. Kimi's print mode and agents
without a session id get the message when their run ends.

### 3.11 MCP background tasks in Claude Code

Checked on 2026-12-09 for `hufu_wait` and `hufu_mission_wait` as background tasks
([technical design, section 11](../technical/technical-design.md#11-mcp-server)), with Claude Code
as the host. Sources: Claude Code's MCP page (`code.claude.com/docs/en/mcp`, its sections on MCP
tasks), the changelog entry that introduced them (`claude.com/changelog/claude-code-mcp-tasks`) and
the extension's specification (SEP-2663). 🖥 here marks what the Claude Code 2.1.337 binary
bundled with the Claude desktop app contains, read from its strings on 2026-12-09, not the output
of a run.

- **The extension.** `io.modelcontextprotocol/tasks`, for protocol revision `2026-07-28`; a server
  lists it under `capabilities.extensions` of its `server/discover` result ✅. Claude Code 2.1.337
  knows it by that name 🖥 and does not use the experimental tasks of revision `2025-11-25`
  (`capabilities.tasks`, `tasks/result`, `tasks/list`) 🖥.
- **When a server may answer with a task.** Only when the `tools/call` request carries the
  extension in `params._meta["io.modelcontextprotocol/clientCapabilities"].extensions`; otherwise
  Claude Code fails the call with the tool error `Unsupported result type 'task' for tools/call`
  ✅. It leaves the key out of a call it would not move to the background 🖥.
- **Shapes.** A task answer is a `CreateTaskResult` with `resultType: "task"`, `taskId`, `status`,
  `createdAt`, `lastUpdatedAt` and `ttlMs` (a number or `null`), optionally `statusMessage` and
  `pollIntervalMs` ✅. `tasks/get` answers with `resultType: "complete"`, the task's fields and,
  by status, `result` (`completed`) or `error` (`failed`); a tool result with `isError: true` still
  counts as `completed` ✅. `tasks/cancel` answers with `resultType: "complete"` ✅. Claude Code
  accepts the statuses `working`, `input_required`, `completed`, `failed` and `cancelled`, and
  task ids of printable ASCII without spaces 🖥.
- **What Claude Code does with a task.** It moves the call to the background right away ✅; the
  model gets a placeholder tool result saying that the tool "started server-side task" and that it
  keeps running in the background 🖥. It polls `tasks/get`, with `pollIntervalMs` clamped to 250 to
  30000 ms (2000 when absent) ✅, and `/tasks` shows the latest `statusMessage` ✅. When the task
  ends, the result goes to Claude as a task notification, not into the transcript, and a Claude
  that is idle starts on it unprompted ✅; `isError: true` is reported as a failure ✅. TaskStop,
  or stopping it in `/tasks`, sends `tasks/cancel`; Esc does not ✅. `tasks/result`, `tasks/list`
  and `notifications/tasks` are not used ✅. An unknown task (`-32602`) is asked about again for
  about five minutes before the outcome is reported as unknown ✅. On `--resume` Claude Code polls
  the old task id again once the server is connected ✅.
- **Progress notifications** only reset Claude Code's idle timer and drive its progress display;
  they never become model input 🖥.
- **Where it applies.** In the terminal, and from 2.1.331 in local sessions of the desktop app and
  in the VS Code extension, in a session that fetches feature flags ✅. Only on a connection that
  negotiated `2026-07-28` (`MCP_SDK_GENERATION=v1` or `MCP_PROTOCOL_NEGOTIATION=legacy` rule it out)
  ✅. Not in a one-shot `claude -p` run; the Agent SDK and `claude -p --input-format stream-json`
  need `CLAUDE_AUTO_BACKGROUND_TASKS=1` ✅. Calls of the main conversation, of subagents in an
  interactive terminal from 2.1.331, behind a flag, and of forks and subagents in VS Code and the
  desktop app from 2.1.347 ✅. A server from `claude_desktop_config.json` gets no tasks ✅.
  `CLAUDE_CODE_DISABLE_MCP_TASKS` turns them off 🖥.
- **Hufu's own connection.** Claude Code's MCP log for Hufu on the maintainer's Mac showed
  revision `2026-07-28` negotiated, and that Hufu's `tools/list` lacked the `ttlMs` and
  `cacheScope` that revision requires (Claude Code filled them in) 🖥 (2026-12-09).

What Hufu does with this: on a request that names the extension, `hufu_wait` and
`hufu_mission_wait` answer at once with a task whose id names what it waits for, so that a new
Hufu process can answer `tasks/get` after `--resume`; the outcome goes into `tasks/get`, and no
progress notifications are sent. `tasks/cancel` stops the wait, not the jobs. The lists carry
`ttlMs: 0` and `cacheScope: "private"`.

### 3.12 Capabilities compared

Read on 2026-12-24, when Hufu's adapter layer used these capabilities for some agents only or not at
all. The last column says what Hufu does since then. ✅ unless marked; ❓ means that the sources of the agent's section say nothing about it.

| Capability | Codex | Claude Code | Antigravity | Grok Build | Kimi Code | pi | Hufu |
|---|---|---|---|---|---|---|---|
| **Quota left and reset time** | App server: `account/rateLimits/read` (`usedPercent`, `windowDurationMins`, `resetsAt`) and `account/rateLimits/updated` | No query documented for scripts; `rate_limit_event` in the stream when the state changes (`status`, `resetsAt`, `utilization`) | `agy usage --json` (1.5.22), not with an API key; its fields are not documented; 1.6.4 prints groups of buckets with `remaining_fraction` and `reset_time` 🖥 | `grok usage --json` in 2.x: `usedPercent`, `period`, `resetsAt` ⚠️ | `/usage` in the terminal only | ❓ | `hufu usage` for Codex, Antigravity, Grok Build; remembers used-up accounts, which pools try last |
| **Message into a running turn** | App server: `turn/steer` | Streamed input | `agy acp`: a second prompt steers | ❓ | `kimi acp`: `_session/steering` (2.11.0) | RPC `steer` | Codex (`codex-app`), Claude Code, pi, and ACP agents with `_session/steering`; for the others an ACP turn is cancelled and prompted again |
| **Approval by the caller** | App server requests | `--permission-prompt-tool`, or the SDK's `canUseTool` | `agy acp` | `grok agent stdio` | `kimi acp` | No approvals | `approvals: ask` for Codex (`codex-app`), Claude Code and ACP; otherwise answers by tier |
| **Images with the prompt** | `--image` | Image blocks in streamed input | `agy acp`; `-p` takes text blocks only | `--image` (1.0.94) | `kimi acp` | RPC `images` | `images` on a task for Codex, Claude Code, Grok Build, pi and ACP |
| **Fork a session** | `codex exec fork <id>` | `--fork-session` | `agy acp`: `session/fork` (1.5.23) | `--fork-session` | `kimi acp`: `session/fork` | `--fork <id>` | `hufu resume --fork` for the same agents |
| **Leave out the user's own MCP servers for one run** | `--ignore-user-config`, or `mcp_servers.<name>.enabled=false` for each | `--strict-mcp-config` | None per run; `agy mcp disable` changes the user's configuration | ❓ | ❓ | `--no-mcp` | `own_mcp: false` for Codex, Claude Code and pi |
| **Prompt without a command-line argument** | Standard input | Standard input | `--input-format stream-json` | `--prompt-file` | `--stdin`, `--file` (2.11.0) | Standard input | All but `cursor-cli`; Antigravity only when the prompt is too long for an argument |
| **Limit on one run** | ❓ | `--max-turns`, `--max-budget-usd` | `--print-timeout` | `--max-turns` | ❓ | ❓ | Time limits per job; budgets per mission |
| **Run in the vendor's cloud** | `codex exec --cloud` (0.175) | `claude --cloud`, not with `-p` for a new task | `agy --remote-agent` | `grok cloud send` (2.0.5) | ❓ | ❓ | None |

- **ACP** has some of these for every agent: `auth/status` (stable 2026-12-07) says whether somebody
  is logged in, `session/options` (stable 2026-12-15) lists a session's options without opening one,
  and `quota/status` is a draft that no agent in its own survey implements. `session/fork` is an RFD
  that Antigravity and Kimi Code already offer.
- **Claude Code's `--bare`** "will become the default for `-p` in a future release", with no date
  given. Bare mode does not use a claude.ai login or `CLAUDE_CODE_OAUTH_TOKEN`, only an API key or a
  cloud provider's credentials, so that change would stop `claude-cli` profiles that run on a plan.

- **Antigravity keeps the prompt as an argument** in Hufu unless it is too long, because that is the way
  most real jobs have run. The streamed way was tried with 1.6.4 on 2026-12-24: it answers a prompt of
  130,000 characters, as long as `-p` is not given as well 🖥.

### 3.13 Where agents load skills from

A skill is a directory with a `SKILL.md`. Read in the vendors' documentation on 2026-12-24, not tried:

| Agent | User-wide | In a project |
|---|---|---|
| Claude Code | `~/.claude/skills` | `.claude/skills` |
| Codex | `~/.agents/skills` | `.agents/skills` |
| Grok Build | `~/.grok/skills`, `~/.agents/skills`, `~/.claude/skills` | `.grok/skills`, `.agents/skills`, `.claude/skills` |
| Kimi Code | `~/.kimi-code/skills`, `~/.agents/skills` | `.kimi-code/skills`, `.agents/skills` |
| Antigravity CLI | `~/.gemini/config/skills`, `~/.agents/skills` | `.agents/skills` |

So one copy of Hufu's skill in `~/.agents/skills/hufu` reaches every host but Claude Code, and
`hufu setup` writes these two. Where both exist Grok Build finds the same text twice; its documentation
does not say how it treats that. Sources: [Codex](https://learn.chatgpt.com/docs/build-skills.md),
[Grok Build](https://docs.grok.com/build/features/skills-plugins-marketplaces.md) (its project and
Claude Code directories from a [description of its source](https://deepwiki.com/xai-org/grok-build/4.2-skills-and-plugins)),
[Kimi Code](https://www.kimi.com/code/docs/en/kimi-code-cli/customization/skills.html),
[Antigravity](https://antigravity.google/docs/skills.md).

## 4. Corrections to the earlier analysis

The project was scoped from an earlier conversation. Checking it against primary sources changed
several points that affect design:

| Earlier statement | What the sources say | Consequence |
|---|---|---|
| Cursor without `--force` only proposes edits | Print mode applies edits inside the workspace without `--force` | Cursor's safest write-free mode is `--mode plan`, not the default |
| `agy` takes `--mode accept-edits\|plan` or `--approve` | The headless page documents only `--dangerously-skip-permissions`, settings-based allow rules and `--sandbox`. The reference lists `--mode accept-edits\|auto\|plan` without saying that it applies to `-p`; `--approve` was not found | The adapter uses `--mode plan --sandbox` for read-only and `--sandbox` for workspace writes, and Hufu checks the workspace afterwards. Verify on a real install |
| `agy` headless times out after 5 minutes by default | `--print-timeout` defaults to `0s` (no limit) | Hufu must enforce its own timeout on every job |
| Antigravity has an ACP entry | No `agy acp` command; registry entry points at IDE documentation | Superseded in 2026-11: `agy acp` exists (see below) |
| Kimi `--print` turns on yolo | Print mode runs every tool without asking and cannot be combined with `--plan` | Same practical effect; tighter tiers require the ACP path |
| Kimi takes `--thinking`, `--print` and `-w` | Those belong to the archived `kimi-cli`. Kimi Code uses `-p`, the process's directory and `KIMI_MODEL_THINKING_EFFORT` | The adapter targets Kimi Code |
| pi has no MCP and no way to limit a run | It has `--tools` and `--no-mcp` | pi gets a read-only tier |
| ZCode has `zcode --prompt` and `--mode build\|plan` | Not found in vendor documentation | ZCode is out of scope until a headless entry is confirmed |
| DeepSeek Harness has a headless mode | Not confirmed | Candidate for the generic ACP adapter only |

The 2026-11-20 refresh corrected these points of the 0.1 research:

| Earlier statement | What the sources say now | Consequence |
|---|---|---|
| `agy` has no ACP entry point | `agy acp` exists in 1.5.12 🖥 | New `agy-acp` preset; ACP gives agy per-request permission answers |
| Cursor's binary is `agent` | The installer also provides `cursor-agent`, and another CLI (Grok) installs `agent` 🖥 | Hufu runs `cursor-agent` first and checks the identity of `agent` |
| `agy` workspace writes need only `--sandbox` | The default mode follows the user's `agentMode` setting | `workspace-write` passes `--mode accept-edits --sandbox` explicitly |
| Kimi print mode cannot be resumed | The stream ends with `session.resume_hint`; `-S <id>` resumes | Kimi print-mode jobs are resumable |
| `KIMI_MODEL_THINKING_EFFORT` sets Kimi's effort | Only for a model defined by `KIMI_MODEL_NAME` | Superseded on 2026-12-15: it works for every model of a `kimi` provider (see below) |
| Effort tops out at `max` with `high` below it | Codex, Claude Code, Antigravity, Kimi and pi all have `xhigh` between them | Hufu's scale gains `xhigh` |
| Claude Code denies approval calls in print mode | The default mode is documented two ways; `--permission-prompts none` is explicit | Hufu passes `--permission-prompts none` for read-only and workspace-write |

The 2026-12-07 refresh corrected these points:

| Earlier statement | What the sources say now | Consequence |
|---|---|---|
| Cursor's CLI is `cursor-agent`, and an `agent` that prints a Grok version is another product | Cursor became Grok Build on 2026-11-30; an update can make `cursor-agent` itself Grok Build 2.x | New `grok-cli` adapter and `grok`, `grok-acp` presets; `cursor-cli` names the unified CLI and the way back; `grok` is a setup host |
| Claude Code's `best` means Fable where the account has it; `fable` is Fable 5.1 | `best` is the same as `opus`; `fable` is Fable 5.2 (default effort `medium`) | Hufu's copy of the model page updated |
| `codex exec` never asks, whatever the configuration | Since 0.174 it honours the configured approval policy and reviewer, and a reviewer can approve escalations | The lower tiers pin `approval_policy="never"`; profiles may not set approval or sandbox keys with `-c` |
| An ACP agent's thought level and model are the options that matter | The `speed` category is stable (2026-11-26) | `hufu models` names a speed option when an agent offers one |
| An ACP agent that needs a login has one non-interactive method | Grok offers `xai.api_key` and `cached_token` | Hufu tries the methods that need nobody, in order (which ones those are: see below) |
| `agy -p` carries on after a soft-denial (headless page) | Antigravity 1.5.25 ends the turn at the first denied action with an empty `SUCCESS` result that lists `denied_actions` 🖥 | The adapter reports the turn unfinished and Hufu's runner continues the conversation, at most three times per job; it used to report `empty_output` |

The 2026-12-15 refresh corrected these points:

| Earlier statement | What the sources say now | Consequence |
|---|---|---|
| Kimi's effort variable needs a model defined by `KIMI_MODEL_NAME` | It sets the effort for every model of a `kimi` provider, logged-in ones included | The `kimi` adapter takes an effort per run and checks it against the model's `support_efforts` |
| An `error` event of `codex exec` is the end of the turn | Codex retries some of them itself | Such an error is a warning unless the turn ends without getting over it |
| Token and cost figures belong to one run | Codex and Antigravity count tokens per thread or conversation, Claude Code (2.1.277) and ACP agents count the cost per session | The runner takes off what earlier runs of the session reported |
| `agy`'s mode and sandbox flags decide what a run may do | The user's `toolPermission` counts in every mode 🖥 | Every run below `full-access` sets its own `toolPermission` |
| `agy` needs an allow rule for every command | `proceed-in-sandbox` runs commands inside the sandbox | Builds and tests run at `workspace-write` without `allow_execute` |
| Hufu cannot narrow Antigravity's shared grants | A `deny` rule in the user's agy settings beats them | The documentation says so; Hufu adds no such rule itself |
| Claude Code's plan mode denies every command that would ask | A classifier may approve it where auto mode is available | Read-only runs turn `useAutoModeDuringPlan` off |
| Grok's `streaming-json` events and exit codes are not documented | The guide shipped with the CLI describes them | The `grok` adapter reads the stream, so a job shows its tool calls and its denials |
| Grok denies every shell command below `full-access` | It lets a fixed list through in every mode, and rules that end in ` *` match whole words | Allowed commands become rules on macOS and Linux; `mkdir` and `touch` are denied on Windows at `read-only` |
| Cursor's CLI became Grok Build | Right, and Cursor still releases the old CLI (2026.12.15) | The agent is `grok`. `cursor-cli` stays for the old CLI, its version is checked before every run, and a plain `cursor` profile runs `grok` where the old CLI is gone |
| An ACP login method that is not `terminal` needs nobody | Some open a browser, or replace the saved login | Only methods known to need nobody are called |
| An ACP agent goes on after a rejected request | OpenCode, Grok and Qwen Code end the turn | The turn is reported unfinished, and the runner continues the session |
| pi's only tool that reads is `read` | `grep`, `find` and `ls` read as well | Read-only jobs can search and list |

The 2026-12-24 refresh corrected these points:

| Earlier statement | What the sources say now | Consequence |
|---|---|---|
| A Codex reviewer answers only where `config.toml` names one | Since 0.180 it is the default for OpenAI sessions | The lower tiers pin `approvals_reviewer="user"` beside `approval_policy="never"` |
| Claude Code's `opus` and `sonnet` are the 5.5 models | They are Opus 5.6 and Sonnet 5.6 | Hufu's copy of the model page updated |
| A failed MCP tool shows in `agy`'s stream as `call_mcp_tool` | The step's parameters name server and tool, its error says why 🖥 | Every adapter titles such a call `mcp: server/tool` and passes the reason on; the result lists it under `tool_failures` |
| DeepSeek Harness is known only from a third party's README, and whether it has a headless mode is not confirmed | It is DeepSeek's own project, with a headless mode and an ACP server | Section 3.8 describes both |
| `kimi acp` takes nothing while a turn runs | Since 2.11.0 `_session/steering` puts a message into the running turn | Section 3.12 |

## 5. Implications for Hufu

1. **Never rely on an agent's default permissions.** Defaults range from read-only (Codex) to
   approve-everything (Kimi print mode, pi). Each adapter must translate a Hufu permission tier into
   explicit flags and must refuse a tier it cannot honour.
2. **Exit code `0` does not mean the work was done.** `agy` exits `0` after soft-denying actions,
   ends its turn without an answer when it does, and can exit `0` with empty output. Adapters must inspect the event stream, and a job needs an
   acceptance step that is separate from process success.
3. **Hufu owns timeouts and cancellation.** At least one agent has no default timeout.
4. **Reasoning controls are not uniform.** They range from seven named levels, through a
   configuration key, an environment variable and a model variant, to nothing, and the levels a
   model accepts differ per model. A task spec uses an abstract level, each adapter declares what
   it can map, and `hufu models` asks the agent which models and levels it has.
5. **Prefer the surface that gives more control.** For Kimi, ACP is the only path with permission
   control. For Codex, the CLI is better documented than its adapter. The preferred surface is a
   per-agent decision recorded in the [adapter contract](../technical/adapter-contract.md).
6. **Open-API models go through pi.** No separate "model adapter" is needed.
7. **Subscription terms are a risk to track**, not something code can solve. Hufu only ever invokes
   official binaries and never reads or reuses their stored credentials.

## 6. Verification

The adapters were written from the documentation above and are tested in CI against fake agents
that print what the documentation says. On 2026-12-07 the maintainer verified Hufu on their own Mac
with the real, logged-in agents:

- [x] Every adapter: a read-only job, a writing job, a cancel and a resume against the real agent.
- [x] Codex: MCP servers given with `-c`, and the user's `default_permissions` next to `--sandbox`.
- [x] `agy`: stdout without a terminal, the soft-denial notice, and `agy acp` permission requests
      and options.
- [x] The model listings Hufu reads: `codex debug models`, `agy models`, `cursor-agent models`,
      `grok models`, `pi --list-models`.
- [x] `kimi acp`, `agy acp`, `cursor-agent acp` and `grok agent stdio`: permission requests reach
      the client and are honoured. Hufu still offers an ACP profile its lower tiers only when it is
      marked `permission_requests: verified`, so that a profile is trusted on purpose, not by
      default.
- [x] Grok Build: the `--output-format json` result, exit codes, `dontAsk` denials, and the
      unified CLI behind `cursor-agent`. The adapter reads `streaming-json` since 2026-12-15, which
      was not part of that check.

`hufu doctor` reports the installed version of each agent, and `hufu models <profile>` shows what
the agent itself lists. When a later agent release changes something, the next refresh records it
in section 3 and in the corrections table of section 4.

Closed in the 1.0 refresh: `codex exec` options and effort values, `codex debug models`, `agy
--mode`, `agy models`, Kimi print-mode session ids and exit codes, Cursor's lack of an effort
control.

Answered by the changelogs in the 1.1 refresh: what `codex exec` does with a configured approval
policy (honoured since 0.174, so Hufu pins it), Antigravity's exit code for an unknown
`--conversation` id (non-zero since 1.5.20), and that `agy acp` forwards subagent permission
requests to the client (1.5.16).

Answered in the 2026-12-15 refresh: MCP servers given to Codex with `-c` work in an untrusted
directory, `codex exec`'s exit codes, Grok's `streaming-json` events and exit codes, and what a
second prompt to `agy acp` does.

## Sources

- Agent Client Protocol: <https://agentclientprotocol.com/llms.txt>, <https://agentclientprotocol.com/updates.md>, <https://agentclientprotocol.com/protocol/v1/session-config-options.md>, <https://agentclientprotocol.com/protocol/v1/prompt-turn.md>, <https://agentclientprotocol.com/announcements/acp-v2-draft.md>
- ACP specification source: <https://github.com/agentclientprotocol/agent-client-protocol>
- ACP agents and registry: <https://agentclientprotocol.com/get-started/agents>, <https://agentclientprotocol.com/get-started/registry>
- Codex: <https://learn.chatgpt.com/docs/non-interactive-mode>, <https://learn.chatgpt.com/docs/models>, <https://learn.chatgpt.com/docs/developer-commands?surface=cli>, <https://learn.chatgpt.com/docs/config-file/config-reference>, <https://learn.chatgpt.com/docs/changelog?type=codex-cli>
- Codex releases and source: <https://github.com/openai/codex/releases/tag/rust-v0.177.4>, <https://github.com/openai/codex/tree/rust-v0.177.4/codex-rs>
- Cursor: <https://cursor.com/install> (names the current version), <https://cursor.com/docs/cli/headless>, <https://cursor.com/docs/cli/reference/parameters>, <https://cursor.com/docs/cli/acp>, <https://cursor.com/docs/cli/changelog>, <https://cursor.com/help/models-and-usage/available-models>
- Antigravity: <https://antigravity.google/docs/cli/headless>, <https://antigravity.google/docs/models?app=cli>, <https://antigravity.google/docs/cli/commands/effort/>, <https://github.com/google-antigravity/antigravity-cli/issues/76>
- Kimi Code: <https://www.kimi.com/code/docs/en/kimi-code-cli/reference/kimi-command.html>, <https://www.kimi.com/code/docs/en/kimi-code-cli/configuration/configuration-files.html>, <https://www.kimi.com/code/docs/en/kimi-code-cli/configuration/env-vars.html>, <https://www.kimi.com/code/docs/en/kimi-code/models.html>, <https://www.kimi.com/code/docs/en/kimi-code-cli/changelog.html>
- Kimi Code source: <https://github.com/MoonshotAI/kimi-code/tree/%40moonshot-ai/kimi-code%402.10.0>
- Claude Code: <https://code.claude.com/docs/en/cli-reference>, <https://code.claude.com/docs/en/headless>, <https://code.claude.com/docs/en/model-config>, <https://code.claude.com/docs/en/changelog>, <https://code.claude.com/docs/en/agent-sdk/streaming-vs-single-mode.md>, <https://code.claude.com/docs/en/agent-sdk/cost-tracking.md>
- Codex app server: <https://learn.chatgpt.com/docs/app-server.md>, protocol source <https://github.com/openai/codex/tree/main/codex-rs/app-server-protocol/src/protocol/v2>
- Claude Code MCP tasks: <https://code.claude.com/docs/en/mcp>, <https://claude.com/changelog/claude-code-mcp-tasks>
- MCP tasks extension (SEP-2663): <https://modelcontextprotocol.io/seps/2663-tasks-extension>
- Claude Agent SDK for Python (streamed input, interrupt): <https://github.com/anthropics/claude-agent-sdk-python/tree/main/src/claude_agent_sdk/_internal>
- pi RPC mode: <https://docs.pi.dev/latest/rpc>, <https://docs.pi.dev/latest/rpc-commands>, source <https://github.com/badlogic/pi-mono/tree/main/packages/coding-agent/src/modes/rpc>
- pi: <https://docs.pi.dev/latest/cli>, <https://docs.pi.dev/latest/providers>, <https://docs.pi.dev/latest/json>, <https://docs.pi.dev/latest/quickstart>, <https://pi.dev/changelog>, source <https://github.com/earendil-works/pi/tree/v1.10.0/packages>
- ZCode: <https://zcode.z.ai>
- DeepSeek Harness: <https://github.com/deepseek-ai/deepseek-harness>, <https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/cli-help.md>, <https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/bundle/headless/README.md>, <https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/acp/acp/README.md>, <https://github.com/deepseek-ai/deepseek-harness/blob/master/apps/cli/reference/README.md>
- Capabilities compared (section 3.12): <https://antigravity.google/docs/cli/commands/usage.md>, <https://www.kimi.com/code/docs/en/kimi-code-cli/reference/kimi-acp>, <https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/exec/src/cli.rs>, <https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/app-server-protocol/src/protocol/v2/account.rs>, <https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/14-headless-mode.md>, <https://grok.com/product/build/changelog>, <https://agentclientprotocol.com/rfds/quotas-and-limits.md>; `grok usage` (third party): <https://github.com/deji/ai-quota-monitor/issues/42> ⚠️
- Grok Build: <https://docs.grok.com/build/overview.md>, <https://docs.grok.com/build/whats-new.md>, <https://docs.grok.com/build/cli/headless-scripting.md>, <https://docs.grok.com/build/cli/reference>, <https://docs.grok.com/build/modes-and-commands>, <https://docs.grok.com/build/features/permissions.md>, <https://docs.grok.com/build/features/sandbox.md>, <https://docs.grok.com/build/settings/reference.md>, <https://docs.grok.com/build/features/mcp-servers.md>, <https://docs.grok.com/build/enterprise.md>, <https://docs.grok.com/build/agents-window/models/grok-4-7.md>, <https://docs.grok.com/build/agents-window/models-and-pricing.md>
- Cursor becomes Grok Build: <https://forum.cursor.com/t/cursor-is-now-grok-build/179623>; user report of the unified binary: <https://github.com/mateusz-klatt/iris/issues/512> ⚠️
- Antigravity CLI changelog: <https://raw.githubusercontent.com/google-antigravity/antigravity-cli/main/CHANGELOG.md>
- Antigravity headless denials on 1.4.12 (third party): <https://braindetox.kr/en/posts/antigravity_cli_invalid_grant_string_headless.html>
- Zed external agents: <https://zed.dev/docs/ai/external-agents>
