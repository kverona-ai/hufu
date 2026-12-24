//! Codex through its app server (`codex app-server`), the protocol Codex's own IDE extension and
//! desktop app use. Unlike `codex exec`, it takes input while a turn runs: `turn/steer` adds the
//! requester's message to the running turn, and `turn/interrupt` stops it like Esc.
//!
//! Messages are JSON-RPC 2.0 without the `jsonrpc` field, one per line on stdio: `initialize`,
//! then `thread/start` (or `thread/resume`) and `turn/start`; the server reports items and the
//! end of each turn as notifications.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

use hufu_contract::proc::{self, Step, Streamed};
use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Delivery, EventBody, EventSink, LaunchPlan, Mailbox, ModelList,
    Note, ProbeResult, Profile, RawStream, RunOutcome, RunRequest, Tier, Usage, mailbox, reason,
};
use serde_json::{Value, json};

use crate::codex_cli::{self, CodexCli, DEFAULT};
use crate::common::{self, Collected};

/// Only `codex exec` reads CODEX_API_KEY.
const LOGIN: &str = "run `codex login` (or `codex login --with-api-key`); the app server does not read CODEX_API_KEY";
/// How long the server may take to answer the requests before the first turn.
const SETUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Codex's name for a tier's sandbox.
fn sandbox(tier: Tier) -> &'static str {
    match tier {
        Tier::ReadOnly => "read-only",
        Tier::WorkspaceWrite => "workspace-write",
        Tier::FullAccess => "danger-full-access",
    }
}

pub struct CodexApp;

impl Adapter for CodexApp {
    fn kind(&self) -> &'static str {
        "codex-app"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("CODEX_HOME")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        CodexCli.probe(profile)
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        codex_cli::examine(profile, false)
    }

    fn capabilities(&self, profile: &Profile) -> Capabilities {
        let mut caps = CodexCli.capabilities(profile);
        caps.live_input = profile.wants_live_input();
        caps.notes.insert(
            0,
            "runs `codex app-server`: a message sent with `hufu send` joins the running turn (`turn/steer`), an interrupt stops it (`turn/interrupt`), and the thread goes on in the same process".into(),
        );
        caps.notes.push("every tier pins `approvalPolicy: never`; an approval request that still comes is declined below full-access".into());
        caps
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, codex_cli::FORBIDDEN)?;
        codex_cli::check_config_overrides(profile)?;
        codex_cli::effort_value(&req.effort)?;
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        // Configuration overrides are global flags, so they come before the subcommand.
        a.extend(codex_cli::server_overrides(&req.mcp_servers));
        if req.permission == Tier::WorkspaceWrite && !req.add_dirs.is_empty() {
            let roots: Vec<String> =
                req.add_dirs.iter().map(|d| codex_cli::toml_string(&d.display().to_string())).collect();
            a.extend(["-c".into(), format!("sandbox_workspace_write.writable_roots=[{}]", roots.join(", "))]);
        }
        // The tier is also the server's default, so a thread is never looser than the job even if
        // the per-thread settings below were ignored.
        a.extend(["-c".into(), format!("sandbox_mode=\"{}\"", sandbox(req.permission))]);
        a.extend(codex_cli::no_approvals());
        a.push("app-server".into());
        a.extend(profile.args.iter().cloned());
        Ok(plan)
    }

    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        CodexCli.models(profile, env, cwd)
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(reason::UNSUPPORTED, e.0),
        };
        let cmd = match common::command_from_plan(profile, DEFAULT, req, &plan) {
            Ok(cmd) => cmd,
            Err(e) => return RunOutcome::failed(reason::AGENT_UNAVAILABLE, format!("could not start the agent: {e}")),
        };
        let mut p = match Streamed::spawn(cmd, None, true, sink) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(reason::AGENT_UNAVAILABLE, format!("could not start the agent: {e}")),
        };
        let mut s = Session::new(req, sink);
        s.c = Collected::for_run(req, self.capabilities(profile));
        let mailbox = req.mailbox.clone().unwrap_or_default();
        s.drive(&mut p, cancel, &mailbox);
        let ended = p.finish(cancel);
        if let Some(why) = s.protocol_error.take()
            && !ended.cancelled
        {
            return RunOutcome::failed(reason::PROTOCOL_ERROR, why);
        }
        s.c.session_usage = s.usage.clone();
        s.c.outcome(sink, ended, req, true, LOGIN)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Waiting for the answer to `initialize`.
    Init,
    /// Waiting for the thread.
    Thread,
    /// A turn is running (or `turn/start` is on its way).
    Busy,
    /// The turn ended; the server waits for input.
    Idle,
    /// stdin is closed or the process is being stopped.
    Closing,
}

