//! Claude Code (`claude -p --output-format stream-json`), so that Claude Code can be an executor
//! under another advisor.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use hufu_contract::proc::{self, Step, Streamed};
use hufu_contract::{
    Adapter, AdapterError, Answer, CancelToken, Capabilities, Delivery, Effort, EventBody, EventSink, LaunchPlan,
    Mailbox, ModelInfo, ModelList, Note, ProbeResult, Profile, Question, Quota, QuotaWindow, RawStream, RunOutcome,
    RunRequest, StructuredOutput, Tier, Usage, image, mailbox, time,
};
use serde_json::{Value, json};

use crate::common::{self, Collected};
use crate::own_rules::{self, Settings};

const DEFAULT: &[&str] = &["claude"];
const MODEL_PAGE: &str = "https://code.claude.com/docs/en/model-config";
/// Claude Code's model aliases and current model ids, with their default effort, from the model
/// configuration page as of 2026-12-24. Claude Code has no command that lists models.
const MODELS: &[(&str, &str, Option<&str>)] = &[
    (
        "default",
        "the account's default model (Opus 5.6 on most plans and providers, Opus 5.5 on Enterprise, Sonnet 5.6 on Microsoft Foundry)",
        None,
    ),
    ("best", "the same model as `opus`", Some("medium")),
    ("fable", "Fable 5.2, unless ANTHROPIC_DEFAULT_FABLE_MODEL says otherwise; needs Fable access", Some("medium")),
    ("opus", "Opus 5.6 on the Anthropic API", Some("medium")),
    ("sonnet", "Sonnet 5.6 on the Anthropic API", Some("medium")),
    ("haiku", "Haiku 5.5 on the Anthropic API", Some("medium")),
    ("opus[1m]", "`opus` with a one-million-token context", Some("medium")),
    ("sonnet[1m]", "`sonnet` with a one-million-token context", Some("medium")),
    ("opusplan", "`opus` while planning, `sonnet` while carrying out the plan", None),
    ("claude-fable-5-2", "Fable 5.2", Some("medium")),
    ("claude-fable-5-1", "Fable 5.1", Some("high")),
    ("claude-opus-5-6", "Opus 5.6", Some("medium")),
    ("claude-sonnet-5-6", "Sonnet 5.6", Some("medium")),
    ("claude-opus-5-5", "Opus 5.5", Some("medium")),
    ("claude-sonnet-5-5", "Sonnet 5.5", Some("medium")),
    ("claude-haiku-5-5", "Haiku 5.5", Some("medium")),
];
const INSTALL: &str = "install Claude Code: `curl -fsSL https://claude.ai/install.sh | bash` or `npm install -g @anthropic-ai/claude-code`, then run `claude` once to sign in";
const FORBIDDEN: &[&str] = &[
    "--permission-mode",
    "--dangerously-skip-permissions",
    "--allow-dangerously-skip-permissions",
    "--allowedTools",
    "--allowed-tools",
    "--add-dir",
    "--permission-prompt-tool",
    "--permission-prompts",
    "--settings",
];

/// Plan mode may let a classifier approve shell commands where the account has auto mode; a
/// read-only run must not depend on its verdict.
const PLAN_SETTINGS: &str = r#"{"useAutoModeDuringPlan":false}"#;

/// Claude Code's settings file, in its configuration directory.
const SETTINGS: &str = "settings.json";

pub struct ClaudeCli;

