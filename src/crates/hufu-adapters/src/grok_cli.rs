//! Grok Build CLI (`grok -p --output-format streaming-json`).
//!
//! Grok is released in two lines, and Hufu drives both: the classic 1.x line, and since 2026-11-30
//! the unified 2.x line, whose installer can also point `cursor-agent` and `agent` at Grok. Grok's
//! own ACP entry point, `grok agent stdio`, is the `grok-acp` preset of the generic ACP adapter.
//!
//! The output format is `streaming-json`: ACP's session updates, one JSON object per line. The
//! plain `json` format prints nothing until the run is over, so a long run would look silent.
//!
//! Hufu never relies on Grok's default permission mode. The lower tiers run in `dontAsk` mode,
//! which denies every tool call that no allow rule names, with explicit allow rules for what the
//! tier permits, and on macOS and Linux inside Grok's own sandbox profile as well. Grok lets a
//! fixed list of shell commands through in every mode: ones that read (`ls`, `cat`, `git log`), and
//! `mkdir` and `touch`. The sandbox (Seatbelt; bubblewrap and Landlock on Linux) does not exist on
//! Windows, so `workspace-write` is not offered there: an `Edit` allow rule alone cannot keep
//! writes inside the workspace.
//!
//! Hufu names each new session itself (`--session-id <uuid>`), so a job can be resumed with
//! `--resume <id>` even if the run ends before its last line, which names the session.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Effort, EventBody, EventSink, LaunchPlan, ModelList, ProbeResult,
    Profile, Quota, QuotaWindow, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, Usage,
};
use serde_json::Value;

use crate::common::{self, Collected};
use crate::own_rules::{self, Settings};

const DEFAULT: &[&str] = &["grok"];
const INSTALL: &str = "install Grok Build: `curl -fsSL https://x.ai/cli/unified/install.sh | bash` (Windows: `irm https://x.ai/cli/unified/install.ps1 | iex`), then run `grok login` (`grok login --device-auth` on a machine without a browser)";
const LOGIN: &str =
    "run `grok login` (`grok login --device-auth` without a browser), or pass XAI_API_KEY through the profile's `env`";
/// Flags that would change what a tier allows, or that Hufu sets itself. `--deny` and
/// `--disallowed-tools` only narrow a tier.
const FORBIDDEN: &[&str] = &[
    "--always-approve",
    "--yolo",
    "--dangerously-skip-permissions",
    "--permission-mode",
    "--sandbox",
    "--allow",
    "--allowedTools",
    "--allowed-tools",
    "--force",
    "-f",
    "--auto-review",
    "--mode",
    "--trust",
    "--approve-mcps",
    "--output-format",
    "--json-schema",
    "--image",
];
/// What each lower tier allows in `dontAsk` mode. `Read` and `Grep` are the read tools.
const READ_RULES: &[&str] = &["Read", "Grep"];

/// What `read-only` denies on Windows, where no sandbox stops them: the two commands that create
/// something and that Grok runs without asking in every mode.
const DENY_WITHOUT_SANDBOX: &[&str] = &["Bash(mkdir *)", "Bash(touch *)"];

/// Whether Grok's sandbox exists on this platform (Seatbelt on macOS, bubblewrap on Linux).
fn has_sandbox() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// How Hufu talks to Grok: headless runs name a permission mode and a sandbox, an ACP session
/// (`grok agent stdio`) does neither.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Headless,
    Acp,
}