struct Session<'a> {
    req: &'a RunRequest,
    sink: &'a dyn EventSink,
    c: Collected,
    usage: Usage,
    phase: Phase,
    next_id: u64,
    setup_since: Instant,
    thread: Option<String>,
    turn: Option<String>,
    /// Steer messages sent with `turn/steer`, by request id, until the server takes them.
    steering: HashMap<u64, Vec<Note>>,
    /// Messages a finished turn did not take: they start the next one.
    carry: Vec<Note>,
    interrupting: Option<Instant>,
    interrupted: bool,
    protocol_error: Option<String>,
    /// When stdin closed: the server should exit soon after.
    closing_since: Option<Instant>,
}

impl<'a> Session<'a> {
    fn new(req: &'a RunRequest, sink: &'a dyn EventSink) -> Session<'a> {
        Session {
            req,
            sink,
            c: Collected::default(),
            usage: Usage::default(),
            phase: Phase::Init,
            next_id: 0,
            setup_since: Instant::now(),
            thread: None,
            turn: None,
            steering: HashMap::new(),
            carry: Vec::new(),
            interrupting: None,
            interrupted: false,
            protocol_error: None,
            closing_since: None,
        }
    }

    fn request(&mut self, p: &mut Streamed, method: &str, params: Value) -> Option<u64> {
        let id = self.next_id;
        self.next_id += 1;
        p.send_line(&json!({"id": id, "method": method, "params": params}).to_string()).ok().map(|_| id)
    }

    fn give_up(&mut self, p: &mut Streamed, why: String) {
        self.protocol_error = Some(why);
        self.phase = Phase::Closing;
        p.request_stop();
    }

    fn drive(&mut self, p: &mut Streamed, cancel: &CancelToken, mailbox: &Mailbox) {
        let hello = json!({"clientInfo": {"name": "hufu", "title": "Hufu", "version": env!("CARGO_PKG_VERSION")}});
        if self.request(p, "initialize", hello).is_none() {
            self.phase = Phase::Closing;
        }
        loop {
            if cancel.is_cancelled() && !p.stop_requested() {
                self.phase = Phase::Closing;
                p.request_stop();
            }
            match p.next(self.sink, Duration::from_millis(100)) {
                Step::Line(RawStream::Stdout, line) => self.incoming(p, &line),
                Step::Line(RawStream::Stderr, _) | Step::Idle => {}
                Step::Done => return,
            }
            match self.phase {
                Phase::Init | Phase::Thread if self.setup_since.elapsed() >= SETUP_TIMEOUT => {
                    self.give_up(p, "Codex's app server did not answer in time".into());
                }
                Phase::Busy => self.while_busy(p, mailbox),
                Phase::Idle => self.when_idle(p, mailbox),
                Phase::Closing => {
                    let since = *self.closing_since.get_or_insert_with(Instant::now);
                    if !p.stop_requested() && since.elapsed() >= proc::kill_grace() + Duration::from_secs(10) {
                        p.request_stop();
                    }
                }
                _ => {}
            }
        }
    }

    fn while_busy(&mut self, p: &mut Streamed, mailbox: &Mailbox) {
        let (Some(thread), Some(turn)) = (self.thread.clone(), self.turn.clone()) else {
            return;
        };
        if let Some(at) = self.interrupting {
            if at.elapsed() >= proc::kill_grace() {
                // The turn did not end: the messages wait for the runner, which resumes the thread.
                self.interrupting = None;
                self.phase = Phase::Closing;
                p.request_stop();
            }
            return;
        }
        match mailbox.most_urgent() {
            Some(Delivery::Interrupt) => {
                if self.request(p, "turn/interrupt", json!({"threadId": thread, "turnId": turn})).is_some() {
                    self.interrupting = Some(Instant::now());
                }
            }
            Some(Delivery::Steer) => {
                let notes = mailbox.take_urgent();
                let params = json!({"threadId": thread, "expectedTurnId": turn, "input": [text_input(&mailbox::prompt_of(&notes))]});
                match self.request(p, "turn/steer", params) {
                    Some(id) => {
                        self.steering.insert(id, notes);
                    }
                    None => mailbox.give_back(notes),
                }
            }
            _ => {}
        }
    }

    fn when_idle(&mut self, p: &mut Streamed, mailbox: &Mailbox) {
        if !self.steering.is_empty() {
            // Wait for the answers: a steer the server refused starts the next turn.
            return;
        }
        let mut notes = std::mem::take(&mut self.carry);
        if self.c.error.is_some() {
            // The turn failed: what waits goes back to the runner, which reports it.
            mailbox.give_back(notes);
            notes = Vec::new();
        } else if self.interrupted || !notes.is_empty() {
            notes.extend(mailbox.take());
        } else if let Some(more) = mailbox.take_or_close() {
            notes = more;
        }
        if notes.is_empty() {
            // Nothing waits: the server exits once its input closes.
            self.phase = Phase::Closing;
            p.close_stdin();
            return;
        }
        let interrupted = std::mem::take(&mut self.interrupted);
        let text = mailbox::turn_prompt(&notes, false, interrupted);
        self.start_turn(p, &text);
        if self.phase != Phase::Busy {
            mailbox.give_back(notes);
            return;
        }
        self.sink.emit(EventBody::Turn { n: 0, resumed: true, messages: notes.iter().map(|n| n.id.clone()).collect() });
        for note in &notes {
            mailbox::delivered(self.sink, note, if interrupted { "interrupt" } else { "turn" });
        }
    }

    fn start_turn(&mut self, p: &mut Streamed, text: &str) {
        let Some(thread) = self.thread.clone() else { return };
        let mut params = json!({"threadId": thread, "input": [text_input(text)]});
        if let Ok(Some(effort)) = codex_cli::effort_value(&self.req.effort) {
            params["effort"] = json!(effort);
        }
        if let Some(schema) = &self.req.output_schema {
            params["outputSchema"] = schema.clone();
        }
        self.turn = None;
        self.phase = if self.request(p, "turn/start", params).is_some() { Phase::Busy } else { Phase::Closing };
    }

    /// The thread's settings: the model, and the tier as sandbox and approvals. The workspace is
    /// the directory the server runs in. Naming it in `thread/start` would make Codex note the
    /// repository as trusted in the user's config.toml, for good, and let the project's own MCP
    /// servers run outside the sandbox.
    fn thread_params(&self) -> Value {
        let mut params = json!({"approvalPolicy": "never", "sandbox": sandbox(self.req.permission)});
        if let Some(model) = &self.req.model {
            params["model"] = json!(model);
        }
        params
    }

    fn incoming(&mut self, p: &mut Streamed, line: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").filter(|i| !i.is_null()).cloned();
        match (method, id) {
            // A request from the server: approvals, and anything this client does not offer.
            (Some(method), Some(id)) => self.server_request(p, method, id, msg.get("params").unwrap_or(&Value::Null)),
            (Some(method), None) => self.notification(method, msg.get("params").unwrap_or(&Value::Null)),
            (None, Some(id)) => self.response(p, id.as_u64().unwrap_or(u64::MAX), &msg),
            (None, None) => {}
        }
    }

    fn server_request(&mut self, p: &mut Streamed, method: &str, id: Value, params: &Value) {
        let full = self.req.permission == Tier::FullAccess;
        let reply = match method {
            // The item then completes as `declined`, which records the denied action.
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({"id": id, "result": {"decision": if full { "accept" } else { "decline" }}})
            }
            // More than the sandbox allows: granted only at full access; otherwise nothing is
            // granted and the request counts as a denied action.
            "item/permissions/requestApproval" => {
                let asked = params.get("permissions").cloned().unwrap_or_else(|| json!({}));
                if !full {
                    let why = params.get("reason").and_then(Value::as_str).unwrap_or("more than the job's tier allows");
                    self.c.deny(self.sink, "permissions", "other", why);
                }
                json!({"id": id, "result": {"permissions": if full { asked } else { json!({}) }, "scope": "turn"}})
            }
            // Nobody is there to fill in a form.
            "mcpServer/elicitation/request" => json!({"id": id, "result": {"action": "decline", "content": null}}),
            other => json!({"id": id, "error": {"code": -32601, "message": format!("Hufu does not handle `{other}`")}}),
        };
        let _ = p.send_line(&reply.to_string());
    }

    fn response(&mut self, p: &mut Streamed, id: u64, msg: &Value) {
        let error = msg
            .get("error")
            .map(|e| e.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| e.to_string()));
        if let Some(notes) = self.steering.remove(&id) {
            match error {
                // The turn ended before the message could join it: it starts the next turn.
                Some(_) => self.carry.extend(notes),
                None => {
                    for note in &notes {
                        mailbox::delivered(self.sink, note, "steer");
                    }
                }
            }
            return;
        }
        match self.phase {
            Phase::Init => {
                if let Some(e) = error {
                    return self.give_up(p, format!("Codex's app server refused `initialize`: {e}"));
                }
                let _ = p.send_line(&json!({"method": "initialized", "params": {}}).to_string());
                let mut params = self.thread_params();
                let method = match &self.req.resume_session {
                    Some(thread) => {
                        params["threadId"] = json!(thread);
                        params["cwd"] = json!(self.req.cwd);
                        // Without the thread's whole history in the answer.
                        params["excludeTurns"] = json!(true);
                        "thread/resume"
                    }
                    None => "thread/start",
                };
                self.phase = Phase::Thread;
                if self.request(p, method, params).is_none() {
                    self.phase = Phase::Closing;
                }
            }
            Phase::Thread => {
                if let Some(e) = error {
                    if common::looks_like_auth_error(&e) {
                        self.c.auth_required = true;
                    }
                    self.c.fail(self.sink, &e);
                    self.phase = Phase::Closing;
                    p.close_stdin();
                    return;
                }
                let thread = msg.pointer("/result/thread/id").and_then(Value::as_str).unwrap_or_default().to_string();
                if thread.is_empty() {
                    return self.give_up(p, "Codex's app server started no thread".into());
                }
                self.c.session = Some(thread.clone());
                self.thread = Some(thread);
                let prompt = self.req.prompt.clone();
                self.start_turn(p, &prompt);
            }
            Phase::Busy if self.turn.is_none() => {
                match (error, msg.pointer("/result/turn/id").and_then(Value::as_str)) {
                    (Some(e), _) => {
                        self.c.fail(self.sink, &e);
                        self.phase = Phase::Idle;
                    }
                    (None, Some(turn)) => self.turn = Some(turn.to_string()),
                    (None, None) => {}
                }
            }
            _ => {
                // The answer to `turn/interrupt` comes before the turn's end, which is what counts;
                // a refused interrupt means the turn already ended.
                if error.is_some() && self.interrupting.is_some() && self.phase != Phase::Busy {
                    self.interrupting = None;
                }
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value) {
        // The server also reports the threads of subagents: their turns and answers are not ours.
        let of = params.get("threadId").and_then(Value::as_str);
        if of.is_some() && self.thread.is_some() && of != self.thread.as_deref() {
            return;
        }
        match method {
            "turn/started" => {
                if let Some(turn) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn = Some(turn.to_string());
                }
            }
            "turn/completed" => {
                let status = params.pointer("/turn/status").and_then(Value::as_str).unwrap_or("completed");
                match status {
                    "interrupted" if self.interrupting.take().is_some() => self.interrupted = true,
                    "failed" => {
                        self.failed(params.pointer("/turn/error").unwrap_or(&Value::Null), "the turn failed");
                    }
                    "interrupted" => self.c.fail(self.sink, "the turn was interrupted"),
                    _ => {}
                }
                self.interrupting = None;
                self.turn = None;
                if self.phase == Phase::Busy {
                    self.phase = Phase::Idle;
                }
            }
            "item/started" | "item/completed" => {
                if let Some(item) = params.get("item") {
                    codex_cli::parse_item(&mut self.c, self.sink, &exec_item(item), method == "item/completed");
                }
            }
            "thread/tokenUsage/updated" => {
                // A running total for the thread.
                if let Some(total) = params.pointer("/tokenUsage/total") {
                    self.usage = Usage {
                        input_tokens: common::num(total, "inputTokens"),
                        output_tokens: common::num(total, "outputTokens"),
                        cached_input_tokens: common::num(total, "cachedInputTokens"),
                        reasoning_tokens: common::num(total, "reasoningOutputTokens"),
                        total_tokens: common::num(total, "totalTokens"),
                        cost_usd: None,
                    };
                }
            }
            "error" => {
                let error = params.get("error").unwrap_or(&Value::Null);
                if params.get("willRetry").and_then(Value::as_bool) == Some(true) {
                    let msg = error.get("message").and_then(Value::as_str).unwrap_or("Codex tries again");
                    self.sink.emit(EventBody::warning(msg));
                } else {
                    self.failed(error, "Codex reported an error");
                }
            }
            "turn/plan/updated" => {
                self.c.flush(self.sink);
                let steps = params.get("plan").and_then(Value::as_array).into_iter().flatten().map(|s| {
                    let status = match s.get("status").and_then(Value::as_str) {
                        Some("inProgress") => "in_progress",
                        Some(other) => other,
                        None => "pending",
                    };
                    json!({"content": s.get("step").cloned().unwrap_or(Value::Null), "status": status})
                });
                self.sink.emit(EventBody::Plan { entries: Value::Array(steps.collect()) });
            }
            "warning" | "configWarning" => {
                let text = |key: &str| params.get(key).and_then(Value::as_str).filter(|t| !t.is_empty());
                if let Some(said) = text("message").or_else(|| text("summary")) {
                    self.sink.emit(EventBody::warning(said));
                }
            }
            _ => {}
        }
    }

    /// Records the error that ended a turn. Codex names the kind of most of them.
    fn failed(&mut self, error: &Value, otherwise: &str) {
        let text = |key: &str| error.get(key).and_then(Value::as_str).filter(|t| !t.is_empty());
        let mut said = text("message").unwrap_or(otherwise).to_string();
        if let Some(more) = text("additionalDetails").filter(|m| !said.contains(*m)) {
            said = format!("{said}: {more}");
        }
        // A name, or an object with the name as its only key.
        let info = error.get("codexErrorInfo");
        let kind = info.and_then(|i| i.as_str().or_else(|| i.as_object()?.keys().next().map(String::as_str)));
        match kind.unwrap_or("") {
            "unauthorized" => self.c.auth_required = true,
            "usageLimitExceeded" | "rateLimitExceeded" | "serverOverloaded"
                if !common::looks_like_rate_limit(&said) =>
            {
                said = format!("{said} (rate limit: Codex reported `{}`)", kind.unwrap_or(""));
            }
            _ => {}
        }
        self.c.fail(self.sink, &said);
    }
}

