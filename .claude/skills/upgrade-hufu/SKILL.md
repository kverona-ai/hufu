---
name: upgrade-hufu
description: Refresh Hufu against every agent's latest release and publish a new stable version. Use in the hufu source repository when the maintainer says "升级hufu", "升级 Hufu", "upgrade hufu" or asks to follow the agents' newest models, effort levels and features.
---

# Upgrade Hufu (升级hufu)

When the maintainer says **升级hufu**, do the whole refresh without asking again: research every
agent Hufu drives, adapt Hufu to what changed, get every check green, merge, release, and report.
The request itself is the approval for every step below, including the merge and the release.

This is the maintainer's procedure in the Hufu source repository. A user who asks their agent to
"update Hufu" on a machine where Hufu is merely installed wants `hufu update`
([AGENTS.md](../../../AGENTS.md)), not this.

The outcome is one pull request, merged, and one new stable GitHub release, with the research,
code, tests, READMEs and documents all describing the same state of every agent.

## 0. Before starting

1. Read the project memory first if this session has one (commit identity, merge and README rules,
   what the maintainer has verified, traps in cloud sessions). If there is none, the rules are: commit as
   `wangxy <will@kverona.llc>`; self-review and merge your own PR with the **merge-commit** method;
   update `README.md` and `README.zh-CN.md` in the same PR; documents under `doc/`, code under
   `src/`; reply to the maintainer in Chinese.
2. `git config user.name wangxy && git config user.email will@kverona.llc` in the repository.
3. Work on the branch the session names (or a new `claude/upgrade-<date>` branch) from the latest
   `main`. Force pushes are denied: never rewrite pushed history.
4. Read what the last refresh established, so that you look for what is **new since then**:
   - `doc/research/agent-landscape.md`: the "Verified on" date and versions, each agent's section,
     the corrections tables (§4) and the verification section (§6).
   - `doc/technical/adapter-contract.md`: the tier and effort mapping and the per-agent notes.
   - The newest `doc/releases/v*.md` and `doc/roadmap.md`.
5. Post a checklist that follows the sections below and keep it current.

## 1. Research every agent (official sources first)

Vendor documentation sites are usually blocked from cloud containers: read them with the
web-fetch tool (or a web-fetch agent), and use web search to find release posts and pages that
moved. Start from the URLs in the **Sources** section of `agent-landscape.md`; when a page
redirects somewhere else, follow it and find out why (that is how Cursor's merge into Grok Build
was found).

For each agent, collect what changed since the last refresh date:

| Agent | Where to look | Hufu code |
|---|---|---|
| Codex CLI | Codex docs and CLI changelog (non-interactive mode, models, config reference) | `hufu-adapters/src/codex_cli.rs` |
| Claude Code | `code.claude.com/docs/en/` cli-reference, headless, model-config, changelog | `claude_cli.rs` (incl. its `MODELS` table: Claude Code has no listing command) |
| Antigravity `agy` | `antigravity.google/docs/cli/*`, the CLI changelog on GitHub | `agy_cli.rs` |
| Grok Build `grok` (Cursor's CLI since 2026-11-30) | `docs.grok.com/build` (what's new, headless, CLI reference, permissions, sandbox, models), Cursor forum and changelog | `grok_cli.rs`, `cursor_cli.rs` |
| Kimi Code | `www.kimi.com/code/docs/en/` (commands, config, env vars, models, changelog) | `kimi_cli.rs` |
| pi | `docs.pi.dev/latest`, `pi.dev/changelog` (providers too) | `pi.rs` |
| ACP | `agentclientprotocol.com` (protocol, schema, changelog, RFDs) | `acp.rs` |
| Others | DeepSeek Harness `dsh`, ZCode, new coding agents with a headless mode or an ACP server | a preset, or a new adapter |

For each one write down, with the version and the date:

