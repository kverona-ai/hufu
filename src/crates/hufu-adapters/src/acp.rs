//! Generic Agent Client Protocol (ACP v1) adapter: drives any agent that speaks ACP over stdio.
//!
//! The client is deliberately small and tolerant. It speaks newline-delimited JSON-RPC 2.0,
//! advertises no file-system or terminal capabilities (so the agent uses its own tools), and
//! answers every permission request from the tier policy in `doc/technical/adapter-contract.md`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use hufu_contract::proc::{self, Step, Streamed};
use hufu_contract::{
    Adapter, AdapterError, Answer, CancelToken, Capabilities, Delivery, Effort, EffortFallback, EventBody, EventSink,
    LaunchPlan, ModelInfo, ModelList, Note, PermissionRequests, ProbeResult, Profile, Question, RawStream, RunOutcome,
    RunRequest, StructuredOutput, Tier, Unfinished, Usage, headless, image, json::instruct_json, mailbox, reason,
};
use serde_json::{Value, json};

use crate::common::{self, Collected};
use crate::own_rules::Settings;
use crate::{agy_cli, grok_cli, kimi_cli};

/// What the settings of the agent behind an ACP profile let it do without asking Hufu. This matters
/// once the profile is marked `verified`: below `full-access` Hufu decides by the agent's requests,
/// and an action the agent's own rules allow never becomes one. Known for the agents whose files
/// Hufu reads; for any other agent it is part of what the user checks before marking the profile.
fn own_warnings(profile: &Profile, program: &Path) -> Vec<String> {
    if profile.permission_requests != PermissionRequests::Verified {
        return Vec::new();
    }
    match program.file_stem().and_then(|s| s.to_str()) {
        Some("agy") => agy_cli::acp_warnings(),
        Some("grok") => grok_cli::warnings_for(profile, grok_cli::Entry::Acp),
        Some("kimi") => kimi_cli::own_warnings(&Settings::of(profile, "KIMI_CODE_HOME", ".kimi-code")),
        _ => Vec::new(),
    }
}

/// Whether an ACP login method can be called with nobody there: one that takes a key from variables
/// the agent has, those it names (`type: env_var`) or the one its id spells (`gemini-api-key` and
/// GEMINI_API_KEY), or one of the two Grok lists only when it has what they need. ACP marks only
/// logins in a terminal; one that opens a browser, or that replaces the saved login of the user,
/// looks like any other.
fn needs_nobody(method: &Value, env: &std::collections::BTreeMap<String, String>) -> bool {
    let id = method.get("id").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    match method.get("type").and_then(Value::as_str) {
        Some("terminal") => false,
        Some("env_var") => {
            let vars = method.get("vars").and_then(Value::as_array).into_iter().flatten();
            let mut needed = vars.filter(|v| v.get("optional").and_then(Value::as_bool) != Some(true));
            needed.all(|v| v.get("name").and_then(Value::as_str).is_some_and(|name| env.contains_key(name)))
        }
        _ if matches!(id.as_str(), "xai.api_key" | "cached_token") => true,
        _ => {
            let var = id.to_ascii_uppercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_");
            var.ends_with("_API_KEY") && env.contains_key(&var)
        }
    }
}

/// What to say when only the user can log in: the methods the agent offers.
fn wants_login(offered: &[Value]) -> String {
    let names: Vec<&str> = offered.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
    let offers = if names.is_empty() { String::new() } else { format!("; the agent offers: {}", names.join(", ")) };
    format!("authentication required: log in with the agent itself first{offers}")
}

pub struct Acp;

const HANDSHAKE: Duration = Duration::from_secs(120);

impl Adapter for Acp {
    fn kind(&self) -> &'static str {
        "acp"
    }

    fn default_command(&self) -> Vec<String> {
        Vec::new()
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        if profile.command.is_empty() {
            return ProbeResult {
                installed: false,
                detail: Some("an ACP profile needs `command`, the argv that starts the agent in ACP mode".into()),
                hint: Some("for example `command: [kimi, acp]` or `command: [gemini, --acp]`".into()),
                ..ProbeResult::default()
            };
        }
        let name = profile.command[0].clone();
        match common::resolve(profile, &[], &proc::profile_env(profile, None)) {
            Err(detail) => ProbeResult {
                installed: false,
                detail: Some(detail),
                hint: Some(format!("install the agent that provides `{name}`")),
                ..ProbeResult::default()
            },
            Ok(found) => {
                let program = common::Program { prefix: Vec::new(), ..found };
                let version = common::first_line(&program, &["--version"], Duration::from_secs(10));
                // Since 2026-11-30 `cursor-agent` can be Grok Build's unified CLI, whose ACP
                // entry point is `grok agent stdio`.
                let unified = version.as_deref().map(common::grok_unified).unwrap_or(false)
                    && profile.command.get(1).map(String::as_str) != Some("agent");
                ProbeResult {
                    installed: true,
                    path: Some(program.path.display().to_string()),
                    version,
                    authenticated: None,
                    detail: Some("login state is reported by the agent when a session opens".into()),
                    hint: unified.then(|| {
                        format!("`{name}` is Grok Build's unified CLI; its ACP entry point is `grok agent stdio` (the `grok-acp` preset)")
                    }),
                    warnings: Vec::new(),
                }
            }
        }
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        let mut probe = self.probe(profile);
        if let Some(path) = &probe.path {
            probe.warnings = own_warnings(profile, Path::new(path));
        }
        probe
    }

    fn capabilities(&self, profile: &Profile) -> Capabilities {
        let verified = profile.permission_requests == PermissionRequests::Verified;
        let mut notes = vec![
            "model and effort are matched against the options the agent advertises when the session opens".to_string(),
        ];
        if !verified {
            notes.push(
                "only full-access is offered: set `permission_requests: verified` once you have checked that this agent asks before it edits or runs commands".into(),
            );
        }
        if profile.command.first().is_some_and(|c| Path::new(c).file_stem().is_some_and(|s| s == "kimi")) {
            notes.push(
                "Kimi Code asks about its main agent's edits and commands only: its subagents do not follow plan mode and edit files in a git repository without a question, and it never asks before a web request. A read-only job that changed files fails, but the changes stay".into(),
            );
        }
        Capabilities {
            permission_tiers: if verified { Tier::ALL.to_vec() } else { vec![Tier::FullAccess] },
            efforts: Effort::SCALE.to_vec(),
            native_effort: true,
            checked_at_runtime: true,
            models: Vec::new(),
            resume: true,
            structured_output: StructuredOutput::Instructed,
            reports_usage: true,
            reports_denials: true,
            accepts_mcp_servers: true,
            live_input: profile.wants_live_input(),
            resume_after_stop: false,
            // As far as the agent advertises it when the session opens.
            extra_dirs: true,
            command_rules: true,
            stops_at_approval: false,
            sandboxed_commands: false,
            // These two too.
            images: true,
            fork: true,
            own_mcp_off: false,
            asks: true,
            reports_quota: false,
            provides: Vec::new(),
            notes,
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        if profile.command.is_empty() {
            return Err(AdapterError(format!(
                "profile `{}`: adapter `acp` needs `command`, for example `command: [kimi, acp]`",
                profile.name
            )));
        }
        if req.permission != Tier::FullAccess && profile.permission_requests != PermissionRequests::Verified {
            return Err(AdapterError(format!(
                "profile `{}` cannot run at `{}`: its permission requests are unverified, so only full-access is offered. \
                 Set `permission_requests: verified` after checking that the agent asks before acting",
                profile.name, req.permission
            )));
        }
        let mut plan = common::plan_start(profile, &[]);
        plan.args.extend(profile.args.iter().cloned());
        plan.notes.push("speaks ACP v1 over stdio; the prompt is sent with session/prompt".into());
        Ok(plan)
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(reason::UNSUPPORTED, e.0),
        };
        let cmd = match common::command_from_plan(profile, &[], req, &plan) {
            Ok(c) => c,
            Err(e) => {
                return RunOutcome::failed(reason::AGENT_UNAVAILABLE, format!("could not start the agent: {e}"));
            }
        };
        let proc = match Streamed::spawn(cmd, None, true, sink) {
            Ok(p) => p,
            Err(e) => {
                return RunOutcome::failed(reason::AGENT_UNAVAILABLE, format!("could not start the agent: {e}"));
            }
        };
        let mut client = Client {
            proc,
            sink,
            cancel,
            profile,
            req,
            next_id: 1,
            c: Collected::default(),
            text: String::new(),
            thought: String::new(),
            tools: HashMap::new(),
            inputs: HashMap::new(),
            rejected: Vec::new(),
            answered_since: true,
            replaying: false,
            session_id: None,
            cancel_sent_at: None,
            stopped_turn: false,
            open_tools: HashSet::new(),
            boundary: false,
            redirect_at: None,
            interrupted: false,
            takes_images: false,
            steers: false,
            steering: HashMap::new(),
            carry: Vec::new(),
        };
        let result = client.session();
        client.finish(result)
    }

    /// Opens a session without sending a prompt and reads the models and thought levels the
    /// agent offers in it, then ends the agent.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        let req = RunRequest {
            job_id: "models".into(),
            prompt: String::new(),
            cwd: cwd.to_path_buf(),
            // No prompt is sent, so nothing can act; full access only keeps `plan` from refusing.
            permission: Tier::FullAccess,
            effort: Effort::Default,
            model: None,
            output_schema: None,
            resume_session: None,
            env: env.clone(),
            mcp_servers: Vec::new(),
            add_dirs: Vec::new(),
            allowed_commands: Vec::new(),
            scratch_dir: cwd.to_path_buf(),
            inactivity: std::time::Duration::from_secs(600),
            mailbox: None,
            images: Vec::new(),
            fork: false,
            own_mcp: true,
            agent_version: None,
            approver: None,
        };
        let plan = self.plan(profile, &req)?;
        let shown = common::command_of(profile, &[]).join(" ");
        let cmd = common::command_from_plan(profile, &[], &req, &plan).map_err(AdapterError)?;
        let sink = Quiet;
        let cancel = CancelToken::new();
        let proc = Streamed::spawn(cmd, None, true, &sink)
            .map_err(|e| AdapterError(format!("`{shown}` could not start: {e}")))?;
        let mut client = Client {
            proc,
            sink: &sink,
            cancel: &cancel,
            profile,
            req: &req,
            next_id: 1,
            c: Collected::default(),
            text: String::new(),
            thought: String::new(),
            tools: HashMap::new(),
            inputs: HashMap::new(),
            rejected: Vec::new(),
            answered_since: true,
            replaying: false,
            session_id: None,
            cancel_sent_at: None,
            stopped_turn: false,
            open_tools: HashSet::new(),
            boundary: false,
            redirect_at: None,
            interrupted: false,
            takes_images: false,
            steers: false,
            steering: HashMap::new(),
            carry: Vec::new(),
        };
        let opened = client.open_session();
        let stderr = client.close();
        match opened {
            Ok((_, opened)) => Ok(models_of(&opened, format!("`{shown}` (ACP session/new)"))),
            Err(End::Fail(_, detail)) | Err(End::Stop(detail)) => Err(AdapterError(if stderr.is_empty() {
                format!("`{shown}`: {detail}")
            } else {
                format!("`{shown}`: {detail}\n{stderr}")
            })),
        }
    }
}