fn text_input(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// An app-server item in the shape `codex exec --json` prints, which [`codex_cli::parse_item`]
/// reads: snake_case types and fields, `in_progress` for a running item.
fn exec_item(item: &Value) -> Value {
    let kind = match item.get("type").and_then(Value::as_str).unwrap_or("") {
        "agentMessage" => "agent_message",
        "commandExecution" => "command_execution",
        "fileChange" => "file_change",
        "mcpToolCall" => "mcp_tool_call",
        "webSearch" => "web_search",
        "collabAgentToolCall" => "collab_tool_call",
        "reasoning" => "reasoning",
        "error" => "error",
        other => other,
    };
    let mut out = item.clone();
    out["type"] = json!(kind);
    if let Some(status) = item.get("status").and_then(Value::as_str) {
        out["status"] = json!(match status {
            "inProgress" => "in_progress",
            other => other,
        });
    }
    if let Some(output) = item.get("aggregatedOutput") {
        out["aggregated_output"] = output.clone();
    }
    if kind == "reasoning" && item.get("text").is_none() {
        let parts = |key: &str| -> Vec<String> {
            item.get(key).and_then(Value::as_array).into_iter().flatten().map(common::title_of).collect()
        };
        let mut text = parts("summary");
        if text.is_empty() {
            text = parts("content");
        }
        out["text"] = json!(text.join("\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;
    use hufu_contract::Effort;

    #[test]
    fn runs_the_app_server_with_overrides_first() {
        let p = profile("codex-app");
        let mut req = request(Tier::WorkspaceWrite);
        req.mcp_servers = vec![hufu_contract::McpServerSpec {
            name: "hufu".into(),
            command: "hufu".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
        }];
        let plan = CodexApp.plan(&p, &req).unwrap();
        let at = plan.args.iter().position(|a| a == "app-server").unwrap();
        assert!(plan.args[..at].iter().any(|a| a.starts_with("mcp_servers.hufu.command=")));
        assert!(plan.args[..at].windows(2).any(|w| w == ["-c", "sandbox_mode=\"workspace-write\""]), "{:?}", plan.args);
        assert!(plan.args[..at].windows(2).any(|w| w == ["-c", "approval_policy=\"never\""]));
        assert!(plan.stdin.is_none());
        req.effort = Effort::Off;
        assert!(CodexApp.plan(&p, &req).is_err());
        assert!(CodexApp.capabilities(&p).live_input);
    }

    #[test]
    fn a_new_thread_names_no_directory() {
        // With `cwd` Codex 0.177 writes `trust_level = "trusted"` for the repository into the
        // user's config.toml.
        let (sink, req) = (Memory::default(), request(Tier::WorkspaceWrite));
        let params = Session::new(&req, &sink).thread_params();
        assert!(params.get("cwd").is_none(), "{params}");
        assert_eq!(params["sandbox"], "workspace-write");
    }

    #[test]
    fn more_directories_become_writable_roots() {
        let mut req = request(Tier::WorkspaceWrite);
        req.add_dirs = vec!["/data/out".into()];
        let root = "sandbox_workspace_write.writable_roots=[\"/data/out\"]".to_string();
        assert!(CodexApp.plan(&profile("codex-app"), &req).unwrap().args.contains(&root));
        req.permission = Tier::ReadOnly;
        assert!(!CodexApp.plan(&profile("codex-app"), &req).unwrap().args.contains(&root));
    }

    #[test]
    fn errors_are_sorted_by_the_kind_codex_names() {
        let (sink, req) = (Memory::default(), request(Tier::ReadOnly));
        let why = |error: Value| {
            let mut s = Session::new(&req, &sink);
            s.notification("turn/completed", &json!({"turn": {"id": "t", "status": "failed", "error": error}}));
            s.c.outcome(&sink, ended(0), &req, true, LOGIN).reason.unwrap()
        };
        let said = "Come back on Friday.";
        assert_eq!(why(json!({"message": said, "codexErrorInfo": "usageLimitExceeded"})), reason::RATE_LIMITED);
        assert_eq!(why(json!({"message": said, "codexErrorInfo": "unauthorized"})), reason::AUTH_REQUIRED);
        let other = json!({"message": said, "codexErrorInfo": {"httpConnectionFailed": {"httpStatusCode": null}}});
        assert_eq!(why(other), reason::AGENT_ERROR);
    }

    #[test]
    fn app_server_items_read_like_exec_items() {
        let sink = Memory::default();
        let mut c = Collected::default();
        let started = json!({"type": "commandExecution", "id": "c1", "command": "ls", "status": "inProgress"});
        codex_cli::parse_item(&mut c, &sink, &exec_item(&started), false);
        let edit = json!({"type": "fileChange", "id": "f1", "status": "completed", "changes": [{"path": "a.rs", "kind": "update", "diff": ""}]});
        codex_cli::parse_item(&mut c, &sink, &exec_item(&edit), true);
        let said = json!({"type": "agentMessage", "id": "m1", "text": "Done."});
        codex_cli::parse_item(&mut c, &sink, &exec_item(&said), true);
        assert_eq!(c.touched, ["a.rs"]);
        let out = c.outcome(&sink, ended(0), &request(Tier::WorkspaceWrite), true, "");
        assert_eq!(out.final_message.as_deref(), Some("Done."));
        assert!(sink.types().contains(&"tool.call".to_string()));
    }
}