impl Adapter for ClaudeCli {
    fn kind(&self) -> &'static str {
        "claude-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("CLAUDE_CONFIG_DIR")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL).0
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, program) = common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL);
        if let Some(program) = program {
            if let Some(out) = program.ask(&["auth", "status"], std::time::Duration::from_secs(15)) {
                match out.code {
                    Some(0) => probe.authenticated = Some(true),
                    Some(1) => {
                        probe.authenticated = Some(false);
                        probe.hint = Some(LOGIN.into());
                    }
                    _ => {}
                }
            }
            let settings = Settings::of(profile, "CLAUDE_CONFIG_DIR", ".claude");
            let wide = own_rules::from_json(&settings.read(SETTINGS), "/permissions/allow");
            let scope = "Claude Code's headless runs as well as interactive ones";
            probe.warnings.extend(common::grants_warning(&wide, &settings.shown(SETTINGS), scope));
        }
        probe
    }

    fn capabilities(&self, profile: &Profile) -> Capabilities {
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
            live_input: profile.wants_live_input(),
            resume_after_stop: true,
            extra_dirs: true,
            command_rules: true,
            stops_at_approval: false,
            sandboxed_commands: false,
            images: true,
            fork: true,
            own_mcp_off: true,
            asks: profile.wants_live_input(),
            reports_quota: false,
            provides: Vec::new(),
            notes: vec![
                "messages sent with `hufu send` go to the running Claude Code process as streamed input (`--input-format stream-json`): a steer message reaches Claude when its current tool calls finish, an interrupt stops the turn the way Esc does, and the session goes on in the same process".into(),
                "read-only is plan mode; workspace-write is acceptEdits (file edits allowed, other tools need Claude Code's own allow rules; since 2.1.340 `mv` is one of them); every tier passes `--permission-prompts none`, which needs Claude Code 2.1.259 or later".into(),
                "below full-access the run's allowed commands (Hufu's read-only commands, and at workspace-write the profile's `allow_execute`) become `--allowedTools` rules: `Bash(ls)` and `Bash(ls *)` for `ls`; a refused call does not end the turn".into(),
                "models: an alias (best, fable, opus, sonnet, haiku, opus[1m], sonnet[1m], opusplan) or a full id such as claude-opus-5-6 or claude-fable-5-2".into(),
                "a model without a level falls back to the highest level it has below it (Opus 4.6 and Sonnet 4.6 have no xhigh); `native:ultracode` is xhigh with ultracode on".into(),
            ],
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        a.extend(["-p".into(), "--output-format".into(), "stream-json".into(), "--verbose".into()]);
        // With a mailbox the prompt goes in as the first streamed user message, and stdin stays
        // open for the requester's messages.
        if streamed(req) {
            a.extend(["--input-format".into(), "stream-json".into()]);
        }
        // `--add-dir` takes several values; the tier's option right after it ends the list.
        for dir in &req.add_dirs {
            a.extend(["--add-dir".into(), dir.display().to_string()]);
        }
        // The run's allowed commands as Bash rules: `Bash(ls)` is the bare command, `Bash(ls *)` the
        // command with arguments (the space keeps `lsof` out). Claude Code checks each part of a
        // compound command on its own. One value: 2.1.333 refused some lists given as several.
        if !req.allowed_commands.is_empty() {
            let rules: Vec<String> = req.allowed_commands.iter().map(|c| format!("Bash({c}),Bash({c} *)")).collect();
            a.extend(["--allowedTools".into(), rules.join(",")]);
        }
        // `--permission-prompts none` (Claude Code 2.1.259 and later): nobody answers a prompt in
        // print mode, so anything that would ask is denied at once, and the mode decides the rest.
        // At full-access it takes away the tools that ask a person.
        // With a requester who answers, the questions come over the streamed connection instead, as
        // they do for Claude Code's own SDK.
        if asks(req) {
            a.extend(["--permission-prompt-tool".into(), "stdio".into()]);
        } else {
            a.extend(["--permission-prompts".into(), "none".into()]);
        }
        match req.permission {
            Tier::ReadOnly => a.extend(["--permission-mode", "plan", "--settings", PLAN_SETTINGS].map(String::from)),
            Tier::WorkspaceWrite => a.extend(["--permission-mode", "acceptEdits"].map(String::from)),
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
                    "Claude Code has no `off` effort level; accepted: default, low, medium, high, xhigh, max, native:<value>"
                        .into(),
                ));
            }
        }
        if let Some(session) = &req.resume_session {
            a.extend(["--resume".into(), session.clone()]);
            if req.fork {
                a.push("--fork-session".into());
            }
        }
        if let Some(schema) = &req.output_schema {
            a.extend(["--json-schema".into(), schema.to_string()]);
        }
        if !req.own_mcp {
            a.push("--strict-mcp-config".into());
        }
        if !req.mcp_servers.is_empty() || !req.own_mcp {
            let mut servers = serde_json::Map::new();
            for s in &req.mcp_servers {
                servers.insert(s.name.clone(), json!({"command": s.command, "args": s.args, "env": s.env}));
            }
            a.extend(["--mcp-config".into(), json!({"mcpServers": servers}).to_string()]);
        }
        a.extend(profile.args.iter().cloned());
        plan.stdin = match (&req.mailbox, streamed(req)) {
            (Some(_), _) => None,
            (None, true) => {
                let content = first_message(req).map_err(AdapterError)?;
                Some(format!("{}\n", user_line(content, &time::new_uuid())))
            }
            (None, false) => Some(req.prompt.clone()),
        };
        Ok(plan)
    }

    /// Claude Code cannot list models, so this is Hufu's copy of its model configuration page.
    fn models(
        &self,
        _profile: &Profile,
        _env: &BTreeMap<String, String>,
        _cwd: &Path,
    ) -> Result<ModelList, AdapterError> {
        let efforts: Vec<String> = Effort::LOW_TO_MAX.iter().map(|e| e.to_string()).collect();
        Ok(ModelList {
            source: "documentation".into(),
            from: format!("{MODEL_PAGE} (checked 2026-12-24)"),
            models: MODELS
                .iter()
                .map(|(id, about, effort)| ModelInfo {
                    id: id.to_string(),
                    description: Some(about.to_string()),
                    default_effort: effort.map(str::to_string),
                    default: *id == "default",
                    ..ModelInfo::default()
                })
                .collect(),
            efforts,
            notes: vec![
                "Claude Code has no command that lists models; newer models may exist, see the page above".into(),
                "on cloud platforms `haiku` resolves to an older model, and in some regions `sonnet` does".into(),
                "Opus 4.6 and Sonnet 4.6 have no xhigh; a missing level falls back to the next lower one".into(),
            ],
        })
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        let mut c = Collected::for_run(req, self.capabilities(profile));
        let ended = match &req.mailbox {
            Some(mailbox) => run_live(profile, req, &plan, sink, cancel, mailbox, &mut c),
            None => common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |stream, line| {
                if stream == RawStream::Stdout {
                    parse_line(&mut c, sink, line);
                }
            }),
        };
        c.outcome(sink, ended, req, true, LOGIN)
    }
}

const LOGIN: &str = "run `claude` and sign in with /login, or pass CLAUDE_CODE_OAUTH_TOKEN (from `claude setup-token`) or ANTHROPIC_API_KEY through the profile's `env`";

/// Whether the prompt goes in as a streamed message: for messages from the requester, and because
/// that is how Claude Code takes images.
fn streamed(req: &RunRequest) -> bool {
    req.mailbox.is_some() || !req.images.is_empty()
}

