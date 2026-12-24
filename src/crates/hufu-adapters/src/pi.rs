//! pi (`pi --mode rpc`, or `--mode json` without live input): Hufu's route to open-API models
//! such as OpenRouter, DeepSeek, Z.ai and Kimi's coding plan.
//!
//! pi has no permission system. `full-access` is its natural tier; `read-only` is offered by
//! restricting pi to its tools that only read with `--tools`.
//!
//! Checked against the documentation and the source of pi 1.10.0 on 2026-12-15.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use hufu_contract::proc::{self, Step, Streamed};
use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Delivery, Effort, EventBody, EventSink, LaunchPlan, Mailbox,
    ModelInfo, ModelList, Note, ProbeResult, Profile, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, Usage,
    image, json::instruct_json, mailbox,
};
use serde_json::{Value, json};

use crate::common::{self, Collected};

const DEFAULT: &[&str] = &["pi"];
const INSTALL: &str = "install pi: `curl -fsSL https://pi.dev/install.sh | sh` (Windows: `powershell -c \"irm https://pi.dev/install.ps1 | iex\"`), or `npm install -g --ignore-scripts @earendil-works/pi-coding-agent` with Node.js 22.19 or newer";
const FORBIDDEN: &[&str] =
    &["--tools", "-t", "--exclude-tools", "-xt", "--no-tools", "-nt", "--no-builtin-tools", "-nbt", "--approve", "-a"];

/// pi's built-in tools that change nothing. A list without `bash`, `edit` and `write` turns those off.
const READ_TOOLS: &str = "read,grep,find,ls";

pub struct Pi;

/// Rows of `pi --list-models`. A table with `provider` and `model` columns gives the model id
/// (prefixed with its provider when the profile names none) and whether it thinks; other output is
/// read one model per line.
fn parse_models(text: &str, provider: Option<&str>) -> Vec<ModelInfo> {
    // `No models matching "x"`, with exit code 0: there are no credentials for that provider.
    if text.trim_start().starts_with("No models") {
        return Vec::new();
    }
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let header: Option<Vec<String>> =
        lines.clone().next().map(|h| h.split_whitespace().map(|c| c.to_ascii_lowercase()).collect());
    let column = |name: &str| header.as_ref().and_then(|h| h.iter().position(|c| c == name));
    let (Some(p), Some(m)) = (column("provider"), column("model")) else {
        return common::parse_model_lines(text);
    };
    let thinking = column("thinking");
    lines.next();
    let mut out = Vec::new();
    for row in lines {
        let cells: Vec<&str> = row.split_whitespace().collect();
        let (Some(row_provider), Some(model)) = (cells.get(p), cells.get(m)) else { continue };
        if provider.is_some_and(|want| !row_provider.eq_ignore_ascii_case(want)) {
            continue;
        }
        let id = if provider.is_some() { model.to_string() } else { format!("{row_provider}/{model}") };
        let thinks = thinking
            .and_then(|t| cells.get(t))
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "yes" | "true" | "✓"));
        out.push(ModelInfo {
            id,
            description: thinks
                .map(|t| if t { "thinking model".to_string() } else { "no thinking levels".to_string() }),
            ..ModelInfo::default()
        });
    }
    out
}

/// Providers whose key variable pi knows, with the variable to set for each
/// (`packages/ai/src/env-api-keys.ts` of pi 1.10.0). Where pi reads several, this is the one it
/// reads first; it still takes the older ones.
const KEYS: &[(&str, &str)] = &[
    ("ant-ling", "ANT_LING_API_KEY"),
    ("anthropic", "ANTHROPIC_API_KEY"),
    ("azure", "AZURE_OPENAI_API_KEY"),
    ("baseten", "BASETEN_API_KEY"),
    ("cerebras", "CEREBRAS_API_KEY"),
    ("cloudflare-ai-gateway", "CLOUDFLARE_API_KEY"),
    ("cloudflare-workers-ai", "CLOUDFLARE_API_KEY"),
    ("deepseek", "DEEPSEEK_API_KEY"),
    ("fireworks", "FIREWORKS_API_KEY"),
    ("github-copilot", "COPILOT_GITHUB_TOKEN"),
    ("google", "GEMINI_API_KEY"),
    ("google-vertex", "GOOGLE_CLOUD_API_KEY"),
    ("groq", "GROQ_API_KEY"),
    ("huggingface", "HF_TOKEN"),
    ("kimi-coding", "KIMI_API_KEY"),
    ("meta", "META_API_KEY"),
    ("minimax", "MINIMAX_API_KEY"),
    ("minimax-cn", "MINIMAX_CN_API_KEY"),
    ("mistral", "MISTRAL_API_KEY"),
    ("moonshotai", "MOONSHOT_API_KEY"),
    ("moonshotai-cn", "MOONSHOT_API_KEY"),
    ("nvidia", "NVIDIA_API_KEY"),
    ("openai", "OPENAI_API_KEY"),
    ("opencode", "OPENCODE_API_KEY"),
    ("opencode-go", "OPENCODE_API_KEY"),
    ("openrouter", "OPENROUTER_API_KEY"),
    ("qwen-token-plan", "QWEN_TOKEN_PLAN_TEAM_API_KEY"),
    ("qwen-token-plan-cn", "QWEN_TOKEN_PLAN_TEAM_CN_API_KEY"),
    ("qwen-token-plan-individual", "QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY"),
    ("qwen-token-plan-individual-cn", "QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY"),
    ("radius", "RADIUS_API_KEY"),
    ("together", "TOGETHER_API_KEY"),
    ("typesafe", "TYPESAFE_API_KEY"),
    ("vercel-ai-gateway", "AI_GATEWAY_API_KEY"),
    ("xai", "XAI_API_KEY"),
    ("xiaomi", "XIAOMI_API_KEY"),
    ("xiaomi-token-plan-ams", "XIAOMI_TOKEN_PLAN_AMS_API_KEY"),
    ("xiaomi-token-plan-cn", "XIAOMI_TOKEN_PLAN_CN_API_KEY"),
    ("xiaomi-token-plan-sgp", "XIAOMI_TOKEN_PLAN_SGP_API_KEY"),
    ("zai", "ZAI_API_KEY"),
    ("zai-coding-cn", "ZAI_CODING_CN_API_KEY"),
];

