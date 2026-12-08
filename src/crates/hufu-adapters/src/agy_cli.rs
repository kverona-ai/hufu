//! Antigravity CLI (`agy -p --output-format stream-json`).
//!
//! `agy` has no working-directory flag. Actions that need approval are soft-denied in headless
//! mode and the process exits 0, so denial detection is mandatory. A soft-denial also ends the
//! turn (seen with 1.5.25 on the maintainer's Mac, and reported for 1.4.12): the result says
//! `SUCCESS` with an empty `response` and lists the action under `denied_actions`, and stderr says
//! "no output produced". The adapter then resumes the conversation with the same flags and tells
//! the agent to go on without that action, as a person would by hand. Every tier names its
//! execution mode, because the mode a run gets without `--mode` depends on the user's settings and
//! on the CLI version (`agentMode` defaults to `auto` where that is available since v1.5.7).
//! `agy acp` is driven by the generic ACP adapter instead.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Effort, EventBody, EventSink, LaunchPlan, ModelList, ProbeResult,
    Profile, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, Usage,
};
use serde_json::Value;

use crate::common::{self, Collected};

const DEFAULT: &[&str] = &["agy"];
const INSTALL: &str = "install Antigravity CLI: `curl -fsSL https://antigravity.google/cli/install.sh | bash`, then run `agy` once interactively to sign in";
// `--settings` takes per-run settings, including `permissions.allow` and `agentMode`.
const FORBIDDEN: &[&str] = &["--dangerously-skip-permissions", "--sandbox", "--mode", "--add-dir", "--settings"];

/// How many times one job resumes a turn that agy ended at a denied action.
const MAX_CONTINUES: u32 = 3;

pub struct AgyCli;

/// What the adapter gathers across all turns of one job.
#[derive(Default)]
struct State {
    c: Collected,
    usage: Usage,
    turn: Turn,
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
}

impl State {
    /// Closes the turn: records the denials the stream did not already show step by step, and
    /// adds the turn's usage to the job's. Returns the actions the turn stopped at, when agy ended
    /// it at a denial without an answer.
    fn end_turn(&mut self, sink: &dyn EventSink, skip_notices: bool) -> Option<Vec<String>> {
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
        self.c.usage = self.usage.clone();
        // A notice alone ends a turn only when it is agy's own "no output produced" line, so that
        // an unrelated stderr line that mentions the sandbox cannot turn an empty answer into a
        // resumption.
        let notice_stops =
            !skip_notices && turn.notices.iter().any(|n| n.contains("no output produced") || n.contains("auto-denied"));
        let cause = !turn.step_denials.is_empty() || !turn.result_denials.is_empty() || notice_stops;
        let stopped = turn.empty_success && self.c.error.is_none() && cause;
        stopped.then_some(denied)
    }
}

/// The follow-up prompt for a turn that agy ended at a denied action.
fn continue_prompt(denied: &[String]) -> String {
    let what = if denied.is_empty() { "an action".to_string() } else { denied.join("; ") };
    format!(
        "Your last turn ended because an action needed approval, and in this headless run nobody can give it, \
         so it was denied: {what}. Do not retry it or work around the denial. Continue the original task \
         with the tools you are allowed to use, say in your answer what you could not do, and finish with \
         your final answer in the language of the original task."
    )
}