/// What the user's own settings let a Grok run below `full-access` do beyond its tier, for `hufu
/// doctor`: Grok's allow rules and switches, the answers it saved, and Claude Code's rules, which
/// Grok reads too until they are imported. Checked in Grok Build's source of 2026-09-29.
pub(crate) fn own_warnings(grok: &Settings, claude: &Settings, entry: Entry) -> Vec<String> {
    let config = own_rules::toml(&grok.read("config.toml"));
    let set = |parts: &[&str], value: &str| own_rules::value(&config, parts).as_deref() == Some(value);
    let list = |entries: &[own_rules::Entry], parts: &[&str]| -> Vec<String> {
        entries.iter().filter(|e| e.is(parts)).flat_map(|e| own_rules::words(&e.value)).collect()
    };
    let mut own = list(&config, &["permission", "allow"]);
    for [action, tool, pattern] in own_rules::rows(&config, &["permission", "rules"], ["action", "tool", "pattern"]) {
        if action.as_deref() == Some("allow") {
            let tool = tool.unwrap_or_else(|| "any".into());
            own.push(pattern.map_or(tool.clone(), |p| format!("{tool}({p})")));
        }
    }
    own.retain(|rule| own_rules::widens(rule));
    match entry {
        // `auto_allow_bash` counts while a sandbox profile is on, which the lower tiers turn on
        // where Grok has a sandbox.
        Entry::Headless if has_sandbox() && set(&["sandbox", "auto_allow_bash"], "true") => {
            own.push("auto_allow_bash".into())
        }
        Entry::Acp => {
            let mode = ["permission_mode", "approval_mode"].iter().find_map(|k| own_rules::value(&config, &["ui", k]));
            match mode.as_deref() {
                Some(mode @ ("always-approve" | "bypassPermissions")) => own.push(format!("permission mode {mode}")),
                None if set(&["ui", "yolo"], "true") => own.push("yolo".into()),
                _ => {}
            }
        }
        Entry::Headless => {}
    }

    let mut saved = Vec::new();
    for project in grok.list("sessions") {
        for file in grok.list(&format!("sessions/{project}")) {
            if !(file.starts_with("permission") && file.ends_with(".toml")) {
                continue;
            }
            let state = own_rules::toml(&grok.read(&format!("sessions/{project}/{file}")));
            for (key, before, after) in [
                ("allowed_bash_commands", "Bash(", ")"),
                ("allowed_bash_globs", "Bash(", ")"),
                ("allowed_mcp_tools", "MCPTool(", ")"),
                ("allowed_mcp_servers", "MCPTool(", "__*)"),
            ] {
                saved.extend(list(&state, &[key]).iter().map(|name| format!("{before}{name}{after}")));
            }
            if own_rules::value(&state, &["allow_bash_execute"]).as_deref() == Some("true") {
                saved.push("Bash".into());
            }
        }
    }
    saved.retain(|rule| own_rules::widens(rule));

    let mut shared = Vec::new();
    if !set(&["claude_compat", "imported"], "true") {
        for file in ["settings.json", "settings.local.json"] {
            let text = claude.read(file);
            shared.extend(own_rules::from_json(&text, "/permissions/allow"));
            let settings: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if let Some(mode @ ("bypassPermissions" | "acceptEdits")) =
                settings.pointer("/permissions/defaultMode").and_then(Value::as_str)
            {
                shared.push(format!("defaultMode {mode}"));
            }
        }
    }

    let confined = if entry == Entry::Headless && has_sandbox() { ", inside Grok's sandbox" } else { "" };
    let below = format!("every Grok run below full-access{confined}");
    [
        common::grants_warning(&own, &grok.shown("config.toml"), &below),
        common::grants_warning(&saved, &grok.shown("sessions"), "Grok's runs in the project each was saved in"),
        common::grants_warning(
            &shared,
            &format!("Claude Code's {}, which Grok reads too,", claude.shown("settings.json")),
            &below,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// [`own_warnings`] for a profile's Grok.
pub(crate) fn warnings_for(profile: &Profile, entry: Entry) -> Vec<String> {
    own_warnings(&Settings::of(profile, "GROK_HOME", ".grok"), &Settings::in_home(".claude"), entry)
}

pub struct GrokCli;

impl Adapter for GrokCli {
    fn kind(&self) -> &'static str {
        "grok-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("GROK_HOME")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL).0
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, program) = common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL);
        if let Some(program) = program {
            if program.has_env("XAI_API_KEY") {
                probe.authenticated = Some(true);
                probe.detail = Some("XAI_API_KEY is set".into());
            } else {
                let said = program.ask(&["models"], Duration::from_secs(15));
                probe.authenticated = said.and_then(|out| login_said(&out.stdout));
                match probe.authenticated {
                    Some(false) => probe.hint = Some(LOGIN.into()),
                    Some(true) => {}
                    None => probe.detail = Some("Grok did not say whether it is logged in; a job will".into()),
                }
            }
            if probe.hint.is_none()
                && let Some(version) = &probe.version
                && !common::grok_unified(version)
            {
                probe.hint = Some(
                    "this is Grok's classic 1.x line, which Hufu drives as well; `grok update --channel unified` switches to the unified 2.x line".into(),
                );
            }
            probe.warnings = warnings_for(profile, Entry::Headless);
            if cfg!(target_os = "linux") && hufu_contract::proc::which("bwrap").is_none() {
                probe.warnings.push(
                    "Grok's sandbox needs bubblewrap (`bwrap`) on Linux, which is not installed: read-only and workspace-write runs end at their start"
                        .into(),
                );
            }
        }
        probe
    }

    fn capabilities(&self, _profile: &Profile) -> Capabilities {
        let mut notes = vec![
            "read-only and workspace-write run in `dontAsk` mode with explicit allow rules (Read, Grep; plus Edit for workspace-write; plus the run's allowed commands): any other tool call is denied, except the commands Grok itself lets through, which read (`ls`, `git log`) or create an empty file or folder (`mkdir`, `touch`)".into(),
            "project instructions (`AGENTS.md`), skills, hooks and MCP servers load only in a folder you have trusted in Grok".into(),
            "effort: `off` is Grok's `none`; a model accepts only the levels it advertises (Grok 4.7: low to xhigh); `native:minimal` passes Grok's own value".into(),
            "models: an id from `grok models`, for example grok-4.7 or a third-party model the plan includes".into(),
        ];
        if has_sandbox() {
            notes.push("on macOS and Linux the lower tiers also run inside Grok's sandbox profile (`read-only`, `workspace`); child network is blocked on Linux only".into());
        } else {
            notes.push("workspace-write is not offered on Windows: Grok's sandbox does not exist there, and an Edit allow rule alone does not keep writes inside the workspace".into());
        }
        Capabilities {
            permission_tiers: if has_sandbox() { Tier::ALL.to_vec() } else { vec![Tier::ReadOnly, Tier::FullAccess] },
            efforts: Effort::SCALE.to_vec(),
            native_effort: true,
            checked_at_runtime: false,
            models: Vec::new(),
            resume: true,
            structured_output: StructuredOutput::Native,
            reports_usage: true,
            reports_denials: true,
            accepts_mcp_servers: false,
            live_input: false,
            resume_after_stop: true,
            extra_dirs: false,
            // Without a sandbox nothing would stop a redirection of an allowed command.
            command_rules: has_sandbox(),
            stops_at_approval: false,
            sandboxed_commands: false,
            images: true,
            fork: true,
            own_mcp_off: false,
            asks: false,
            reports_quota: true,
            provides: Vec::new(),
            notes,
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        if req.permission == Tier::WorkspaceWrite && !has_sandbox() {
            return Err(AdapterError(
                "Grok cannot hold `workspace-write` on Windows: its sandbox exists on macOS and Linux only. Accepted here: read-only, full-access"
                    .into(),
            ));
        }
        if !req.mcp_servers.is_empty() {
            return Err(AdapterError(
                "Grok Build has no per-run MCP option; add the server with `grok mcp add`, or use the `grok-acp` profile".into(),
            ));
        }
        let effort = match &req.effort {
            Effort::Default => None,
            Effort::Off => Some("none".to_string()),
            Effort::Native(v) => Some(v.clone()),
            other => Some(other.to_string()),
        };
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        a.extend(["--prompt-file".into(), req.scratch_dir.join(common::PROMPT_FILE).display().to_string()]);
        for image in &req.images {
            a.extend(["--image".into(), image.display().to_string()]);
        }
        a.extend(["--output-format".into(), "streaming-json".into(), "--no-auto-update".into()]);
        if let Some(schema) = &req.output_schema {
            a.extend(["--json-schema".into(), schema.to_string()]);
        }
        a.extend(["--cwd".into(), req.cwd.display().to_string()]);
        let sandbox = |a: &mut Vec<String>, name: &str| {
            if has_sandbox() {
                a.extend(["--sandbox".into(), name.into()]);
            }
        };
        let allow = |a: &mut Vec<String>, rules: &[&str]| {
            a.extend(["--permission-mode".into(), "dontAsk".into()]);
            for rule in rules {
                a.extend(["--allow".into(), rule.to_string()]);
            }
            for rule in req.allowed_commands.iter().flat_map(|c| command_rules(c)) {
                a.extend(["--allow".into(), rule]);
            }
        };
        match req.permission {
            Tier::ReadOnly => {
                allow(a, READ_RULES);
                sandbox(a, "read-only");
                for rule in DENY_WITHOUT_SANDBOX.iter().filter(|_| !has_sandbox()) {
                    a.extend(["--deny".into(), rule.to_string()]);
                }
            }
            Tier::WorkspaceWrite => {
                allow(a, &[READ_RULES, &["Edit"]].concat());
                sandbox(a, "workspace");
            }
            Tier::FullAccess => {
                a.push("--always-approve".into());
                sandbox(a, "off");
            }
        }
        if let Some(model) = &req.model {
            a.extend(["--model".into(), model.clone()]);
        }
        if let Some(level) = effort {
            a.extend(["--effort".into(), level]);
        }
        match &req.resume_session {
            Some(session) => {
                a.extend(["--resume".into(), session.clone()]);
                if req.fork {
                    // With `--fork-session` Grok takes a name for the copy.
                    let copy = hufu_contract::time::new_uuid();
                    a.extend(["--fork-session".into(), "--session-id".into(), copy]);
                }
            }
            None => a.extend(["--session-id".into(), hufu_contract::time::new_uuid()]),
        }
        a.extend(profile.args.iter().cloned());
        if req.permission != Tier::FullAccess {
            plan.notes.push("dontAsk mode: a tool call the tier does not allow is denied without a question".into());
        }
        Ok(plan)
    }

    /// `grok models` lists the models of the logged-in account.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        let (out, from) = common::run_listing(profile, DEFAULT, env, cwd, &["models"], Duration::from_secs(60))?;
        let models = parse_models(&out);
        if models.is_empty() {
            return Err(AdapterError(format!("{from} listed no models; {LOGIN}")));
        }
        Ok(ModelList {
            source: "agent".into(),
            from,
            models,
            efforts: ["none", "minimal", "low", "medium", "high", "xhigh", "max"].map(String::from).to_vec(),
            notes: vec![
                "each model accepts only the effort levels it advertises; Grok 4.7 has low, medium, high (its default) and xhigh".into(),
                "third-party models (Claude, GPT, Gemini) need a plan that includes them".into(),
            ],
        })
    }

    /// `grok usage --json` prints the account's limit for the current period. A team whose limits
    /// are managed gets a sentence instead.
    fn quota(
        &self,
        profile: &Profile,
        env: &BTreeMap<String, String>,
        cwd: &Path,
        stop: &dyn Fn() -> bool,
    ) -> Result<Quota, AdapterError> {
        common::run_listing_until(profile, DEFAULT, env, cwd, &["usage", "--json"], Duration::from_secs(60), stop)
            .and_then(|(out, from)| parse_quota(&out, from))
            .map_err(|e| {
                // Without a login Grok only says that it cannot show the usage "here".
                let key = common::resolve(profile, DEFAULT, env).is_ok_and(|p| p.has_env("XAI_API_KEY"));
                if key || stop() {
                    return e;
                }
                let limit = Duration::from_secs(15);
                let said = common::run_listing_until(profile, DEFAULT, env, cwd, &["models"], limit, stop);
                match said.ok().and_then(|(out, _)| login_said(&out)) {
                    Some(false) => AdapterError(format!("Grok is not logged in: {LOGIN}")),
                    _ => e,
                }
            })
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        if let Some(failed) = common::write_prompt(req, &req.prompt) {
            return failed;
        }
        let value = |flag: &str| plan.args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
        let named = value("--session-id").or_else(|| value("--resume"));
        let mut c = Collected::for_run(req, self.capabilities(profile));
        c.session = named;
        let mut stream = Stream::default();
        let ended = common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |which, line| {
            if which == RawStream::Stdout {
                stream.line(&mut c, sink, line);
            }
        });
        stream.flush(&mut c, sink);
        let mut out = c.outcome(sink, ended, req, true, LOGIN);
        if let Some(stop) = &stream.stop {
            common::check_stop_reason(&mut out, stop);
        }
        out
    }
}