- the **latest release** and the changelog entries since the last refresh;
- **models**: new, renamed, retired, the default, and what an alias now points to;
- **effort / reasoning levels** per model, their names on the command line, and the defaults;
- **headless flags**: prompt, output format and its fields, session id and resume, working
  directory, exit codes, anything renamed or removed;
- **permissions**: modes, sandbox, approval policies, allow and deny rules, and anything that now
  reads the user's own configuration (a tier must never depend on it);
- **MCP configuration**, auth (environment variables, non-interactive login), install commands,
  home directory variable;
- products that were **renamed, merged or replaced**, and brand-new agents worth adding.

Mark each claim with the evidence marks defined in `agent-landscape.md` (✅ vendor documentation,
🖥 seen on an installed CLI, ◐ vendor documentation read through a summarised fetch, ⚠️ only
third-party or community sources, ❓ looked for and not found). Do not invent a flag or an output
format: when the documentation is silent, parse leniently and mark the claim ❓ in the agent
landscape. The maintainer verifies Hufu with the real agents on their own machine.

## 2. Adapt the code

Map each finding to a change. The rules that never bend:

- **Never rely on an agent's defaults** for permissions: every tier names the agent's mode or
  sandbox explicitly, and a profile's extra arguments may not loosen it (each adapter has a
  forbidden-argument list; extend it for new flags).
- What an agent cannot guarantee is **refused**, not approximated (for example `workspace-write`
  where the agent has no sandbox on that platform).
- Effort levels map onto Hufu's scale `off/low/medium/high/xhigh/max` (plus `default` and
  `native:<v>`); declare in `capabilities()` exactly which levels the agent applies.
- Never read, copy or log an agent's stored credentials.

Where things live (under `src/crates/`):

- Adapters: `hufu-adapters/src/<agent>.rs`; shared helpers in `common.rs`; registration in
  `lib.rs`.
- Presets, defaults and setup order: `hufu-core/src/config.rs`; setup hosts and their MCP config
  files: `hufu-core/src/setup.rs`; computer-use refusals: `hufu-core/src/capability.rs`.
- CLI help and MCP tool descriptions that list adapters or hosts: `hufu-cli/src/cli.rs`,
  `hufu-mcp/src/tools.rs`.
- Fake agents that print what each real agent prints: `hufu-testing/src/lib.rs` (`FLAVORS`, one
  voice per agent). Change the fake whenever the real output changes.
- End-to-end tests: `hufu-cli/tests/e2e/` (`common.rs` profiles and environment, `conformance.rs`
  one case per adapter, `configure.rs` presets, setup and models).

A new adapter needs all of: the adapter file with unit tests, registration, a preset, a fake
flavor, a conformance case (C1 to C12 must pass), setup support if the agent can host MCP servers,
and the documents in section 3.

## 3. Update the documents and both READMEs

Every user-visible change lands in the same PR.