/// Providers that take a login of pi's own and no key.
const LOGIN_ONLY: &[&str] = &["openai-codex", "google-ai-ultra"];

/// The variable that holds the key of `provider`, by its exact id: `openai-codex` is a ChatGPT
/// login, not an OpenAI key.
pub fn provider_key_var(provider: &str) -> Option<&'static str> {
    KEYS.iter().find(|(id, _)| id.eq_ignore_ascii_case(provider)).map(|(_, var)| *var)
}

fn is_before_1(version: &str) -> bool {
    let number =
        version.split_whitespace().find(|w| w.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit()));
    number.is_some_and(|n| n.trim_start_matches('v').starts_with("0."))
}

/// What to do when pi has no credentials for the profile's provider.
fn login_hint(provider: Option<&str>) -> String {
    match provider.map(|p| (p, provider_key_var(p))) {
        Some((_, Some(var))) => format!("set {var} and list it in the profile's `env`, or run `pi` and use /login"),
        Some((p, None)) if LOGIN_ONLY.contains(&p) => format!("run `pi` and log in to `{p}` with /login"),
        _ => "set the provider's API key and list it in the profile's `env`, or run `pi` and use /login".to_string(),
    }
}

#[derive(Default)]
struct State {
    c: Collected,
    message_usage: Option<Value>,
    /// Why the newest assistant message ended.
    stop: Option<String>,
}

