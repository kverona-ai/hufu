//! Codex CLI (`codex exec --json`).
//!
//! Flags and event shapes follow the Codex documentation and `codex-rs/exec` sources, last checked
//! on 2026-12-15 against Codex CLI 0.177.4. See `doc/research/agent-landscape.md`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Effort, EventBody, EventSink, LaunchPlan, ModelInfo, ModelList,
    ProbeResult, Profile, Quota, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, proc,
};
use serde_json::Value;

use crate::common::{self, Collected};
use crate::own_rules::{self, Settings};

pub(crate) const DEFAULT: &[&str] = &["codex"];
pub(crate) const INSTALL: &str = "install Codex CLI: `npm install -g @openai/codex` or `curl -fsSL https://chatgpt.com/codex/install.sh | sh`, then run `codex login`";
pub(crate) const FORBIDDEN: &[&str] = &[
    "--sandbox",
    "-s",
    "--dangerously-bypass-approvals-and-sandbox",
    "--yolo",
    "--full-auto",
    "--approve-for-me",
    "--approvals-reviewer",
    "--not-so-yolo",
    "--ask-for-approval",
    "-a",
    "--add-dir",
    "--dangerously-bypass-hook-trust",
    // These run the job somewhere Hufu does not look: in a worktree of Codex's own, in the cloud,
    // or on another machine's app server.
    "--worktree",
    "--cloud",
    "--remote",
];
/// Configuration keys that decide what a run may do. A profile may not set them with `-c`.
const FORBIDDEN_KEYS: &[&str] =
    &["approval_policy", "approvals_reviewer", "sandbox_mode", "sandbox_workspace_write", "default_permissions"];

/// The overrides that keep a run inside its sandbox: nothing is asked, and no automatic reviewer
/// stands ready to answer.
pub(crate) fn no_approvals() -> [String; 4] {
    ["-c".into(), "approval_policy=\"never\"".into(), "-c".into(), "approvals_reviewer=\"user\"".into()]
}

/// Rejects `-c key=value` overrides in a profile's `args` that would change the tier.
pub(crate) fn check_config_overrides(profile: &Profile) -> Result<(), AdapterError> {
    let mut args = profile.args.iter();
    while let Some(arg) = args.next() {
        let value = match arg.as_str() {
            "-c" | "--config" => args.next().map(String::as_str),
            // `-ckey=value` is the same as `-c key=value`.
            other => other
                .strip_prefix("--config=")
                .or_else(|| other.strip_prefix("-c").map(|v| v.strip_prefix('=').unwrap_or(v))),
        };
        let key = value.and_then(|v| v.split('=').next()).map(str::trim).unwrap_or("");
        if let Some(bad) = FORBIDDEN_KEYS.iter().find(|k| key == **k || key.starts_with(&format!("{k}."))) {
            return Err(AdapterError(format!(
                "profile `{}`: `args` may not set `{bad}` with -c because it changes the permission tier; \
                 set `permission` on the task or profile instead",
                profile.name
            )));
        }
    }
    Ok(())
}

/// The `-c` overrides that attach the run's MCP servers. Codex refuses a tool nobody approved when
/// nobody can be asked, so Hufu's own servers are approved here: what they do is bounded by the
/// grant of the job they belong to. A handed-over desktop step may also take longer than the five
/// minutes Codex gives a tool call.
pub(crate) fn server_overrides(servers: &[hufu_contract::McpServerSpec]) -> Vec<String> {
    let mut out = Vec::new();
    for server in servers {
        let args = server.args.iter().map(|x| toml_string(x)).collect::<Vec<_>>().join(", ");
        let mut set = |key: &str, value: String| {
            out.extend(["-c".to_string(), format!("mcp_servers.{}.{key}={value}", server.name)]);
        };
        set("command", toml_string(&server.command));
        set("args", format!("[{args}]"));
        set("default_tools_approval_mode", toml_string("approve"));
        set("tool_timeout_sec", TOOL_TIMEOUT_S.to_string());
        for (k, v) in &server.env {
            set(&format!("env.{k}"), toml_string(v));
        }
    }
    out
}

