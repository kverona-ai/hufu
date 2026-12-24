//! Antigravity CLI (`agy -p --output-format stream-json`).
//!
//! `agy` has no working-directory flag. Actions that need approval are soft-denied in headless
//! mode and the process exits 0, so denial detection is mandatory. A soft-denial also ends the
//! turn (seen with 1.5.25 on the maintainer's Mac, and reported for 1.4.12): the result says
//! `SUCCESS` with an empty `response` and lists the action under `denied_actions`, and stderr says
//! "no output produced". The adapter reports such a turn as unfinished (`Capabilities::
//! stops_at_approval`), and the runner continues the conversation and tells the agent to go on
//! without that action, as a person would by hand; the same for a turn that ended with a progress
//! note while subagents it started still worked. Every tier names its execution mode, because the
//! mode a run gets without `--mode` depends on the user's settings and on the CLI version
//! (`agentMode` defaults to `auto` where that is available since v1.5.7). Below full-access every
//! run gets `--settings` with the run's allowed commands (`RunRequest::allowed_commands`) as
//! `command(...)` rules, and with the approval settings of its tier: the user's own `toolPermission`
//! counts in every execution mode, so `always-proceed` there let a read-only run write anywhere
//! (seen with 1.5.31). `agy acp` is driven by the generic ACP adapter instead.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Effort, EventBody, EventSink, LaunchPlan, ModelList, ProbeResult,
    Profile, Quota, QuotaWindow, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, Unfinished, Usage,
};
use serde_json::{Value, json};

use crate::common::{self, Collected};
use crate::own_rules::{self, Settings};

const DEFAULT: &[&str] = &["agy"];
const INSTALL: &str =
    "install Antigravity CLI: `curl -fsSL https://antigravity.google/cli/install.sh | bash`, then run `agy login`";
// `--settings` takes per-run settings, including `permissions.allow` and `agentMode`.
const FORBIDDEN: &[&str] = &["--dangerously-skip-permissions", "--sandbox", "--mode", "--add-dir", "--settings"];

/// An answer shorter than this, from a turn that started subagents, is a progress note: agy ended
/// its turn while they were still working (seen with 1.5.30: "正在等待其返回结果").
const SUBAGENT_NOTE_CHARS: usize = 600;

/// The file in the job directory that `--settings` names.
const SETTINGS_FILE: &str = "agy-settings.json";

pub struct AgyCli;

const LOGIN_HINT: &str = "run `agy login` (or `agy login --no-browser`)";

/// What the adapter gathers in one run.
#[derive(Default)]
struct State {
    c: Collected,
    turn: Turn,
    /// The approval setting this run was started with, below full-access.
    asked: Option<&'static str>,
}

/// What one `agy` invocation reported.
#[derive(Default)]
struct Turn {
    text: String,
    saw_result: bool,
    /// The result record said `SUCCESS` with an empty response.
    empty_success: bool,
    /// Denials taken from tool steps, with what they tried.
    step_denials: Vec<String>,
    /// The result record's `denied_actions`, as `(action, display name)`.
    result_denials: Vec<(String, String)>,
    /// Lines on stderr that read like a denial notice.
    notices: Vec<String>,
    /// The roles of the subagents the turn started.
    subagents: Vec<String>,
    /// The length of a successful turn's answer, in characters.
    answer_chars: usize,
}

/// Why a turn ended without the answer, so that the run goes on in the same conversation.
struct TurnEnd {
    /// agy stopped at these denied actions.
    denied: Option<Vec<String>>,
    /// agy answered with a short note while these subagents were still working.
    subagents: Option<Vec<String>>,
}

impl State {
    /// Closes the turn: records the denials the stream did not already show step by step. Returns the actions the turn stopped at, when agy ended
    /// it at a denial without an answer.
    fn end_turn(&mut self, sink: &dyn EventSink, skip_notices: bool) -> TurnEnd {
        let turn = std::mem::take(&mut self.turn);
        let mut denied = turn.step_denials.clone();
        if denied.is_empty() {
            for (action, display) in &turn.result_denials {
                let title = if display.is_empty() || display == action {
                    action.clone()
                } else {
                    format!("{action} ({display})")
                };
                self.c.deny(
                    sink,
                    &title,
                    common::tool_kind(action),
                    "auto-denied: headless mode cannot ask for approval",
                );
                denied.push(title);
            }
        }
        if denied.is_empty() && !skip_notices {
            for line in &turn.notices {
                self.c.deny(sink, "agy", "other", line);
                denied.push(line.clone());
            }
        }
        // A notice alone ends a turn only when it is agy's own "no output produced" line, so that
        // an unrelated stderr line that mentions the sandbox cannot turn an empty answer into a
        // resumption.
        let notice_stops =
            !skip_notices && turn.notices.iter().any(|n| n.contains("no output produced") || n.contains("auto-denied"));
        let cause = !turn.step_denials.is_empty() || !turn.result_denials.is_empty() || notice_stops;
        let stopped = turn.empty_success && self.c.error.is_none() && cause;
        let cut_short = !turn.subagents.is_empty()
            && turn.saw_result
            && self.c.error.is_none()
            && turn.answer_chars < SUBAGENT_NOTE_CHARS;
        TurnEnd { denied: stopped.then_some(denied), subagents: cut_short.then_some(turn.subagents) }
    }
}

/// agy's approval setting for a tier below full-access. `proceed-in-sandbox` runs a command without
/// approval as long as it stays in the sandbox, which lets it write in the workspace only; without
/// a sandbox on the machine it asks, as `request-review` does.
fn tool_permission(tier: Tier) -> &'static str {
    match tier {
        Tier::WorkspaceWrite => "proceed-in-sandbox",
        _ => "request-review",
    }
}