impl Adapter for Pi {
    fn kind(&self) -> &'static str {
        "pi"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("PI_CODING_AGENT_DIR")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL).0
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, program) = common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL);
        let Some(program) = program else { return probe };
        let Some(provider) = &profile.provider else {
            probe.detail = Some("no provider set; pi will use its own default model".into());
            return probe;
        };
        // pi knows best: a key in the environment, one it stored, or a login. `--no-refresh` keeps
        // it off the network, and nothing here asks for the credential itself. A pi from before
        // 0.84 would take the words for a prompt and run it.
        let check = ["auth", "check", "--provider", provider.as_str(), "--json", "--no-refresh"];
        if !probe.version.as_deref().is_some_and(is_before_1) {
            probe.authenticated = common::logged_in(&program, &check);
        }
        match probe.authenticated {
            Some(true) => {
                probe.detail = Some(format!("pi has credentials for `{provider}`"));
                return probe;
            }
            Some(false) => {
                probe.detail = Some(format!("pi has no credentials for `{provider}`"));
                probe.hint = Some(login_hint(Some(provider)));
                return probe;
            }
            None => {}
        }
        let Some(var) = provider_key_var(provider) else {
            probe.detail = Some(format!(
                "provider `{provider}`: key variable not known to Hufu; make sure the profile passes it through `env`"
            ));
            return probe;
        };
        let source = profile.env_from.get(var).cloned();
        let passed = source.is_some() || profile.env.iter().any(|e| e.eq_ignore_ascii_case(var));
        let present = common::env_set(source.as_deref().unwrap_or(var));
        match (passed, present) {
            (true, true) => {
                probe.authenticated = Some(true);
                probe.detail = Some(format!("{var} is set and passed through"));
            }
            (false, true) => {
                probe.detail = Some(format!("{var} is set but the profile does not pass it through"));
                probe.hint = Some(format!("add `env: [{var}]` to the profile"));
            }
            (_, false) => {
                probe.detail = Some(format!(
                    "{} is not set in this shell; pi may still have a stored key",
                    source.as_deref().unwrap_or(var)
                ));
                probe.hint = Some(format!("export {} or run `pi` and use /login", source.as_deref().unwrap_or(var)));
            }
        }
        probe
    }

    fn capabilities(&self, profile: &Profile) -> Capabilities {
        Capabilities {
            permission_tiers: vec![Tier::ReadOnly, Tier::FullAccess],
            efforts: Effort::SCALE.to_vec(),
            native_effort: true,
            checked_at_runtime: false,
            models: Vec::new(),
            resume: true,
            structured_output: StructuredOutput::Instructed,
            reports_usage: true,
            reports_denials: false,
            accepts_mcp_servers: false,
            live_input: profile.wants_live_input(),
            resume_after_stop: true,
            extra_dirs: false,
            command_rules: false,
            stops_at_approval: false,
            sandboxed_commands: false,
            images: profile.wants_live_input(),
            fork: true,
            own_mcp_off: true,
            asks: false,
            reports_quota: false,
            provides: Vec::new(),
            notes: vec![
                "messages sent with `hufu send` reach pi through its RPC mode (`--mode rpc`): a prompt with `streamingBehavior: steer` joins the turn when its current tool calls finish, `abort` then a new prompt for an interrupt, in the same process and session".into(),
                "pi has no permission system: full-access is unrestricted, so run it with worktree isolation or in a container".into(),
                "read-only limits pi to its tools that read (`--tools read,grep,find,ls --no-mcp`); extensions you installed in pi still load and run their own code, and one that registers a tool of such a name takes that tool's place".into(),
                "an extension that asks a question in a job gets no answer: Hufu cancels the dialog and reports it".into(),
                "effort is `--thinking`, from off through minimal (native:minimal) to max; pi clamps a level to what the model supports".into(),
                "workspace-write is not available: pi cannot confine edits to the workspace".into(),
            ],
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        if !req.mcp_servers.is_empty() {
            return Err(AdapterError("pi takes MCP servers from its own configuration only; use an ACP profile to attach one for a single run".into()));
        }
        let mut plan = common::plan_start(profile, DEFAULT);
        let a = &mut plan.args;
        // With a mailbox, pi runs in RPC mode: the prompt and the requester's messages go in on
        // stdin, and the events are the same as in JSON mode.
        let live = req.mailbox.is_some();
        a.extend(["--mode".into(), if live { "rpc" } else { "json" }.into()]);
        match req.permission {
            Tier::ReadOnly => a.extend(["--tools".into(), READ_TOOLS.into(), "--no-mcp".into()]),
            Tier::FullAccess if !req.own_mcp => a.push("--no-mcp".into()),
            Tier::FullAccess => {}
            Tier::WorkspaceWrite => {
                return Err(AdapterError(
                    "pi cannot run at `workspace-write`: it has no way to confine edits to the workspace. Accepted: read-only, full-access".into(),
                ));
            }
        }
        if let Some(model) = &req.model {
            if let Some(provider) = &profile.provider {
                a.extend(["--provider".into(), provider.clone()]);
            }
            a.extend(["--model".into(), model.clone()]);
        } else if profile.provider.is_some() {
            return Err(AdapterError(format!(
                "profile `{}`: pi needs `model` whenever `provider` is set",
                profile.name
            )));
        }
        match &req.effort {
            Effort::Default => {}
            Effort::Native(v) => a.extend(["--thinking".into(), v.clone()]),
            level => a.extend(["--thinking".into(), level.to_string()]),
        }
        if let Some(session) = &req.resume_session {
            a.extend([if req.fork { "--fork" } else { "--session" }.into(), session.clone()]);
        }
        a.extend(profile.args.iter().cloned());
        if !live && !req.images.is_empty() {
            return Err(AdapterError(format!(
                "profile `{}`: pi takes images in RPC mode only, which `live_input: false` turns off",
                profile.name
            )));
        }
        if !live {
            // On stdin: as an argument, a prompt that starts with `-` is an option and one with `@`
            // a file.
            plan.stdin = Some(first_prompt(req));
        }
        Ok(plan)
    }

    /// `pi --list-models [search]` lists the models pi knows, narrowed to the profile's provider.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        let mut args = vec!["--list-models"];
        if let Some(provider) = &profile.provider {
            args.push(provider);
        }
        let (out, from) = common::run_listing(profile, DEFAULT, env, cwd, &args, Duration::from_secs(60))?;
        let models = parse_models(&out, profile.provider.as_deref());
        if models.is_empty() {
            let why = match &profile.provider {
                Some(p) => format!(" for `{p}`: {}", login_hint(Some(p))),
                None => String::new(),
            };
            return Err(AdapterError(format!("{from} listed no models{why}")));
        }
        let mut notes = vec!["effort is pi's `--thinking`; pi lowers a level the model lacks to one it has".into()];
        if profile.provider.is_none() {
            notes.push("this profile sets no provider, so ids are `provider/model`; set `provider` and use the bare id instead".into());
        }
        Ok(ModelList { source: "agent".into(), from, models, notes, ..ModelList::default() })
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        let mut s = State::default();
        let ended = match &req.mailbox {
            Some(mailbox) => run_live(profile, req, &plan, sink, cancel, mailbox, &mut s),
            None => common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |stream, line| {
                if stream == RawStream::Stdout {
                    parse_line(&mut s, sink, line);
                }
            }),
        };
        let mut out = s.c.outcome(sink, ended, req, true, &login_hint(profile.provider.as_deref()));
        if s.stop.as_deref() == Some("length") {
            common::check_stop_reason(&mut out, "max_tokens");
        }
        out
    }
}