/// The `-c` overrides that turn off the MCP servers of the user's own config.toml for a run with
/// `own_mcp: false`, one by one: `--ignore-user-config` would also drop the user's model and provider.
/// A server the run attaches under the same name stays. Those of a project's `.codex/config.toml`
/// stay too: Codex loads that file only in a folder it trusts, and an override for a server it has
/// not loaded would be a broken entry.
pub(crate) fn leave_out_servers(req: &RunRequest, notes: &mut Vec<String>) -> Vec<String> {
    if req.own_mcp {
        return Vec::new();
    }
    let home = req.env.get("CODEX_HOME").map(std::path::PathBuf::from).or_else(|| {
        let user = common::home_dir()?;
        Some(user.join(".codex"))
    });
    let names = |file: std::path::PathBuf| -> Vec<String> {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let mut names: Vec<String> = own_rules::toml(&text)
            .into_iter()
            .filter(|e| e.path.len() > 2 && e.path[0] == "mcp_servers")
            .map(|e| e.path[1].clone())
            .collect();
        names.sort();
        names.dedup();
        names
    };
    let project: Vec<String> = req.cwd.ancestors().filter(|d| Some(*d) != home.as_deref().and_then(Path::parent)).fold(
        Vec::new(),
        |mut all, d| {
            all.extend(names(d.join(".codex").join("config.toml")));
            all
        },
    );
    if !project.is_empty() {
        notes.push(format!(
            "`own_mcp: false` leaves out the MCP servers of your own config.toml; the project's `.codex/config.toml` also sets {}, which Codex starts in a folder it trusts",
            project.join(", ")
        ));
    }
    let own = home.map(|h| names(h.join("config.toml"))).unwrap_or_default();
    own.into_iter()
        .filter(|name| !req.mcp_servers.iter().any(|s| s.name == *name))
        .flat_map(|name| ["-c".to_string(), format!("mcp_servers.{name}.enabled=false")])
        .collect()
}

/// How long Codex waits for one call of a tool Hufu attached.
const TOOL_TIMEOUT_S: u32 = 3600;