/// The settings one run gets with `--settings`: the user's own CLI settings (`user`, the text of
/// `~/.gemini/antigravity-cli/settings.json`), with a `command(...)` rule for each of the run's
/// allowed commands added to `permissions.allow`, and the approval settings of its tier in place of
/// theirs. Whether agy lays the file over the user's settings or puts it in their place, their
/// `deny` and `ask` rules stay as they are. Grants in `~/.gemini/config/config.json`, shared with
/// the Antigravity app, apply on top as always.
fn run_settings(tier: Tier, commands: &[String], user: Option<&str>) -> Value {
    let mut settings =
        user.and_then(|t| serde_json::from_str::<Value>(t).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let rules: Vec<Value> = commands.iter().map(|c| Value::String(format!("command({c})"))).collect();
    if let Some(map) = settings.as_object_mut() {
        map.insert("toolPermission".into(), json!(tool_permission(tier)));
        map.insert("allowNonWorkspaceAccess".into(), json!(false));
        let permissions = map.entry("permissions").or_insert_with(|| json!({}));
        if !permissions.is_object() {
            *permissions = json!({});
        }
        if let Some(permissions) = permissions.as_object_mut() {
            let allow = permissions.entry("allow").or_insert_with(|| json!([]));
            if !allow.is_array() {
                *allow = json!([]);
            }
            if let Some(allow) = allow.as_array_mut() {
                for rule in rules {
                    if !allow.contains(&rule) {
                        allow.push(rule);
                    }
                }
            }
        }
    }
    settings
}

/// What the user's own grants let a run below `full-access` do beyond its tier, for `hufu doctor`:
/// those the Antigravity app shares with the CLI, and those in the CLI's own settings.
pub(crate) fn own_warnings() -> Vec<String> {
    const SCOPE: &str = "every agy run at every tier, read-only included";
    let files = [
        (
            ".gemini/config",
            "config.json",
            "/userSettings/globalPermissionGrants/allow",
            ", which the Antigravity app shares,",
        ),
        (".gemini/antigravity-cli", "settings.json", "/permissions/allow", ""),
    ];
    let warning = |(dir, name, pointer, note): (&str, &str, &str, &str)| {
        let settings = Settings::in_home(dir);
        let wide = own_rules::from_json(&settings.read(name), pointer);
        common::grants_warning(&wide, &format!("{}{note}", settings.shown(name)), SCOPE)
    };
    files.into_iter().filter_map(warning).collect()
}

/// The same for `agy acp`, which has no `--settings`: what the user set for approvals also decides
/// what a session below `full-access` does without asking Hufu.
pub(crate) fn acp_warnings() -> Vec<String> {
    let settings = Settings::in_home(".gemini/antigravity-cli");
    let set: Value = serde_json::from_str(&settings.read("settings.json")).unwrap_or(Value::Null);
    let scope = "Antigravity's ACP sessions below full-access, which then do not ask Hufu";
    let wide = unasked(&set);
    own_warnings().into_iter().chain(common::grants_warning(&wide, &settings.shown("settings.json"), scope)).collect()
}

/// The settings that let agy act without a question.
fn unasked(set: &Value) -> Vec<String> {
    let mut wide = Vec::new();
    if let Some(mode @ ("always-proceed" | "proceed-in-sandbox")) = set.get("toolPermission").and_then(Value::as_str) {
        wide.push(format!("toolPermission {mode}"));
    }
    if set.get("allowNonWorkspaceAccess").and_then(Value::as_bool) == Some(true) {
        wide.push("allowNonWorkspaceAccess".to_string());
    }
    wide
}

/// The user's agy CLI settings file.
fn user_settings_path() -> Option<PathBuf> {
    common::home_dir().map(|h| h.join(".gemini").join("antigravity-cli").join("settings.json"))
}

/// What agy's denial message names (`permission check failed for command "git log -5": ...`), as
/// the kind of a `tool.call` event and its target, so that Hufu can say what would allow it.
fn refused(detail: &str) -> Option<(&'static str, String)> {
    let rest = detail.split("permission check failed for ").nth(1)?;
    let (kind, rest) = rest.split_once(' ')?;
    let target = rest.trim_start().trim_start_matches('\\').strip_prefix('"')?;
    let target = target.split('"').next()?.trim_end_matches('\\').to_string();
    let kind = match kind {
        // `unsandboxed`: a command that wants to leave the sandbox.
        "command" | "unsandboxed" => "execute",
        "read_file" | "view_file" => "read",
        "list_dir" => return Some(("read", format!("{}/", target.trim_end_matches('/')))),
        "write_file" => "edit",
        "execute_url" => "fetch",
        _ => "other",
    };
    Some((kind, target))
}

impl Adapter for AgyCli {
    fn kind(&self) -> &'static str {
        "agy-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL).0
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, program) = common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL);
        if let Some(program) = program {
            // Since 1.5.28.
            probe.authenticated = common::logged_in(&program, &["login", "--status"]);
            match probe.authenticated {
                Some(true) => probe.detail = Some("logged in".into()),
                Some(false) => probe.hint = Some(LOGIN_HINT.into()),
                None => {
                    probe.detail = Some("`agy login --status` gave no answer (it came with agy 1.5.28)".into());
                    probe.hint = Some(format!("{LOGIN_HINT} if jobs fail with auth_required"));
                }
            }
            probe.warnings = own_warnings();
        }
        probe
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
            accepts_mcp_servers: false,
            live_input: false,
            resume_after_stop: true,
            extra_dirs: true,
            command_rules: true,
            stops_at_approval: true,
            sandboxed_commands: true,
            images: false,
            fork: false,
            own_mcp_off: false,
            asks: false,
            reports_quota: true,
            provides: Vec::new(),
            notes: vec![
                "read-only uses `--mode plan --sandbox`; Hufu also checks afterwards that the workspace did not change".into(),
                "workspace-write uses `--mode accept-edits --sandbox` with `toolPermission: proceed-in-sandbox`: workspace edits are applied, and commands run in agy's sandbox, which lets them write in the workspace only and gives them no network; a command that has to leave the sandbox needs an allow rule or is soft-denied".into(),
                "below full-access each run gets `--settings`: your own `~/.gemini/antigravity-cli/settings.json` with the run's allowed commands (Hufu's read-only commands, and at workspace-write the profile's `allow_execute`) added to `permissions.allow` as `command(...)` rules, which hold outside the sandbox too, and with the tier's own `toolPermission` and `allowNonWorkspaceAccess`".into(),
                "grants in `~/.gemini/config/config.json`, which the Antigravity app shares, apply to every run at every tier, MCP tools included; a `deny` rule in your agy settings beats them".into(),
                "`add_dirs` become `--add-dir`: agy may read there, and at workspace-write edit there too; Hufu's change list covers the workspace only".into(),
                "agy ends its turn at a soft-denied action without an answer, or with a short progress note while subagents it started still work; the run reports the turn as unfinished and Hufu continues the conversation".into(),
                "model slugs come from `agy models`; which one is the default depends on the account and on what you chose before; an unknown slug fails the run".into(),
                "effort selects a variant of the model: xhigh and max exist only for models that publish them (Gemini 4 Neon and Hydrogen have xhigh), and Orchestrator models take no effort; do not combine `--effort` with a slug that already names a level (`gemini-4-neon-high`)".into(),
            ],
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        if common::too_long_for_argument(&req.prompt) {
            // One message on streamed input; agy ends after it once its input closes. Without `-p`:
            // agy takes the word after `-p` as the prompt, and 1.6.4 refuses to start when that is
            // an option.
            a.extend(["--input-format", "stream-json"].map(String::from));
            let message = json!({"event": "user", "message": {"content": req.prompt}});
            plan.stdin = Some(format!("{message}\n"));
        } else {
            a.extend(["-p".into(), req.prompt.clone()]);
        }
        a.extend(["--output-format".into(), "stream-json".into()]);
        a.extend(match req.permission {
            Tier::ReadOnly => ["--mode", "plan", "--sandbox"].map(String::from),
            Tier::WorkspaceWrite => ["--mode", "accept-edits", "--sandbox"].map(String::from),
            // The mode only keeps a user's `agentMode: plan` from starting with a plan.
            Tier::FullAccess => ["--mode", "accept-edits", "--dangerously-skip-permissions"].map(String::from),
        });
        if req.permission != Tier::FullAccess {
            a.extend(["--settings".into(), req.scratch_dir.join(SETTINGS_FILE).display().to_string()]);
        }
        for dir in &req.add_dirs {
            a.extend(["--add-dir".into(), dir.display().to_string()]);
        }
        if let Some(model) = &req.model {
            a.extend(["--model".into(), model.clone()]);
        }
        match &req.effort {
            Effort::Default => {}
            Effort::Low | Effort::Medium | Effort::High | Effort::XHigh | Effort::Max => {
                a.extend(["--effort".into(), req.effort.to_string()])
            }
            Effort::Native(v) => a.extend(["--effort".into(), v.clone()]),
            Effort::Off => {
                return Err(AdapterError(
                    "Antigravity has no `off` effort level; accepted: default, low, medium, high, xhigh, max, native:<value>"
                        .into(),
                ));
            }
        }
        if req.output_schema.is_some() {
            a.extend(["--json-schema".into(), req.scratch_dir.join("output-schema.json").display().to_string()]);
        }
        if let Some(session) = &req.resume_session {
            a.extend(["--conversation".into(), session.clone()]);
        }
        a.extend(profile.args.iter().cloned());
        if !req.mcp_servers.is_empty() {
            return Err(AdapterError("Antigravity takes MCP servers from its own configuration files only; Hufu cannot attach one for a single run".into()));
        }
        Ok(plan)
    }

    /// `agy models` prints one `slug<TAB>name` line per model the account can use.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        let (out, from) = common::run_listing(profile, DEFAULT, env, cwd, &["models"], Duration::from_secs(60))?;
        let models = common::parse_model_lines(&out);
        if models.is_empty() {
            return Err(AdapterError(format!("{from} listed no models")));
        }
        Ok(ModelList {
            source: "agent".into(),
            from,
            models,
            notes: vec![
                "a slug that ends in a level (`-low`, `-high`, `-xhigh`) already picks the effort: leave Hufu's effort at default for it".into(),
                "Orchestrator models hand work to subagents and take no effort".into(),
            ],
            ..ModelList::default()
        })
    }

    /// `agy usage --json` (since 1.5.22) prints what is left per model group. It starts no
    /// conversation, and an account that pays by API key has no such limits.
    fn quota(
        &self,
        profile: &Profile,
        env: &BTreeMap<String, String>,
        cwd: &Path,
        stop: &dyn Fn() -> bool,
    ) -> Result<Quota, AdapterError> {
        let (out, from) =
            common::run_listing_until(profile, DEFAULT, env, cwd, &["usage", "--json"], Duration::from_secs(60), stop)?;
        parse_quota(&out, from)
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        if let Err(e) = self.plan(profile, req) {
            return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0);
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
        if req.permission != Tier::FullAccess {
            let path = req.scratch_dir.join(SETTINGS_FILE);
            let user = user_settings_path().and_then(|p| std::fs::read_to_string(p).ok());
            if let Some(text) = &user
                && serde_json::from_str::<Value>(text).map(|v| !v.is_object()).unwrap_or(true)
            {
                sink.emit(EventBody::warning(
                    "~/.gemini/antigravity-cli/settings.json is not a JSON object Hufu can read; this run's `--settings` holds only Hufu's rules",
                ));
            }
            let settings = run_settings(req.permission, &req.allowed_commands, user.as_deref());
            if let Err(e) = std::fs::write(&path, serde_json::to_vec_pretty(&settings).unwrap_or_default()) {
                return RunOutcome::failed(
                    hufu_contract::reason::INTERNAL,
                    format!("cannot write {}: {e}", path.display()),
                );
            }
        }
        let mut s = State {
            c: Collected::for_run(req, self.capabilities(profile)),
            asked: (req.permission != Tier::FullAccess).then(|| tool_permission(req.permission)),
            ..State::default()
        };
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        let ended = common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |stream, line| match stream {
            RawStream::Stdout => parse_line(&mut s, sink, line),
            RawStream::Stderr => {
                // The soft-denial notice names the permission and how to allow it; its wording is
                // not documented, so any line that reads like a denial counts.
                if common::looks_like_denial(line) {
                    s.turn.notices.push(line.trim().to_string());
                }
            }
        });
        let saw_result = s.turn.saw_result;
        let end = s.end_turn(sink, req.permission == Tier::FullAccess);
        let clean_exit = ended.exit_code == Some(0) && !ended.cancelled && ended.spawn_error.is_none();
        if !saw_result && ended.exit_code == Some(0) && s.c.final_message.is_none() && s.c.error.is_none() {
            sink.emit(EventBody::warning("agy printed no result; early versions print nothing without a terminal"));
        }
        let mut out = s.c.outcome(sink, ended, req, true, LOGIN_HINT);
        if !clean_exit {
            return out;
        }
        if let Some(denied) = end.denied {
            // A turn that ended at a refusal has no answer; another turn may still give one.
            out.status = hufu_contract::RunStatus::Failed;
            out.reason = Some(hufu_contract::reason::PERMISSION_DENIED.to_string());
            out.detail = Some(format!(
                "agy ended its turn without an answer because an action needed approval ({})",
                denied.join("; ")
            ));
            out.unfinished = Some(Unfinished::Refused);
        } else if let Some(roles) = end.subagents {
            out.unfinished = Some(Unfinished::Delegated { roles });
        }
        out
    }
}