fn first_prompt(req: &RunRequest) -> String {
    match &req.output_schema {
        Some(schema) => instruct_json(&req.prompt, schema),
        None => req.prompt.clone(),
    }
}

/// Runs pi in RPC mode and hands it the requester's messages: a prompt with
/// `streamingBehavior: steer` for steer messages (pi delivers them when its current tool calls
/// finish, or starts a turn with them when the last one has just ended), `abort` and then a new
/// prompt for an interrupt, a new prompt for queued ones once pi has settled. When pi settles with nothing
/// waiting, stdin closes and pi shuts down.
fn run_live(
    profile: &Profile,
    req: &RunRequest,
    plan: &LaunchPlan,
    sink: &dyn EventSink,
    cancel: &CancelToken,
    mailbox: &Mailbox,
    s: &mut State,
) -> proc::StreamResult {
    let cmd = match common::command_from_plan(profile, DEFAULT, req, plan) {
        Ok(cmd) => cmd,
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    };
    let mut prompt = json!({"id": "hufu-prompt-1", "type": "prompt", "message": first_prompt(req)});
    let images: Result<Vec<Value>, String> = req
        .images
        .iter()
        .map(|path| image::encoded(path).map(|(media, data)| json!({"type": "image", "data": data, "mimeType": media})))
        .collect();
    match images {
        Ok(images) if images.is_empty() => {}
        Ok(images) => prompt["images"] = json!(images),
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    }
    let start = format!("{}\n{}\n", prompt, json!({"id": "hufu-state", "type": "get_state"}),);
    let mut p = match Streamed::spawn(cmd, Some(&start), true, sink) {
        Ok(p) => p,
        Err(e) => return proc::StreamResult { spawn_error: Some(e), ..proc::StreamResult::default() },
    };
    let mut busy = true;
    let mut sent = 1u32;
    // After `agent_end`, a `get_state` asks whether pi will go on by itself (for a pi that does
    // not report `agent_settled`).
    let mut probe: Option<String> = None;
    let mut aborting: Option<Instant> = None;
    let mut interrupted = false;
    let mut input_open = true;
    // pi settled by our count (the probe or the answer to `abort`) before its `agent_settled`,
    // which then needs no action.
    let mut early = false;
    // Steer messages sent as prompts and not yet answered, by request id. pi queues such a
    // prompt into the running turn, or starts a turn with it when the last one has just ended,
    // so a message is never left in a queue that no turn reads.
    let mut steering: BTreeMap<String, Vec<Note>> = BTreeMap::new();
    // After pi refused a message (for example while it compacts), the next try waits a moment.
    let mut hold_until: Option<Instant> = None;
    loop {
        if cancel.is_cancelled() && !p.stop_requested() {
            p.request_stop();
        }
        match p.next(sink, Duration::from_millis(100)) {
            Step::Line(RawStream::Stdout, line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                match v.get("type").and_then(Value::as_str).unwrap_or("") {
                    "response" => {
                        let ok = v.get("success").and_then(Value::as_bool).unwrap_or(false);
                        let id = v.get("id").and_then(Value::as_str).unwrap_or("");
                        match v.get("command").and_then(Value::as_str).unwrap_or("") {
                            "get_state" => {
                                let data = v.get("data").cloned().unwrap_or(Value::Null);
                                if let Some(sid) =
                                    data.get("sessionId").and_then(Value::as_str).filter(|x| !x.is_empty())
                                {
                                    s.c.session = Some(sid.to_string());
                                }
                                let settled = !data.get("isStreaming").and_then(Value::as_bool).unwrap_or(true)
                                    && data.get("pendingMessageCount").and_then(Value::as_u64).unwrap_or(0) == 0;
                                if probe.as_deref() == Some(id) && settled {
                                    probe = None;
                                    if busy {
                                        busy = false;
                                        early = true;
                                    }
                                    if aborting.take().is_some() {
                                        interrupted = true;
                                    }
                                }
                            }
                            "prompt" if steering.contains_key(id) => {
                                let notes = steering.remove(id).unwrap_or_default();
                                // A pi that does not say what it did started a run only if it was idle.
                                let disposition = v
                                    .pointer("/data/disposition")
                                    .and_then(Value::as_str)
                                    .unwrap_or(if busy { "queued" } else { "started" });
                                if !ok {
                                    // Not taken: the messages wait for the next chance.
                                    mailbox.give_back(notes);
                                    hold_until = Some(Instant::now() + Duration::from_secs(1));
                                } else if disposition == "started" {
                                    // The turn had just ended: the messages begin the next one.
                                    // pi was idle, so the `agent_settled` of the turn before
                                    // may still be on its way; it needs no action.
                                    if busy {
                                        early = true;
                                    }
                                    busy = true;
                                    probe = None;
                                    sink.emit(EventBody::Turn {
                                        n: 0,
                                        resumed: true,
                                        messages: notes.iter().map(|n| n.id.clone()).collect(),
                                    });
                                    for note in &notes {
                                        mailbox::delivered(sink, note, "turn");
                                    }
                                } else {
                                    for note in &notes {
                                        mailbox::delivered(sink, note, "steer");
                                    }
                                }
                            }
                            "prompt" => {
                                let handled = v.pointer("/data/disposition").and_then(Value::as_str) == Some("handled");
                                if !ok {
                                    let why = v.get("error").and_then(Value::as_str).unwrap_or("pi refused the prompt");
                                    s.c.fail(sink, why);
                                }
                                if !ok || handled {
                                    busy = false;
                                }
                            }
                            // pi answers `abort` once the session is idle.
                            "abort" if aborting.is_some() => {
                                aborting = None;
                                if ok {
                                    interrupted = true;
                                    if busy {
                                        busy = false;
                                        early = true;
                                    }
                                } else {
                                    // It could not stop: stop the process; the runner continues
                                    // the session with the messages.
                                    p.request_stop();
                                }
                            }
                            _ => {}
                        }
                    }
                    "agent_settled" => {
                        probe = None;
                        if !std::mem::take(&mut early) {
                            busy = false;
                            if aborting.take().is_some() {
                                interrupted = true;
                            }
                        }
                    }
                    "agent_end" => {
                        parse_line(s, sink, &line);
                        if v.get("willRetry").and_then(Value::as_bool) != Some(true) {
                            let id = format!("hufu-settled-{sent}");
                            if p.send_line(&json!({"id": id, "type": "get_state"}).to_string()).is_ok() {
                                probe = Some(id);
                            }
                        }
                    }
                    // A dialog of an extension waits for an answer, and nobody is there. The other
                    // requests only show something.
                    "extension_ui_request" => {
                        let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("");
                        if matches!(text("method"), "select" | "confirm" | "input" | "editor") {
                            let answer = json!({"type": "extension_ui_response", "id": text("id"), "cancelled": true});
                            let _ = p.send_line(&answer.to_string());
                            s.c.flush(sink);
                            sink.emit(EventBody::warning(format!(
                                "an extension of pi asked `{}`; nobody is there to answer, so Hufu cancelled the question",
                                text("title")
                            )));
                        }
                    }
                    _ => parse_line(s, sink, &line),
                }
            }
            Step::Line(RawStream::Stderr, _) | Step::Idle => {}
            Step::Done => break,
        }
        if p.stop_requested() || !input_open {
            continue;
        }
        if let Some(at) = aborting {
            if at.elapsed() >= proc::kill_grace() {
                // pi did not settle: the messages wait for the runner, which continues the
                // session in a new process.
                aborting = None;
                p.request_stop();
            }
            continue;
        }
        if hold_until.is_some_and(|t| Instant::now() < t) {
            continue;
        }
        hold_until = None;
        if busy {
            match mailbox.most_urgent() {
                Some(Delivery::Interrupt) => {
                    if p.send_line(&json!({"id": "hufu-abort", "type": "abort"}).to_string()).is_ok() {
                        aborting = Some(Instant::now());
                    } else {
                        input_open = false;
                    }
                }
                Some(Delivery::Steer) => {
                    // A prompt with `streamingBehavior: steer` rather than the `steer` command:
                    // `steer` only queues, and a message queued just as the turn ends would wait
                    // for a turn that never comes.
                    let notes = mailbox.take_urgent();
                    sent += 1;
                    let id = format!("hufu-steer-{sent}");
                    let line = json!({"id": id, "type": "prompt", "message": mailbox::prompt_of(&notes), "streamingBehavior": "steer"})
                        .to_string();
                    if p.send_line(&line).is_ok() {
                        probe = None;
                        steering.insert(id, notes);
                    } else {
                        mailbox.give_back(notes);
                        input_open = false;
                    }
                }
                _ => {}
            }
            continue;
        }
        if !steering.is_empty() {
            // pi has not said yet whether a message joined the turn or starts the next one.
            continue;
        }
        // pi settled and waits for input.
        let notes = if interrupted {
            mailbox.take()
        } else if s.c.failing() {
            Vec::new()
        } else {
            mailbox.take_or_close().unwrap_or_default()
        };
        if notes.is_empty() {
            input_open = false;
            p.close_stdin();
            continue;
        }
        let via = if interrupted { "interrupt" } else { "turn" };
        let text = mailbox::turn_prompt(&notes, false, std::mem::take(&mut interrupted));
        sent += 1;
        // `followUp` in case pi is still at work after all: the prompt then waits for it.
        let line =
            json!({"id": format!("hufu-prompt-{sent}"), "type": "prompt", "message": text, "streamingBehavior": "followUp"})
                .to_string();
        if p.send_line(&line).is_ok() {
            busy = true;
            probe = None;
            sink.emit(EventBody::Turn { n: 0, resumed: true, messages: notes.iter().map(|n| n.id.clone()).collect() });
            for note in &notes {
                mailbox::delivered(sink, note, via);
            }
        } else {
            mailbox.give_back(notes);
            input_open = false;
        }
    }
    p.finish(cancel)
}

