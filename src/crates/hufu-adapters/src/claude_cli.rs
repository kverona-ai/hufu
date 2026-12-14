//! Claude Code (`claude -p --output-format stream-json`), so that Claude Code can be an executor
//! under another advisor.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use hufu_contract::proc::{self, Step, Streamed};
use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Delivery, Effort, EventBody, EventSink, LaunchPlan, Mailbox,
    ModelInfo, ModelList, Note, ProbeResult, Profile, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, Usage,
    headless, mailbox, time,
};
use serde_json::{Value, json};

use crate::common::{self, Collected};

const DEFAULT: &[&str] = &["claude"];
const MODEL_PAGE: &str = "https://code.claude.com/docs/en/model-config";
/// Claude Code's model aliases and current model ids, with their default effort, from the model
/// configuration page as of 2026-12-07. Claude Code has no command that lists models.
const MODELS: &[(&str, &str, Option<&str>)] = &[
    (
        "default",
        "the account's default model (Opus 5.5 on most plans and providers, Sonnet 5.5 on Microsoft Foundry)",
        None,
    ),
    ("best", "the same model as `opus`", Some("medium")),
    ("fable", "Fable 5.2, unless ANTHROPIC_DEFAULT_FABLE_MODEL says otherwise; needs Fable access", Some("medium")),
    ("opus", "Opus 5.5 on the Anthropic API", Some("medium")),
    ("sonnet", "Sonnet 5.5 on the Anthropic API", Some("medium")),
    ("haiku", "Haiku 5.5 on the Anthropic API", Some("medium")),
    ("opus[1m]", "`opus` with a one-million-token context", Some("medium")),
    ("sonnet[1m]", "`sonnet` with a one-million-token context", Some("medium")),
    ("opusplan", "`opus` while planning, `sonnet` while carrying out the plan", None),
    ("claude-fable-5-2", "Fable 5.2", Some("medium")),
    ("claude-fable-5-1", "Fable 5.1", Some("high")),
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
        let (mut probe, program) = common::probe_cli(profile, DEFAULT, INSTALL);
        if let Some(program) = program {
            let mut cmd = hufu_contract::proc::command_for(&program.path);
            cmd.args(&program.prefix).args(["auth", "status"]);
            if let Some(home) = &profile.home {
                cmd.env("CLAUDE_CONFIG_DIR", common::expand_tilde(home));
            }
            if let Ok(out) = hufu_contract::proc::run_capture(cmd, std::time::Duration::from_secs(15)) {
                match out.code {
                    Some(0) => probe.authenticated = Some(true),
                    Some(1) => {
                        probe.authenticated = Some(false);
                        probe.hint = Some("run `claude` and sign in with /login, or pass ANTHROPIC_API_KEY through the profile's `env`".into());
                    }
                    _ => {}
                }
            }
            let dir = match &profile.home {
                Some(home) => Some(common::expand_tilde(home)),
                None => common::home_dir().map(|h| h.join(".claude")),
            };
            let text = dir.and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok());
            let shown = match &profile.home {
                Some(home) => format!("{}/settings.json", home.trim_end_matches('/')),
                None => "~/.claude/settings.json".to_string(),
            };
            if let Some(w) = text.map(|t| widening_rules(&t)).and_then(|wide| {
                common::grants_warning(&wide, &shown, "Claude Code's headless runs as well as interactive ones")
            }) {
                probe.warnings.push(w);
            }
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
            provides: Vec::new(),
            notes: vec![
                "messages sent with `hufu send` go to the running Claude Code process as streamed input (`--input-format stream-json`): a steer message reaches Claude when its current tool calls finish, an interrupt stops the turn the way Esc does, and the session goes on in the same process".into(),
                "read-only is plan mode; workspace-write is acceptEdits (file edits allowed, other tools need Claude Code's own allow rules); both pass `--permission-prompts none`, which needs Claude Code 2.1.259 or later".into(),
                "below full-access the run's allowed commands (Hufu's read-only commands, and at workspace-write the profile's `allow_execute`) become `--allowedTools` rules: `Bash(ls)` and `Bash(ls *)` for `ls`; a refused call does not end the turn".into(),
                "models: an alias (best, fable, opus, sonnet, haiku, opus[1m], sonnet[1m], opusplan) or a full id such as claude-opus-5-5 or claude-fable-5-2".into(),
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
        if req.mailbox.is_some() {
            a.extend(["--input-format".into(), "stream-json".into()]);
        }
        // `--add-dir` takes several values; the tier's option right after it ends the list.
        for dir in &req.add_dirs {
            a.extend(["--add-dir".into(), dir.display().to_string()]);
        }
        // The run's allowed commands as Bash rules: `Bash(ls)` is the bare command, `Bash(ls *)` the
        // command with arguments (the space keeps `lsof` out). Claude Code checks each part of a
        // compound command on its own. Like `--add-dir`, the list ends at the tier's option.
        if !req.allowed_commands.is_empty() {
            a.push("--allowedTools".into());
            for command in &req.allowed_commands {
                a.extend([format!("Bash({command})"), format!("Bash({command} *)")]);
            }
        }
        // `--permission-prompts none` (Claude Code 2.1.259 and later): nobody answers a prompt in
        // print mode, so anything that would ask is denied at once, and the mode decides the rest.
        match req.permission {
            Tier::ReadOnly => {
                a.extend(["--permission-mode".into(), "plan".into(), "--permission-prompts".into(), "none".into()])
            }
            Tier::WorkspaceWrite => a.extend([
                "--permission-mode".into(),
                "acceptEdits".into(),
                "--permission-prompts".into(),
                "none".into(),
            ]),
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
        }
        if let Some(schema) = &req.output_schema {
            a.extend(["--json-schema".into(), schema.to_string()]);
        }
        if !req.mcp_servers.is_empty() {
            let mut servers = serde_json::Map::new();
            for s in &req.mcp_servers {
                servers.insert(s.name.clone(), json!({"command": s.command, "args": s.args, "env": s.env}));
            }
            a.extend(["--mcp-config".into(), json!({"mcpServers": servers}).to_string()]);
        }
        a.extend(profile.args.iter().cloned());
        plan.stdin = if req.mailbox.is_some() { None } else { Some(req.prompt.clone()) };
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
            from: format!("{MODEL_PAGE} (checked 2026-12-07)"),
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
                "on Amazon Bedrock, Claude Platform on AWS or Google Cloud, `sonnet` and `haiku` resolve to older models (`opus` is Opus 5.5 everywhere)".into(),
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

const LOGIN: &str = "run `claude` and sign in with /login, or pass ANTHROPIC_API_KEY through the profile's `env`";

/// One user message on Claude Code's streamed input. The uuid comes back in the
/// `user_message_uuids` of the result that answered it.
fn user_line(text: &str, uuid: &str) -> String {
    json!({
        "type": "user",
        "uuid": uuid,
        // What the Agent SDK sends; Claude Code keeps its own session id.
        "session_id": "default",
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": text},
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
    let mut p = match Streamed::spawn(cmd, Some(&format!("{}\n", user_line(&req.prompt, &first))), true, sink) {
        Ok(p) => p,
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    };
    let mut outstanding = vec![Sent { uuid: first, notes: Vec::new() }];
    // The interrupt sent and not yet answered by the end of the turn.
    let mut interrupting: Option<(String, Instant)> = None;
    let mut interrupted = false;
    let mut input_open = true;
    let mut usage = Usage::default();
    let mut cost: Option<f64> = None;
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
                        if let Some(total) = v.get("total_cost_usd").and_then(Value::as_f64) {
                            // A running total for the whole process, not per turn.
                            cost = Some(total);
                        }
                        let ok = v.get("subtype").and_then(Value::as_str).unwrap_or("success") == "success"
                            && !v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        if interrupting.take().is_some() && !ok {
                            // The turn we stopped: not a failure, the session goes on.
                            interrupted = true;
                            if let Some(id) = v.get("session_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
                                c.session = Some(id.to_string());
                            }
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
    usage.cost_usd = cost.or(usage.cost_usd);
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
    if p.send_line(&user_line(&text, &uuid)).is_err() {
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
                        if kind == "edit"
                            && let Some(p) = input.get("file_path").and_then(Value::as_str)
                        {
                            c.touch(p);
                        }
                        c.tool(
                            sink,
                            block.get("id").and_then(Value::as_str).unwrap_or("tool"),
                            kind,
                            &title,
                            "in_progress",
                        );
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
                    c.tool(sink, id, "other", "", if failed { "failed" } else { "completed" });
                }
            }
        }
        "system" => {
            if v.get("subtype").and_then(Value::as_str) == Some("api_retry") {
                let err = v.get("error").and_then(Value::as_str).unwrap_or("");
                if err == "authentication_failed" {
                    c.auth_required = true;
                }
            }
        }
        "result" => {
            if v.get("usage").is_some() {
                c.usage = result_usage(&v);
            }
            if let Some(cost) = v.get("total_cost_usd").and_then(Value::as_f64) {
                c.usage.cost_usd = Some(cost);
            }
            if let Some(out) = v.get("structured_output").filter(|x| !x.is_null()) {
                c.structured = Some(out.clone());
            }
            for denial in v.get("permission_denials").and_then(Value::as_array).into_iter().flatten() {
                let name = denial.get("tool_name").and_then(Value::as_str).unwrap_or("tool");
                let input = denial.get("tool_input").map(common::title_of).unwrap_or_default();
                let kind = common::tool_kind(name);
                // The command, or the file or directory, the call named.
                let target = ["command", "file_path", "notebook_path", "path"]
                    .iter()
                    .find_map(|k| denial.pointer(&format!("/tool_input/{k}")).and_then(Value::as_str))
                    .unwrap_or_default();
                let allow = c.hint(kind, target);
                c.deny_with(sink, name, kind, &input, allow);
            }
            let text = v.get("result").and_then(Value::as_str).unwrap_or("");
            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("success");
            if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) || subtype != "success" {
                let msg =
                    if text.is_empty() { format!("Claude Code ended with `{subtype}`") } else { text.to_string() };
                c.fail(sink, &msg);
            } else {
                c.set_final(sink, text);
            }
        }
        _ => {}
    }
}

/// The `permissions.allow` rules in a Claude Code settings file (`text`) that can change
/// something: Bash beyond Hufu's read-only commands, file edits, and MCP tools whose name says
/// they change data, or a whole server's tools. Only that key is read.
fn widening_rules(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let read_only: Vec<String> = headless::READ_ONLY_COMMANDS.iter().map(|c| c.to_string()).collect();
    v.pointer("/permissions/allow")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|rule| {
            let (tool, spec) = match rule.split_once('(') {
                Some((tool, rest)) => (tool, Some(rest.strip_suffix(')').unwrap_or(rest))),
                None => (*rule, None),
            };
            match tool {
                "Bash" => match spec.map(|s| s.trim_end_matches(":*").trim_end_matches(" *").trim()) {
                    None | Some("") | Some("*") => true,
                    Some(command) => !headless::command_allowed(command, &read_only),
                },
                "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => true,
                _ => match tool.strip_prefix("mcp__") {
                    Some(rest) => match rest.split_once("__") {
                        Some((_, name)) => name == "*" || common::changes_data(name),
                        None => true,
                    },
                    None => false,
                },
            }
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;
    use hufu_contract::McpServerSpec;

    #[test]
    fn rules_that_can_change_things_are_picked_out() {
        let settings = json!({"env": {"X": "y"}, "permissions": {"allow": [
            "Bash(ls:*)", "Bash(git status)", "Bash(git push:*)", "Bash(npm run build *)", "Bash",
            "Read", "Grep", "Edit", "Write(/tmp/**)", "WebFetch(domain:example.com)",
            "mcp__db__execute_sql", "mcp__db__list_tables", "mcp__surge", "mcp__git__*"
        ], "deny": ["Bash(rm:*)"]}});
        assert_eq!(
            widening_rules(&settings.to_string()),
            [
                "Bash(git push:*)",
                "Bash(npm run build *)",
                "Bash",
                "Edit",
                "Write(/tmp/**)",
                "mcp__db__execute_sql",
                "mcp__surge",
                "mcp__git__*"
            ]
        );
        assert!(widening_rules("{}").is_empty() && widening_rules("not json").is_empty());
    }

    #[test]
    fn tiers_effort_and_mcp_config() {
        let p = profile("claude-cli");
        let ro = ClaudeCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        assert!(ro.args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        let ww = ClaudeCli.plan(&p, &request(Tier::WorkspaceWrite)).unwrap();
        assert!(ww.args.windows(2).any(|w| w == ["--permission-mode", "acceptEdits"]));
        assert!(ww.args.windows(2).any(|w| w == ["--permission-prompts", "none"]));
        // The run's allowed commands become Bash rules, and the tier's option ends the list.
        let mut req = request(Tier::WorkspaceWrite);
        req.allowed_commands = vec!["ls".into(), "npm test".into()];
        let ruled = ClaudeCli.plan(&p, &req).unwrap();
        let at = ruled.args.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(
            ruled.args[at + 1..at + 6],
            ["Bash(ls)", "Bash(ls *)", "Bash(npm test)", "Bash(npm test *)", "--permission-mode"]
        );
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
        assert!(!full.args.contains(&"--permission-prompts".to_string()));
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
        let line: Value = serde_json::from_str(&user_line("hi", "u-1")).unwrap();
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
        assert_eq!(out.usage.unwrap().cost_usd, Some(0.02));
        assert_eq!(out.session.unwrap().id, "sess-1");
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
}