/// Whether Grok has a login, by what `grok models` prints before its list. That command exits with
/// 0 either way, and the text may name the account, so only the verdict is kept.
fn login_said(models: &str) -> Option<bool> {
    let line = models.split("Available models:").next()?.to_ascii_lowercase();
    if line.contains("not authenticated") || line.contains("not logged in") {
        Some(false)
    } else if line.contains("logged in") || line.contains("authenticated") {
        Some(true)
    } else {
        None
    }
}

/// Reads `{"status", "plan", "period", "usedPercent", "resetsAt", "payAsYouGo": {"mode"}}`.
fn parse_quota(out: &str, from: String) -> Result<Quota, AdapterError> {
    let Some(v) = serde_json::from_str::<Value>(out.trim()).ok().filter(Value::is_object) else {
        return Err(AdapterError(format!("{from} gave no figures: {}", hufu_contract::proc::tail(out.trim(), 300))));
    };
    let text = |key: &str| v.get(key).and_then(Value::as_str).filter(|t| !t.is_empty());
    let window = QuotaWindow {
        name: text("period").unwrap_or("period").to_string(),
        group: None,
        used_percent: v.get("usedPercent").and_then(Value::as_f64),
        resets_at: v.get("resetsAt").and_then(common::reset_time),
    };
    let mut quota =
        Quota { plan: text("plan").map(str::to_string), windows: vec![window], from, ..Quota::default() }.judged();
    // Past the included amount Grok goes on and bills what is used.
    let mode = v.pointer("/payAsYouGo/mode").and_then(Value::as_str).unwrap_or("");
    if !matches!(mode, "" | "off" | "disabled" | "none") {
        quota.notes.push(format!("pay-as-you-go is on ({mode}): Grok goes on after the plan's limit, at a cost"));
        quota.exhausted = false;
        quota.resets_at = None;
    }
    Ok(quota)
}