/// What the user's own Codex settings let a run below `full-access` do beyond its tier, for
/// `hufu doctor`. Checked in the source of Codex 0.177.4: a command that a `prefix_rule` allows runs
/// without the sandbox, also with `approval_policy="never"`; an MCP tool runs outside it once it is
/// approved; and `[sandbox_workspace_write]` opens the network or more folders to workspace-write.
fn own_warnings(settings: &Settings) -> Vec<String> {
    let files = settings.list("rules").into_iter().filter(|f| f.ends_with(".rules"));
    let commands: Vec<String> = files
        .flat_map(|f| own_rules::codex_rules(&settings.read(&format!("rules/{f}"))))
        .filter(|rule| own_rules::widens(rule))
        .collect();
    let config = own_rules::toml(&settings.read("config.toml"));
    let set = |parts: &[&str], value: &str| own_rules::value(&config, parts).as_deref() == Some(value);
    let mut tools: Vec<String> = Vec::new();
    let mut sandbox: Vec<String> = Vec::new();
    for entry in &config {
        let path: Vec<&str> = entry.path.iter().map(String::as_str).collect();
        let approved = own_rules::word(&entry.value) == "approve";
        match path.as_slice() {
            ["mcp_servers", server, ..] if set(&["mcp_servers", server, "enabled"], "false") => {}
            ["mcp_servers", server, "default_tools_approval_mode"] if approved => {
                tools.push(format!("mcp({server}/*)"))
            }
            ["mcp_servers", server, "tools", tool, "approval_mode"] if approved => {
                tools.push(format!("mcp({server}/{tool})"));
            }
            ["sandbox_workspace_write", "network_access"] if entry.value == "true" => {
                sandbox.push("network access".into())
            }
            ["sandbox_workspace_write", "writable_roots"] => {
                sandbox.extend(own_rules::words(&entry.value).iter().map(|root| format!("writes to {root}")));
            }
            _ => {}
        }
    }
    tools.retain(|rule| own_rules::widens(rule));
    let config = settings.shown("config.toml");
    let below = "every Codex run below full-access, outside Codex's sandbox";
    [
        common::grants_warning(&commands, &settings.shown("rules"), below),
        common::grants_warning(&tools, &config, below),
        common::grants_warning(
            &sandbox,
            &format!("`[sandbox_workspace_write]` of {config}"),
            "Codex's workspace-write runs",
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub struct CodexCli;

pub(crate) fn effort_value(effort: &Effort) -> Result<Option<String>, AdapterError> {
    Ok(match effort {
        Effort::Default => None,
        Effort::Low => Some("low".into()),
        Effort::Medium => Some("medium".into()),
        Effort::High => Some("high".into()),
        Effort::XHigh => Some("xhigh".into()),
        Effort::Max => Some("max".into()),
        Effort::Native(v) => Some(v.clone()),
        Effort::Off => {
            return Err(AdapterError(
                "Codex has no `off` effort level; accepted: default, low, medium, high, xhigh, max, native:<value>"
                    .into(),
            ));
        }
    })
}

pub(crate) fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `hufu doctor`'s view. Only `codex exec` reads `CODEX_API_KEY` (`key_counts`); the saved login,
/// in a file or in the system's keyring, works for the app server too.
pub(crate) fn examine(profile: &Profile, key_counts: bool) -> ProbeResult {
    let (mut probe, program) = common::probe_cli(profile, DEFAULT, Some("CODEX_HOME"), INSTALL);
    let Some(program) = program else { return probe };
    if key_counts && program.has_env("CODEX_API_KEY") {
        probe.authenticated = Some(true);
        probe.detail = Some("the profile passes CODEX_API_KEY".into());
    } else {
        probe.authenticated = common::logged_in(&program, &["login", "status"]);
        match probe.authenticated {
            Some(true) => probe.detail = Some("logged in".into()),
            _ => probe.hint = Some("run `codex login` if jobs fail with auth_required".into()),
        }
    }
    probe.warnings = own_warnings(&Settings::of(profile, "CODEX_HOME", ".codex"));
    probe
}

impl Adapter for CodexCli {
    fn kind(&self) -> &'static str {
        "codex-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("CODEX_HOME")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL).0
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        examine(profile, true)
    }

    fn capabilities(&self, _profile: &Profile) -> Capabilities {
        Capabilities {
            permission_tiers: Tier::ALL.to_vec(),
            efforts: Effort::LOW_TO_MAX.to_vec(),
            native_effort: true,
            checked_at_runtime: false,
            models: Vec::new(),
            resume: true,
            structured_output: StructuredOutput::Native,
            reports_usage: true,
            reports_denials: true,
            accepts_mcp_servers: true,
            live_input: false,
            resume_after_stop: true,
            extra_dirs: true,
            command_rules: false,
            stops_at_approval: false,
            sandboxed_commands: true,
            images: true,
            fork: true,
            own_mcp_off: true,
            asks: false,
            reports_quota: true,
            provides: Vec::new(),
            notes: vec![
                "which effort levels a model accepts depends on the model (GPT-6 Luna stops at max); Codex's `ultra` hands the work to subagents and is reachable as native:ultra, and gpt-6.3-astra's `persistent`, which keeps working on long tasks, as native:persistent".into(),
                "models are chosen by id, for example gpt-6.3-astra (Codex's default since 0.177.3, where the account has it) or gpt-6.2-sol; GPT-5.6 Sol and Terra left the picker on 2026-12-02 and threads move to gpt-6.2-sol and gpt-6.1-terra from 2026-12-23".into(),
                "read-only and workspace-write pin `approval_policy=\"never\"`, so an approval reviewer in config.toml cannot widen the sandbox; a profile may not set approval or sandbox keys with -c".into(),
                "since Codex 0.169, `codex exec` ignores project configuration and project MCP servers in a directory Codex does not trust; trust it once with `codex exec --trust`. Trust is kept for later sessions and lets the project's own MCP servers run outside the sandbox".into(),
            ],
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        check_config_overrides(profile)?;
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        a.push("exec".into());
        // Flags that are not global must come before the `resume` subcommand.
        a.extend(["--cd".into(), req.cwd.display().to_string()]);
        // Writable beside the workspace at workspace-write; read-only reads everywhere anyway.
        for dir in &req.add_dirs {
            a.extend(["--add-dir".into(), dir.display().to_string()]);
        }
        // Since 0.174 `codex exec` honours the approval policy and reviewer of the user's
        // config.toml, and an `auto_review` reviewer could approve a step outside the sandbox. The
        // lower tiers pin `never`, Codex's setting for non-interactive runs: nothing escalates.
        // Since 0.180 the automatic reviewer is on unless a reviewer is set, so that is pinned too.
        match req.permission {
            Tier::ReadOnly => a.extend(["--sandbox".into(), "read-only".into()]),
            Tier::WorkspaceWrite => a.extend(["--sandbox".into(), "workspace-write".into()]),
            Tier::FullAccess => a.push("--dangerously-bypass-approvals-and-sandbox".into()),
        }
        if req.permission != Tier::FullAccess {
            a.extend(no_approvals());
        }
        if let Some(level) = effort_value(&req.effort)? {
            a.extend(["-c".into(), format!("model_reasoning_effort={}", toml_string(&level))]);
        }
        a.extend(server_overrides(&req.mcp_servers));
        a.extend(leave_out_servers(req, &mut plan.notes));
        a.extend(["--json".into(), "--color".into(), "never".into()]);
        if !common::in_git_repo(&req.cwd) {
            a.push("--skip-git-repo-check".into());
            plan.notes.push("the workspace is not a git repository; passing --skip-git-repo-check".into());
        }
        if let Some(model) = &req.model {
            a.extend(["-m".into(), model.clone()]);
        }
        if req.output_schema.is_some() {
            a.extend(["--output-schema".into(), req.scratch_dir.join("output-schema.json").display().to_string()]);
        }
        a.extend(["-o".into(), req.scratch_dir.join("last-message.txt").display().to_string()]);
        a.extend(profile.args.iter().cloned());
        if let Some(session) = &req.resume_session {
            a.extend([if req.fork { "fork" } else { "resume" }.into(), session.clone()]);
        }
        // Each subcommand has its own `--image`. The option takes a list, split at commas, and would
        // take the `-` after it too if its value stood apart.
        for image in &req.images {
            let path = image.display().to_string();
            if path.contains(',') {
                return Err(AdapterError(format!("Codex reads a comma in an image path as the end of it: {path}")));
            }
            a.push(format!("--image={path}"));
        }
        a.push("-".into());
        plan.stdin = Some(req.prompt.clone());
        Ok(plan)
    }

    /// `codex debug models` prints the model catalog Codex refreshed for this login, as JSON.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        let (out, from) =
            common::run_listing(profile, DEFAULT, env, cwd, &["debug", "models"], Duration::from_secs(90))?;
        let mut list = parse_models(&out, from)?;
        let home = env
            .get("CODEX_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| common::agent_home(profile, "CODEX_HOME", ".codex"));
        let configured = home
            .and_then(|h| std::fs::read_to_string(h.join("config.toml")).ok())
            .and_then(|text| common::toml_top_string(&text, "model"));
        match configured {
            Some(model) => {
                for m in &mut list.models {
                    m.default = m.id == model;
                }
                list.notes.push(format!("config.toml sets `model = \"{model}\"`, which jobs without a model use"));
            }
            // Codex takes the first model it lists.
            None => {
                if let Some(first) = list.models.first_mut() {
                    first.default = true;
                }
                list.notes.push(
                    "listed in Codex's own order; without `model` in config.toml Codex takes the first one".into(),
                );
            }
        }
        Ok(list)
    }

    fn quota(
        &self,
        profile: &Profile,
        env: &BTreeMap<String, String>,
        cwd: &Path,
        stop: &dyn Fn() -> bool,
    ) -> Result<Quota, AdapterError> {
        crate::codex_app::read_quota(profile, env, cwd, stop)
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        for note in &plan.notes {
            sink.emit(EventBody::warning(note.clone()));
        }
        if let Some(schema) = &req.output_schema {
            let path = req.scratch_dir.join("output-schema.json");
            if let Err(e) = std::fs::write(&path, serde_json::to_vec_pretty(schema).unwrap_or_default()) {
                return RunOutcome::failed(
                    hufu_contract::reason::INTERNAL,
                    format!("cannot write {}: {e}", path.display()),
                );
            }
        }
        // A file left by an earlier attempt must not be taken for this attempt's answer.
        let _ = std::fs::remove_file(req.scratch_dir.join("last-message.txt"));
        let mut c = Collected::for_run(req, self.capabilities(profile));
        let ended = common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |stream, line| {
            if stream == RawStream::Stdout {
                parse_line(&mut c, sink, line);
            }
        });
        if let Ok(last) = std::fs::read_to_string(req.scratch_dir.join("last-message.txt")) {
            c.set_final(sink, &last);
        }
        c.outcome(sink, ended, req, true, "run `codex login`, or pass CODEX_API_KEY through the profile's `env`")
    }
}

/// Translates one line of `codex exec --json` output.
/// The catalog `codex debug models` prints: `{"models": [{"slug", "display_name", "description",
/// "default_reasoning_level", "supported_reasoning_levels": [{"effort"}], "visibility", "priority"}]}`.
/// Models with `visibility: hide` are left out, as Codex's own picker leaves them out.
pub(crate) fn parse_models(text: &str, from: String) -> Result<ModelList, AdapterError> {
    let doc: Value = serde_json::from_str(text.trim())
        .or_else(|_| hufu_contract::json::extract_json(text).ok_or(()))
        .map_err(|_| AdapterError(format!("{from} did not print the JSON model catalog")))?;
    let mut entries: Vec<&Value> = doc
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| AdapterError(format!("{from} printed no `models` list")))?
        .iter()
        .filter(|m| m.get("visibility").and_then(Value::as_str) != Some("hide"))
        .collect();
    entries.sort_by_key(|m| m.get("priority").and_then(Value::as_i64).unwrap_or(i64::MAX));
    let text_of = |m: &Value, key: &str| m.get(key).and_then(Value::as_str).map(str::to_string);
    let models = entries
        .into_iter()
        .filter_map(|m| {
            let id = text_of(m, "slug")?;
            let efforts = m
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|l| l.get("effort").or(Some(l)).and_then(Value::as_str).map(str::to_string))
                .collect();
            Some(ModelInfo {
                name: text_of(m, "display_name").filter(|n| *n != id),
                efforts,
                default_effort: text_of(m, "default_reasoning_level"),
                default: false,
                description: text_of(m, "description"),
                id,
            })
        })
        .collect();
    Ok(ModelList { source: "agent".into(), from, models, ..ModelList::default() })
}