/// A sink for a session that only lists models: nothing it says is kept.
struct Quiet;

impl EventSink for Quiet {
    fn emit(&self, _event: EventBody) {}
    fn raw(&self, _stream: RawStream, _line: &str) {}
    fn child_started(&self, _pid: u32) {}
}

/// The models and thought levels a `session/new` answer offers: the `model` and `thought_level`
/// config options, or the older `models` field (`availableModels`, `currentModelId`).
pub(crate) fn models_of(opened: &Value, from: String) -> ModelList {
    let options = opened.get("configOptions").cloned().unwrap_or(Value::Null);
    let mut list = ModelList { source: "agent".into(), from, ..ModelList::default() };
    if let Some(option) = find_option(&options, "model") {
        let current = option.get("currentValue").and_then(Value::as_str);
        list.models = option_values(option)
            .into_iter()
            .map(|(value, name)| ModelInfo {
                default: current == Some(value.as_str()),
                name: (name != value).then_some(name),
                id: value,
                ..ModelInfo::default()
            })
            .collect();
    } else if let Some(models) = opened.get("models") {
        let current = models.get("currentModelId").and_then(Value::as_str);
        for m in models.get("availableModels").and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = m.get("modelId").and_then(Value::as_str) else { continue };
            list.models.push(ModelInfo {
                id: id.to_string(),
                name: m.get("name").and_then(Value::as_str).filter(|n| *n != id).map(str::to_string),
                description: m.get("description").and_then(Value::as_str).map(str::to_string),
                default: current == Some(id),
                ..ModelInfo::default()
            });
        }
    }
    if let Some(option) = find_option(&options, "thought_level") {
        list.efforts = option_values(option).into_iter().map(|(value, _)| value).collect();
        if let Some(current) = option.get("currentValue").and_then(Value::as_str) {
            list.notes.push(format!("the session starts at thought level `{current}`"));
        }
    }
    // The `speed` category (stable since 2026-11-26) is a fast-mode switch or a speed selector.
    if let Some(option) = find_option(&options, "speed") {
        let id = option.get("id").and_then(Value::as_str).unwrap_or("speed");
        let values: Vec<String> = option_values(option).into_iter().map(|(value, _)| value).collect();
        let offered = if values.is_empty() { "on or off".to_string() } else { values.join(", ") };
        let current = match option.get("currentValue") {
            Some(Value::String(v)) => format!(", currently `{v}`"),
            Some(Value::Bool(b)) => format!(", currently {}", if *b { "on" } else { "off" }),
            _ => String::new(),
        };
        list.notes.push(format!(
            "the agent offers a speed option `{id}` ({offered}{current}); Hufu leaves it as the agent's configuration sets it"
        ));
    }
    if list.models.is_empty() {
        list.notes.push(
            "the agent offers no model choice in its sessions; it uses the model of its own configuration".into(),
        );
    }
    if list.efforts.is_empty() {
        list.notes.push("the agent offers no thought-level option, so effort cannot be set through ACP".into());
    }
    list
}

/// Why a JSON-RPC exchange did not produce a result.
#[derive(Debug)]
enum Rpc {
    Error { code: i64, message: String, kind: Option<String> },
    Closed,
    Timeout,
    Cancelled,
}

/// How the prompt turn ended, before it is turned into an outcome.
enum End {
    Stop(String),
    Fail(&'static str, String),
}

struct Client<'a> {
    proc: Streamed,
    sink: &'a dyn EventSink,
    cancel: &'a CancelToken,
    profile: &'a Profile,
    req: &'a RunRequest,
    next_id: u64,
    c: Collected,
    text: String,
    thought: String,
    /// Tool call id -> (kind, title), so later updates and permission requests can be described.
    tools: HashMap<String, (String, String)>,
    /// Tool call id -> its input, for agents whose permission request leaves it out.
    inputs: HashMap<String, Value>,
    /// The actions refused in this turn, by title.
    rejected: Vec<String>,
    /// The agent wrote something after the last refusal.
    answered_since: bool,
    replaying: bool,
    session_id: Option<String>,
    cancel_sent_at: Option<Instant>,
    /// Hufu asked the agent to end this turn.
    stopped_turn: bool,
    /// Tool calls of this turn that have not finished.
    open_tools: HashSet<String>,
    /// The agent's tool calls just finished: the point where a steer message is handed over.
    boundary: bool,
    /// When the turn was cancelled to hand over the requester's messages.
    redirect_at: Option<Instant>,
    /// That cancel was for an interrupt.
    interrupted: bool,
    /// The agent takes images with a prompt.
    takes_images: bool,
    /// The agent takes a message into a running turn (`_session/steering`).
    steers: bool,
    /// Messages sent that way, by request id, until the agent says what became of them.
    steering: HashMap<u64, Vec<Note>>,
    /// Messages a turn ended without: they start the next one.
    carry: Vec<Note>,
}