/// The rules that allow `command` alone and with arguments, and nothing else. Grok takes a pattern
/// as a plain prefix or as a glob for the whole command, so `Bash(npm test)` would also allow
/// `npm testify`. `npm tes[t]` can only be read as a glob, and it matches `npm test`. Grok checks
/// each part of a chained command on its own. A command with glob characters gets no rule.
fn command_rules(command: &str) -> Vec<String> {
    let command = command.trim();
    let last = command.chars().last().filter(|c| c.is_ascii_alphanumeric());
    match last {
        Some(last) if !command.contains(['*', '?', '[', ']', '(', ')']) => {
            let start = &command[..command.len() - 1];
            vec![format!("Bash({start}[{last}])"), format!("Bash({command} *)")]
        }
        _ => Vec::new(),
    }
}

/// The models `grok models` lists. Who is logged in and the default model come first, and the list
/// starts after `Available models:`.
fn parse_models(text: &str) -> Vec<hufu_contract::ModelInfo> {
    let (before, list) = text.split_once("Available models:").unwrap_or(("", text));
    let mut models = common::parse_model_lines(list);
    let default = before.lines().find_map(|l| l.trim().strip_prefix("Default model:")).map(str::trim);
    if let Some(default) = default
        && !models.iter().any(|m| m.default)
    {
        models.iter_mut().for_each(|m| m.default = m.id == default);
    }
    models
}