pub(crate) fn parse_line(c: &mut Collected, sink: &dyn EventSink, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "thread.started" => {
            if let Some(id) = v.get("thread_id").and_then(Value::as_str) {
                c.session = Some(id.to_string());
            }
        }
        "turn.completed" => {
            // Codex got over what it reported before, such as a lost connection.
            c.recovered();
            if let Some(u) = v.get("usage") {
                // A running total for the thread, which a resumed run goes on counting.
                c.session_usage = hufu_contract::Usage {
                    input_tokens: common::num(u, "input_tokens"),
                    output_tokens: common::num(u, "output_tokens"),
                    cached_input_tokens: common::num(u, "cached_input_tokens"),
                    reasoning_tokens: common::num(u, "reasoning_output_tokens"),
                    total_tokens: None,
                    cost_usd: None,
                };
            }
        }
        "turn.failed" => {
            let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("the turn failed");
            c.fail(sink, msg);
        }
        // Codex prints errors it deals with itself here too ("Reconnecting... 2/5"); what ends the
        // turn comes as `turn.failed`.
        "error" => {
            let msg = v.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            c.retrying(sink, msg);
        }
        "item.started" | "item.updated" | "item.completed" => {
            if let Some(item) = v.get("item") {
                parse_item(c, sink, item, kind == "item.completed");
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_item(c: &mut Collected, sink: &dyn EventSink, item: &Value, completed: bool) {
    let id = item.get("id").and_then(Value::as_str).unwrap_or("item");
    let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("");
    let status = match text("status") {
        "" if completed => "completed",
        "" => "in_progress",
        "declined" => "failed",
        other => other,
    };
    match text("type") {
        "agent_message" if completed => c.message(sink, text("text")),
        "reasoning" if completed => {
            c.flush(sink);
            sink.emit(EventBody::AgentThought { text: text("text").to_string() });
        }
        "command_execution" => {
            let command = text("command");
            let output = text("aggregated_output");
            if status == "failed" {
                let code = item.get("exit_code").or_else(|| item.get("exitCode")).and_then(Value::as_i64);
                let code = code.map(|c| format!("exit code {c}: ")).unwrap_or_default();
                c.tool_failed(sink, id, "execute", command, &format!("{code}{}", proc::tail(output, 300)));
            } else {
                c.tool(sink, id, "execute", command, status);
            }
            // Codex asks to run a command again outside the sandbox that stopped it.
            if completed {
                c.retried(command, "execute");
            }
            let declined = text("status") == "declined";
            let blocked = text("status") == "failed" && common::looks_like_denial(output);
            if declined || blocked {
                let detail = if declined {
                    c.reasons.remove(id).unwrap_or_else(|| "declined by the approval policy".into())
                } else {
                    proc::tail(output, 300)
                };
                let allow = c.hint("execute", command);
                c.deny_with(sink, command, "execute", &detail, allow);
            }
        }
        "file_change" => {
            let mut paths = Vec::new();
            for change in item.get("changes").and_then(Value::as_array).into_iter().flatten() {
                if let Some(p) = change.get("path").and_then(Value::as_str) {
                    paths.push(p.to_string());
                    if status == "completed" {
                        c.touch(p);
                    }
                }
            }
            c.tool(sink, id, "edit", &paths.join(", "), status);
            if status == "failed" {
                let allow = paths.first().and_then(|p| c.hint("edit", p));
                let detail = c.reasons.remove(id).unwrap_or_else(|| "the file change was not applied".into());
                c.deny_with(sink, &paths.join(", "), "edit", &detail, allow);
            }
        }
        "mcp_tool_call" => {
            let title = common::mcp_title(text("server"), text("tool"));
            // "MCP tool call requires approval, but approval policy is never".
            let error = item.get("error").map(common::error_text).unwrap_or_default();
            if status == "failed" {
                c.tool_failed(sink, id, "other", &title, &error);
            } else {
                c.tool(sink, id, "other", &title, status);
            }
            if status == "failed" && error.contains("requires approval") {
                let allow = format!(
                    "approve the tool in Codex's config.toml (`[mcp_servers.{}]`, `default_tools_approval_mode = \"approve\"`), or run at full-access",
                    text("server")
                );
                c.deny_with(sink, &title, "other", &error, Some(allow));
            }
        }
        // A subagent started, asked or waited for.
        "collab_tool_call" => c.tool(sink, id, "other", &format!("subagent: {}", text("tool")), status),
        "web_search" => c.tool(sink, id, "fetch", text("query"), status),
        "todo_list" => {
            c.flush(sink);
            let entries: Vec<Value> = item
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|t| {
                    let done = t.get("completed").and_then(Value::as_bool).unwrap_or(false);
                    serde_json::json!({"content": t.get("text").cloned().unwrap_or(Value::Null), "status": if done { "completed" } else { "pending" }})
                })
                .collect();
            sink.emit(EventBody::Plan { entries: Value::Array(entries) });
        }
        "error" => {
            c.flush(sink);
            sink.emit(EventBody::warning(text("message")));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    #[test]
    fn own_rules_tools_and_sandbox_settings_are_reported() {
        let warnings = own_warnings(&Settings::with(&[
            (
                "rules/default.rules",
                "prefix_rule(pattern=[\"git\", \"push\"], decision=\"allow\")\nprefix_rule(pattern=[\"git\", \"status\"])\n",
            ),
            (
                "rules/more.rules",
                "prefix_rule(pattern=[\"rm\"], decision=\"forbidden\")\nprefix_rule(pattern=[\"make\"])\n",
            ),
            ("rules/notes.txt", "prefix_rule(pattern=[\"not\", \"rules\"])"),
            (
                "config.toml",
                r#"
                [sandbox_workspace_write]
                network_access = true
                writable_roots = ["/data/out"]
                [mcp_servers.db]
                command = "db-mcp"
                [mcp_servers.db.tools.execute_sql]
                approval_mode = "approve"
                [mcp_servers.db.tools.list_tables]
                approval_mode = "approve"
                [mcp_servers.web]
                default_tools_approval_mode = "approve"
                [mcp_servers.off]
                enabled = false
                default_tools_approval_mode = "approve"
                "#,
            ),
        ]));
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].starts_with("2 grant(s) in ~/agent/rules "), "{warnings:?}");
        assert!(warnings[0].ends_with(": command(git push), command(make)"), "{warnings:?}");
        assert!(warnings[1].ends_with(": mcp(db/execute_sql), mcp(web/*)"), "{warnings:?}");
        assert!(warnings[2].contains("workspace-write runs"), "{warnings:?}");
        assert!(warnings[2].ends_with(": network access, writes to /data/out"), "{warnings:?}");
        let quiet =
            "approval_policy = \"never\"\n[sandbox_workspace_write]\nnetwork_access = false\nwritable_roots = []\n";
        assert!(own_warnings(&Settings::with(&[("config.toml", quiet)])).is_empty());
    }

    #[test]
    fn every_tier_is_spelled_out() {
        let p = profile("codex-cli");
        let ro = CodexCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        assert!(ro.args.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        let ww = CodexCli.plan(&p, &request(Tier::WorkspaceWrite)).unwrap();
        assert!(ww.args.windows(2).any(|w| w == ["--sandbox", "workspace-write"]));
        let full = CodexCli.plan(&p, &request(Tier::FullAccess)).unwrap();
        assert!(full.args.contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
        assert!(!full.args.contains(&"--sandbox".to_string()));
        for plan in [&ro, &ww] {
            assert!(plan.args.windows(2).any(|w| w == ["-c", "approval_policy=\"never\""]), "{:?}", plan.args);
        }
        assert_eq!(ro.stdin.as_deref(), Some("do the thing"));
        for args in [
            vec!["-c", "approval_policy=\"on-request\""],
            vec!["--config=approvals_reviewer=\"auto_review\""],
            vec!["-c", "sandbox_workspace_write.network_access=true"],
            vec!["-capproval_policy=\"on-request\""],
            vec!["--worktree"],
            vec!["--cloud"],
        ] {
            let mut bad = profile("codex-cli");
            bad.args = args.iter().map(|a| a.to_string()).collect();
            assert!(CodexCli.plan(&bad, &request(Tier::ReadOnly)).is_err(), "{args:?}");
        }
        let mut fine = profile("codex-cli");
        fine.args = vec!["-c".into(), "model_reasoning_summary=\"concise\"".into()];
        assert!(CodexCli.plan(&fine, &request(Tier::ReadOnly)).is_ok());
        assert_eq!(ro.args.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn effort_model_and_resume_are_mapped() {
        let p = profile("codex-cli");
        let mut req = request(Tier::ReadOnly);
        req.effort = Effort::High;
        req.model = Some("gpt-6.2-sol".into());
        req.resume_session = Some("0199-abc".into());
        let plan = CodexCli.plan(&p, &req).unwrap();
        assert!(plan.args.contains(&"model_reasoning_effort=\"high\"".to_string()));
        assert!(plan.args.windows(2).any(|w| w == ["-m", "gpt-6.2-sol"]));
        let resume = plan.args.iter().position(|a| a == "resume").unwrap();
        let sandbox = plan.args.iter().position(|a| a == "--sandbox").unwrap();
        assert!(sandbox < resume, "non-global flags must precede `resume`");
        req.effort = Effort::XHigh;
        assert!(CodexCli.plan(&p, &req).unwrap().args.contains(&"model_reasoning_effort=\"xhigh\"".to_string()));
        req.effort = Effort::Off;
        assert!(CodexCli.plan(&p, &req).is_err());
    }

    #[test]
    fn no_reviewer_can_let_a_sandboxed_run_out() {
        for (tier, pinned) in [(Tier::ReadOnly, true), (Tier::WorkspaceWrite, true), (Tier::FullAccess, false)] {
            let plan = CodexCli.plan(&profile("codex-cli"), &request(tier)).unwrap();
            let has = |v: &str| plan.args.windows(2).any(|w| w[0] == "-c" && w[1] == v);
            assert_eq!(has("approvals_reviewer=\"user\""), pinned, "{tier}");
            assert_eq!(has("approval_policy=\"never\""), pinned, "{tier}");
        }
        for flag in ["--approvals-reviewer=auto_review", "--remote=wss://elsewhere"] {
            let own = Profile { args: vec![flag.into()], ..profile("codex-cli") };
            assert!(CodexCli.plan(&own, &request(Tier::ReadOnly)).is_err(), "{flag}");
        }
    }

    #[test]
    fn a_failed_command_says_how_it_ended() {
        let sink = Memory::default();
        let mut c = Collected::default();
        let line = r#"{"type":"item.completed","item":{"id":"i","type":"command_execution","command":"npm test","aggregated_output":"2 failing\n","exit_code":1,"status":"failed"}}"#;
        parse_line(&mut c, &sink, line);
        assert_eq!(sink.events.lock().unwrap()[0].summary(), "execute npm test [failed]: exit code 1: 2 failing");
    }

    #[test]
    fn parses_the_documented_event_stream() {
        let sink = Memory::default();
        let mut c = Collected::default();
        for line in [
            r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc ls","status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"bash -lc ls","aggregated_output":"a\n","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"rm -rf x","status":"declined"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"file_change","changes":[{"path":"src/a.rs","kind":"update"}],"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_4","type":"agent_message","text":"All done."}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":24763,"cached_input_tokens":24448,"output_tokens":122,"reasoning_output_tokens":0}}"#,
        ] {
            parse_line(&mut c, &sink, line);
        }
        assert_eq!(c.session.as_deref(), Some("0199a213-81c0-7800-8aa1-bbab2a035a53"));
        assert_eq!(c.denied.len(), 1);
        assert_eq!(c.touched, ["src/a.rs"]);
        // A running total for the thread: the runner takes off what earlier runs reported.
        assert_eq!((c.usage.input_tokens, c.session_usage.input_tokens), (None, Some(24763)));
        let out = c.outcome(&sink, ended(0), &request(Tier::WorkspaceWrite), true, "");
        assert_eq!(out.final_message.as_deref(), Some("All done."));
        assert!(sink.types().contains(&"permission.denied".to_string()));
    }

    #[test]
    fn a_command_tried_again_is_listed_as_it_ended() {
        let item = |id: &str, status: &str, output: &str| serde_json::json!({"id": id, "type": "command_execution", "command": "mkdir /x", "aggregated_output": output, "status": status});
        let blocked = item("1", "failed", "mkdir: /x: Operation not permitted");
        let details = |last: Value| {
            let sink = Memory::default();
            let mut c = Collected::default();
            c.reasons.insert("2".into(), "the requester refused it: not now".into());
            parse_item(&mut c, &sink, &blocked, true);
            assert_eq!(c.denied.len(), 1);
            parse_item(&mut c, &sink, &last, true);
            c.denied.into_iter().map(|d| d.detail).collect::<Vec<_>>()
        };
        assert_eq!(details(item("2", "declined", "")), ["the requester refused it: not now"]);
        assert_eq!(details(item("3", "declined", "")), ["declined by the approval policy"]);
        assert!(details(item("2", "completed", "")).is_empty(), "it ran in the end");
    }

    #[test]
    fn an_error_codex_gets_over_is_a_warning() {
        let lost = r#"{"type":"error","message":"Reconnecting... 2/5 (stream disconnected)"}"#;
        let said = r#"{"type":"item.completed","item":{"id":"m","type":"agent_message","text":"Done."}}"#;
        let run = |lines: &[&str]| {
            let sink = Memory::default();
            let mut c = Collected::default();
            lines.iter().for_each(|l| parse_line(&mut c, &sink, l));
            (c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, ""), sink.types())
        };
        let (out, events) = run(&[lost, said, r#"{"type":"turn.completed","usage":{"input_tokens":1}}"#]);
        assert_eq!((out.status, out.reason), (hufu_contract::RunStatus::Succeeded, None));
        assert!(events.contains(&"warning".to_string()), "{events:?}");
        // The turn never completed: what Codex said last is why.
        let (out, _) = run(&[said, lost]);
        assert_eq!(out.status, hufu_contract::RunStatus::Failed);
        assert!(out.detail.unwrap().starts_with("Reconnecting"));
        let (out, _) = run(&[r#"{"type":"turn.failed","error":{"message":"bad request"}}"#]);
        assert_eq!(out.detail.as_deref(), Some("bad request"));
    }

    #[test]
    fn tools_hufu_attaches_are_approved_and_refused_ones_are_reported() {
        let mut req = request(Tier::WorkspaceWrite);
        req.mcp_servers = vec![hufu_contract::McpServerSpec {
            name: "hufu".into(),
            command: "hufu".into(),
            args: vec!["mcp".into()],
            env: [("HUFU_HOME".to_string(), "/h".to_string())].into(),
        }];
        let args = CodexCli.plan(&profile("codex-cli"), &req).unwrap().args;
        for wanted in [
            "mcp_servers.hufu.command=\"hufu\"",
            "mcp_servers.hufu.default_tools_approval_mode=\"approve\"",
            "mcp_servers.hufu.tool_timeout_sec=3600",
            "mcp_servers.hufu.env.HUFU_HOME=\"/h\"",
        ] {
            assert!(args.windows(2).any(|w| w == ["-c", wanted]), "{wanted}: {args:?}");
        }
        let sink = Memory::default();
        let mut c = Collected::default();
        let refused = r#"{"type":"item.completed","item":{"id":"t","type":"mcp_tool_call","server":"db","tool":"query","status":"failed","error":{"message":"MCP tool call requires approval, but approval policy is never"}}}"#;
        parse_line(&mut c, &sink, refused);
        assert_eq!(c.denied.len(), 1);
        assert!(c.denied[0].allow.as_deref().unwrap().contains("[mcp_servers.db]"), "{:?}", c.denied);
    }

    #[test]
    fn reads_the_model_catalog() {
        let catalog = r#"{"models": [
            {"slug": "gpt-6.2-astra", "display_name": "GPT-6.2-Astra", "description": "Deep work.", "default_reasoning_level": "medium",
             "supported_reasoning_levels": [{"effort": "low", "description": "x"}, {"effort": "xhigh", "description": "y"}], "visibility": "list", "priority": 2},
            {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2-Sol", "default_reasoning_level": "low",
             "supported_reasoning_levels": [{"effort": "low"}, {"effort": "ultra"}], "visibility": "list", "priority": 1},
            {"slug": "codex-internal", "display_name": "x", "visibility": "hide", "priority": 0}
        ]}"#;
        let list = super::parse_models(catalog, "`codex debug models`".into()).unwrap();
        let ids: Vec<&str> = list.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6.2-sol", "gpt-6.2-astra"]);
        assert_eq!(list.models[0].efforts, ["low", "ultra"]);
        assert_eq!(list.models[1].default_effort.as_deref(), Some("medium"));
        assert_eq!(list.models[1].name.as_deref(), Some("GPT-6.2-Astra"));
        assert!(super::parse_models("not json", "x".into()).is_err());
    }

    #[test]
    fn a_failed_turn_fails_the_run_even_with_exit_zero() {
        let sink = Memory::default();
        let mut c = Collected::default();
        parse_line(&mut c, &sink, r#"{"type":"turn.failed","error":{"message":"stream disconnected"}}"#);
        let out = c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::AGENT_ERROR));
    }

    #[test]
    fn a_fork_images_and_own_servers_are_mapped() {
        let dir = std::env::temp_dir().join(format!("hufu-codex-{}", hufu_contract::time::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[mcp_servers.docs]\ncommand = \"x\"\n[mcp_servers.docs.env]\nA = \"1\"\n",
        )
        .unwrap();
        let mut req = request(Tier::ReadOnly);
        req.env.insert("CODEX_HOME".into(), dir.display().to_string());
        req.cwd = dir.join("elsewhere");
        req.resume_session = Some("s-1".into());
        req.fork = true;
        req.images = vec!["/tmp/a.png".into()];
        let p = profile("codex-cli");
        let args = CodexCli.plan(&p, &req).unwrap().args;
        assert!(args.windows(2).any(|w| w == ["fork", "s-1"]) && args.contains(&"--image=/tmp/a.png".to_string()));
        assert!(!args.iter().any(|a| a.contains("mcp_servers.docs")));
        req.own_mcp = false;
        let args = CodexCli.plan(&p, &req).unwrap().args;
        assert_eq!(args.iter().filter(|a| *a == "mcp_servers.docs.enabled=false").count(), 1, "{args:?}");
        req.images = vec!["/tmp/a,b.png".into()];
        assert!(CodexCli.plan(&p, &req).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