impl Client<'_> {
    fn send(&mut self, msg: &Value) -> bool {
        self.proc.send_line(&msg.to_string()).is_ok()
    }

    fn call(&mut self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value, Rpc> {
        let id = self.next_id;
        self.next_id += 1;
        if !self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            return Err(Rpc::Closed);
        }
        let deadline = timeout.map(|t| Instant::now() + t);
        let in_turn = method == "session/prompt";
        loop {
            if self.cancel.is_cancelled() {
                if !in_turn {
                    return Err(Rpc::Cancelled);
                }
                match self.cancel_sent_at {
                    None => {
                        self.cancel_sent_at = Some(Instant::now());
                        self.stopped_turn = true;
                        if let Some(sid) = self.session_id.clone() {
                            self.send(
                                &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": sid}}),
                            );
                        }
                    }
                    Some(at) if at.elapsed() >= proc::kill_grace() => {
                        self.redirect_at = None;
                        return Err(Rpc::Cancelled);
                    }
                    Some(_) => {}
                }
            }
            if deadline.map(|d| Instant::now() >= d).unwrap_or(false) {
                return Err(Rpc::Timeout);
            }
            match self.proc.next(self.sink, Duration::from_millis(100)) {
                Step::Line(RawStream::Stdout, line) => {
                    if let Some(result) = self.incoming(&line, id) {
                        return result;
                    }
                }
                Step::Line(RawStream::Stderr, _) | Step::Idle => {}
                Step::Done => return Err(Rpc::Closed),
            }
            if in_turn {
                match self.redirect_at {
                    None => self.redirect_if_asked(),
                    // The agent did not end the turn: leave the messages to the runner, which
                    // continues the session in a new process.
                    Some(at) if at.elapsed() >= proc::kill_grace() => {
                        self.redirect_at = None;
                        return Err(Rpc::Cancelled);
                    }
                    Some(_) => {}
                }
            }
        }
    }

    /// Gives the requester's messages to the agent during its turn. An agent with the steering
    /// extension takes a steer message into the turn. ACP v1 itself has no way to add input to a
    /// running turn, so for the others the turn is cancelled and the session prompted again: once
    /// the agent's tool calls have finished, or for an interrupt at once.
    fn redirect_if_asked(&mut self) {
        let boundary = std::mem::take(&mut self.boundary);
        let Some(mailbox) = &self.req.mailbox else {
            return;
        };
        if self.steers
            && mailbox.most_urgent() == Some(Delivery::Steer)
            && let Some(sid) = self.session_id.clone()
        {
            let mailbox = mailbox.clone();
            let notes = mailbox.take_urgent();
            let id = self.next_id;
            self.next_id += 1;
            let params = json!({"sessionId": sid, "prompt": [{"type": "text", "text": mailbox::prompt_of(&notes)}]});
            if self.send(&json!({"jsonrpc": "2.0", "id": id, "method": "_session/steering", "params": params})) {
                self.steering.insert(id, notes);
            } else {
                mailbox.give_back(notes);
            }
            return;
        }
        let now = match mailbox.most_urgent() {
            Some(Delivery::Interrupt) => true,
            Some(Delivery::Steer) => boundary && self.open_tools.is_empty(),
            _ => false,
        };
        if now && let Some(sid) = self.session_id.clone() {
            self.interrupted = mailbox.most_urgent() == Some(Delivery::Interrupt);
            self.redirect_at = Some(Instant::now());
            self.stopped_turn = true;
            self.send(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": sid}}));
        }
    }

    /// What the agent did with a message sent into its turn: `injected`, or `promptRequired` when the
    /// turn had just ended, which leaves the message for the next prompt.
    fn steered(&mut self, notes: Vec<Note>, msg: &Value) {
        if msg.pointer("/result/outcome").and_then(Value::as_str) == Some("injected") {
            for note in &notes {
                mailbox::delivered(self.sink, note, "steer");
            }
            return;
        }
        if msg.get("error").is_some() {
            // It does not work after all: from now on the way every agent has.
            self.steers = false;
            if let Some(mailbox) = &self.req.mailbox {
                mailbox.give_back(notes);
            }
            return;
        }
        self.carry.extend(notes);
    }

    /// Handles one line from the agent. Returns the response to request `waiting_for`, if this is it.
    fn incoming(&mut self, line: &str, waiting_for: u64) -> Option<Result<Value, Rpc>> {
        let msg: Value = serde_json::from_str(line).ok()?;
        let method = msg.get("method").and_then(Value::as_str);
        match (method, msg.get("id")) {
            (Some(method), Some(id)) if !id.is_null() => {
                let id = id.clone();
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                let reply = self.agent_request(method, &params);
                let body = match reply {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err((code, message)) => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
                    }
                };
                self.send(&body);
                None
            }
            (Some(method), _) => {
                if method == "session/update"
                    && !self.replaying
                    && let Some(update) = msg.pointer("/params/update")
                {
                    self.update(update);
                }
                None
            }
            (None, Some(id)) if id.as_u64().is_some_and(|id| self.steering.contains_key(&id)) => {
                let notes = id.as_u64().and_then(|id| self.steering.remove(&id)).unwrap_or_default();
                self.steered(notes, &msg);
                None
            }
            (None, Some(id)) if id.as_u64() == Some(waiting_for) => {
                if let Some(err) = msg.get("error") {
                    Some(Err(rpc_error(err)))
                } else {
                    Some(Ok(msg.get("result").cloned().unwrap_or(Value::Null)))
                }
            }
            _ => None,
        }
    }

    fn agent_request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "session/request_permission" => Ok(self.permission(params)),
            other => Err((-32601, format!("method not found: {other} (this client advertises no such capability)"))),
        }
    }

    // --- permission policy -------------------------------------------------------------------

    fn permission(&mut self, params: &Value) -> Value {
        let mut call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let id = call.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_string();
        let known = self.tools.get(&id).cloned();
        let kind = call
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| known.as_ref().map(|k| k.0.clone()))
            .or_else(|| call.get("title").and_then(Value::as_str).and_then(acting_kind).map(str::to_string))
            .unwrap_or_else(|| "other".to_string());
        let title = call
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| known.map(|k| k.1))
            .unwrap_or_else(|| kind.clone());
        // The request describes a call by what changed since the last update; what it leaves out
        // is what that said.
        if call.get("rawInput").is_none_or(Value::is_null)
            && let (Some(input), Some(call)) = (self.inputs.get(&id), call.as_object_mut())
        {
            call.insert("rawInput".into(), input.clone());
        }
        self.tools.insert(id.clone(), (kind.clone(), title.clone()));
        let options: Vec<(String, String)> = params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some((
                    o.get("optionId")?.as_str()?.to_string(),
                    o.get("kind").and_then(Value::as_str).unwrap_or("").to_string(),
                ))
            })
            .collect();
        let pick = |wanted: &str| options.iter().find(|(_, k)| k == wanted).map(|(id, _)| id.clone());

        self.flush_text();
        if self.cancel.is_cancelled() || self.stopped_turn {
            return json!({"outcome": {"outcome": "cancelled"}});
        }
        let tier = self.req.permission;
        let (mut allow, mut why) = decide(self.req, self.profile, &kind, &call);
        let question = options.iter().filter(|(_, k)| k == "allow_once").count() > 1;
        if question {
            // Several ways to say yes are a question with answers to choose from. Taking one would
            // tell the agent that the user chose it.
            allow = false;
            why = "the agent asks a person to choose, and nobody is there".to_string();
        }
        if !allow && !question {
            let detail = command_text(&call).or_else(|| paths_of(&call).into_iter().next()).unwrap_or_default();
            let asked = Question { tool: title.clone(), kind: kind.clone(), detail, why: why.clone() };
            match self.req.ask(self.sink, &asked) {
                Some(Answer::Allow) => {
                    allow = true;
                    why = "the requester allowed it".to_string();
                }
                Some(Answer::Deny(said)) => why = said,
                None => {}
            }
            if self.cancel.is_cancelled() {
                return json!({"outcome": {"outcome": "cancelled"}});
            }
        }
        let mut chosen = None;
        if allow {
            chosen = pick("allow_once");
            if chosen.is_none() && self.req.permission == Tier::FullAccess {
                chosen = pick("allow_always");
            }
            if chosen.is_none() {
                allow = false;
                why = "the agent offered no once-only allow option".to_string();
            }
        }
        if !allow {
            chosen = pick("reject_once").or_else(|| pick("reject_always"));
        }
        self.sink.emit(EventBody::PermissionRequest {
            tool: title.clone(),
            kind: kind.clone(),
            decision: if allow { "allow" } else { "reject" }.to_string(),
            why: Some(why.clone()),
        });
        if !allow {
            self.rejected.push(title.clone());
            self.answered_since = false;
            // What would let it through next time, in the same words as for every agent.
            let hint = match kind.as_str() {
                _ if question => None,
                "fetch" if tier == Tier::WorkspaceWrite => Some("`fetch` in the profile's `allow_execute`".to_string()),
                "fetch" if tier == Tier::ReadOnly => {
                    Some("permission `workspace-write` with `fetch` in the profile's `allow_execute`".to_string())
                }
                _ => {
                    let target = command_text(&call).or_else(|| paths_of(&call).into_iter().next()).unwrap_or_default();
                    headless::allow_hint(&kind, &target, tier, &Acp.capabilities(self.profile))
                }
            };
            self.c.deny_with(self.sink, &title, &kind, &why, hint);
        }
        match chosen {
            Some(option) => json!({"outcome": {"outcome": "selected", "optionId": option}}),
            None => json!({"outcome": {"outcome": "cancelled"}}),
        }
    }

    // --- session/update translation ----------------------------------------------------------

    fn flush_text(&mut self) {
        if !self.thought.trim().is_empty() {
            self.c.flush(self.sink);
            self.sink.emit(EventBody::AgentThought { text: std::mem::take(&mut self.thought).trim().to_string() });
        }
        self.thought.clear();
        if !self.text.trim().is_empty() {
            let text = std::mem::take(&mut self.text);
            self.c.message(self.sink, &text);
            self.answered_since = true;
        }
        self.text.clear();
    }

    fn update(&mut self, u: &Value) {
        let text = |key: &str| u.get(key).and_then(Value::as_str);
        match text("sessionUpdate").unwrap_or("") {
            "agent_message_chunk" => {
                if !self.thought.is_empty() {
                    self.flush_text();
                }
                if let Some(c) = u.get("content") {
                    self.text.push_str(&common::text_of(c));
                }
            }
            "agent_thought_chunk" => {
                if !self.text.is_empty() {
                    self.flush_text();
                }
                if let Some(c) = u.get("content") {
                    self.thought.push_str(&common::text_of(c));
                }
            }
            "tool_call" | "tool_call_update" => {
                self.flush_text();
                let id = text("toolCallId").unwrap_or("tool").to_string();
                let known = self.tools.get(&id).cloned();
                let kind = text("kind")
                    .map(str::to_string)
                    .or_else(|| known.as_ref().map(|k| k.0.clone()))
                    .unwrap_or_else(|| "other".into());
                let title =
                    text("title").map(str::to_string).or_else(|| known.map(|k| k.1)).unwrap_or_else(|| kind.clone());
                let status = text("status").unwrap_or(if text("sessionUpdate") == Some("tool_call") {
                    "pending"
                } else {
                    "in_progress"
                });
                self.tools.insert(id.clone(), (kind.clone(), title.clone()));
                if let Some(input) = input_of(u) {
                    self.inputs.insert(id.clone(), input);
                }
                if matches!(status, "pending" | "in_progress") {
                    self.open_tools.insert(id.clone());
                } else {
                    self.open_tools.remove(&id);
                    self.boundary = self.open_tools.is_empty();
                }
                if status == "failed" {
                    self.c.tool_failed(self.sink, &id, &kind, &title, &common::content_text(u));
                } else {
                    self.c.tool(self.sink, &id, &kind, &title, status);
                }
                if status == "completed" && matches!(kind.as_str(), "edit" | "delete" | "move") {
                    for path in paths_of(u) {
                        self.c.touch(&path);
                    }
                }
            }
            "plan" => {
                self.flush_text();
                self.sink
                    .emit(EventBody::Plan { entries: u.get("entries").cloned().unwrap_or(Value::Array(Vec::new())) });
            }
            // How full the context window is (`used` of `size`), not tokens spent, and the
            // session's running cost. The tokens come with each prompt's result.
            "usage_update" => {
                let currency = u.pointer("/cost/currency").and_then(Value::as_str).unwrap_or("USD");
                if let Some(cost) = u.pointer("/cost/amount").and_then(Value::as_f64)
                    && currency.eq_ignore_ascii_case("USD")
                {
                    self.c.session_usage.cost_usd = Some(cost);
                }
            }
            // Something for the user beside the answer, such as a model request that is tried again.
            "notice" => {
                self.flush_text();
                let said = [text("title"), text("description")].into_iter().flatten().collect::<Vec<_>>().join(": ");
                if !said.is_empty() {
                    self.sink.emit(EventBody::warning(said));
                }
            }
            _ => {}
        }
    }

    // --- the session -------------------------------------------------------------------------

    /// Initializes the connection and opens (or resumes) the session. Returns the session id and
    /// the agent's answer, which carries its config options and modes.
    fn open_session(&mut self) -> Result<(String, Value), End> {
        let fail = |why: &'static str, detail: String| Err(End::Fail(why, detail));
        let init = self.call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false, "session": {"notices": {}}},
                "clientInfo": {"name": "hufu", "title": "Hufu", "version": env!("CARGO_PKG_VERSION")}
            }),
            Some(HANDSHAKE),
        );
        let init = match init {
            Ok(v) => v,
            Err(e) => return Err(self.rpc_failure("initialize", e)),
        };
        let version = init.get("protocolVersion").and_then(Value::as_u64).unwrap_or(1);
        if version != 1 {
            return fail(
                reason::PROTOCOL_ERROR,
                format!("the agent speaks ACP protocol version {version}; Hufu supports version 1"),
            );
        }
        let caps = init.get("agentCapabilities").cloned().unwrap_or(Value::Null);
        self.takes_images = caps.pointer("/promptCapabilities/image").and_then(Value::as_bool).unwrap_or(false);
        if !self.req.images.is_empty() && !self.takes_images {
            return fail(
                reason::UNSUPPORTED,
                "the agent takes no images with a prompt: it does not advertise `promptCapabilities.image`".into(),
            );
        }
        // Kimi Code's extension; its place in the answer is outside `agentCapabilities`.
        self.steers = ["/_meta/steering/supported", "/agentCapabilities/_meta/steering/supported"]
            .iter()
            .any(|at| init.pointer(at).and_then(Value::as_bool) == Some(true));
        let offered = init.get("authMethods").and_then(Value::as_array).cloned().unwrap_or_default();

        // A profile that names an auth method wants it called up front (Cursor's documented flow).
        if let Some(method) = self.profile.auth_method.clone()
            && let Err(e) = self.call("authenticate", json!({"methodId": method}), Some(HANDSHAKE))
        {
            return Err(self.rpc_failure("authenticate", e));
        }

        let servers: Vec<Value> = self
            .req
            .mcp_servers
            .iter()
            .map(|s| {
                let command =
                    proc::which(&s.command).map(|p| p.display().to_string()).unwrap_or_else(|| s.command.clone());
                let env: Vec<Value> = s.env.iter().map(|(k, v)| json!({"name": k, "value": v})).collect();
                json!({"name": s.name, "command": command, "args": s.args, "env": env})
            })
            .collect();
        let cwd = self.req.cwd.display().to_string();
        let extra = caps.pointer("/sessionCapabilities/additionalDirectories").is_some_and(|v| !v.is_null());
        if !self.req.add_dirs.is_empty() && !extra {
            return fail(
                reason::UNSUPPORTED,
                "the agent does not take directories beside its workspace (`add_dirs`): it does not advertise \
                 `additionalDirectories`"
                    .into(),
            );
        }
        let dirs: Vec<String> = self.req.add_dirs.iter().map(|d| d.display().to_string()).collect();
        let place = |mut params: Value| {
            if !dirs.is_empty() {
                params["additionalDirectories"] = json!(dirs);
            }
            params
        };
        let open = |me: &mut Self| -> Result<(String, Value), Rpc> {
            match &me.req.resume_session {
                None => {
                    let r =
                        me.call("session/new", place(json!({"cwd": cwd, "mcpServers": servers})), Some(HANDSHAKE))?;
                    let id = r.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
                    Ok((id, r))
                }
                Some(id) if me.req.fork => {
                    let can = caps.pointer("/sessionCapabilities/fork").is_some_and(|v| !v.is_null() && v != false);
                    if !can {
                        return Err(Rpc::Error {
                            code: -32601,
                            message:
                                "the agent cannot fork a session: it does not advertise `sessionCapabilities.fork`"
                                    .into(),
                            kind: None,
                        });
                    }
                    let params = place(json!({"sessionId": id, "cwd": cwd, "mcpServers": servers}));
                    let r = me.call("session/fork", params, Some(HANDSHAKE))?;
                    let copy = r.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
                    Ok((copy, r))
                }
                Some(id) => {
                    let params = place(json!({"sessionId": id, "cwd": cwd, "mcpServers": servers}));
                    let can_resume = caps
                        .pointer("/sessionCapabilities/resume")
                        .map(|v| !v.is_null() && v != &Value::Bool(false))
                        .unwrap_or(false);
                    let can_load = caps.get("loadSession").and_then(Value::as_bool).unwrap_or(false);
                    if can_resume {
                        let r = me.call("session/resume", params, Some(HANDSHAKE))?;
                        Ok((id.clone(), r))
                    } else if can_load {
                        me.replaying = true;
                        let r = me.call("session/load", params, Some(HANDSHAKE));
                        me.replaying = false;
                        Ok((id.clone(), r?))
                    } else {
                        Err(Rpc::Error {
                            code: -32601,
                            message: "the agent can neither resume nor load sessions".into(),
                            kind: None,
                        })
                    }
                }
            }
        };
        let opened = match open(self) {
            Err(Rpc::Error { code: -32000, .. }) if self.profile.auth_method.is_none() => {
                // Not logged in. Try the methods that need nobody, in the order the agent lists them
                // (Grok offers `xai.api_key`, then `cached_token`), until one is accepted. Any
                // other method may open a browser or replace a saved login, so Hufu leaves those
                // to the user, or to a profile that names one.
                let mut tried = Err(Rpc::Error { code: -32000, message: wants_login(&offered), kind: None });
                for method in offered.iter().filter(|m| needs_nobody(m, &self.req.env)) {
                    let id = method.get("id").and_then(Value::as_str).unwrap_or("");
                    tried = self.call("authenticate", json!({"methodId": id}), Some(HANDSHAKE)).map(|_| ());
                    if tried.is_ok() {
                        break;
                    }
                }
                match tried {
                    Ok(()) => open(self),
                    Err(e) => return Err(self.rpc_failure("authenticate", e)),
                }
            }
            other => other,
        };
        let (session_id, opened) = match opened {
            Ok(v) => v,
            Err(e) => return Err(self.rpc_failure("session/new", e)),
        };
        if session_id.is_empty() {
            return fail(reason::PROTOCOL_ERROR, "the agent returned no session id".into());
        }
        self.session_id = Some(session_id.clone());
        self.c.session = Some(session_id.clone());
        Ok((session_id, opened))
    }

    fn session(&mut self) -> End {
        let (session_id, opened) = match self.open_session() {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut options = opened.get("configOptions").cloned().unwrap_or(Value::Null);
        if let Some(model) = self.req.model.clone() {
            let what = format!("model `{model}`");
            match self.set_option(&session_id, &options, "model", std::slice::from_ref(&model), &what) {
                // The other options can depend on the model, such as the effort levels it has.
                Ok(Some(changed)) => options = changed,
                Ok(None) => {}
                Err(e) => return e,
            }
        }
        if self.req.effort != Effort::Default
            && let Err(e) = self.set_effort(&session_id, &options)
        {
            return e;
        }
        self.select_mode(&session_id, &options, &opened);

        let mut images = Vec::new();
        for path in &self.req.images {
            match image::encoded(path) {
                Ok((media, data)) => images.push(json!({"type": "image", "mimeType": media, "data": data})),
                Err(e) => return End::Fail(reason::UNSUPPORTED, e),
            }
        }
        let mut text = self.req.prompt.clone();
        loop {
            let prompt = match &self.req.output_schema {
                Some(schema) => instruct_json(&text, schema),
                None => text.clone(),
            };
            self.rejected.clear();
            self.answered_since = true;
            self.stopped_turn = false;
            let mut content = vec![json!({"type": "text", "text": prompt})];
            content.append(&mut images);
            let params = json!({"sessionId": session_id, "prompt": content});
            let mut answer = self.call("session/prompt", params.clone(), None);
            // Kimi starts a turn of its own when a background task ends, and takes no prompt until
            // it is over.
            while matches!(&answer, Err(Rpc::Error { kind: Some(kind), .. }) if kind == "turn.agent_busy") {
                if let Err(e) = self.wait(Duration::from_secs(1)) {
                    answer = Err(e);
                    break;
                }
                self.flush_text();
                answer = self.call("session/prompt", params.clone(), None);
            }
            let end = match answer {
                Ok(r) => {
                    // The tokens this prompt turn used (ACP's end-turn usage); a job adds its turns.
                    // Grok Build puts them in `_meta`, under the same names.
                    let usage = r.get("usage").or_else(|| r.pointer("/_meta/usage"));
                    if let Some(u) = usage.filter(|u| u.is_object()) {
                        self.c.usage.add(&Usage {
                            input_tokens: common::num(u, "inputTokens"),
                            output_tokens: common::num(u, "outputTokens"),
                            cached_input_tokens: common::num(u, "cachedReadTokens"),
                            reasoning_tokens: common::num(u, "thoughtTokens").or(common::num(u, "reasoningTokens")),
                            total_tokens: common::num(u, "totalTokens"),
                            cost_usd: None,
                        });
                    }
                    End::Stop(r.get("stopReason").and_then(Value::as_str).unwrap_or("end_turn").to_string())
                }
                Err(e) => self.rpc_failure("session/prompt", e),
            };
            // Messages from the requester: the next prompt in the same session and process.
            let redirected = self.redirect_at.take();
            let interrupted = std::mem::take(&mut self.interrupted);
            let Some(mailbox) = self.req.mailbox.clone() else {
                return end;
            };
            // A message sent into the turn as it ended: the agent still says whether it took it.
            let until = Instant::now() + proc::kill_grace();
            while !self.steering.is_empty() && Instant::now() < until {
                if self.wait(Duration::from_millis(50)).is_err() {
                    break;
                }
            }
            let mut carried: Vec<Note> = self.steering.drain().flat_map(|(_, notes)| notes).collect();
            carried.append(&mut self.carry);
            if self.cancel.is_cancelled() {
                mailbox.give_back(carried);
                return end;
            }
            let notes = match &end {
                End::Stop(stop) if stop == "end_turn" && !carried.is_empty() => {
                    carried.extend(mailbox.take());
                    carried
                }
                End::Stop(stop) if stop == "end_turn" => match mailbox.take_or_close() {
                    Some(notes) => notes,
                    None => return end,
                },
                // Cancelled by us and answered in time: the session goes on.
                End::Stop(stop) if stop == "cancelled" && redirected.is_some() => {
                    carried.extend(mailbox.take());
                    carried
                }
                _ => {
                    mailbox.give_back(carried);
                    return end;
                }
            };
            self.flush_text();
            let via = if interrupted {
                "interrupt"
            } else if redirected.is_some() {
                "steer"
            } else {
                "turn"
            };
            self.sink.emit(EventBody::Turn {
                n: 0,
                resumed: true,
                messages: notes.iter().map(|n| n.id.clone()).collect(),
            });
            for note in &notes {
                mailbox::delivered(self.sink, note, via);
            }
            self.cancel_sent_at = None;
            self.open_tools.clear();
            self.boundary = false;
            text = mailbox::turn_prompt(&notes, redirected.is_some(), interrupted);
        }
    }

    fn rpc_failure(&mut self, method: &str, e: Rpc) -> End {
        match e {
            Rpc::Cancelled => End::Stop("cancelled".into()),
            Rpc::Timeout => End::Fail(reason::PROTOCOL_ERROR, format!("the agent did not answer `{method}` in time")),
            Rpc::Closed => End::Fail(reason::PROTOCOL_ERROR, format!("the agent exited before answering `{method}`")),
            Rpc::Error { code: -32000, message, .. } => {
                End::Fail(reason::AUTH_REQUIRED, format!("{message} (log in with the agent's own login command first)"))
            }
            Rpc::Error { code, message, .. } if common::looks_like_auth_error(&message) => End::Fail(
                reason::AUTH_REQUIRED,
                format!("{message} (code {code}; log in with the agent's own login command first)"),
            ),
            Rpc::Error { code, message, .. } if common::looks_like_rate_limit(&message) => {
                self.c.retryable = true;
                End::Fail(reason::RATE_LIMITED, format!("`{method}` failed: {message} (code {code})"))
            }
            Rpc::Error { code, message, .. } => {
                End::Fail(reason::AGENT_ERROR, format!("`{method}` failed: {message} (code {code})"))
            }
        }
    }

    /// Reads what the agent says while Hufu has nothing to ask of it.
    fn wait(&mut self, pause: Duration) -> Result<(), Rpc> {
        let until = Instant::now() + pause;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if self.cancel.is_cancelled() {
                return Err(Rpc::Cancelled);
            }
            match self.proc.next(self.sink, left.min(Duration::from_millis(100))) {
                Step::Line(RawStream::Stdout, line) => {
                    // Request ids start at 1, so this waits for no answer.
                    self.incoming(&line, 0);
                }
                Step::Line(RawStream::Stderr, _) | Step::Idle => {}
                Step::Done => return Err(Rpc::Closed),
            }
        }
        Ok(())
    }

    /// Sets the config option of `category` to the first of `wanted` the agent offers. Returns the
    /// agent's options after that, when it says them.
    fn set_option(
        &mut self,
        session: &str,
        options: &Value,
        category: &str,
        wanted: &[String],
        what: &str,
    ) -> Result<Option<Value>, End> {
        let option = find_option(options, category);
        let Some(option) = option else {
            return Err(End::Fail(
                reason::UNSUPPORTED,
                format!(
                    "the agent advertises no `{category}` option, so {what} cannot be honoured; leave it unset for this profile"
                ),
            ));
        };
        let values = option_values(option);
        let hit = wanted.iter().find_map(|w| {
            values.iter().find(|(value, name)| value.eq_ignore_ascii_case(w) || name.eq_ignore_ascii_case(w))
        });
        let Some((value, _)) = hit else {
            let offered = values.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>().join(", ");
            return Err(End::Fail(
                reason::UNSUPPORTED,
                format!("the agent does not offer {what}; it accepts: {offered}"),
            ));
        };
        let config_id = option.get("id").and_then(Value::as_str).unwrap_or(category).to_string();
        match self.call(
            "session/set_config_option",
            json!({"sessionId": session, "configId": config_id, "value": value}),
            Some(HANDSHAKE),
        ) {
            Ok(r) => Ok(r.get("configOptions").filter(|o| o.is_array()).cloned()),
            Err(e) => Err(self.rpc_failure("session/set_config_option", e)),
        }
    }

    fn set_effort(&mut self, session: &str, options: &Value) -> Result<(), End> {
        let aliases = |e: &Effort| -> Vec<String> {
            match e {
                Effort::Off => vec!["off".into(), "none".into(), "disabled".into()],
                Effort::XHigh => {
                    ["xhigh", "extra-high", "extra_high", "extra high", "x-high", "extra"].map(String::from).to_vec()
                }
                Effort::Max => vec!["max".into(), "maximum".into()],
                Effort::Native(v) => vec![v.clone()],
                other => vec![other.to_string()],
            }
        };
        let wanted = self.req.effort.clone();
        let what = format!("effort `{wanted}`");
        match self.set_option(session, options, "thought_level", &aliases(&wanted), &what) {
            Ok(_) => Ok(()),
            Err(End::Fail(why, detail))
                if why == reason::UNSUPPORTED && self.profile.effort_fallback == EffortFallback::Nearest =>
            {
                let mut order: Vec<Effort> = Effort::SCALE.to_vec();
                let rank = wanted.rank().unwrap_or(2);
                order.sort_by_key(|e| ((e.rank().unwrap_or(0) - rank).abs(), e.rank()));
                for candidate in order.into_iter().filter(|e| *e != wanted) {
                    if self.set_option(session, options, "thought_level", &aliases(&candidate), &what).is_ok() {
                        self.sink.emit(EventBody::warning(format!(
                            "effort `{wanted}` is not offered by the agent; using nearest level `{candidate}`"
                        )));
                        return Ok(());
                    }
                }
                Err(End::Fail(why, detail))
            }
            Err(e) => Err(e),
        }
    }

    /// Puts the session into the mode that fits the tier ([`mode_for`]), whatever mode the user's
    /// own configuration starts it in. The mode is the `mode` config option, or the older `modes`
    /// field of agents without one.
    fn select_mode(&mut self, session: &str, options: &Value, opened: &Value) {
        let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
        let option = find_option(options, "mode");
        let (current, modes): (Option<String>, Vec<String>) = match option {
            Some(o) => (text(o, "currentValue"), option_values(o).into_iter().map(|(value, _)| value).collect()),
            None => {
                let modes = opened.get("modes").unwrap_or(&Value::Null);
                let all = modes.get("availableModes").and_then(Value::as_array).into_iter().flatten();
                (text(modes, "currentModeId"), all.filter_map(|m| text(m, "id")).collect())
            }
        };
        let Some(mode) = mode_for(self.req.permission, current.as_deref().unwrap_or(""), &modes) else {
            return;
        };
        let (method, params) = match option.and_then(|o| text(o, "id")) {
            Some(id) => ("session/set_config_option", json!({"sessionId": session, "configId": id, "value": mode})),
            None => ("session/set_mode", json!({"sessionId": session, "modeId": mode})),
        };
        if self.call(method, params, Some(HANDSHAKE)).is_err() {
            self.sink.emit(EventBody::warning(format!(
                "could not switch the agent to its `{mode}` mode; relying on permission answers"
            )));
        }
    }

    /// Ends the agent after a session that only listed models, and returns the tail of its stderr.
    fn close(mut self) -> String {
        self.proc.close_stdin();
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if let Step::Done = self.proc.next(self.sink, Duration::from_millis(50)) {
                break;
            }
        }
        let ended = self.proc.finish(self.cancel);
        proc::tail(ended.stderr_tail.trim(), 600)
    }

    fn finish(mut self, end: End) -> RunOutcome {
        self.flush_text();
        self.proc.close_stdin();
        // Give the agent a moment to exit by itself once its stdin is closed.
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if let Step::Done = self.proc.next(self.sink, Duration::from_millis(50)) {
                break;
            }
        }
        let mut ended = self.proc.finish(self.cancel);
        // The process is always stopped by Hufu, so its exit code says nothing about the turn.
        ended.exit_code = Some(0);
        ended.stderr_tail = proc::tail(&ended.stderr_tail, 1500);
        let stderr = ended.stderr_tail.clone();
        let login_hint = "log in with the agent's own login command first";
        let ours = self.stopped_turn || self.cancel.is_cancelled();
        match end {
            // OpenCode and Grok end the turn as cancelled when an action is refused, Qwen Code
            // without another word.
            End::Stop(stop)
                if !ours
                    && !self.rejected.is_empty()
                    && (stop == "cancelled" || stop == "end_turn" && !self.answered_since) =>
            {
                ended.cancelled = false;
                let refused = self.rejected.join("; ");
                let mut out = self.c.outcome(self.sink, ended, self.req, true, login_hint);
                out.status = hufu_contract::RunStatus::Failed;
                out.reason = Some(reason::PERMISSION_DENIED.to_string());
                out.detail = Some(format!("the agent ended its turn because an action was refused ({refused})"));
                out.structured_output = None;
                out.unfinished = Some(Unfinished::Refused);
                out
            }
            End::Stop(stop) => match stop.as_str() {
                "end_turn" => {
                    ended.cancelled = false;
                    self.c.outcome(self.sink, ended, self.req, true, login_hint)
                }
                "cancelled" if ours => {
                    ended.cancelled = true;
                    self.c.outcome(self.sink, ended, self.req, true, login_hint)
                }
                other => {
                    ended.cancelled = false;
                    let mut out = self.c.outcome(self.sink, ended, self.req, true, login_hint);
                    common::check_stop_reason(&mut out, other);
                    out
                }
            },
            End::Fail(why, detail) => {
                ended.cancelled = false;
                let retryable = self.c.retryable;
                let mut out = self.c.outcome(self.sink, ended, self.req, true, login_hint);
                out.status = hufu_contract::RunStatus::Failed;
                out.reason = Some(why.to_string());
                out.detail = Some(if stderr.is_empty() || why == reason::UNSUPPORTED {
                    detail
                } else {
                    format!("{detail}\n{stderr}")
                });
                out.retryable = retryable;
                out.structured_output = None;
                out
            }
        }
    }
}