**No to-dos in the README or the documents** (the maintainer's rule since 2026-12-07): do not add
"not verified", "open", "Next", ⚪ or 待办 entries, unchecked boxes, or "*Open:*" notes. The
maintainer verifies with the real agents; uncertainty about a vendor's documentation shows only as
an evidence mark on that claim in the agent landscape. Ideas for the future go in the roadmap's
"Later" list.

Go through:

- `doc/research/agent-landscape.md`: header date and versions, the summary matrix, each agent's
  "Changes … to …" paragraph, a new corrections table for this refresh, the verification section
  (§6, checked items only), sources.
- `doc/technical/adapter-contract.md`: tier mapping, effort table, per-agent notes.
- `doc/guide/user-guide.md`, `doc/guide/agent-install.md`, `doc/deployment/deployment.md`,
  `doc/roadmap.md` (a section for the new version), and the status headers of
  `requirements`, `architecture` and `technical-design` where they changed.
- `README.md` and `README.zh-CN.md`: release badge, "What you can say", the "New in ..." list and its
  link to the release notes, the agent and capability tables, what was tried with real agents,
  roadmap row, install lines. Details of a feature go in the user guide, not here. Keep the two in step; examples lead with what to say to an agent,
  then the `hufu_*` tool call, then the command line.
- `AGENTS.md`, `llms.txt`, `src/README.md` where they list agents.
- `src/integrations/claude-code/SKILL.md`, the skill that teaches agents to use Hufu: every new tool,
  argument, capability and failure `reason` an agent should know about. It is compiled in, so a
  change reaches users only with a release, and there with `hufu setup`: say so in the release text.
- `doc/releases/v<version>.md`: release text in English, then Chinese (same shape as the previous
  one). `doc/README.md` links it.

## 4. Version

- Semantic versioning: a new agent, adapter or feature is a **minor** release; only fixes are a
  patch. A stable release, never a pre-release, unless the maintainer asks for one.
- Set the version in `src/Cargo.toml` (`[workspace.package]` and the six internal dependency
  entries), run `cargo update -w` from `src/`, and update the README badges and the placeholder in
  `.github/ISSUE_TEMPLATE/bug_report.yml`.
- `grep -rn "<old version>"` for anything else that should move.

## 5. Checks (all must pass before the PR is merged)

From `src/`:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
rustup target add x86_64-pc-windows-msvc aarch64-apple-darwin
cargo clippy --all-targets --target x86_64-pc-windows-msvc -- -D warnings
cargo check --all-targets --target aarch64-apple-darwin
rustup toolchain install 1.89.0 --profile minimal   # the MSRV, `rust-version` in src/Cargo.toml
cargo +1.89.0 check --workspace --all-targets
```

When a run fails, re-run only what failed while fixing it. Tests need no real agent, no login and
no network.

In a development container:

- Never run `hufu up` or `hufu setup` without `--print`, `--project` or `--no-setup`: a real agent
  on the machine would get Hufu registered. Never dispatch a real agent job there.
- To try something by hand, run the built binary under `env -i` with a scratch `PATH`, `HOME` and
  `HUFU_HOME`, and profiles whose `command` is `[<hufu>, __fake-agent, <flavor>]`.
- A real agent run on the maintainer's own machine needs their explicit go-ahead each time.

## 6. Pull request and merge

1. Commit with a type prefix (`feat: …`, `fix(adapters): …`) and push the branch.
2. Open the PR (a draft first), following the repository's PR conventions; describe per agent what
   changed.
3. Review your own diff: every link resolves, the READMEs agree with each other and with the code,
   the release text is right, and no to-do or "not verified" entry slipped in.
4. Wait for CI on Linux, macOS and Windows (subscribe to the PR's activity instead of polling). Fix
   what fails.
5. Mark the PR ready and merge it with the **merge-commit** method. Then bring the work branch up to
   date with `git merge --ff-only origin/main`.

## 7. Release

1. Start the **Release** workflow on `main`:
   `gh api -X POST repos/kverona-ai/hufu/actions/workflows/release.yml/dispatches -f ref=main -F 'inputs[dry_run]=false'`
   (pushing the tag `v<version>` does the same). It builds six targets, checks them on three
   platforms, publishes, and checks the install scripts and `hufu update` against the release.
2. Follow the run until it finishes. If it fails, fix the cause on a new PR; do not hand-publish.
3. Verify with `gh api repos/kverona-ai/hufu/releases/latest`: the new tag, `prerelease: false`,
   the archives with their `.sha256` files, `hufu-manifest.json`, and the release text from
   `doc/releases/`.

## 8. Report and remember

1. Update the project memory: the new version and release, what changed per agent, and any new
   trap.
2. Reply to the maintainer **in Chinese**: the release link and PR link first, then what changed
   per agent in a few lines. Name in one line anything new that only a logged-in agent can show,
   so the maintainer can try it; do not present it as a to-do list.
3. If anything could not be done (a blocked source, a failing platform), say so plainly instead of
   claiming it.