/// Whether approval questions go to the requester. They need the connection that stays open.
fn asks(req: &RunRequest) -> bool {
    req.approver.is_some() && req.mailbox.is_some() && req.permission != Tier::FullAccess
}

/// The content of the first message: the prompt, and its images as base64 blocks.
fn first_message(req: &RunRequest) -> Result<Value, String> {
    if req.images.is_empty() {
        return Ok(json!(req.prompt));
    }
    let mut blocks = Vec::new();
    for path in &req.images {
        let (media, data) = image::encoded(path)?;
        blocks.push(json!({"type": "image", "source": {"type": "base64", "media_type": media, "data": data}}));
    }
    blocks.push(json!({"type": "text", "text": req.prompt}));
    Ok(json!(blocks))
}

/// Answers a `can_use_tool` request: Claude Code asks about a call its permission mode does not
/// allow, and waits.
fn answer(c: &mut Collected, req: &RunRequest, sink: &dyn EventSink, request: &Value) -> Value {
    let text = |key: &str| request.get(key).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
    let name = text("tool_name").unwrap_or("tool");
    let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
    let said = match name {
        "ExitPlanMode" => Answer::Deny("This run only plans: give the plan as your answer.".into()),
        // Questions with answers to choose from are not a yes or no.
        "AskUserQuestion" => Answer::Deny("Nobody can answer questions during this run: decide yourself.".into()),
        _ => {
            c.flush(sink);
            let target = TARGETS.iter().chain(&["url"]).find_map(|k| input.get(k).and_then(Value::as_str));
            let question = Question {
                tool: name.to_string(),
                kind: common::tool_kind(name).to_string(),
                detail: target.map(str::to_string).unwrap_or_else(|| common::title_of(&input)),
                why: text("decision_reason").unwrap_or("the job's tier does not cover it").to_string(),
            };
            common::ask(req, sink, &question)
                .unwrap_or_else(|| Answer::Deny("This run's permission tier does not allow it.".into()))
        }
    };
    match said {
        Answer::Allow => json!({"behavior": "allow", "updatedInput": input}),
        Answer::Deny(why) => json!({"behavior": "deny", "message": format!("{why} Go on without it.")}),
    }
}

/// One user message on Claude Code's streamed input. The uuid comes back in the
/// `user_message_uuids` of the result that answered it.
fn user_line(content: Value, uuid: &str) -> String {
    json!({
        "type": "user",
        "uuid": uuid,
        // What the Agent SDK sends; Claude Code keeps its own session id.
        "session_id": "default",
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": content},
    })
    .to_string()
}

/// A message sent to Claude Code that no result has answered yet.
struct Sent {
    uuid: String,
    /// The requester's messages it carries (none for the task itself).
    notes: Vec<String>,
}