/// What a JSON-RPC error says. The message can be as little as "Internal error", with the reason in
/// `data`: a text, or an object with `details` or `message`, and a `code` that names the kind.
fn rpc_error(err: &Value) -> Rpc {
    let mut message = err.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string();
    let data = err.get("data").unwrap_or(&Value::Null);
    let text = |key: &str| data.get(key).and_then(Value::as_str);
    let kind = text("code").map(str::to_string);
    for more in [data.as_str(), text("details"), text("message"), text("errorName"), kind.as_deref()] {
        let more = common::title_of(&json!(more.unwrap_or("").trim()));
        if !more.is_empty() && !message.contains(&more) {
            message = format!("{message}: {more}");
        }
    }
    Rpc::Error { code: err.get("code").and_then(Value::as_i64).unwrap_or(-32603), message, kind }
}

/// The kind of a call that came without one, from its title, which is the tool's name for a call of
/// a subagent in Kimi. Only kinds that are checked further: a name is no proof that a tool only reads.
fn acting_kind(title: &str) -> Option<&'static str> {
    Some(common::tool_kind(title)).filter(|k| matches!(*k, "edit" | "delete" | "move" | "execute" | "fetch"))
}

/// What a tool call is about to do: its `rawInput`, or for an agent that streams the input as
/// text first (Kimi), that text once it is a whole JSON object.
fn input_of(call: &Value) -> Option<Value> {
    if let Some(raw) = call.get("rawInput").filter(|r| r.as_object().is_some_and(|o| !o.is_empty())) {
        return Some(raw.clone());
    }
    let first = call.get("content").and_then(Value::as_array)?.first()?;
    let text = first.pointer("/content/text").and_then(Value::as_str)?;
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object)
}