/// Reads `--output-format streaming-json`: one object per line, switched on `type`. Grok's shipped
/// guide calls its list of types open, so a type Hufu does not know is passed over.
#[derive(Default)]
pub(crate) struct Stream {
    /// The answer and the reasoning since the last other event; both arrive in pieces.
    text: String,
    thought: String,
    /// Kind and title of each tool call; an update names neither.
    tools: BTreeMap<String, (String, String)>,
    /// Why the turn ended, as the last line says.
    stop: Option<String>,
}

impl Stream {
    pub(crate) fn flush(&mut self, c: &mut Collected, sink: &dyn EventSink) {
        let thought = std::mem::take(&mut self.thought);
        if !thought.trim().is_empty() {
            c.flush(sink);
            sink.emit(EventBody::AgentThought { text: thought.trim().to_string() });
        }
        c.message(sink, &std::mem::take(&mut self.text));
    }

    pub(crate) fn line(&mut self, c: &mut Collected, sink: &dyn EventSink, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { return };
        let text = |key: &str| v.get(key).and_then(Value::as_str);
        let data = || text("data").unwrap_or("");
        match text("type").unwrap_or("") {
            "text" => {
                if !self.thought.is_empty() {
                    self.flush(c, sink);
                }
                self.text.push_str(data());
            }
            "thought" => {
                if !self.text.is_empty() {
                    self.flush(c, sink);
                }
                self.thought.push_str(data());
            }
            "tool_call" | "tool_call_update" => {
                self.flush(c, sink);
                self.tool(c, sink, &v);
            }
            "plan" => {
                self.flush(c, sink);
                c.flush(sink);
                sink.emit(EventBody::Plan { entries: v.get("entries").cloned().unwrap_or(Value::Array(Vec::new())) });
            }
            "max_turns_reached" => self.stop = Some("max_turn_requests".into()),
            "end" => {
                self.flush(c, sink);
                self.ended(c, &v);
                if let Some(why) = text("error").filter(|e| !e.is_empty()) {
                    c.fail(sink, why);
                }
                // With a schema the answer is this value; the text may hold nothing else.
                if let Some(value) = v.get("structuredOutput").filter(|x| !x.is_null()) {
                    c.structured = Some(value.clone());
                    if c.final_message.is_none() {
                        c.message(sink, &serde_json::to_string_pretty(value).unwrap_or_default());
                    }
                }
            }
            "error" => {
                self.flush(c, sink);
                self.ended(c, &v);
                c.fail(sink, text("message").filter(|m| !m.is_empty()).unwrap_or("Grok reported an error"));
            }
            _ => {}
        }
    }

    fn tool(&mut self, c: &mut Collected, sink: &dyn EventSink, v: &Value) {
        let text = |key: &str| v.get(key).and_then(Value::as_str);
        let started = text("type") == Some("tool_call");
        let id = text("toolCallId").unwrap_or("tool");
        let known = self.tools.get(id).cloned();
        let name = text("toolName").unwrap_or("");
        let kind = text("kind").map(str::to_string).or_else(|| known.as_ref().map(|k| k.0.clone()));
        let kind = kind.unwrap_or_else(|| common::tool_kind(name).to_string());
        let target = ["command", "path", "file_path", "target_file", "pattern", "query", "url"]
            .iter()
            .find_map(|k| v.get("rawInput").and_then(|i| i.get(*k)))
            .map(common::title_of);
        let title = target
            .or_else(|| text("title").map(str::to_string))
            .filter(|t| !t.is_empty())
            .or_else(|| known.map(|k| k.1))
            .unwrap_or_else(|| if name.is_empty() { kind.clone() } else { name.to_string() });
        self.tools.insert(id.to_string(), (kind.clone(), title.clone()));
        let status = text("status").unwrap_or(if started { "pending" } else { "in_progress" });
        let said = if status == "failed" { common::content_text(v) } else { String::new() };
        if status == "failed" {
            c.tool_failed(sink, id, &kind, &title, &said);
        } else {
            c.tool(sink, id, &kind, &title, status);
        }
        let path = matches!(kind.as_str(), "edit" | "delete" | "move");
        if status == "completed" && path {
            v.get("locations").and_then(Value::as_array).into_iter().flatten().for_each(|l| {
                c.touch(l.get("path").and_then(Value::as_str).unwrap_or(""));
            });
        }
        // A call `dontAsk` refuses fails with "Tool `...` was not executed: denied by ...".
        if said.contains("was not executed") || said.contains("denied by") {
            let allow = c.hint(&kind, &title);
            c.deny_with(sink, if name.is_empty() { &kind } else { name }, &kind, &title, allow);
        }
    }