/// Runs Claude Code with streamed input, the way its own SDK does, and hands it the requester's
/// messages as they come: steer and interrupt messages at once (Claude Code reads them when its
/// current tool calls finish), an interrupt after stopping the turn like Esc, queued ones when
/// the turn ends. When a turn ends with nothing waiting, stdin closes and Claude Code exits.
fn run_live(
    profile: &Profile,
    req: &RunRequest,
    plan: &LaunchPlan,
    sink: &dyn EventSink,
    cancel: &CancelToken,
    mailbox: &Mailbox,
    c: &mut Collected,
) -> proc::StreamResult {
    let cmd = match common::command_from_plan(profile, DEFAULT, req, plan) {
        Ok(cmd) => cmd,
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    };
    let first = time::new_uuid();
    let content = match first_message(req) {
        Ok(content) => content,
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    };
    let mut p = match Streamed::spawn(cmd, Some(&format!("{}\n", user_line(content, &first))), true, sink) {
        Ok(p) => p,
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    };
    let mut outstanding = vec![Sent { uuid: first, notes: Vec::new() }];
    // The interrupt sent and not yet answered by the end of the turn.
    let mut interrupting: Option<(String, Instant)> = None;
    let mut interrupted = false;
    let mut input_open = true;
    let mut usage = Usage::default();
    loop {
        if cancel.is_cancelled() && !p.stop_requested() {
            p.request_stop();
        }
        match p.next(sink, Duration::from_millis(100)) {
            Step::Line(RawStream::Stdout, line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                match v.get("type").and_then(Value::as_str) {
                    Some("result") => {
                        usage.add(&result_usage(&v));
                        let ok = v.get("subtype").and_then(Value::as_str).unwrap_or("success") == "success"
                            && !v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        if interrupting.take().is_some() && !ok {
                            // The turn we stopped: not a failure, the session goes on.
                            interrupted = true;
                            if let Some(id) = v.get("session_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                                c.session = Some(id.to_string());
                            }
                            totals_and_denials(c, sink, &v);
                        } else {
                            if ok {
                                // A later turn that went well supersedes an earlier failure.
                                c.error = None;
                            }
                            parse_line(c, sink, &line);
                        }
                        match v.get("user_message_uuids").and_then(Value::as_array) {
                            Some(done) => {
                                outstanding.retain(|s| !done.iter().any(|d| d.as_str() == Some(s.uuid.as_str())))
                            }
                            // The report on a background task answers no message.
                            None if from_background(&v) => {}
                            None => outstanding.clear(),
                        }
                        // Claude Code answers what is still outstanding in a turn of its own
                        // (after an interrupt, together with the interrupting message).
                        if !outstanding.is_empty() && !interrupted {
                            let ids: Vec<String> = outstanding.iter().flat_map(|s| s.notes.clone()).collect();
                            if !ids.is_empty() {
                                sink.emit(EventBody::Turn { n: 0, resumed: true, messages: ids });
                            }
                        }
                    }
                    Some("control_request")
                        if v.pointer("/request/subtype").and_then(Value::as_str) == Some("can_use_tool") =>
                    {
                        let said = answer(c, req, sink, v.get("request").unwrap_or(&Value::Null));
                        let id = v.get("request_id").cloned().unwrap_or(Value::Null);
                        let reply = json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": said}});
                        let _ = p.send_line(&reply.to_string());
                    }
                    Some("control_response") => {
                        let answered = v.pointer("/response/request_id").and_then(Value::as_str);
                        let failed = v.pointer("/response/subtype").and_then(Value::as_str) == Some("error");
                        if failed && interrupting.as_ref().map(|(id, _)| Some(id.as_str())) == Some(answered) {
                            // It cannot stop this turn: stop the process, and the runner continues
                            // the session with the messages.
                            interrupting = None;
                            p.request_stop();
                        }
                    }
                    _ => parse_line(c, sink, &line),
                }
            }
            Step::Line(RawStream::Stderr, _) | Step::Idle => {}
            Step::Done => break,
        }
        if p.stop_requested() || !input_open {
            continue;
        }
        if let Some((_, at)) = &interrupting {
            if at.elapsed() >= proc::kill_grace() {
                // No end to the turn: the messages wait in the mailbox for the runner, which
                // continues the session in a new process.
                interrupting = None;
                p.request_stop();
            }
            continue;
        }
        if interrupted {
            // The stopped turn ended: everything waiting goes in now, led by the interrupt.
            interrupted = false;
            let notes = mailbox.take();
            if !notes.is_empty() {
                let mut ids: Vec<String> = outstanding.iter().flat_map(|s| s.notes.clone()).collect();
                ids.extend(notes.iter().map(|n| n.id.clone()));
                sink.emit(EventBody::Turn { n: 0, resumed: true, messages: ids });
                let text = mailbox::turn_prompt(&notes, false, true);
                if !send(&mut p, sink, mailbox, &mut outstanding, notes, text, "interrupt") {
                    input_open = false;
                }
            }
            continue;
        }
        if !outstanding.is_empty() {
            // At work: steer messages go in at once, an interrupt stops the turn first.
            match mailbox.most_urgent() {
                Some(Delivery::Interrupt) => {
                    let id = format!("hufu-{}", time::new_uuid());
                    let stop =
                        json!({"type": "control_request", "request_id": id, "request": {"subtype": "interrupt"}});
                    if p.send_line(&stop.to_string()).is_ok() {
                        interrupting = Some((id, Instant::now()));
                    } else {
                        input_open = false;
                    }
                }
                Some(Delivery::Steer) => {
                    let notes = mailbox.take_urgent();
                    let text = mailbox::prompt_of(&notes);
                    if !send(&mut p, sink, mailbox, &mut outstanding, notes, text, "steer") {
                        input_open = false;
                    }
                }
                _ => {}
            }
            continue;
        }
        // The turn ended and Claude Code waits for input.
        if c.error.is_some() {
            input_open = false;
            p.close_stdin();
            continue;
        }
        match mailbox.take_or_close() {
            Some(notes) => {
                sink.emit(EventBody::Turn {
                    n: 0,
                    resumed: true,
                    messages: notes.iter().map(|n| n.id.clone()).collect(),
                });
                let text = mailbox::prompt_of(&notes);
                if !send(&mut p, sink, mailbox, &mut outstanding, notes, text, "turn") {
                    input_open = false;
                }
            }
            None => {
                input_open = false;
                p.close_stdin();
            }
        }
    }
    let ended = p.finish(cancel);
    c.usage = usage;
    ended
}

/// Writes the requester's messages to Claude Code as one user message.
fn send(
    p: &mut Streamed,
    sink: &dyn EventSink,
    mailbox: &Mailbox,
    outstanding: &mut Vec<Sent>,
    notes: Vec<Note>,
    text: String,
    via: &str,
) -> bool {
    if notes.is_empty() {
        return true;
    }
    let uuid = time::new_uuid();
    if p.send_line(&user_line(json!(text), &uuid)).is_err() {
        // Claude Code is gone: the runner gets the messages back.
        mailbox.give_back(notes);
        return false;
    }
    for note in &notes {
        mailbox::delivered(sink, note, via);
    }
    outstanding.push(Sent { uuid, notes: notes.iter().map(|n| n.id.clone()).collect() });
    true
}

fn result_usage(v: &Value) -> Usage {
    let Some(u) = v.get("usage") else {
        return Usage::default();
    };
    Usage {
        input_tokens: common::num(u, "input_tokens"),
        output_tokens: common::num(u, "output_tokens"),
        cached_input_tokens: common::num(u, "cache_read_input_tokens"),
        reasoning_tokens: None,
        total_tokens: None,
        cost_usd: None,
    }
}

/// Reads the kind Claude Code gives an API error (`SDKAssistantMessageError`). Its texts change
/// with the plan, the provider and the release.
fn error_kind(c: &mut Collected, kind: &str) {
    c.auth_required = matches!(
        kind,
        "authentication_failed" | "oauth_org_not_allowed" | "account_on_hold" | "cloud_credential_error"
    );
    c.rate_limited = matches!(kind, "rate_limit" | "billing_error" | "overloaded");
}