impl Adapter for AgyCli {
    fn kind(&self) -> &'static str {
        "agy-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, _) = common::probe_cli(profile, DEFAULT, INSTALL);
        if probe.installed {
            probe.detail = Some(
                "login state cannot be read without running the agent; headless runs use the cached interactive login"
                    .into(),
            );
            probe.hint = Some("run `agy` once interactively if jobs fail with auth_required".into());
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
            provides: Vec::new(),
            notes: vec![
                "read-only uses `--mode plan --sandbox`; Hufu also checks afterwards that the workspace did not change".into(),
                "workspace-write uses `--mode accept-edits --sandbox`: workspace edits are applied, commands need an allow rule in agy's settings (`permissions.allow`) or are soft-denied".into(),
                format!("agy ends its turn at a soft-denied action without an answer; Hufu then resumes the conversation and tells it to go on without that action (at most {MAX_CONTINUES} times per job)"),
                "model slugs come from `agy models` (Gemini 4 Neon is the default); an unknown slug fails the run".into(),
                "effort selects a variant of the model: xhigh and max exist only for models that publish them (Gemini 4 Neon and Hydrogen have xhigh), and Orchestrator models take no effort; do not combine `--effort` with a slug that already names a level (`gemini-4-neon-high`)".into(),
            ],
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        a.extend(["-p".into(), req.prompt.clone(), "--output-format".into(), "stream-json".into()]);
        match req.permission {
            Tier::ReadOnly => a.extend(["--mode".into(), "plan".into(), "--sandbox".into()]),
            Tier::WorkspaceWrite => a.extend(["--mode".into(), "accept-edits".into(), "--sandbox".into()]),
            Tier::FullAccess => a.push("--dangerously-skip-permissions".into()),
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
        let mut s = State::default();
        let skip_denials = req.permission == Tier::FullAccess;
        let mut turn_req = req.clone();
        let mut continues = 0;
        loop {
            let plan = match self.plan(profile, &turn_req) {
                Ok(p) => p,
                Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
            };
            let ended = common::run_plan(profile, DEFAULT, &turn_req, &plan, sink, cancel, &mut |stream, line| {
                match stream {
                    RawStream::Stdout => parse_line(&mut s, sink, line),
                    RawStream::Stderr => {
                        // The soft-denial notice names the permission and how to allow it; its
                        // wording is not documented, so any line that reads like a denial counts.
                        if common::looks_like_denial(line) {
                            s.turn.notices.push(line.trim().to_string());
                        }
                    }
                }
            });
            let saw_result = s.turn.saw_result;
            let stopped = s.end_turn(sink, skip_denials);
            let clean_exit = ended.exit_code == Some(0) && !ended.cancelled && ended.spawn_error.is_none();
            if let Some(denied) = stopped.filter(|_| clean_exit) {
                let session = s.c.session.clone();
                match session {
                    Some(id) if continues < MAX_CONTINUES && !cancel.is_cancelled() => {
                        continues += 1;
                        sink.emit(EventBody::warning(format!(
                            "agy ended its turn without an answer at a denied action ({}); Hufu resumes conversation {id} and tells it to go on without it ({continues}/{MAX_CONTINUES})",
                            denied.join("; ")
                        )));
                        turn_req.prompt = continue_prompt(&denied);
                        turn_req.resume_session = Some(id);
                        continue;
                    }
                    _ => {
                        let mut out = s.c.outcome(sink, ended, req, true, "run `agy` once interactively to sign in");
                        out.status = hufu_contract::RunStatus::Failed;
                        out.reason = Some(hufu_contract::reason::PERMISSION_DENIED.to_string());
                        out.detail = Some(format!(
                            "agy ended its turn without an answer because an action needed approval ({}){}. Allow it in agy's settings (`permissions.allow` in ~/.gemini/antigravity-cli/settings.json), run the task at full-access, or resume the conversation",
                            denied.join("; "),
                            if continues > 0 {
                                format!(", also after {continues} resumption(s)")
                            } else {
                                String::new()
                            }
                        ));
                        return out;
                    }
                }
            }
            if !saw_result && ended.exit_code == Some(0) && s.c.final_message.is_none() && s.c.error.is_none() {
                sink.emit(EventBody::warning(
                    "agy printed no result. Some versions print nothing without a terminal (antigravity-cli issue #76)",
                ));
            }
            return s.c.outcome(sink, ended, req, true, "run `agy` once interactively to sign in");
        }
    }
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
                    let title = match params.get("CommandLine").or(file) {
                        Some(x) => format!("{name}: {}", common::title_of(x)),
                        None => name.to_string(),
                    };
                    let error = info.get("error").filter(|e| !e.is_null());
                    let status = match (done, error.is_some() || (done && state != "DONE")) {
                        (false, _) => "in_progress",
                        (true, true) => "failed",
                        (true, false) => "completed",
                    };
                    s.c.tool(sink, &format!("step{index}"), kind, &title, status);
                    if let Some(err) = error {
                        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
                        let text = format!("{} {message}", err.get("type").and_then(Value::as_str).unwrap_or(""));
                        if common::looks_like_denial(&text) {
                            // The message repeats the command and adds advice for the model; its
                            // first line says what was refused.
                            let detail = message.lines().next().unwrap_or("").trim();
                            let detail = if detail.is_empty() { text.trim() } else { detail };
                            s.c.deny(sink, &title, kind, detail);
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
                _ => {}
            }
        }
        "result" => {
            let Some(r) = v.get("result") else { return };
            s.turn.saw_result = true;
            if let Some(id) = r.get("conversation_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                s.c.session = Some(id.to_string());
            }
            if let Some(u) = r.get("usage") {
                s.usage.add(&Usage {
                    input_tokens: common::num(u, "input_tokens"),
                    output_tokens: common::num(u, "output_tokens"),
                    cached_input_tokens: common::num(u, "cache_read_tokens"),
                    reasoning_tokens: common::num(u, "thinking_tokens"),
                    total_tokens: common::num(u, "total_tokens"),
                    cost_usd: None,
                });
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
        assert!(s.end_turn(&sink, false).is_none(), "a turn with an answer is not a stopped turn");
        assert_eq!(s.c.session.as_deref(), Some("c-1"));
        assert_eq!(s.c.denied.len(), 1);
        assert_eq!(s.c.usage.total_tokens, Some(13));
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
        let stopped = s.end_turn(&sink, false).expect("the turn stopped at a denial");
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
        assert_eq!(s.c.usage.total_tokens, Some(13360));
        let prompt = continue_prompt(&stopped);
        assert!(prompt.contains("find src/test") && prompt.contains("Do not retry"), "{prompt}");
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
        assert_eq!(s.end_turn(&sink, false).unwrap(), ["command (Bash)"]);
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
            assert_eq!(s.end_turn(&sink, skip).is_some(), stops);
        }
        // A stderr line that merely mentions the sandbox does not make an empty answer a stop.
        let mut s = State::default();
        parse_line(
            &mut s,
            &sink,
            r#"{"event":"result","result":{"conversation_id":"c-6","status":"SUCCESS","response":""}}"#,
        );
        s.turn.notices.push("warning: terminal sandbox unavailable, falling back".into());
        assert!(s.end_turn(&sink, false).is_none());
        // An empty answer with no denial is not a stop: it stays an empty_output failure.
        let mut s = State::default();
        parse_line(
            &mut s,
            &sink,
            r#"{"event":"result","result":{"conversation_id":"c-4","status":"SUCCESS","response":""}}"#,
        );
        assert!(s.end_turn(&sink, false).is_none());
        let out = s.c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::EMPTY_OUTPUT));
    }

    #[test]
    fn usage_adds_up_over_resumed_turns() {
        let sink = Memory::default();
        let mut s = State::default();
        for _ in 0..2 {
            parse_line(
                &mut s,
                &sink,
                r#"{"event":"result","result":{"conversation_id":"c-5","status":"SUCCESS","response":"","usage":{"input_tokens":10,"output_tokens":2,"total_tokens":12}}}"#,
            );
            s.end_turn(&sink, false);
        }
        assert_eq!(s.c.usage.input_tokens, Some(20));
        assert_eq!(s.c.usage.total_tokens, Some(24));
    }
}