fn add_usage(c: &mut Collected, u: &Value) {
    let add = Usage {
        input_tokens: common::num(u, "input"),
        output_tokens: common::num(u, "output"),
        cached_input_tokens: common::num(u, "cacheRead"),
        reasoning_tokens: common::num(u, "reasoning"),
        total_tokens: common::num(u, "totalTokens"),
        cost_usd: u.pointer("/cost/total").and_then(Value::as_f64),
    };
    if !add.is_empty() {
        c.usage.add(&add);
    }
}

fn parse_line(s: &mut State, sink: &dyn EventSink, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("");
    match text("type") {
        "session" => {
            if let Some(id) = v.get("id").and_then(Value::as_str) {
                s.c.session = Some(id.to_string());
            }
        }
        "message_update" => {
            if let Some(u) = v.get("usage") {
                s.message_usage = Some(u.clone());
            }
            // An aborted stream ends with an error event too; an abort is Hufu's own doing.
            if let Some(ev) = v.get("assistantMessageEvent")
                && ev.get("type").and_then(Value::as_str) == Some("error")
                && ev.get("reason").and_then(Value::as_str) != Some("aborted")
            {
                let msg = ev
                    .get("error")
                    .map(common::title_of)
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "the model call failed".into());
                s.c.retrying(sink, &msg);
            }
        }
        "message_end" => {
            let Some(msg) = v.get("message") else { return };
            if msg.get("role").and_then(Value::as_str) != Some("assistant") {
                return;
            }
            let usage = msg.get("usage").cloned().or_else(|| s.message_usage.take());
            s.message_usage = None;
            if let Some(u) = usage {
                add_usage(&mut s.c, &u);
            }
            if let Some(content) = msg.get("content") {
                let thinking: String = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("thinking"))
                    .filter_map(|b| b.get("thinking").and_then(Value::as_str))
                    .collect();
                if !thinking.trim().is_empty() {
                    s.c.flush(sink);
                    sink.emit(EventBody::AgentThought { text: thinking });
                }
                let text: String = content
                    .as_array()
                    .map(|blocks| {
                        blocks
                            .iter()
                            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                            .filter_map(|b| b.get("text").and_then(Value::as_str))
                            .collect()
                    })
                    .unwrap_or_else(|| common::text_of(content));
                s.c.message(sink, &text);
            }
            s.stop = msg.get("stopReason").and_then(Value::as_str).map(str::to_string);
            match s.stop.as_deref() {
                // pi tries again by itself, three times by default, and repairs a full context by
                // compacting it. The error counts if no later message replaces it.
                Some("error") => {
                    let detail = msg.get("errorMessage").and_then(Value::as_str).unwrap_or("the model call failed");
                    s.c.retrying(sink, detail);
                }
                Some("aborted") => {}
                _ => s.c.recovered(),
            }
        }
        // The tokens pi spent on summing up the conversation.
        "compaction_end" => {
            if let Some(u) = v.pointer("/result/usage") {
                add_usage(&mut s.c, u);
            }
        }
        "tool_execution_start" => {
            let name = text("toolName");
            let args = v.get("args").cloned().unwrap_or(Value::Null);
            let target = args
                .get("command")
                .or_else(|| args.get("path"))
                .or_else(|| args.get("file_path"))
                .map(common::title_of);
            let kind = common::tool_kind(name);
            if kind == "edit" {
                s.c.calls.insert(text("toolCallId").to_string(), args);
            }
            let title = match target {
                Some(t) if !t.is_empty() => format!("{name}: {t}"),
                _ => name.to_string(),
            };
            s.c.tool(sink, text("toolCallId"), kind, &title, "in_progress");
        }
        "tool_execution_end" => {
            let name = text("toolName");
            let failed = v.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let (id, kind) = (text("toolCallId"), common::tool_kind(name));
            if failed {
                let said = common::text_of(v.pointer("/result/content").unwrap_or(&Value::Null));
                s.c.tool_failed(sink, id, kind, name, &said);
            } else {
                s.c.tool(sink, id, kind, name, "completed");
            }
            let input = s.c.calls.remove(text("toolCallId"));
            if !failed && let Some(path) = input.as_ref().and_then(|i| i.get("path")).and_then(Value::as_str) {
                s.c.touch(path);
            }
        }
        "auto_retry_end" => match (v.get("success").and_then(Value::as_bool), text("finalError")) {
            (Some(true), _) => s.c.recovered(),
            // Stopped while it waited to try again, which only an `abort` does.
            (Some(false), "Retry cancelled") => s.c.recovered(),
            (Some(false), why) => {
                s.c.fail(sink, if why.is_empty() { "retries exhausted" } else { why });
                s.c.retryable = true;
            }
            (None, _) => {}
        },
        "agent_settled" if v.get("aborted").and_then(Value::as_bool) == Some(true) && !s.c.failing() => {
            s.c.fail(sink, "pi aborted the run");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    #[test]
    fn tiers_provider_and_thinking() {
        let mut p = profile("pi");
        p.provider = Some("openrouter".into());
        let mut req = request(Tier::FullAccess);
        assert!(Pi.plan(&p, &req).unwrap_err().0.contains("model"));
        req.model = Some("vendor/model-slug".into());
        req.effort = Effort::High;
        let plan = Pi.plan(&p, &req).unwrap();
        assert!(plan.args.windows(2).any(|w| w == ["--provider", "openrouter"]));
        assert!(plan.args.windows(2).any(|w| w == ["--thinking", "high"]));
        assert!(!plan.args.contains(&"--tools".to_string()));
        req.permission = Tier::ReadOnly;
        let ro = Pi.plan(&p, &req).unwrap();
        assert!(ro.args.windows(2).any(|w| w == ["--tools", "read,grep,find,ls"]));
        assert!(!ro.args.contains(&req.prompt) && ro.stdin.as_deref() == Some(req.prompt.as_str()));
        // With a mailbox pi runs in RPC mode, and the prompt goes in on stdin instead.
        req.mailbox = Some(hufu_contract::Mailbox::new());
        let live = Pi.plan(&p, &req).unwrap();
        assert!(live.args.windows(2).any(|w| w == ["--mode", "rpc"]));
        assert!(!live.args.contains(&req.prompt) && live.stdin.is_none());
        req.permission = Tier::WorkspaceWrite;
        assert!(Pi.plan(&p, &req).is_err());
        assert_eq!(provider_key_var("deepseek"), Some("DEEPSEEK_API_KEY"));
        let table = "provider    model              context  max-out  thinking  images\nopenrouter  vendor/model-a     200K     32K      yes       no\ndeepseek    deepseek-v4        128K     8K       no        no\n";
        let all = parse_models(table, None);
        assert_eq!(all[0].id, "openrouter/vendor/model-a");
        assert_eq!(all[1].description.as_deref(), Some("no thinking levels"));
        let one = parse_models(table, Some("deepseek"));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "deepseek-v4");
        assert_eq!(parse_models("deepseek-v4\n", None)[0].id, "deepseek-v4");
        assert!(parse_models("No models matching \"deepseek\"\n", Some("deepseek")).is_empty());
    }

    #[test]
    fn a_key_variable_belongs_to_one_exact_provider() {
        for (provider, var) in [
            ("openai", Some("OPENAI_API_KEY")),
            ("openai-codex", None),
            ("google", Some("GEMINI_API_KEY")),
            ("google-ai-ultra", None),
            ("zai-coding-cn", Some("ZAI_CODING_CN_API_KEY")),
            ("xiaomi-token-plan-sgp", Some("XIAOMI_TOKEN_PLAN_SGP_API_KEY")),
            ("my-own-openai", None),
        ] {
            assert_eq!(provider_key_var(provider), var, "{provider}");
        }
        assert!(
            login_hint(Some("openai-codex")).contains("/login") && !login_hint(Some("openai-codex")).contains("env")
        );
        assert!(login_hint(Some("deepseek")).contains("DEEPSEEK_API_KEY"));
        assert!(is_before_1("0.74.2") && is_before_1("pi v0.83.0") && !is_before_1("1.10.0") && !is_before_1("pi"));
    }

    #[test]
    fn an_error_pi_repairs_is_no_failure() {
        let sink = Memory::default();
        let outcome = |lines: &[&str]| {
            let mut s = State::default();
            lines.iter().for_each(|l| parse_line(&mut s, &sink, l));
            s.c.outcome(&sink, ended(0), &request(Tier::FullAccess), true, "")
        };
        let bad = r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"Overloaded"}}"#;
        let good = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Done."}],"stopReason":"stop"}}"#;
        let retried = outcome(&[
            bad,
            r#"{"type":"auto_retry_start","attempt":1}"#,
            good,
            r#"{"type":"auto_retry_end","success":true,"attempt":1}"#,
        ]);
        assert_eq!((retried.reason.as_deref(), retried.final_message.as_deref()), (None, Some("Done.")));
        // After a compaction pi goes on without saying that a retry worked.
        assert_eq!(outcome(&[bad, good]).reason, None);
        assert_eq!(outcome(&[bad]).detail.as_deref(), Some("Overloaded"));
        let gave_up =
            outcome(&[bad, r#"{"type":"auto_retry_end","success":false,"attempt":3,"finalError":"Overloaded"}"#]);
        assert!(gave_up.retryable && gave_up.reason.is_some());
    }

    #[test]
    fn usage_and_edited_files_are_complete() {
        let sink = Memory::default();
        let mut s = State::default();
        for line in [
            r#"{"type":"compaction_end","reason":"threshold","result":{"summary":"x","usage":{"input":900,"output":100,"totalTokens":1000}},"aborted":false,"willRetry":false}"#,
            r#"{"type":"tool_execution_start","toolCallId":"a","toolName":"write","args":{"path":"a.rs","content":"x"}}"#,
            r#"{"type":"tool_execution_end","toolCallId":"a","toolName":"write","isError":false}"#,
            r#"{"type":"tool_execution_start","toolCallId":"b","toolName":"edit","args":{"path":"b.rs"}}"#,
            r#"{"type":"tool_execution_end","toolCallId":"b","toolName":"edit","isError":true}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Half"}],"stopReason":"length","usage":{"input":10,"output":5,"reasoning":3,"totalTokens":15}}}"#,
        ] {
            parse_line(&mut s, &sink, line);
        }
        assert_eq!((s.c.usage.total_tokens, s.c.usage.reasoning_tokens), (Some(1015), Some(3)));
        assert_eq!(s.c.touched, ["a.rs"]);
        assert_eq!(s.stop.as_deref(), Some("length"));
    }

    #[test]
    fn a_failed_tool_says_why() {
        let sink = Memory::default();
        let mut s = State::default();
        let line = r#"{"type":"tool_execution_end","toolCallId":"c","toolName":"read","result":{"content":[{"type":"text","text":"ENOENT: no such file"}]},"isError":true}"#;
        parse_line(&mut s, &sink, line);
        assert_eq!(sink.events.lock().unwrap()[0].summary(), "read read [failed]: ENOENT: no such file");
    }

    #[test]
    fn parses_json_mode_events() {
        let sink = Memory::default();
        let mut s = State::default();
        for line in [
            r#"{"type":"session","version":3,"id":"7b1e","timestamp":"2026-11-12T14:00:00.000Z","cwd":"/w"}"#,
            r#"{"type":"agent_start"}"#,
            r#"{"type":"message_end","message":{"role":"user","content":"Review this repository","timestamp":1}}"#,
            r#"{"type":"tool_execution_start","toolCallId":"call_1","toolName":"bash","args":{"command":"ls -la"}}"#,
            r#"{"type":"tool_execution_end","toolCallId":"call_1","toolName":"bash","result":{"content":[{"type":"text","text":"x"}]},"isError":false,"durationMs":4}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Loo"},"usage":{"input":100,"output":20,"cacheRead":0,"cacheWrite":0,"totalTokens":120,"cost":{"total":0.01}}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Looks fine."}],"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled","aborted":false}"#,
        ] {
            parse_line(&mut s, &sink, line);
        }
        assert_eq!(s.c.session.as_deref(), Some("7b1e"));
        assert_eq!(s.c.usage.total_tokens, Some(120));
        assert_eq!(s.c.usage.cost_usd, Some(0.01));
        let out = s.c.outcome(&sink, ended(0), &request(Tier::FullAccess), true, "");
        assert_eq!(out.final_message.as_deref(), Some("Looks fine."));
    }

    #[test]
    fn a_fork_and_images_are_mapped() {
        let p = profile("pi");
        let mut req = request(Tier::FullAccess);
        req.model = Some("vendor/model".into());
        req.resume_session = Some("s-1".into());
        req.fork = true;
        req.own_mcp = false;
        let args = Pi.plan(&p, &req).unwrap().args;
        assert!(args.windows(2).any(|w| w == ["--fork", "s-1"]) && args.contains(&"--no-mcp".to_string()), "{args:?}");
        assert!(!args.contains(&"--session".to_string()));
        // Print mode has no way to take an image.
        let still = Profile { live_input: Some(false), ..profile("pi") };
        assert!(Pi.capabilities(&p).images && !Pi.capabilities(&still).images);
    }
}