/// Reads a `rate_limit_info`: `status` (`allowed`, `allowed_warning`, `rejected`), `rateLimitType`,
/// `utilization` (0 to 1) and `resetsAt` (seconds).
fn quota_of(info: &Value) -> Quota {
    let text = |key: &str| info.get(key).and_then(Value::as_str);
    let rejected = text("status") == Some("rejected");
    let resets_at = info.get("resetsAt").and_then(common::reset_time);
    let used = info.get("utilization").and_then(Value::as_f64).map(|u| u * 100.0);
    let kind = text("rateLimitType").unwrap_or("limit");
    // The limit of one model leaves the others.
    let group = kind.strip_prefix("seven_day_").map(str::to_string);
    let window = QuotaWindow {
        name: match kind {
            "five_hour" => "5h".into(),
            k if k.starts_with("seven_day") => "weekly".into(),
            other => other.to_string(),
        },
        group,
        used_percent: if rejected { Some(100.0) } else { used },
        resets_at: resets_at.clone(),
    };
    Quota {
        windows: vec![window],
        exhausted: rejected,
        resets_at: resets_at.filter(|_| rejected),
        from: "Claude Code, during a job".into(),
        ..Quota::default()
    }
}

/// Whether a result ends a turn Claude Code started itself because a background task finished.
fn from_background(result: &Value) -> bool {
    result.pointer("/origin/kind").and_then(Value::as_str) == Some("task-notification")
}

/// What a result says about the run as a whole: the session's cost, and the refused actions.
fn totals_and_denials(c: &mut Collected, sink: &dyn EventSink, result: &Value) {
    if let Some(cost) = result.get("total_cost_usd").and_then(Value::as_f64) {
        // Since 2.1.277 this counts what the session cost before this run too. A run that crashed
        // reports zero, whatever the session cost.
        if cost > 0.0 {
            c.session_usage.cost_usd = Some(cost);
        }
    }
    for denial in result.get("permission_denials").and_then(Value::as_array).into_iter().flatten() {
        refused(c, sink, denial, denial.get("tool_input").unwrap_or(&Value::Null));
    }
}

/// Where a tool call names its command, or its file or directory.
const TARGETS: &[&str] = &["command", "file_path", "notebook_path", "path"];