/// The mode to put a session into, if it needs another than `current`: a planning mode at
/// read-only, a second control on top of the permission answers. Above that, out of a planning
/// mode, and at workspace-write into the one that asks (`default` in most agents, `approve` in
/// Goose), so that Hufu decides and not the agent.
fn mode_for(tier: Tier, current: &str, modes: &[String]) -> Option<String> {
    const PLANNING: &[&str] = &["plan", "read-only", "readonly", "ask"];
    let exact = |wanted: &[&str]| wanted.iter().find_map(|w| modes.iter().find(|m| m.eq_ignore_ascii_case(w)));
    // `plan` in `plan_mode` or `architect-plan`, but not `ask` in `task`.
    let is = |mode: &str, want: &str| {
        let mode = mode.to_ascii_lowercase().replace([' ', '_', ':', '/', '#', '.'], "-");
        format!("-{mode}-").contains(&format!("-{want}-"))
    };
    let planning = |mode: &str| PLANNING.iter().any(|want| is(mode, want));
    let wanted = match tier {
        Tier::ReadOnly => PLANNING.iter().find_map(|want| modes.iter().find(|m| is(m, want))),
        Tier::WorkspaceWrite => exact(&["default", "approve"])
            .or_else(|| if planning(current) { exact(&["agent", "build", "code"]) } else { None }),
        Tier::FullAccess if planning(current) => exact(&["default", "agent", "build", "code", "approve"]),
        Tier::FullAccess => None,
    };
    wanted.filter(|m| m.as_str() != current).cloned()
}