/// Reads the groups and buckets of `agy usage --json`: `command.data.groups[].buckets[]` with
/// `remaining_fraction` (0 to 1) or `remaining_amount`, and `reset_time`. The shape is not
/// documented, so the list is found wherever it is, in either spelling, and what is missing is left
/// out: a bucket without figures says nothing about what is left.
fn parse_quota(out: &str, from: String) -> Result<Quota, AdapterError> {
    let doc = serde_json::from_str::<Value>(out.trim())
        .ok()
        .or_else(|| hufu_contract::json::extract_json(out))
        .ok_or_else(|| AdapterError(format!("{from} did not print JSON")))?;
    let data = [doc.pointer("/command/data"), doc.get("data"), Some(&doc)]
        .into_iter()
        .flatten()
        .find(|d| d.get("groups").is_some() || d.get("buckets").is_some())
        .ok_or_else(|| AdapterError(format!("{from} printed no quota groups")))?;
    let text = |v: &Value, keys: &[&str]| common::any(v, keys).and_then(Value::as_str).map(str::to_string);
    let mut windows = Vec::new();
    let mut read = |group: Option<String>, holder: &Value| {
        for b in holder.get("buckets").and_then(Value::as_array).into_iter().flatten() {
            let left = common::any(b, &["remaining_fraction", "remainingFraction"]).and_then(Value::as_f64);
            let count = common::any(b, &["remaining_amount", "remainingAmount"])
                .and_then(|n| n.as_f64().or_else(|| n.as_str()?.parse().ok()));
            let used = match (left, count) {
                (Some(left), _) => Some((1.0 - left.clamp(0.0, 1.0)) * 100.0),
                (None, Some(0.0)) => Some(100.0),
                _ => None,
            };
            windows.push(QuotaWindow {
                name: text(b, &["window", "id", "bucket_id", "bucketId", "name"]).unwrap_or_else(|| "quota".into()),
                group: group.clone(),
                used_percent: used,
                resets_at: common::any(b, &["reset_time", "resetTime"]).and_then(common::reset_time),
            });
        }
    };
    read(None, data);
    for (i, g) in data.get("groups").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let name =
            text(g, &["display_name", "displayName", "name", "id"]).unwrap_or_else(|| format!("group {}", i + 1));
        read(Some(name), g);
    }
    let plan = text(data, &["plan", "plan_name", "planName", "tier"]);
    let mut quota = Quota { plan, windows, from, ..Quota::default() }.judged();
    if quota.windows.is_empty() {
        quota.notes.push("this plan has no metered limits".into());
    }
    Ok(quota)
}