/// A tool call's input without what it writes.
fn named(input: &Value) -> Value {
    let keep = |(key, _): &(&String, &Value)| TARGETS.contains(&key.as_str()) || *key == "url";
    let kept = input.as_object().into_iter().flatten().filter(keep);
    Value::Object(kept.map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Records a refused call once: Claude Code reports it when it happens and again in the result.
fn refused(c: &mut Collected, sink: &dyn EventSink, report: &Value, input: &Value) {
    if let Some(id) = report.get("tool_use_id").and_then(Value::as_str) {
        if c.refused.iter().any(|r| r == id) {
            return;
        }
        c.refused.push(id.to_string());
    }
    let name = report.get("tool_name").and_then(Value::as_str).unwrap_or("tool");
    let kind = common::tool_kind(name);
    let target = TARGETS.iter().find_map(|k| input.get(k).and_then(Value::as_str)).unwrap_or_default();
    let allow = c.hint(kind, target);
    c.deny_with(sink, name, kind, &common::title_of(input), allow);
}

pub(crate) fn parse_line(c: &mut Collected, sink: &dyn EventSink, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if let Some(id) = v.get("session_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
        c.session = Some(id.to_string());
    }
    // Messages produced inside a subagent are progress, not the job's own answer.
    let nested = v.get("parent_tool_use_id").map(|p| !p.is_null()).unwrap_or(false);
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "assistant" => {
            if !nested {
                error_kind(c, v.get("error").and_then(Value::as_str).unwrap_or(""));
            }
            for block in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" if !nested => c.message(sink, block.get("text").and_then(Value::as_str).unwrap_or("")),
                    "thinking" => {
                        c.flush(sink);
                        sink.emit(EventBody::AgentThought {
                            text: block.get("thinking").and_then(Value::as_str).unwrap_or("").to_string(),
                        });
                    }
                    "tool_use" => {
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let input = block.get("input").cloned().unwrap_or(Value::Null);
                        let target = input
                            .get("file_path")
                            .or_else(|| input.get("command"))
                            .or_else(|| input.get("pattern"))
                            .or_else(|| input.get("url"))
                            .map(common::title_of);
                        let title = match target {
                            Some(t) if !t.is_empty() => format!("{name}: {t}"),
                            _ => name.to_string(),
                        };
                        let kind = common::tool_kind(name);
                        let id = block.get("id").and_then(Value::as_str).unwrap_or("tool");
                        c.calls.insert(id.to_string(), named(&input));
                        if kind == "edit"
                            && let Some(p) = input.get("file_path").and_then(Value::as_str)
                        {
                            c.touch(p);
                        }
                        c.tool(sink, id, kind, &title, "in_progress");
                    }
                    _ => {}
                }
            }
        }
        "user" => {
            for block in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                    let failed = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let id = block.get("tool_use_id").and_then(Value::as_str).unwrap_or("tool");
                    if failed {
                        let said = common::text_of(block.get("content").unwrap_or(&Value::Null));
                        c.tool_failed(sink, id, "other", "", &said);
                    } else {
                        c.tool(sink, id, "other", "", "completed");
                    }
                }
            }
        }
        "system" => match v.get("subtype").and_then(Value::as_str).unwrap_or("") {
            "api_retry" => error_kind(c, v.get("error").and_then(Value::as_str).unwrap_or("")),
            "init" => {
                for server in v.get("mcp_servers").and_then(Value::as_array).into_iter().flatten() {
                    let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                    if server.get("status").and_then(Value::as_str) == Some("failed")
                        && c.servers.iter().any(|s| s == name)
                    {
                        sink.emit(EventBody::warning(format!(
                            "Claude Code could not start the MCP server `{name}`; the run goes on without its tools"
                        )));
                    }
                }
            }
            "permission_denied" => {
                let id = v.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                let input = c.calls.get(id).cloned().unwrap_or(Value::Null);
                refused(c, sink, &v, &input);
            }
            "model_refusal_fallback" => {
                let model = |key| v.get(key).and_then(Value::as_str).unwrap_or("another model");
                sink.emit(EventBody::warning(format!(
                    "`{}` refused the request; Claude Code goes on with `{}`",
                    model("original_model"),
                    model("fallback_model")
                )));
            }
            _ => {}
        },
        // How much of the subscription's limits is used, one window at a time, when that changes.
        "rate_limit_event" => {
            if let Some(info) = v.get("rate_limit_info") {
                sink.emit(EventBody::Quota { quota: quota_of(info) });
            }
        }
        "result" => {
            if v.get("usage").is_some() {
                c.usage = result_usage(&v);
            }
            if let Some(out) = v.get("structured_output").filter(|x| !x.is_null()) {
                c.structured = Some(out.clone());
            }
            totals_and_denials(c, sink, &v);
            match v.get("api_error_status").and_then(Value::as_u64) {
                Some(401) => error_kind(c, "authentication_failed"),
                Some(429 | 529) => error_kind(c, "rate_limit"),
                _ => {}
            }
            let text = v.get("result").and_then(Value::as_str).unwrap_or("");
            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("success");
            if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) || subtype != "success" {
                // Only a turn the API ended has a `result`; the others list `errors`.
                let errors: Vec<&str> = v
                    .get("errors")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|e| !e.trim().is_empty())
                    .collect();
                let msg = match (text.is_empty(), errors.is_empty()) {
                    (false, _) => text.to_string(),
                    (true, false) => errors.join("\n"),
                    (true, true) => format!("Claude Code ended with `{subtype}`"),
                };
                c.fail(sink, &msg);
            } else {
                // What a background task's end adds comes after the answer, not in its place.
                let answer = match c.answer.take().filter(|first| from_background(&v) && first != text) {
                    Some(first) if !text.is_empty() => format!("{first}\n\n{text}"),
                    Some(first) => first,
                    None => text.to_string(),
                };
                c.set_final(sink, &answer);
                c.answer = Some(answer);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;
    use hufu_contract::McpServerSpec;

    #[test]
    fn tiers_effort_and_mcp_config() {
        let p = profile("claude-cli");
        let ro = ClaudeCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        assert!(ro.args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        let ww = ClaudeCli.plan(&p, &request(Tier::WorkspaceWrite)).unwrap();
        assert!(ww.args.windows(2).any(|w| w == ["--permission-mode", "acceptEdits"]));
        assert!(ww.args.windows(2).any(|w| w == ["--permission-prompts", "none"]));
        // Read-only does not leave commands to a classifier.
        assert!(ro.args.windows(2).any(|w| w == ["--settings", "{\"useAutoModeDuringPlan\":false}"]));
        assert!(!ww.args.contains(&"--settings".to_string()));
        // The run's allowed commands become Bash rules, and the tier's option ends the list.
        let mut req = request(Tier::WorkspaceWrite);
        req.allowed_commands = vec!["ls".into(), "npm test".into()];
        let ruled = ClaudeCli.plan(&p, &req).unwrap();
        let at = ruled.args.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(ruled.args[at + 1], "Bash(ls),Bash(ls *),Bash(npm test),Bash(npm test *)");
        assert!(ruled.args[at + 2].starts_with("--"), "{:?}", ruled.args);
        assert!(!ww.args.contains(&"--allowedTools".to_string()), "no commands, no rules");
        assert!(ClaudeCli.capabilities(&p).command_rules);
        let mut req = request(Tier::FullAccess);
        req.effort = Effort::Max;
        req.mcp_servers = vec![McpServerSpec {
            name: "hufu".into(),
            command: "hufu".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
        }];
        let full = ClaudeCli.plan(&p, &req).unwrap();
        assert!(full.args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(full.args.windows(2).any(|w| w == ["--permission-prompts", "none"]));
        assert!(full.args.windows(2).any(|w| w == ["--effort", "max"]));
        let cfg = &full.args[full.args.iter().position(|a| a == "--mcp-config").unwrap() + 1];
        assert_eq!(serde_json::from_str::<Value>(cfg).unwrap()["mcpServers"]["hufu"]["command"], "hufu");
        assert_eq!(full.stdin.as_deref(), Some("do the thing"));
        let mut req = request(Tier::ReadOnly);
        req.effort = Effort::XHigh;
        assert!(ClaudeCli.plan(&p, &req).unwrap().args.windows(2).any(|w| w == ["--effort", "xhigh"]));
        req.effort = Effort::Native("ultracode".into());
        assert!(ClaudeCli.plan(&p, &req).unwrap().args.windows(2).any(|w| w == ["--effort", "ultracode"]));
        // With a mailbox the prompt is streamed input, so stdin stays open for messages.
        req.mailbox = Some(hufu_contract::Mailbox::new());
        let live = ClaudeCli.plan(&p, &req).unwrap();
        assert!(live.args.windows(2).any(|w| w == ["--input-format", "stream-json"]));
        assert!(live.stdin.is_none());
        let line: Value = serde_json::from_str(&user_line(json!("hi"), "u-1")).unwrap();
        assert_eq!((line["type"].as_str(), line["uuid"].as_str()), (Some("user"), Some("u-1")));
        assert_eq!(line["message"]["content"], "hi");
        // A profile can turn streamed input off; messages then go by stopping and resuming.
        assert!(ClaudeCli.capabilities(&p).live_input);
        let mut one_shot = profile("claude-cli");
        one_shot.live_input = Some(false);
        assert!(!ClaudeCli.capabilities(&one_shot).live_input);
    }

    #[test]
    fn parses_stream_json_and_permission_denials() {
        let sink = Memory::default();
        let mut c = Collected::for_run(&request(Tier::WorkspaceWrite), ClaudeCli.capabilities(&profile("claude-cli")));
        for line in [
            r#"{"type":"system","subtype":"init","session_id":"sess-1","model":"m","tools":["Read"]}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Let me look."},{"type":"tool_use","id":"tu_1","name":"Edit","input":{"file_path":"src/a.rs"}}]},"parent_tool_use_id":null,"session_id":"sess-1"}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu_1","is_error":false}]},"session_id":"sess-1"}"#,
            // Since 2.1.333 stream-json carries `keep_alive` lines while background work finishes.
            r#"{"type":"keep_alive"}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Edited."}]},"session_id":"sess-1"}"#,
            r#"{"type":"keep_alive","session_id":"sess-1"}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Edited.","session_id":"sess-1","total_cost_usd":0.02,"usage":{"input_tokens":5,"output_tokens":7,"cache_read_input_tokens":3},"permission_denials":[{"tool_name":"Bash","tool_use_id":"tu_2","tool_input":{"command":"rm x"}}]}"#,
        ] {
            parse_line(&mut c, &sink, line);
        }
        assert_eq!(c.touched, ["src/a.rs"]);
        assert_eq!(c.denied.len(), 1);
        assert_eq!(c.denied[0].allow.as_deref(), Some("`rm` in the profile's `allow_execute`"));
        let out = c.outcome(&sink, ended(0), &request(Tier::WorkspaceWrite), true, "");
        assert_eq!(out.final_message.as_deref(), Some("Edited."));
        // The cost is the session's running total; the runner takes off what earlier runs cost.
        assert_eq!((out.usage.unwrap().cost_usd, out.session_usage.unwrap().cost_usd), (None, Some(0.02)));
        assert_eq!(out.session.unwrap().id, "sess-1");
    }

    fn outcome_of(lines: &[&str]) -> (RunOutcome, Vec<String>) {
        let sink = Memory::default();
        let req = request(Tier::WorkspaceWrite);
        let mut c = Collected::for_run(&req, ClaudeCli.capabilities(&profile("claude-cli")));
        c.servers = vec!["hufu".into()];
        lines.iter().for_each(|l| parse_line(&mut c, &sink, l));
        (c.outcome(&sink, ended(0), &req, true, "sign in"), sink.types())
    }

    #[test]
    fn a_used_up_account_is_rate_limited_and_a_lost_login_is_not() {
        use hufu_contract::reason::{AGENT_ERROR, AUTH_REQUIRED, RATE_LIMITED};
        let failed = |text: &str| {
            json!({"type": "result", "subtype": "success", "is_error": true, "result": text, "session_id": "s"})
                .to_string()
        };
        let said = |kind: &str, text: &str| {
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}, "parent_tool_use_id": null, "error": kind})
                .to_string()
        };
        let why =
            |lines: &[String]| outcome_of(&lines.iter().map(String::as_str).collect::<Vec<_>>()).0.reason.unwrap();
        // By the kind Claude Code names, whatever the text says.
        assert_eq!(why(&[said("rate_limit", "x"), failed("x")]), RATE_LIMITED);
        assert_eq!(why(&[said("billing_error", "x"), failed("x")]), RATE_LIMITED);
        assert_eq!(why(&[said("account_on_hold", "x"), failed("x")]), AUTH_REQUIRED);
        assert_eq!(why(&[said("invalid_request", "x"), failed("x")]), AGENT_ERROR);
        // A retry that worked does not explain a later failure.
        let retry = r#"{"type":"system","subtype":"api_retry","error":"rate_limit"}"#.to_string();
        assert_eq!(why(&[retry, said("", "Working."), failed("x")]), AGENT_ERROR);
        // By the documented texts.
        for (text, reason) in [
            ("You've hit your session limit · resets 3:45pm", RATE_LIMITED),
            ("You've hit your team's shared budget · ask your admin to raise it", RATE_LIMITED),
            ("Credit balance is too low", RATE_LIMITED),
            ("API Error: Request rejected (429) · this may be a temporary capacity issue", RATE_LIMITED),
            ("Failed to authenticate: OAuth session expired and could not be refreshed", AUTH_REQUIRED),
            ("OAuth token revoked · Please run /login", AUTH_REQUIRED),
            ("Please run /login · API Error: 401 Invalid authentication credentials", AUTH_REQUIRED),
        ] {
            assert_eq!(why(&[failed(text)]), reason, "{text}");
        }
        let limited = r#"{"type":"result","subtype":"success","is_error":true,"result":"x","api_error_status":429}"#;
        assert_eq!(outcome_of(&[limited]).0.reason.as_deref(), Some(RATE_LIMITED));
    }

    #[test]
    fn a_failed_run_says_why() {
        let (out, _) = outcome_of(&[
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found with session ID: x"],"total_cost_usd":0,"session_id":"s"}"#,
        ]);
        assert_eq!(out.detail.as_deref(), Some("No conversation found with session ID: x"));
        assert!(out.session_usage.is_none(), "a crashed run's zero is not what the session cost");
        let (out, _) = outcome_of(&[r#"{"type":"result","subtype":"error_max_turns","is_error":true,"errors":[]}"#]);
        assert_eq!(out.detail.as_deref(), Some("Claude Code ended with `error_max_turns`"));
    }

    #[test]
    fn a_background_task_adds_to_the_answer() {
        let first = r#"{"type":"result","subtype":"success","result":"The report."}"#;
        let more = r#"{"type":"result","subtype":"success","result":"The build passed.","origin":{"kind":"task-notification"}}"#;
        let quiet = r#"{"type":"result","subtype":"success","result":"","origin":{"kind":"task-notification"}}"#;
        let answer = |lines: &[&str]| outcome_of(lines).0.final_message.unwrap();
        assert_eq!(answer(&[first, more]), "The report.\n\nThe build passed.");
        assert_eq!(answer(&[first, quiet]), "The report.");
        // A turn of the task's own has the last word.
        assert_eq!(answer(&[first, r#"{"type":"result","subtype":"success","result":"Better."}"#]), "Better.");
    }

    #[test]
    fn what_claude_code_reports_on_the_way() {
        let (out, events) = outcome_of(&[
            r#"{"type":"system","subtype":"init","mcp_servers":[{"name":"own","status":"failed"},{"name":"hufu","status":"failed"}]}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"mv a b"}}]}}"#,
            r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash","tool_use_id":"t1","message":"no"}"#,
            r#"{"type":"system","subtype":"model_refusal_fallback","original_model":"a","fallback_model":"b"}"#,
            r#"{"type":"result","subtype":"success","result":"Done.","permission_denials":[{"tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"mv a b"}}]}"#,
        ]);
        assert_eq!(out.denied_actions.len(), 1, "{:?}", out.denied_actions);
        assert_eq!(out.denied_actions[0].allow.as_deref(), Some("`mv` in the profile's `allow_execute`"));
        let count = |kind: &str| events.iter().filter(|e| *e == kind).count();
        assert_eq!((count("warning"), count("permission.denied")), (2, 1), "{events:?}");
    }

    #[test]
    fn not_logged_in_is_auth_required() {
        let sink = Memory::default();
        let mut c = Collected::default();
        parse_line(
            &mut c,
            &sink,
            r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login","session_id":"s"}"#,
        );
        let out = c.outcome(&sink, ended(1), &request(Tier::ReadOnly), true, "sign in");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::AUTH_REQUIRED));
    }

    #[test]
    fn a_fork_own_servers_and_images_are_mapped() {
        let mut req = request(Tier::ReadOnly);
        req.resume_session = Some("s-1".into());
        req.fork = true;
        req.own_mcp = false;
        let plan = ClaudeCli.plan(&profile("claude-cli"), &req).unwrap();
        for flag in ["--fork-session", "--strict-mcp-config", "--mcp-config"] {
            assert!(plan.args.iter().any(|a| a == flag), "{flag}: {:?}", plan.args);
        }
        req.images = vec!["/nowhere/a.png".into()];
        assert!(ClaudeCli.plan(&profile("claude-cli"), &req).unwrap_err().0.contains("a.png"));
    }

    #[test]
    fn questions_come_over_the_connection_only_when_somebody_answers() {
        let mut req = request(Tier::ReadOnly);
        req.mailbox = Some(Mailbox::new());
        let has = |req: &RunRequest, flag: &str| {
            ClaudeCli.plan(&profile("claude-cli"), req).unwrap().args.windows(2).any(|w| w == [flag, "stdio"])
        };
        assert!(!has(&req, "--permission-prompt-tool"));
        req.approver = Some(hufu_contract::Approver::new(|q| match q.detail.as_str() {
            "npm test" => Answer::Allow,
            _ => Answer::Deny("no.".into()),
        }));
        assert!(has(&req, "--permission-prompt-tool"));
        let sink = Memory::default();
        let mut c = Collected::for_run(&req, ClaudeCli.capabilities(&profile("claude-cli")));
        let mut said = |tool: &str, input: Value| {
            answer(&mut c, &req, &sink, &json!({"subtype": "can_use_tool", "tool_name": tool, "input": input}))
        };
        let yes = said("Bash", json!({"command": "npm test"}));
        assert_eq!(
            (yes["behavior"].as_str(), yes["updatedInput"]["command"].as_str()),
            (Some("allow"), Some("npm test"))
        );
        assert_eq!(said("Bash", json!({"command": "npm publish"}))["behavior"], "deny");
        // An edit fails a read-only job whoever allowed it, and leaving the plan mode is no action.
        assert_eq!(said("Write", json!({"file_path": "npm test"}))["behavior"], "deny");
        assert_eq!(said("ExitPlanMode", json!({}))["behavior"], "deny");
        assert_eq!(sink.types().iter().filter(|t| *t == "permission.request").count(), 4);
    }

    #[test]
    fn a_rate_limit_event_says_what_is_left() {
        let q = quota_of(
            &json!({"status": "allowed_warning", "rateLimitType": "five_hour", "utilization": 0.9, "resetsAt": 4070908800u64}),
        );
        assert_eq!((q.windows[0].name.as_str(), q.windows[0].used_percent, q.exhausted), ("5h", Some(90.0), false));
        let q = quota_of(&json!({"status": "rejected", "rateLimitType": "seven_day_opus", "resetsAt": 4070908800u64}));
        assert_eq!((q.windows[0].group.as_deref(), q.exhausted, q.resets_at.is_some()), (Some("opus"), true, true));
    }
}