/// The config option for a reserved category. Agents that leave out `category` are matched by a
/// few common ids instead (`thinking` and `effort` for the thought level).
fn find_option<'v>(options: &'v Value, category: &str) -> Option<&'v Value> {
    let aliases: &[&str] = match category {
        "thought_level" => &["thinking", "effort", "reasoning_effort", "reasoning"],
        _ => &[],
    };
    let all = options.as_array().map(Vec::as_slice).unwrap_or_default();
    all.iter().find(|o| o.get("category").and_then(Value::as_str) == Some(category)).or_else(|| {
        all.iter().find(|o| {
            o.get("category").is_none_or(Value::is_null)
                && o.get("id")
                    .and_then(Value::as_str)
                    .map(|id| id == category || aliases.contains(&id))
                    .unwrap_or(false)
        })
    })
}

fn option_values(option: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in option.get("options").and_then(Value::as_array).into_iter().flatten() {
        if let Some(group) = entry.get("options").and_then(Value::as_array) {
            for inner in group {
                push_value(&mut out, inner);
            }
        } else {
            push_value(&mut out, entry);
        }
    }
    out
}

fn push_value(out: &mut Vec<(String, String)>, entry: &Value) {
    if let Some(value) = entry.get("value").and_then(Value::as_str) {
        let name = entry.get("name").and_then(Value::as_str).unwrap_or(value);
        out.push((value.to_string(), name.to_string()));
    }
}