    /// What the last line says of the whole run: its session, why it ended, and what it used.
    fn ended(&mut self, c: &mut Collected, v: &Value) {
        if let Some(id) = v.get("sessionId").and_then(Value::as_str).filter(|x| !x.is_empty()) {
            c.session = Some(id.to_string());
        }
        if let Some(stop) = v.get("stopReason").and_then(Value::as_str) {
            self.stop = Some(stop.to_string());
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            c.usage = Usage {
                input_tokens: common::num(u, "input_tokens"),
                output_tokens: common::num(u, "output_tokens"),
                cached_input_tokens: common::num(u, "cache_read_input_tokens"),
                reasoning_tokens: common::num(u, "reasoning_tokens"),
                total_tokens: common::num(u, "total_tokens"),
                cost_usd: None,
            };
        }
        // Left out when Grok does not know the whole cost, as for most subscription logins.
        c.usage.cost_usd = v.get("total_cost_usd").and_then(Value::as_f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    fn pairs(args: &[String]) -> Vec<(String, String)> {
        args.windows(2).map(|w| (w[0].clone(), w[1].clone())).collect()
    }

    #[test]
    fn own_rules_saved_answers_and_claudes_rules_are_reported() {
        let config = r#"
            [ui]
            yolo = true
            [permission]
            allow = ["Bash(cargo *)", "Read", "MCPTool(db__list)"]
            [[permission.rules]]
            action = "allow"
            tool = "mcp"
            pattern = "db__*"
            [[permission.rules]]
            action = "deny"
            tool = "bash"
            [sandbox]
            auto_allow_bash = true
        "#;
        let grok = Settings::with(&[
            ("config.toml", config),
            (
                "sessions/%2Fw/permission.toml",
                "allowed_bash_commands = [\"git push\", \"ls\"]\nallowed_mcp_servers = [\"web\"]\n",
            ),
            ("sessions/%2Fw/summary.json", "{}"),
        ]);
        let claude = Settings::with(&[(
            "settings.json",
            r#"{"permissions": {"allow": ["Bash(make:*)", "Bash(ls:*)"], "defaultMode": "acceptEdits"}}"#,
        )]);
        let warnings = own_warnings(&grok, &claude, Entry::Headless);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        let bash = if has_sandbox() { ", auto_allow_bash" } else { "" };
        assert!(warnings[0].ends_with(&format!(": Bash(cargo *), mcp(db__*){bash}")), "{warnings:?}");
        assert!(warnings[1].ends_with(": Bash(git push), MCPTool(web__*)"), "{warnings:?}");
        assert!(warnings[2].contains("Claude Code's ~/agent/settings.json"), "{warnings:?}");
        assert!(warnings[2].ends_with(": Bash(make:*), defaultMode acceptEdits"), "{warnings:?}");
        // An ACP session names no mode of its own, so the configured one counts; and no sandbox.
        let acp = own_warnings(&grok, &claude, Entry::Acp);
        assert!(acp[0].ends_with(": Bash(cargo *), mcp(db__*), yolo") && !acp[0].contains("sandbox"), "{acp:?}");

        // Once Claude Code's settings are imported, Grok no longer reads them.
        let imported = Settings::with(&[("config.toml", "[claude_compat]\nimported = true\n")]);
        assert!(own_warnings(&imported, &claude, Entry::Headless).is_empty());
    }

    #[test]
    fn every_tier_names_its_mode_and_rules() {
        let p = profile("grok-cli");
        let ro = GrokCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        let ro_pairs = pairs(&ro.args);
        assert!(ro_pairs.contains(&("--permission-mode".into(), "dontAsk".into())));
        assert!(ro_pairs.contains(&("--allow".into(), "Read".into())));
        assert!(!ro_pairs.contains(&("--allow".into(), "Edit".into())));
        assert!(!ro.args.contains(&"--always-approve".to_string()));
        assert!(ro_pairs.contains(&("--output-format".into(), "streaming-json".into())));
        // The prompt stays off the command line.
        assert_eq!(ro.args[0], "--prompt-file");
        assert!(ro.args[1].ends_with(common::PROMPT_FILE) && !ro.args.iter().any(|a| a.contains("do the thing")));
        assert_eq!(ro_pairs.contains(&("--deny".into(), "Bash(touch *)".into())), !has_sandbox());
        let full = GrokCli.plan(&p, &request(Tier::FullAccess)).unwrap();
        assert!(full.args.contains(&"--always-approve".to_string()));
        assert!(!full.args.contains(&"--permission-mode".to_string()));
        let ww = GrokCli.plan(&p, &request(Tier::WorkspaceWrite));
        if has_sandbox() {
            let ww = pairs(&ww.unwrap().args);
            assert!(ww.contains(&("--allow".into(), "Edit".into())));
            assert!(ww.contains(&("--sandbox".into(), "workspace".into())));
            assert!(ro_pairs.contains(&("--sandbox".into(), "read-only".into())));
        } else {
            assert!(ww.unwrap_err().0.contains("Windows"));
            assert!(!ro.args.contains(&"--sandbox".to_string()));
        }
    }

    #[test]
    fn sessions_are_named_by_hufu_and_resumed_by_id() {
        let p = profile("grok-cli");
        let fresh = GrokCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        let id = pairs(&fresh.args).into_iter().find(|(k, _)| k == "--session-id").map(|(_, v)| v).unwrap();
        assert_eq!(id.len(), 36);
        let mut req = request(Tier::ReadOnly);
        req.resume_session = Some("s-1".into());
        let resumed = GrokCli.plan(&p, &req).unwrap();
        assert!(pairs(&resumed.args).contains(&("--resume".into(), "s-1".into())));
        assert!(!resumed.args.contains(&"--session-id".to_string()));
    }

    #[test]
    fn a_fork_names_its_copy_and_images_are_attached() {
        let mut req = request(Tier::ReadOnly);
        req.resume_session = Some("s-1".into());
        req.fork = true;
        req.images = vec!["/tmp/a.png".into(), "/tmp/b.png".into()];
        let args = GrokCli.plan(&profile("grok-cli"), &req).unwrap().args;
        let named = pairs(&args);
        assert!(named.contains(&("--resume".into(), "s-1".into())) && args.contains(&"--fork-session".to_string()));
        assert!(named.iter().any(|(k, v)| k == "--session-id" && v != "s-1"));
        assert_eq!(named.iter().filter(|(k, _)| k == "--image").count(), 2);
    }

    #[test]
    fn usage_is_read_with_and_without_pay_as_you_go() {
        let out = |used: u32, mode: &str| {
            let doc = serde_json::json!({"status": "ok", "plan": "SuperGrok", "period": "weekly", "usedPercent": used,
                "resetsAt": "2099-01-01T00:00:00Z", "payAsYouGo": {"mode": mode, "usedCents": 0}});
            parse_quota(&doc.to_string(), "x".into()).unwrap()
        };
        assert_eq!((out(62, "off").windows[0].used_percent, out(62, "off").exhausted), (Some(62.0), false));
        assert!(out(100, "off").exhausted && out(100, "off").resets_at.is_some());
        assert!(!out(100, "on").exhausted && !out(100, "on").notes.is_empty());
        let team = parse_quota("Usage limits are managed by your team.", "x".into()).unwrap_err();
        assert!(team.0.contains("managed by your team"));
    }

    #[test]
    fn effort_maps_to_grok_values_and_permission_flags_are_refused() {
        let p = profile("grok-cli");
        let mut req = request(Tier::ReadOnly);
        req.effort = Effort::Off;
        assert!(pairs(&GrokCli.plan(&p, &req).unwrap().args).contains(&("--effort".into(), "none".into())));
        req.effort = Effort::XHigh;
        assert!(pairs(&GrokCli.plan(&p, &req).unwrap().args).contains(&("--effort".into(), "xhigh".into())));
        req.effort = Effort::Native("minimal".into());
        assert!(pairs(&GrokCli.plan(&p, &req).unwrap().args).contains(&("--effort".into(), "minimal".into())));
        for flag in ["--yolo", "--allow", "--sandbox=off", "--force", "-f", "--trust"] {
            let mut bad = profile("grok-cli");
            bad.args = vec![flag.into()];
            assert!(GrokCli.plan(&bad, &request(Tier::ReadOnly)).is_err(), "{flag}");
        }
    }

    #[test]
    fn allowed_commands_become_rules_for_whole_words() {
        assert_eq!(command_rules("npm test"), ["Bash(npm tes[t])", "Bash(npm test *)"]);
        assert!(command_rules("ls *").is_empty() && command_rules("").is_empty());
        let mut req = request(Tier::ReadOnly);
        req.allowed_commands = vec!["git log".into()];
        let args = pairs(&GrokCli.plan(&profile("grok-cli"), &req).unwrap().args);
        assert!(args.contains(&("--allow".into(), "Bash(git lo[g])".into())), "{args:?}");
        assert!(args.contains(&("--allow".into(), "Bash(git log *)".into())), "{args:?}");
        // A schema goes to Grok itself.
        req.output_schema = Some(serde_json::json!({"type": "object"}));
        let plan = GrokCli.plan(&profile("grok-cli"), &req).unwrap();
        assert!(pairs(&plan.args).contains(&("--json-schema".into(), r#"{"type":"object"}"#.into())));
    }

    #[test]
    fn the_model_list_starts_after_its_heading() {
        let said = "You are logged in with grok.com.\n\nDefault model: grok-4.7\n\nAvailable models:\n  - grok-4.7-fast\n  * grok-4.7\n";
        let models = parse_models(said);
        let ids: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.default)).collect();
        assert_eq!(ids, [("grok-4.7-fast", false), ("grok-4.7", true)]);
        assert!(
            parse_models("You are not authenticated.\n\nDefault model: grok-4.7\n\nAvailable models:\n").is_empty()
        );
        assert_eq!(parse_models("grok-4.7\n").len(), 1);
        let login =
            [said, "\nYou are not authenticated.\n\nDefault model: grok-4.7\n", "grok-4.7\n", ""].map(login_said);
        assert_eq!(login, [Some(true), Some(false), None, None]);
    }

    /// Feeds `lines` to a reader and ends the run with `code`.
    fn read(lines: &[&str], code: i32, req: &RunRequest) -> (RunOutcome, Memory) {
        let sink = Memory::default();
        let mut c = Collected::for_run(req, GrokCli.capabilities(&profile("grok-cli")));
        let mut stream = Stream::default();
        lines.iter().for_each(|l| stream.line(&mut c, &sink, l));
        stream.flush(&mut c, &sink);
        let mut out = c.outcome(&sink, ended(code), req, true, "login");
        if let Some(stop) = &stream.stop {
            common::check_stop_reason(&mut out, stop);
        }
        (out, sink)
    }

    #[test]
    fn the_stream_gives_the_answer_the_tools_and_the_cost() {
        let (out, sink) = read(
            &[
                r#"{"type":"available_commands","tools":[],"commands":[]}"#,
                r#"{"type":"thought","data":"Let me "}"#,
                r#"{"type":"thought","data":"look."}"#,
                r#"{"type":"text","data":"Reading."}"#,
                r#"{"type":"tool_call","toolCallId":"c1","title":"Read","kind":"read","status":"in_progress","toolName":"read_file","rawInput":{"path":"src/main.rs"},"content":[],"locations":[]}"#,
                r#"{"type":"tool_call_update","toolCallId":"c1","status":"completed","content":[],"rawOutput":{"lines":42},"locations":[]}"#,
                r#"{"type":"tool_call","toolCallId":"c2","title":"Execute `npm test`","kind":"execute","status":"pending","toolName":"run_terminal_command","rawInput":{"command":"npm test"}}"#,
                r#"{"type":"tool_call_update","toolCallId":"c2","status":"failed","content":[{"type":"content","content":{"type":"text","text":"Tool `run_terminal_command` was not executed: denied by prompt policy (tool not pre-approved)"}}]}"#,
                r#"{"type":"text","data":"Here is "}"#,
                r#"{"type":"text","data":"the answer."}"#,
                r#"{"type":"usage","messageId":"r1","stopReason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#,
                r#"{"type":"end","stopReason":"end_turn","sessionId":"0b6e","usage":{"input_tokens":7210,"cache_read_input_tokens":41000,"output_tokens":1893,"reasoning_tokens":412,"total_tokens":50103},"total_cost_usd":0.0127}"#,
            ],
            0,
            &request(Tier::WorkspaceWrite),
        );
        assert_eq!(out.status, hufu_contract::RunStatus::Succeeded);
        assert_eq!(out.final_message.as_deref(), Some("Here is the answer."));
        assert_eq!(out.session.unwrap().id, "0b6e");
        let usage = out.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.cached_input_tokens), (Some(7210), Some(41000)));
        assert_eq!((usage.total_tokens, usage.cost_usd), (Some(50103), Some(0.0127)));
        let [denied] = out.denied_actions.as_slice() else { panic!("{:?}", out.denied_actions) };
        assert_eq!((denied.kind.as_str(), denied.detail.as_str()), ("execute", "npm test"));
        assert_eq!(denied.allow.is_some(), has_sandbox());
        let seen: Vec<String> = sink.events.lock().unwrap().iter().map(|e| format!("{e:?}")).collect();
        assert!(seen.iter().any(|e| e.contains("AgentThought") && e.contains("Let me look.")), "{seen:?}");
        assert!(seen.iter().any(|e| e.contains("src/main.rs") && e.contains("completed")), "{seen:?}");
    }

    #[test]
    fn a_turn_that_did_not_end_by_itself_fails_for_its_reason() {
        use hufu_contract::reason;
        let req = request(Tier::ReadOnly);
        let text = r#"{"type":"text","data":"Half an ans"}"#;
        let why = |last: &str, code: i32| read(&[text, last], code, &req).0.reason;
        assert_eq!(why(r#"{"type":"end","stopReason":"max_tokens"}"#, 0).as_deref(), Some(reason::MAX_TOKENS));
        assert_eq!(why(r#"{"type":"end","stopReason":"refusal"}"#, 0).as_deref(), Some(reason::REFUSAL));
        assert_eq!(why(r#"{"type":"end","stopReason":"something_new"}"#, 0).as_deref(), Some(reason::AGENT_ERROR));
        let hook = r#"{"type":"end","stopReason":"hook_stopped","error":"rate limit hook"}"#;
        assert_eq!(why(hook, 1).as_deref(), Some(reason::RATE_LIMITED));
        let login = r#"{"type":"error","message":"Not signed in. To authenticate without a browser, run: ..."}"#;
        assert_eq!(why(login, 1).as_deref(), Some(reason::AUTH_REQUIRED));
        let (out, _) = read(&["this is not json", "{\"unterminated\": "], 0, &req);
        assert_eq!(out.reason.as_deref(), Some(reason::EMPTY_OUTPUT));
    }

    #[test]
    fn a_schema_answer_comes_from_its_own_field() {
        let mut req = request(Tier::ReadOnly);
        req.output_schema = Some(serde_json::json!({"type": "object"}));
        let (out, _) = read(&[r#"{"type":"end","stopReason":"end_turn","structuredOutput":{"ok":true}}"#], 0, &req);
        assert_eq!(out.structured_output, Some(serde_json::json!({"ok": true})));
        let (out, _) = read(
            &[
                r#"{"type":"text","data":"I could not."}"#,
                r#"{"type":"end","stopReason":"end_turn","structuredOutput":null,"structuredOutputError":"no match"}"#,
            ],
            0,
            &req,
        );
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::INVALID_OUTPUT));
    }
}