/// A tool step's state once it has ended. `agy` 1.5.25 ends a denied or failed step with `ERROR`.
fn step_ended(state: &str) -> bool {
    matches!(state, "DONE" | "ERROR" | "FAILED" | "CANCELED" | "CANCELLED")
}

fn parse_line(s: &mut State, sink: &dyn EventSink, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    match v.get("event").and_then(Value::as_str).unwrap_or("") {
        "init" => {
            if let Some(id) = v.get("conversation_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                s.c.session = Some(id.to_string());
            }
            let mode = v.pointer("/init/permission_mode").and_then(Value::as_str);
            if let (Some(mode), Some(asked)) = (mode, s.asked)
                && mode != asked
            {
                sink.emit(EventBody::warning(format!(
                    "agy runs with `toolPermission: {mode}` instead of this tier's `{asked}`; settings that beat `--settings` decide what it asks for"
                )));
            }
        }
        "step_update" => {
            let Some(step) = v.get("step_update") else {
                return;
            };
            let state = step.get("state").and_then(Value::as_str).unwrap_or("");
            let done = step_ended(state);
            let index = step.get("step_index").map(|i| i.to_string()).unwrap_or_default();
            match step.get("step_type").and_then(Value::as_str).unwrap_or("") {
                "agent_response" => {
                    if let Some(delta) = step.get("text_delta").and_then(Value::as_str) {
                        s.turn.text.push_str(delta);
                    }
                    if done {
                        let text = std::mem::take(&mut s.turn.text);
                        s.c.message(sink, &text);
                    }
                }
                "tool" => {
                    let info = step.get("tool_info").cloned().unwrap_or(Value::Null);
                    let name =
                        step.get("tool_name").or_else(|| info.get("name")).and_then(Value::as_str).unwrap_or("tool");
                    let kind = common::tool_kind(name);
                    let params = info.get("parameters").cloned().unwrap_or(Value::Null);
                    // 1.5.25 names a file `Path`; earlier versions used `AbsolutePath` or `TargetFile`.
                    let file =
                        params.get("Path").or_else(|| params.get("AbsolutePath")).or_else(|| params.get("TargetFile"));
                    let param = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or("");
                    let title = match params.get("CommandLine").or(file) {
                        // Every MCP server's tool is called through this one.
                        _ if name == "call_mcp_tool" && !param("ToolName").is_empty() => {
                            common::mcp_title(param("ServerName"), param("ToolName"))
                        }
                        Some(x) => format!("{name}: {}", common::title_of(x)),
                        None => name.to_string(),
                    };
                    let error = info.get("error").filter(|e| !e.is_null());
                    let id = format!("step{index}");
                    if !done {
                        s.c.tool(sink, &id, kind, &title, "in_progress");
                    } else if error.is_some() || state != "DONE" {
                        let why = error.map(common::error_text).unwrap_or_default();
                        s.c.tool_failed(sink, &id, kind, &title, &why);
                    } else {
                        s.c.tool(sink, &id, kind, &title, "completed");
                    }
                    if let Some(err) = error {
                        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
                        let text = format!("{} {message}", err.get("type").and_then(Value::as_str).unwrap_or(""));
                        if common::looks_like_denial(&text) {
                            // The message repeats the command and adds advice for the model; its
                            // first line says what was refused.
                            let detail = message.lines().next().unwrap_or("").trim();
                            let detail = if detail.is_empty() { text.trim() } else { detail };
                            let allow = refused(detail).and_then(|(kind, target)| s.c.hint(kind, &target));
                            s.c.deny_with(sink, &title, kind, detail, allow);
                            if !s.turn.step_denials.contains(&title) {
                                s.turn.step_denials.push(title.clone());
                            }
                        }
                    } else if done
                        && state == "DONE"
                        && kind == "edit"
                        && let Some(path) = file.and_then(Value::as_str)
                    {
                        s.c.touch(path);
                    }
                }
                // 1.5.30 starts subagents with an `invoke_subagent` step that is done at once; they
                // work on while the turn goes on, and stop when it ends.
                "subagent" if done && state == "DONE" => {
                    let listed = step.pointer("/subagent_info/subagents").and_then(Value::as_array);
                    let mut roles: Vec<String> = listed
                        .into_iter()
                        .flatten()
                        .filter_map(|a| a.get("role").or_else(|| a.get("type_name")).and_then(Value::as_str))
                        .map(str::to_string)
                        .collect();
                    if roles.is_empty() {
                        roles.push("a subagent".into());
                    }
                    s.c.tool(
                        sink,
                        &format!("step{index}"),
                        "other",
                        &format!("invoke_subagent: {}", roles.join(", ")),
                        "completed",
                    );
                    s.turn.subagents.extend(roles);
                }
                _ => {}
            }
        }
        "result" => {
            let Some(r) = v.get("result") else { return };
            s.turn.saw_result = true;
            if let Some(id) = r.get("conversation_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                s.c.session = Some(id.to_string());
            }
            // agy counts a conversation's tokens on from run to run (seen with 1.5.31).
            if let Some(u) = r.get("usage") {
                s.c.session_usage = Usage {
                    input_tokens: common::num(u, "input_tokens"),
                    output_tokens: common::num(u, "output_tokens"),
                    cached_input_tokens: common::num(u, "cache_read_tokens"),
                    reasoning_tokens: common::num(u, "thinking_tokens"),
                    total_tokens: common::num(u, "total_tokens"),
                    cost_usd: None,
                };
            }
            for d in r.get("denied_actions").and_then(Value::as_array).into_iter().flatten() {
                let action = d.get("action").and_then(Value::as_str).unwrap_or("action").to_string();
                let display = d.get("display_name").and_then(Value::as_str).unwrap_or("").to_string();
                s.turn.result_denials.push((action, display));
            }
            if let Some(out) = r.get("structured_output").filter(|x| !x.is_null()) {
                s.c.structured = Some(out.clone());
            }
            let status = r.get("status").and_then(Value::as_str).unwrap_or("");
            let response = r.get("response").and_then(Value::as_str).unwrap_or("");
            if status == "SUCCESS" {
                s.turn.empty_success = response.trim().is_empty();
                s.turn.answer_chars = response.trim().chars().count();
                s.c.set_final(sink, response);
            } else {
                let err = r.get("error").and_then(Value::as_str).filter(|e| !e.is_empty());
                let msg = match err {
                    Some(e) => format!("agy ended with status {status}: {e}"),
                    None => format!("agy ended with status {status}"),
                };
                s.c.fail(sink, &msg);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    #[test]
    fn tiers_map_to_explicit_flags() {
        let p = profile("agy-cli");
        let ro = AgyCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        assert!(ro.args.windows(2).any(|w| w == ["--mode", "plan"]) && ro.args.contains(&"--sandbox".to_string()));
        let ww = AgyCli.plan(&p, &request(Tier::WorkspaceWrite)).unwrap();
        assert!(!ww.args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(
            ww.args.windows(2).any(|w| w == ["--mode", "accept-edits"]) && ww.args.contains(&"--sandbox".to_string())
        );
        let full = AgyCli.plan(&p, &request(Tier::FullAccess)).unwrap();
        assert!(full.args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(full.args.windows(2).any(|w| w == ["--mode", "accept-edits"]));
        assert!(ro.stdin.is_none(), "stdin must stay closed for agy");
        let mut req = request(Tier::ReadOnly);
        req.effort = Effort::XHigh;
        assert!(AgyCli.plan(&p, &req).unwrap().args.windows(2).any(|w| w == ["--effort", "xhigh"]));
        req.effort = Effort::Off;
        assert!(AgyCli.plan(&p, &req).unwrap_err().0.contains("accepted"));
    }

    #[test]
    fn parses_stream_and_detects_soft_denials() {
        let sink = Memory::default();
        let mut s = State::default();
        for line in [
            r#"{"event":"init","conversation_id":"c-1","init":{"cwd":"/w","tools":["run_command"],"permission_mode":"request-review"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"npm test"},"error":{"type":"permission_denied","message":"command was denied"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hel"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"lo"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"agent_response"}}"#,
            r#"{"event":"result","result":{"conversation_id":"c-1","status":"SUCCESS","response":"Hello\n","num_turns":1,"usage":{"input_tokens":10,"output_tokens":2,"thinking_tokens":1,"cache_read_tokens":0,"total_tokens":13}}}"#,
        ] {
            parse_line(&mut s, &sink, line);
        }
        assert!(s.end_turn(&sink, false).denied.is_none(), "a turn with an answer is not a stopped turn");
        assert_eq!(s.c.session.as_deref(), Some("c-1"));
        assert_eq!(s.c.denied.len(), 1);
        assert_eq!(s.c.session_usage.total_tokens, Some(13));
        let out = s.c.outcome(&sink, ended(0), &request(Tier::WorkspaceWrite), true, "");
        assert_eq!(out.final_message.as_deref(), Some("Hello"));
        assert_eq!(out.denied_actions.len(), 1);
    }

    #[test]
    fn an_error_status_fails_the_run() {
        let sink = Memory::default();
        let mut s = State::default();
        parse_line(
            &mut s,
            &sink,
            r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"invalid model selection"}}"#,
        );
        let out = s.c.outcome(&sink, ended(1), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::AGENT_ERROR));
        assert!(out.detail.unwrap().contains("invalid model"));
    }

    /// Lines `agy` 1.5.25 printed on the maintainer's Mac for a workspace-write job (paths shortened).
    const STOPPED_TURN: &[&str] = &[
        r#"{"event":"init","conversation_id":"47d6","init":{"model":"gemini-4-neon-xhigh","cwd":"/w","tools":["read_file","run_command"],"permission_mode":"request-review"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"47d6","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"47d6","step_index":1,"state":"DONE","step_type":"agent_response","duration_seconds":11.4,"usage":{"input_tokens":12509,"output_tokens":851,"thinking_tokens":499,"cache_read_tokens":0,"total_tokens":13360}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"47d6","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/src/Publisher.java"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"47d6","step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","duration_seconds":2.1,"tool_info":{"name":"read_file","parameters":{"Path":"/w/src/Publisher.java"},"output":"480 lines, 23938 bytes"}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"47d6","step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"find src/test -type f -name '*.java'"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"47d6","step_index":3,"state":"ERROR","step_type":"tool","tool_name":"run_command","duration_seconds":0.4,"tool_info":{"name":"run_command","parameters":{"CommandLine":"find src/test -type f -name '*.java'"},"error":{"type":"TOOL_ERROR","message":"permission check failed for command \"find src/test -type f -name '*.java'\": user denied permission to run command:\nfind src/test -type f -name '*.java'\nDo not attempt to circumvent this denial by rephrasing the command, using alternative tools/scripts (e.g. python, sh, curl), or accessing the same target resource. Proceed without performing this action."}}}}"#,
        r#"{"event":"result","result":{"conversation_id":"47d6","status":"SUCCESS","response":"","duration_seconds":11.5,"num_turns":1,"usage":{"input_tokens":12509,"output_tokens":851,"thinking_tokens":499,"cache_read_tokens":0,"total_tokens":13360},"denied_actions":[{"action":"command","display_name":"Bash"}]}}"#,
    ];
    const STOP_NOTICE: &str = "jetski: no output produced — a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied. Add an allow-rule under permissions.allow in settings.json (e.g. command(<target>)). Alternatively, re-run with --dangerously-skip-permissions to auto-approve all tools.";

    fn tool_statuses(sink: &Memory, id: &str) -> Vec<String> {
        sink.events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::to_value(e).unwrap())
            .filter(|v| v["type"] == "tool.call" && v["id"] == id)
            .map(|v| v["status"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    #[test]
    fn a_turn_that_ends_at_a_denied_command_is_recognised() {
        let sink = Memory::default();
        let mut s = State::default();
        for line in STOPPED_TURN {
            parse_line(&mut s, &sink, line);
        }
        assert!(common::looks_like_denial(STOP_NOTICE));
        s.turn.notices.push(STOP_NOTICE.into());
        let stopped = s.end_turn(&sink, false).denied.expect("the turn stopped at a denial");
        assert_eq!(stopped, ["run_command: find src/test -type f -name '*.java'"]);
        // One denial, from the step: neither the result's list nor the stderr notice adds another.
        assert_eq!(s.c.denied.len(), 1, "{:?}", s.c.denied);
        assert_eq!(s.c.denied[0].kind, "execute");
        assert!(s.c.denied[0].detail.starts_with("permission check failed"), "{}", s.c.denied[0].detail);
        assert_eq!(tool_statuses(&sink, "step3"), ["in_progress", "failed"]);
        assert_eq!(tool_statuses(&sink, "step2"), ["in_progress", "completed"]);
        let titles: Vec<String> = sink
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| serde_json::to_value(e).unwrap())
            .filter_map(|v| v["title"].as_str().map(String::from))
            .collect();
        assert!(titles.contains(&"read_file: /w/src/Publisher.java".to_string()), "{titles:?}");
        assert_eq!(s.c.session.as_deref(), Some("47d6"));
        assert_eq!(s.c.session_usage.total_tokens, Some(13360));
    }

    #[test]
    fn a_stop_is_seen_from_the_result_or_the_notice_alone() {
        // Only the result record's list.
        let sink = Memory::default();
        let mut s = State::default();
        parse_line(
            &mut s,
            &sink,
            r#"{"event":"result","result":{"conversation_id":"c-2","status":"SUCCESS","response":"","denied_actions":[{"action":"command","display_name":"Bash"}]}}"#,
        );
        assert_eq!(s.end_turn(&sink, false).denied.unwrap(), ["command (Bash)"]);
        assert_eq!(s.c.denied[0].kind, "execute");
        // Only the stderr notice, unless the tier skips denial notices.
        for (skip, stops) in [(false, true), (true, false)] {
            let mut s = State::default();
            parse_line(
                &mut s,
                &sink,
                r#"{"event":"result","result":{"conversation_id":"c-3","status":"SUCCESS","response":""}}"#,
            );
            s.turn.notices.push(STOP_NOTICE.into());
            assert_eq!(s.end_turn(&sink, skip).denied.is_some(), stops);
        }
        // A stderr line that merely mentions the sandbox does not make an empty answer a stop.
        let mut s = State::default();
        parse_line(
            &mut s,
            &sink,
            r#"{"event":"result","result":{"conversation_id":"c-6","status":"SUCCESS","response":""}}"#,
        );
        s.turn.notices.push("warning: terminal sandbox unavailable, falling back".into());
        assert!(s.end_turn(&sink, false).denied.is_none());
        // An empty answer with no denial is not a stop: it stays an empty_output failure.
        let mut s = State::default();
        parse_line(
            &mut s,
            &sink,
            r#"{"event":"result","result":{"conversation_id":"c-4","status":"SUCCESS","response":""}}"#,
        );
        assert!(s.end_turn(&sink, false).denied.is_none());
        let out = s.c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::EMPTY_OUTPUT));
    }

    fn arg_after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect()
    }

    #[test]
    fn runs_below_full_access_get_settings_and_extra_dirs() {
        let p = profile("agy-cli");
        for tier in [Tier::ReadOnly, Tier::WorkspaceWrite] {
            let mut req = request(tier);
            req.add_dirs = vec![PathBuf::from("/data/other"), PathBuf::from("/data/more")];
            let plan = AgyCli.plan(&p, &req).unwrap();
            let settings = req.scratch_dir.join(SETTINGS_FILE).display().to_string();
            assert_eq!(arg_after(&plan.args, "--settings"), [settings.as_str()]);
            assert_eq!(arg_after(&plan.args, "--add-dir"), ["/data/other", "/data/more"]);
            // The prompt is the request's: the note before it is the runner's.
            assert_eq!(arg_after(&plan.args, "-p"), [req.prompt.as_str()]);
        }
        let full = AgyCli.plan(&p, &request(Tier::FullAccess)).unwrap();
        assert!(arg_after(&full.args, "--settings").is_empty());
        let caps = AgyCli.capabilities(&p);
        assert!(caps.command_rules && caps.stops_at_approval && caps.extra_dirs);
    }

    #[test]
    fn run_settings_keep_the_users_own_and_add_the_allowed_commands() {
        let commands: Vec<String> = ["ls", "git status", "npm test"].iter().map(|c| c.to_string()).collect();
        let user = r#"{"model":"Gemini 4 Neon (XHigh)","trustedWorkspaces":["/w"],"permissions":{"allow":["command(make)","command(ls)"],"deny":["command(rm)"]}}"#;
        let ww = run_settings(Tier::WorkspaceWrite, &commands, Some(user));
        assert_eq!(ww["model"], "Gemini 4 Neon (XHigh)");
        assert_eq!(ww["trustedWorkspaces"], json!(["/w"]));
        assert_eq!(ww["permissions"]["deny"], json!(["command(rm)"]));
        let allow: Vec<&str> =
            ww["permissions"]["allow"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(&allow[..2], ["command(make)", "command(ls)"], "the user's rules come first, as they were");
        assert_eq!(allow.iter().filter(|r| **r == "command(ls)").count(), 1, "{allow:?}");
        assert!(allow.contains(&"command(git status)") && allow.contains(&"command(npm test)"), "{allow:?}");
        // No file, or one that is not an object: only Hufu's rules.
        for user in [None, Some("not json"), Some("[1]")] {
            let s = run_settings(Tier::ReadOnly, &commands, user);
            assert_eq!(s.as_object().unwrap().len(), 3, "{s}");
            assert_eq!(s["permissions"]["allow"].as_array().unwrap().len(), commands.len(), "{s}");
        }
    }

    #[test]
    fn the_tier_decides_what_agy_asks_for_not_the_users_settings() {
        let user = Some(r#"{"toolPermission":"always-proceed","allowNonWorkspaceAccess":true}"#);
        for (tier, wanted) in [(Tier::ReadOnly, "request-review"), (Tier::WorkspaceWrite, "proceed-in-sandbox")] {
            let s = run_settings(tier, &[], user);
            assert_eq!((&s["toolPermission"], &s["allowNonWorkspaceAccess"]), (&json!(wanted), &json!(false)));
        }
        // agy says which setting it runs with.
        let warned = |asked| {
            let sink = Memory::default();
            let mut s = State { asked, ..State::default() };
            parse_line(&mut s, &sink, r#"{"event":"init","init":{"permission_mode":"always-proceed"}}"#);
            sink.types().contains(&"warning".to_string())
        };
        assert!(warned(Some("request-review")));
        assert!(!warned(Some("always-proceed")) && !warned(None));
    }

    #[test]
    fn denials_say_what_they_refused_in_hufus_terms() {
        let msg = |kind: &str, target: &str| {
            format!("permission check failed for {kind} \"{target}\": user denied permission")
        };
        assert_eq!(refused(&msg("command", "git log -5")), Some(("execute", "git log -5".to_string())));
        assert_eq!(refused(&msg("unsandboxed", "npm ci")), Some(("execute", "npm ci".to_string())));
        assert_eq!(refused(&msg("read_file", "/data/other/a.md")), Some(("read", "/data/other/a.md".to_string())));
        assert_eq!(refused(&msg("list_dir", "/data/other")), Some(("read", "/data/other/".to_string())));
        assert_eq!(refused(&msg("write_file", "/w/a.md")).unwrap().0, "edit");
        assert_eq!(refused(&msg("execute_url", "https://x.example")).unwrap().0, "fetch");
        assert_eq!(refused(&msg("mcp", "server/tool")).unwrap().0, "other");
        assert!(refused("something else entirely").is_none());
        // The hint rides on the recorded denial, in the same words for every agent.
        let sink = Memory::default();
        let p = profile("agy-cli");
        let mut s = State {
            c: Collected::for_run(&request(Tier::WorkspaceWrite), AgyCli.capabilities(&p)),
            ..State::default()
        };
        for line in STOPPED_TURN {
            parse_line(&mut s, &sink, line);
        }
        assert_eq!(s.c.denied[0].allow.as_deref(), Some("`find` in the profile's `allow_execute`"));
        assert!(s.c.denied[0].detail.starts_with("permission check failed"), "{}", s.c.denied[0].detail);
    }

    /// Lines `agy` 1.5.30 printed on a real Mac for a read-only job that handed its work to a
    /// subagent and ended its turn (paths and prompts shortened).
    const SUBAGENT_TURN: &[&str] = &[
        r#"{"event":"init","conversation_id":"1da3","init":{"model":"gemini-4-neon-xhigh","cwd":"/w","tools":["read_file","run_command"],"permission_mode":"request-review"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"1da3","step_index":4,"state":"DONE","step_type":"subagent","tool_name":"invoke_subagent","subagent_info":{"subagents":[{"type_name":"research","role":"Local ETL Driver Researcher","initial_prompt":"严格只读任务"}]}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"1da3","step_index":7,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/docker-compose.yml"}}}}"#,
        r#"{"event":"result","result":{"conversation_id":"1da3","status":"SUCCESS","response":"已将本地目录的 JDBC 驱动线索只读检索委派给研究子代理，正在等待其返回结果。\n"}}"#,
    ];

    #[test]
    fn a_turn_that_ends_while_its_subagents_work_is_recognised() {
        let sink = Memory::default();
        let mut s = State::default();
        for line in SUBAGENT_TURN {
            parse_line(&mut s, &sink, line);
        }
        let end = s.end_turn(&sink, false);
        assert!(end.denied.is_none());
        assert_eq!(end.subagents.unwrap(), ["Local ETL Driver Researcher"]);
        assert_eq!(tool_statuses(&sink, "step4"), ["completed"]);
        // A full answer after a subagent is not a note, and a short answer without one is fine.
        let long = "x".repeat(SUBAGENT_NOTE_CHARS);
        for (lines, answer) in [(&SUBAGENT_TURN[..3], long.as_str()), (&SUBAGENT_TURN[2..3], "short")] {
            let mut s = State::default();
            for line in lines {
                parse_line(&mut s, &sink, line);
            }
            let result = json!({"event": "result", "result": {"conversation_id": "1da3", "status": "SUCCESS", "response": answer}});
            parse_line(&mut s, &sink, &result.to_string());
            assert!(s.end_turn(&sink, false).subagents.is_none(), "{answer}");
        }
    }

    #[test]
    fn usage_is_the_conversations_running_total() {
        // What agy 1.5.31 printed for a resumed conversation whose first run used 14504 tokens.
        let line = r#"{"event":"result","result":{"conversation_id":"c-5","status":"SUCCESS","response":"ok\n","num_turns":2,"usage":{"input_tokens":26282,"output_tokens":408,"thinking_tokens":220,"cache_read_tokens":9069,"total_tokens":26690}}}"#;
        let sink = Memory::default();
        let mut s = State::default();
        parse_line(&mut s, &sink, line);
        let out = s.c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.session_usage.unwrap().total_tokens, Some(26690));
        assert!(out.usage.is_none() && !sink.types().contains(&"usage".to_string()));
    }

    #[test]
    fn only_a_prompt_too_long_for_an_argument_is_streamed() {
        let mut req = request(Tier::ReadOnly);
        let plan = AgyCli.plan(&profile("agy-cli"), &req).unwrap();
        assert!(plan.args.contains(&req.prompt) && plan.stdin.is_none());
        req.prompt = "word ".repeat(60_000);
        let plan = AgyCli.plan(&profile("agy-cli"), &req).unwrap();
        assert!(plan.args.windows(2).any(|w| w == ["--input-format", "stream-json"]));
        assert!(!plan.args.contains(&"-p".to_string()), "agy would take the next option as the prompt");
        assert!(plan.args.iter().all(|a| a.len() < 1000));
        let line: Value = serde_json::from_str(plan.stdin.unwrap().trim()).unwrap();
        assert_eq!(line["message"]["content"], req.prompt.as_str());
    }

    #[test]
    fn usage_is_read_per_model_group() {
        let doc = |a: f64, b: f64| {
            let bucket = |left: f64| {
                serde_json::json!([{"id": "x", "window": "5h", "remaining_fraction": left, "reset_time": "2099-01-01T00:00:00Z"},
                {"id": "y", "window": "weekly", "remaining_fraction": 0.5, "reset_time": {"seconds": 0}}])
            };
            serde_json::json!({"command": {"data": {"groups": [{"display_name": "Gemini", "buckets": bucket(a)}, {"display_name": "Claude", "buckets": bucket(b)}]}}}).to_string()
        };
        let q = parse_quota(&doc(0.0, 0.25), "x".into()).unwrap();
        assert_eq!((q.windows.len(), q.windows[2].used_percent, q.windows[1].resets_at.clone()), (4, Some(75.0), None));
        assert!(!q.exhausted, "one group of models still serves");
        assert!(parse_quota(&doc(0.0, 0.0), "x".into()).unwrap().exhausted);
        assert!(parse_quota("unknown command", "x".into()).is_err());
    }

    #[test]
    fn usage_is_read_as_agy_prints_it() {
        // What agy 1.6.4 printed on a real Mac, without the descriptions.
        let said = r#"{"conversation_id":"","status":"SUCCESS","response":"...","num_turns":0,"command":{"name":"usage","data":{"description":"...","groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.9248769879341125,"reset_time":"2099-12-24T13:06:12Z"},
                {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.9930869340896606,"reset_time":"2099-12-24T07:01:26Z"}]},
            {"name":"Claude and GPT models","buckets":[
                {"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1},
                {"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1}]}]}}}"#;
        let q = parse_quota(said, "x".into()).unwrap();
        let read: Vec<_> = q
            .windows
            .iter()
            .map(|w| {
                (w.group.as_deref().unwrap(), w.name.as_str(), w.used_percent.unwrap().round(), w.resets_at.is_some())
            })
            .collect();
        assert_eq!(
            read,
            [
                ("Gemini Models", "weekly", 8.0, true),
                ("Gemini Models", "5h", 1.0, true),
                ("Claude and GPT models", "weekly", 0.0, false),
                ("Claude and GPT models", "5h", 0.0, false),
            ]
        );
        assert!(!q.exhausted);
    }
}