/// Every path a tool call says it touches: its locations and its diff contents.
fn paths_of(call: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for loc in call.get("locations").and_then(Value::as_array).into_iter().flatten() {
        if let Some(p) = loc.get("path").and_then(Value::as_str) {
            out.push(p.to_string());
        }
    }
    for item in call.get("content").and_then(Value::as_array).into_iter().flatten() {
        if item.get("type").and_then(Value::as_str) == Some("diff")
            && let Some(p) = item.get("path").and_then(Value::as_str)
        {
            out.push(p.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Resolves `.` and `..` without touching the file system, so that a path which does not exist
/// yet can still be compared with the workspace.
fn normalize(path: &Path, base: &Path) -> PathBuf {
    let joined = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether `path`, relative to the workspace if it is relative, lies in the directory `root`.
fn inside(path: &str, workspace: &Path, root: &Path) -> bool {
    let root = normalize(root, workspace);
    let target = normalize(Path::new(path), workspace);
    let root_real = std::fs::canonicalize(&root).unwrap_or(root.clone());
    target.starts_with(&root) || target.starts_with(&root_real)
}

/// The command line of an `execute` call. Agents name the field as they like; Antigravity writes
/// `CommandLine`.
fn command_text(call: &Value) -> Option<String> {
    let raw = call.get("rawInput")?.as_object()?;
    let field = |name: &str| raw.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value);
    let cmd = field("command").or_else(|| field("cmd")).or_else(|| field("commandLine"))?;
    match cmd {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    }
}

/// The tier policy: should this tool call be allowed, and why. The run's allowed commands
/// (`RunRequest::allowed_commands`) are Hufu's read-only ones, and at workspace-write also the
/// profile's `allow_execute` prefixes.
pub(crate) fn decide(req: &RunRequest, profile: &Profile, kind: &str, call: &Value) -> (bool, String) {
    let tier = req.permission;
    if tier == Tier::FullAccess {
        return (true, "full-access allows every request".into());
    }
    if matches!(kind, "read" | "search" | "think") {
        return (true, format!("`{kind}` is allowed at {tier}"));
    }
    if kind == "execute" {
        let Some(command) = command_text(call) else {
            return (
                false,
                "the command text was not given, so it cannot be matched against the allowed commands".into(),
            );
        };
        let trimmed = command.trim();
        if headless::command_allowed(trimmed, &req.allowed_commands) {
            return (true, "every part of the command is among the run's allowed commands".into());
        }
        let chained = ["&&", "||", ";", "|", "`", "$(", ">", "<", "\n"].iter().any(|op| trimmed.contains(op));
        return (
            false,
            if chained {
                "the command chains, redirects or pipes into a command that is not allowed".into()
            } else {
                "the command is not among the run's allowed commands (Hufu's read-only commands, and at workspace-write the profile's `allow_execute`)".into()
            },
        );
    }
    if tier == Tier::ReadOnly {
        return (false, format!("`{kind}` is not allowed at read-only"));
    }
    match kind {
        "edit" | "delete" | "move" => {
            let paths = paths_of(call);
            if paths.is_empty() {
                return (false, format!("`{kind}` gave no path, so it cannot be confined to the workspace"));
            }
            let dirs = || std::iter::once(&req.cwd).chain(&req.add_dirs);
            match paths.iter().find(|p| !dirs().any(|d| inside(p, &req.cwd, d))) {
                Some(outside) => (false, format!("`{outside}` is outside the workspace")),
                None => (true, "all paths are inside the workspace".into()),
            }
        }
        "fetch" => {
            if profile.allow_execute.iter().any(|p| p == "fetch") {
                (true, "`fetch` is listed in `allow_execute`".into())
            } else {
                (false, "network fetches need the entry `fetch` in the profile's `allow_execute` list".into())
            }
        }
        other => (false, format!("`{other}` is not allowed at workspace-write")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    #[test]
    fn unverified_profiles_only_offer_full_access() {
        let mut p = profile("acp");
        p.command = vec!["kimi".into(), "acp".into()];
        assert_eq!(Acp.capabilities(&p).permission_tiers, [Tier::FullAccess]);
        assert!(Acp.plan(&p, &request(Tier::ReadOnly)).unwrap_err().0.contains("unverified"));
        p.permission_requests = PermissionRequests::Verified;
        assert_eq!(Acp.capabilities(&p).permission_tiers.len(), 3);
        let plan = Acp.plan(&p, &request(Tier::ReadOnly)).unwrap();
        assert_eq!((plan.program.as_str(), plan.args.as_slice()), ("kimi", &["acp".to_string()][..]));
        p.command.clear();
        assert!(Acp.plan(&p, &request(Tier::FullAccess)).is_err());
    }

    #[test]
    fn tier_policy_matches_the_contract() {
        let ws = std::env::temp_dir().join("hufu-acp-ws");
        let mut p = profile("acp");
        let none = Value::Null;
        let decide = |tier: Tier, p: &Profile, ws: &Path, kind: &str, call: &Value| {
            let mut req = request(tier);
            req.cwd = ws.to_path_buf();
            req.add_dirs = vec![ws.join("../shared")];
            req.allowed_commands = headless::allowed_commands(p, tier);
            super::decide(&req, p, kind, call)
        };
        assert!(decide(Tier::FullAccess, &p, &ws, "execute", &none).0);
        assert!(decide(Tier::ReadOnly, &p, &ws, "read", &none).0);
        assert!(decide(Tier::ReadOnly, &p, &ws, "search", &none).0);
        assert!(!decide(Tier::ReadOnly, &p, &ws, "edit", &none).0);
        assert!(!decide(Tier::ReadOnly, &p, &ws, "fetch", &none).0);
        // Hufu's read-only commands run at every tier, alone or piped into each other.
        let look = json!({"rawInput": {"command": "ls -la src | grep rs"}});
        assert!(decide(Tier::ReadOnly, &p, &ws, "execute", &look).0);
        let write = json!({"rawInput": {"command": "ls > files.txt"}});
        assert!(!decide(Tier::ReadOnly, &p, &ws, "execute", &write).0);

        let inside_edit = json!({"locations": [{"path": ws.join("src/a.rs")}]});
        let outside_edit = json!({"locations": [{"path": ws.join("../elsewhere/a.rs")}]});
        assert!(decide(Tier::WorkspaceWrite, &p, &ws, "edit", &inside_edit).0);
        assert!(!decide(Tier::WorkspaceWrite, &p, &ws, "edit", &outside_edit).0);
        let shared_edit = json!({"locations": [{"path": ws.join("../shared/a.rs")}]});
        assert!(decide(Tier::WorkspaceWrite, &p, &ws, "edit", &shared_edit).0, "an extra directory of the job");
        assert!(!decide(Tier::WorkspaceWrite, &p, &ws, "edit", &none).0, "an edit with no path cannot be confined");

        let test_cmd = json!({"rawInput": {"command": "npm test -- auth"}});
        assert!(!decide(Tier::WorkspaceWrite, &p, &ws, "execute", &test_cmd).0);
        p.allow_execute = vec!["npm test".into()];
        assert!(decide(Tier::WorkspaceWrite, &p, &ws, "execute", &test_cmd).0);
        let agy = json!({"rawInput": {"CommandLine": "ls -la && npm test", "WaitMsBeforeAsync": 5000}});
        assert!(decide(Tier::WorkspaceWrite, &p, &ws, "execute", &agy).0, "every part is allowed");
        let sneaky = json!({"rawInput": {"command": "npm test && rm -rf ~"}});
        assert!(!decide(Tier::WorkspaceWrite, &p, &ws, "execute", &sneaky).0);
        let lookalike = json!({"rawInput": {"command": "npm testify"}});
        assert!(!decide(Tier::WorkspaceWrite, &p, &ws, "execute", &lookalike).0);
        assert!(!decide(Tier::WorkspaceWrite, &p, &ws, "fetch", &none).0);
        p.allow_execute.push("fetch".into());
        assert!(decide(Tier::WorkspaceWrite, &p, &ws, "fetch", &none).0);
    }

    #[test]
    fn only_logins_that_need_nobody_are_called() {
        let env: std::collections::BTreeMap<String, String> = [("GEMINI_API_KEY".to_string(), "k".to_string())].into();
        let none = Default::default();
        let method = |id: &str| json!({"id": id, "name": id});
        // What `agy acp` 1.5.31 and Gemini CLI list, whatever is set up.
        assert!(needs_nobody(&method("gemini-api-key"), &env) && !needs_nobody(&method("gemini-api-key"), &none));
        for browser in ["oauth-personal", "agent-platform", "grok.com", "oidc", "chat-gpt", "api-key"] {
            assert!(!needs_nobody(&method(browser), &env), "{browser}");
        }
        // Grok lists these only when it has the key or the token.
        assert!(needs_nobody(&method("xai.api_key"), &none) && needs_nobody(&method("cached_token"), &none));
        let named = json!({"id": "x", "type": "env_var", "vars": [{"name": "GEMINI_API_KEY"}, {"name": "Y", "optional": true}]});
        assert!(needs_nobody(&named, &env) && !needs_nobody(&named, &none));
        assert!(!needs_nobody(&json!({"id": "t", "type": "terminal"}), &env));
        assert!(wants_login(&[method("oauth-personal")]).ends_with("the agent offers: oauth-personal"));
    }

    #[test]
    fn errors_carry_the_reason_the_agent_puts_beside_the_message() {
        let message = |err: Value| match rpc_error(&err) {
            Rpc::Error { message, .. } => message,
            _ => unreachable!(),
        };
        assert_eq!(
            message(json!({"message": "Internal error", "data": "no such model"})),
            "Internal error: no such model"
        );
        assert_eq!(message(json!({"message": "Internal error", "data": {"details": "boom"}})), "Internal error: boom");
        let limited = message(json!({"message": "Failed", "data": {"code": "provider.rate_limit"}}));
        assert!(common::looks_like_rate_limit(&limited), "{limited}");
        assert_eq!(message(json!({"message": "boom", "data": {"message": "boom", "stack": ["x"]}})), "boom");
    }

    #[test]
    fn the_mode_fits_the_tier() {
        let pick = |tier, current: &str, modes: &[&str]| {
            mode_for(tier, current, &modes.iter().map(|m| m.to_string()).collect::<Vec<_>>())
        };
        // agy, Kimi and Claude Code; Goose; Cursor; OpenCode.
        let agy = ["default", "accept-edits", "auto", "plan"];
        let goose = ["auto", "approve", "smart_approve", "chat"];
        assert_eq!(pick(Tier::ReadOnly, "default", &agy).as_deref(), Some("plan"));
        assert_eq!(pick(Tier::WorkspaceWrite, "auto", &agy).as_deref(), Some("default"));
        assert_eq!(pick(Tier::WorkspaceWrite, "default", &agy), None);
        assert_eq!(pick(Tier::WorkspaceWrite, "auto", &goose).as_deref(), Some("approve"));
        assert_eq!(pick(Tier::WorkspaceWrite, "plan", &["agent", "plan", "ask"]).as_deref(), Some("agent"));
        assert_eq!(pick(Tier::FullAccess, "plan", &["build", "plan"]).as_deref(), Some("build"));
        assert_eq!(pick(Tier::FullAccess, "auto", &agy), None, "only a planning mode keeps a job from working");
        assert_eq!(pick(Tier::ReadOnly, "", &[]), None);
        // Some agents use URIs as ids. A mode named `task` asks nothing.
        assert_eq!(
            pick(Tier::ReadOnly, "x#agent", &["x#agent", "https://x.dev/modes#plan"]).as_deref(),
            Some("https://x.dev/modes#plan")
        );
        assert_eq!(
            (pick(Tier::ReadOnly, "task", &["task"]), pick(Tier::FullAccess, "task", &["task", "default"])),
            (None, None)
        );
    }

    #[test]
    fn a_name_never_makes_a_call_harmless() {
        assert_eq!((acting_kind("Bash"), acting_kind("Write")), (Some("execute"), Some("edit")));
        for name in ["open_door", "deploy_plan", "TaskStop", "list_and_go", "AskUserQuestion"] {
            assert_eq!(acting_kind(name), None, "{name}");
        }
    }

    #[test]
    fn a_streamed_input_counts_once_it_is_whole() {
        let streamed =
            |text: &str| json!({"content": [{"type": "content", "content": {"type": "text", "text": text}}]});
        assert_eq!(input_of(&streamed("{\"command\": \"npm te")), None);
        assert_eq!(input_of(&streamed("{\"command\": \"npm test\"}")).unwrap()["command"], "npm test");
        assert_eq!(input_of(&json!({"rawInput": {"command": "ls"}})).unwrap()["command"], "ls");
        assert_eq!(input_of(&json!({"rawInput": {}})), None);
    }

    #[test]
    fn options_are_found_by_category_then_by_common_ids() {
        let options = json!([
            {"id": "m", "category": "model", "options": []},
            {"id": "thinking", "options": [{"value": "high", "name": "High"}]}
        ]);
        assert_eq!(find_option(&options, "model").unwrap()["id"], "m");
        assert_eq!(find_option(&options, "thought_level").unwrap()["id"], "thinking");
        assert!(find_option(&options, "mode").is_none());
        let tagged = json!([{"id": "effort", "category": "_custom"}, {"id": "t", "category": "thought_level"}]);
        assert_eq!(find_option(&tagged, "thought_level").unwrap()["id"], "t");
    }

    #[test]
    fn config_option_values_include_groups() {
        let opt = json!({"id": "model", "options": [{"value": "a", "name": "A"}, {"group": "g", "name": "G", "options": [{"value": "b", "name": "B"}]}]});
        assert_eq!(option_values(&opt), [("a".to_string(), "A".to_string()), ("b".to_string(), "B".to_string())]);
    }

    #[test]
    fn models_come_from_config_options_or_the_older_models_field() {
        let opened = json!({"configOptions": [
            {"id": "model", "category": "model", "currentValue": "b", "options": [{"value": "a", "name": "A"}, {"value": "b", "name": "b"}]},
            {"id": "thinking", "currentValue": "high", "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]},
            {"id": "fast", "category": "speed", "type": "boolean", "currentValue": false}
        ]});
        let list = models_of(&opened, "x".into());
        assert!(
            list.notes.iter().any(|n| n.contains("speed option `fast` (on or off, currently off)")),
            "{:?}",
            list.notes
        );
        assert_eq!(list.models.len(), 2);
        assert!(list.models[1].default && list.models[1].name.is_none());
        assert_eq!(list.models[0].name.as_deref(), Some("A"));
        assert_eq!(list.efforts, ["low", "high"]);
        let older = json!({"models": {"currentModelId": "m2", "availableModels": [{"modelId": "m1", "name": "One"}, {"modelId": "m2", "name": "m2"}]}});
        let list = models_of(&older, "x".into());
        assert_eq!(list.models[0].name.as_deref(), Some("One"));
        assert!(list.models[1].default);
        assert!(list.notes.iter().any(|n| n.contains("thought-level")));
    }
}
