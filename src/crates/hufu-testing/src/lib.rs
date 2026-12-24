//! Test doubles for Hufu: fake agents that speak each supported agent's output format, and the
//! adapter conformance suite.
//!
//! The fakes are reachable as `hufu __fake-agent <flavor> ...`, so that tests on every platform can
//! point a profile's `command` at the binary under test, and `hufu doctor --self-test` can exercise
//! the whole pipeline without any real agent installed.
//!
//! What a fake does is chosen by a directive in the prompt, `[[fake:<scenario>]]` or
//! `[[fake:<scenario>=<argument>]]`, or by the `HUFU_FAKE_SCENARIO` variable. Scenarios:
//! `ok` (default), `write[=file]`, `deny`, `json[=text]`, `reply=text`, `env=VAR`, `args`,
//! `slow[=ms]`, `work[=<calls>x<ms>]` (tool calls spaced in time), `hang`, `silent`, `crash`,
//! `empty`, `malformed`, `auth`, `rate-limit`, `mcp-fail[=error]` (codex, agy and claude: a tool of an
//! MCP server fails twice, the turn goes on),
//! `permission` and `refuse` (ACP only), `deny-stop` (agy only: the turn ends at a denied
//! command without an answer, as `agy` 1.5.25 does) and `subagent-stop` (agy only: the turn starts
//! a subagent and ends with a progress note, as `agy` 1.5.30 does). The agy fake leaves out the
//! note Hufu puts before the prompt below full-access; `args` shows it.
//!
//! `HUFU_FAKE_USED` is how many percent of the account's usage limit is used (40 without it), for the
//! agents that say. With it, the Claude Code fake reports its limit during a job as well. With `never`
//! the codex fake does not answer when it is asked.
//! `HUFU_FAKE_STEERING=1` makes the ACP fake take messages into its running turn, as Kimi Code does.

pub mod conformance;

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

pub const FLAVORS: &[&str] = &["codex", "agy", "cursor", "grok", "kimi", "pi", "claude", "acp", "external", "lcu"];

/// The marker lines Hufu's mission driver puts into advisor prompts. The fakes key on them.
pub const PLAN_MARKER: &str = "hufu:mission-plan";
pub const REVIEW_MARKER: &str = "hufu:mission-review";

fn out(line: &str) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{line}");
    let _ = lock.flush();
}

fn emit(v: Value) {
    out(&v.to_string());
}

fn sleep_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn read_stdin() -> String {
    let mut s = String::new();
    let _ = std::io::stdin().read_to_string(&mut s);
    s
}

fn flag(args: &[String], names: &[&str]) -> Option<String> {
    args.iter().position(|a| names.contains(&a.as_str())).and_then(|i| args.get(i + 1)).cloned()
}

/// The last directive with this key: a message sent during a job comes after the task, and wins.
fn directive(prompt: &str, key: &str) -> Option<String> {
    let open = format!("[[{key}");
    let start = prompt.rfind(&open)? + open.len();
    let rest = &prompt[start..];
    let end = rest.find("]]")?;
    let body = rest[..end].trim();
    Some(body.strip_prefix([':', '=']).unwrap_or(body).trim().to_string())
}

/// What a fake was asked to do.
#[derive(Clone, Debug)]
pub struct Script {
    pub flavor: String,
    pub scenario: String,
    pub arg: Option<String>,
    pub prompt: String,
    pub cwd: PathBuf,
    pub resumed: Option<String>,
    /// The session this run works in, when it is a copy of `resumed`.
    pub copy: Option<String>,
    pub argv: Vec<String>,
}

impl Script {
    fn new(flavor: &str, prompt: String, cwd: Option<String>, resumed: Option<String>, argv: &[String]) -> Script {
        let chosen = directive(&prompt, "fake")
            .or_else(|| std::env::var("HUFU_FAKE_SCENARIO").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "ok".into());
        let (scenario, arg) = match chosen.split_once('=') {
            Some((s, a)) => (s.trim().to_string(), Some(a.trim().to_string())),
            None => (chosen.trim().to_string(), None),
        };
        Script {
            flavor: flavor.to_string(),
            scenario,
            arg,
            prompt,
            cwd: cwd.map(PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
            resumed,
            copy: None,
            argv: argv.to_vec(),
        }
    }

    /// The run works in a copy of the session it resumes.
    fn forked(mut self, yes: bool) -> Script {
        if yes {
            self.copy = self.resumed.as_ref().map(|id| copy_of(id));
        }
        self
    }

    fn session(&self) -> String {
        self.copy.clone().or(self.resumed.clone()).unwrap_or_else(|| "fake-session-1".to_string())
    }

    /// The final answer for scenarios that produce one.
    fn answer(&self) -> String {
        if self.prompt.contains(PLAN_MARKER) {
            if let Some(plan) = directive(&self.prompt, "plan") {
                return plan;
            }
            let agent = self
                .prompt
                .lines()
                .find_map(|l| l.trim().strip_prefix("- `").and_then(|r| r.split('`').next()))
                .unwrap_or("codex")
                .to_string();
            return json!({"v": 1, "summary": "one step", "tasks": [{"id": "t1", "title": "Do the work", "prompt": "Carry out the goal.", "agent": agent}]}).to_string();
        }
        if self.prompt.contains(REVIEW_MARKER) {
            let wanted = directive(&self.prompt, "review").unwrap_or_else(|| "accept".into());
            let round: u32 = self
                .prompt
                .lines()
                .find_map(|l| l.trim().strip_prefix("Round: ").and_then(|r| r.trim().parse().ok()))
                .unwrap_or(1);
            let verdict = match wanted.as_str() {
                "revise-then-accept" => {
                    if round <= 1 {
                        "revise"
                    } else {
                        "accept"
                    }
                }
                other => other,
            };
            return json!({"v": 1, "verdict": verdict, "reason": format!("fake review, round {round}"), "follow_up": "Please address the review."}).to_string();
        }
        let words = self.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut clip: String = words.chars().take(80).collect();
        let total = words.chars().count();
        if total > 80 {
            // The end of a long prompt too, where messages sent during a job land.
            let tail: String = words.chars().skip(total.saturating_sub(120).max(80)).collect();
            clip = format!("{clip} … {tail}");
        }
        let base = match self.scenario.as_str() {
            "json" => self.arg.clone().unwrap_or_else(|| json!({"ok": true, "summary": "fake"}).to_string()),
            "reply" => self.arg.clone().unwrap_or_default(),
            "env" => {
                let var = self.arg.clone().unwrap_or_default();
                format!("{var}={}", std::env::var(&var).unwrap_or_else(|_| "<unset>".into()))
            }
            "args" => serde_json::to_string(&self.argv).unwrap_or_default(),
            _ => format!("fake {} ok: {clip}", self.flavor),
        };
        match (&self.resumed, self.scenario.as_str()) {
            (Some(id), "ok") if self.copy.is_some() => format!("{base} (copy of {id})"),
            (Some(id), "ok") => format!("{base} (resumed {id})"),
            _ => base,
        }
    }
}

fn copy_of(session: &str) -> String {
    format!("{session}-copy")
}

/// How many percent of the account's limit is used.
fn used() -> f64 {
    std::env::var("HUFU_FAKE_USED").ok().and_then(|v| v.parse().ok()).unwrap_or(40.0)
}

/// When the limit resets: seconds since 1970, two hours from now.
fn resets_at() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) + 7200
}

/// The images of a message, as arguments, for the `args` scenario.
fn image_args(blocks: &Value, media: &str) -> Vec<String> {
    let images = blocks.as_array().into_iter().flatten().filter(|b| b["type"] == "image");
    images
        .flat_map(|b| {
            let data = b["data"].as_str().or(b["source"]["data"].as_str()).unwrap_or_default();
            ["--image".to_string(), format!("{}:{}", b.pointer(media).and_then(Value::as_str).unwrap_or("?"), data)]
        })
        .collect()
}

/// How one flavor prints what happens.
trait Voice {
    fn start(&mut self, session: &str);
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool);
    /// A tool of an MCP server fails.
    fn mcp_failed(&mut self, _id: &str, _server: &str, _tool: &str, _error: &str) {}
    fn say(&mut self, text: &str);
    /// Ends a successful turn.
    fn finish(&mut self, text: Option<&str>);
    /// Prints this agent's "log in first" message and returns the exit code.
    fn auth_error(&mut self) -> i32;
}

fn perform(script: &Script, voice: &mut dyn Voice) -> i32 {
    let session = script.session();
    match script.scenario.as_str() {
        "auth" => return voice.auth_error(),
        "rate-limit" => {
            eprintln!("429 Too Many Requests: rate limit exceeded, retry later");
            return 1;
        }
        "silent" => sleep_forever(),
        "malformed" => {
            out("this is not json");
            out("{\"unterminated\": ");
            return 0;
        }
        _ => {}
    }
    voice.start(&session);
    match script.scenario.as_str() {
        "hang" => sleep_forever(),
        "crash" => {
            eprintln!("fatal: simulated crash");
            return 2;
        }
        "empty" => {
            voice.finish(None);
            return 0;
        }
        "slow" => std::thread::sleep(Duration::from_millis(
            script.arg.as_deref().and_then(|a| a.parse().ok()).unwrap_or(1500),
        )),
        "work" => {
            let (calls, pause) = script
                .arg
                .as_deref()
                .and_then(|a| a.split_once('x'))
                .and_then(|(c, p)| Some((c.trim().parse().ok()?, p.trim().parse().ok()?)))
                .unwrap_or((4u32, 400u64));
            for i in 1..=calls {
                std::thread::sleep(Duration::from_millis(pause));
                voice.tool(&format!("w{i}"), "read", &format!("step {i}"), false);
            }
        }
        _ => {}
    }
    voice.tool("t1", "read", "README.md", false);
    if script.scenario == "write" {
        let name = script.arg.clone().unwrap_or_else(|| "fake-output.txt".into());
        let path = script.cwd.join(&name);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, format!("written by fake {}\n", script.flavor));
        voice.tool("t2", "edit", &name, false);
    }
    if script.scenario == "deny" {
        voice.tool("t3", "execute", "npm test", true);
    }
    if script.scenario == "mcp-fail" {
        let error = script.arg.as_deref().unwrap_or("server failed to load");
        voice.mcp_failed("m1", "db", "run_query", error);
        voice.mcp_failed("m2", "db", "run_query", error);
    }
    let text = script.answer();
    voice.say(&text);
    voice.finish(Some(&text));
    0
}

// ---------------------------------------------------------------------------------------------
// Flavors
// ---------------------------------------------------------------------------------------------

struct Codex {
    last_message: Option<String>,
    /// The thread ran before: its usage is a running total, as with the real one.
    resumed: bool,
}
impl Voice for Codex {
    fn start(&mut self, session: &str) {
        emit(json!({"type": "thread.started", "thread_id": session}));
        emit(json!({"type": "turn.started"}));
    }
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        if kind == "edit" {
            emit(
                json!({"type": "item.completed", "item": {"id": id, "type": "file_change", "changes": [{"path": title, "kind": "add"}], "status": "completed"}}),
            );
        } else {
            let status = if denied { "declined" } else { "completed" };
            emit(
                json!({"type": "item.completed", "item": {"id": id, "type": "command_execution", "command": title, "aggregated_output": "", "exit_code": if denied { Value::Null } else { json!(0) }, "status": status}}),
            );
        }
    }
    fn mcp_failed(&mut self, id: &str, server: &str, tool: &str, error: &str) {
        emit(
            json!({"type": "item.completed", "item": {"id": id, "type": "mcp_tool_call", "server": server, "tool": tool, "arguments": {}, "status": "failed", "error": {"message": error}}}),
        );
    }
    fn say(&mut self, text: &str) {
        emit(json!({"type": "item.completed", "item": {"id": "msg", "type": "agent_message", "text": text}}));
    }
    fn finish(&mut self, text: Option<&str>) {
        if let (Some(path), Some(text)) = (&self.last_message, text) {
            let _ = std::fs::write(path, text);
        }
        let runs = if self.resumed { 2 } else { 1 };
        emit(
            json!({"type": "turn.completed", "usage": {"input_tokens": 120 * runs, "cached_input_tokens": 20, "output_tokens": 30 * runs, "reasoning_output_tokens": 5}}),
        );
    }
    fn auth_error(&mut self) -> i32 {
        emit(json!({"type": "error", "message": "Not logged in. Run `codex login` first."}));
        eprintln!("Not logged in. Run `codex login` first.");
        1
    }
}

struct Agy {
    session: String,
    step: u32,
    /// Runs of the conversation, this one included: agy's usage is the conversation's total.
    runs: u32,
    /// The approval setting in force, as the real one reports it.
    mode: String,
}
impl Agy {
    fn new(script: &Script) -> Agy {
        let set = flag(&script.argv, &["--settings"])
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|s| s["toolPermission"].as_str().map(str::to_string));
        let mode = match script.argv.iter().any(|a| a == "--dangerously-skip-permissions") {
            true => "always-proceed".into(),
            false => set.unwrap_or_else(|| "request-review".into()),
        };
        Agy { session: String::new(), step: 0, runs: if script.resumed.is_some() { 2 } else { 1 }, mode }
    }
    fn usage(&self) -> Value {
        let n = self.runs;
        json!({"input_tokens": 100 * n, "output_tokens": 20 * n, "thinking_tokens": 5 * n, "cache_read_tokens": 0, "total_tokens": 125 * n})
    }
}
impl Voice for Agy {
    fn start(&mut self, session: &str) {
        self.session = session.to_string();
        emit(
            json!({"event": "init", "conversation_id": session, "init": {"cwd": ".", "tools": ["run_command"], "permission_mode": self.mode}}),
        );
    }
    fn tool(&mut self, _id: &str, kind: &str, title: &str, denied: bool) {
        self.step += 1;
        let name = match kind {
            "edit" => "write_file",
            "execute" => "run_command",
            _ => "read_file",
        };
        let parameters = if name == "run_command" { json!({"CommandLine": title}) } else { json!({"Path": title}) };
        let mut info = json!({"name": name, "parameters": parameters});
        let mut state = "DONE";
        if denied {
            info["error"] = json!({"type": "TOOL_ERROR", "message": agy_denial(title)});
            state = "ERROR";
        }
        emit(
            json!({"event": "step_update", "step_update": {"step_index": self.step, "state": state, "step_type": "tool", "tool_name": name, "tool_info": info}}),
        );
    }
    fn mcp_failed(&mut self, _id: &str, server: &str, tool: &str, error: &str) {
        self.step += 1;
        emit(
            json!({"event": "step_update", "step_update": {"step_index": self.step, "state": "ERROR", "step_type": "tool", "tool_name": "call_mcp_tool", "tool_info": {
                "name": "call_mcp_tool", "parameters": {"ServerName": server, "ToolName": tool, "Arguments": {}}, "error": {"type": "TOOL_ERROR", "message": error}}}}),
        );
    }
    fn say(&mut self, text: &str) {
        self.step += 1;
        emit(
            json!({"event": "step_update", "step_update": {"step_index": self.step, "state": "ACTIVE", "step_type": "agent_response", "text_delta": text}}),
        );
        emit(
            json!({"event": "step_update", "step_update": {"step_index": self.step, "state": "DONE", "step_type": "agent_response"}}),
        );
    }
    fn finish(&mut self, text: Option<&str>) {
        emit(
            json!({"event": "result", "result": {"conversation_id": self.session, "status": "SUCCESS", "response": text.unwrap_or(""), "num_turns": self.runs,
            "usage": self.usage()}}),
        );
    }
    fn auth_error(&mut self) -> i32 {
        emit(
            json!({"event": "result", "result": {"conversation_id": "", "status": "ERROR", "response": "", "error": "authentication required: please sign in"}}),
        );
        1
    }
}

/// The error `agy` 1.5.25 puts on a command step that headless mode refused.
fn agy_denial(command: &str) -> String {
    format!(
        "permission check failed for command \"{command}\": user denied permission to run command:\n{command}\n\
         Do not attempt to circumvent this denial by rephrasing the command, using alternative tools/scripts \
         (e.g. python, sh, curl), or accessing the same target resource. Proceed without performing this action."
    )
}

/// `agy` 1.5.26 on Ctrl-C (SIGINT) in print mode, as seen on a real Mac: it prints a result with
/// status `ERROR` and error `interrupted` at once and exits shortly after.
#[cfg(unix)]
fn agy_on_interrupt(session: String) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static INTERRUPTED: AtomicBool = AtomicBool::new(false);
    extern "C" fn on_sigint(_: libc::c_int) {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t);
    }
    std::thread::spawn(move || {
        while !INTERRUPTED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        emit(
            json!({"event": "result", "result": {"conversation_id": session, "status": "ERROR", "error": "interrupted", "response": "", "num_turns": 1}}),
        );
        std::process::exit(0);
    });
}

#[cfg(not(unix))]
fn agy_on_interrupt(_session: String) {}

/// `agy` 1.5.25 at a command that needs approval in headless mode: the turn ends at once with an
/// empty `SUCCESS` result that lists the denial, a notice on stderr, and exit code 0.
fn agy_deny_stop(script: &Script) -> i32 {
    let session = script.resumed.clone().unwrap_or_else(|| "fake-session-1".to_string());
    let mut voice = Agy::new(script);
    voice.start(&session);
    voice.tool("t1", "read", "README.md", false);
    let command = "find src -name '*.java'";
    emit(
        json!({"event": "step_update", "step_update": {"conversation_id": session, "step_index": 2, "state": "ACTIVE", "step_type": "tool", "tool_name": "run_command",
        "tool_info": {"name": "run_command", "parameters": {"CommandLine": command}}}}),
    );
    voice.tool("t2", "execute", command, true);
    emit(
        json!({"event": "result", "result": {"conversation_id": session, "status": "SUCCESS", "response": "", "num_turns": 1,
        "usage": voice.usage(),
        "denied_actions": [{"action": "command", "display_name": "Bash"}]}}),
    );
    eprintln!(
        "jetski: no output produced — a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied. Add an allow-rule under permissions.allow in settings.json (e.g. command(<target>)). Alternatively, re-run with --dangerously-skip-permissions to auto-approve all tools."
    );
    0
}

/// `agy` 1.5.30 handing work to a subagent: the `invoke_subagent` step is done at once, and the
/// turn ends with a short progress note while the subagent would still be working.
fn agy_subagent_stop(script: &Script) -> i32 {
    let session = script.resumed.clone().unwrap_or_else(|| "fake-session-1".to_string());
    let mut voice = Agy::new(script);
    voice.start(&session);
    voice.tool("t1", "read", "README.md", false);
    emit(
        json!({"event": "step_update", "step_update": {"conversation_id": session, "step_index": 2, "state": "DONE", "step_type": "subagent", "tool_name": "invoke_subagent",
        "subagent_info": {"subagents": [{"type_name": "research", "role": "Fake Researcher", "initial_prompt": "Look around."}]}}}),
    );
    let note = "已委派给研究子代理，正在等待其返回结果。";
    voice.say(note);
    voice.finish(Some(note));
    0
}

struct Cursor {
    session: String,
}
impl Voice for Cursor {
    fn start(&mut self, session: &str) {
        self.session = session.to_string();
        emit(
            json!({"type": "system", "subtype": "init", "apiKeySource": "login", "cwd": ".", "session_id": session, "model": "fake", "permissionMode": "default"}),
        );
    }
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        let call = match (kind, denied) {
            ("edit", _) => {
                json!({"writeToolCall": {"args": {"path": title, "fileText": "x"}, "result": {"success": {"path": title, "linesCreated": 1, "fileSize": 1}}}})
            }
            (_, true) => {
                json!({"function": {"name": "shell", "arguments": json!({"command": title}).to_string(), "result": {"rejected": {"reason": "not in allowlist"}}}})
            }
            _ => {
                json!({"readToolCall": {"args": {"path": title}, "result": {"success": {"content": "x"}}}})
            }
        };
        emit(
            json!({"type": "tool_call", "subtype": "completed", "call_id": id, "tool_call": call, "session_id": self.session}),
        );
    }
    fn say(&mut self, text: &str) {
        emit(
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}, "session_id": self.session}),
        );
    }
    fn finish(&mut self, text: Option<&str>) {
        emit(
            json!({"type": "result", "subtype": "success", "duration_ms": 10, "is_error": false, "result": text.unwrap_or(""), "session_id": self.session}),
        );
    }
    fn auth_error(&mut self) -> i32 {
        eprintln!("Error: Not logged in. Please run `agent login`.");
        1
    }
}

/// Grok Build with `--output-format streaming-json`, as its shipped guide describes it.
struct Grok {
    session: String,
}
impl Voice for Grok {
    fn start(&mut self, session: &str) {
        // A session named with `--session-id` keeps its name.
        if self.session.is_empty() {
            self.session = session.to_string();
        }
    }
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        let name = match kind {
            "edit" => "search_replace",
            "execute" => "run_terminal_command",
            _ => "read_file",
        };
        let input = if denied { json!({"command": title}) } else { json!({"path": title}) };
        emit(
            json!({"type": "tool_call", "toolCallId": id, "title": title, "kind": kind, "status": "in_progress", "toolName": name, "rawInput": input, "content": [], "locations": []}),
        );
        let (status, said) = match denied {
            true => {
                ("failed", format!("Tool `{name}` was not executed: denied by prompt policy (tool not pre-approved)"))
            }
            false => ("completed", "ok".into()),
        };
        emit(
            json!({"type": "tool_call_update", "toolCallId": id, "status": status, "content": [{"type": "content", "content": {"type": "text", "text": said}}], "locations": [{"path": title}]}),
        );
    }
    fn say(&mut self, text: &str) {
        emit(json!({"type": "text", "data": text}));
    }
    fn finish(&mut self, _text: Option<&str>) {
        emit(json!({"type": "end", "stopReason": "end_turn", "sessionId": self.session, "requestId": "r-1",
            "usage": {"input_tokens": 40, "cache_read_input_tokens": 0, "output_tokens": 12, "total_tokens": 52}}));
    }
    fn auth_error(&mut self) -> i32 {
        let said = "Not signed in. To authenticate without a browser, run:\n  grok login --device-code";
        emit(json!({"type": "error", "message": said}));
        eprintln!("Error: {said}");
        1
    }
}

struct Kimi {
    session: String,
}
impl Voice for Kimi {
    fn start(&mut self, session: &str) {
        self.session = session.to_string();
    }
    fn tool(&mut self, id: &str, _kind: &str, title: &str, denied: bool) {
        emit(
            json!({"role": "assistant", "content": "", "tool_calls": [{"type": "function", "id": id, "function": {"name": "Shell", "arguments": json!({"command": title}).to_string()}}]}),
        );
        let result = if denied { "Error: permission denied by user" } else { "ok" };
        emit(json!({"role": "tool", "tool_call_id": id, "content": result}));
    }
    fn say(&mut self, text: &str) {
        emit(json!({"role": "assistant", "content": text}));
    }
    fn finish(&mut self, _text: Option<&str>) {
        emit(json!({"type": "session.resume_hint", "session_id": self.session}));
    }
    fn auth_error(&mut self) -> i32 {
        eprintln!("Error: not logged in. Please run `kimi login`.");
        1
    }
}

struct Pi {
    /// RPC mode: no session header, and `agent_end` before `agent_settled`.
    rpc: bool,
}
impl Voice for Pi {
    fn start(&mut self, session: &str) {
        if !self.rpc {
            emit(
                json!({"type": "session", "version": 3, "id": session, "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "."}),
            );
        }
        emit(json!({"type": "agent_start"}));
    }
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        let name = match kind {
            "edit" => "write",
            "execute" => "bash",
            _ => "read",
        };
        emit(
            json!({"type": "tool_execution_start", "toolCallId": id, "toolName": name, "args": {"command": title, "path": title}}),
        );
        let text = if denied { "permission denied: blocked by policy" } else { "ok" };
        emit(
            json!({"type": "tool_execution_end", "toolCallId": id, "toolName": name, "result": {"content": [{"type": "text", "text": text}]}, "isError": denied, "durationMs": 1}),
        );
    }
    fn say(&mut self, text: &str) {
        emit(
            json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": text},
            "usage": {"input": 100, "output": 20, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 120, "cost": {"total": 0.01}}}),
        );
        emit(
            json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": text}], "stopReason": "stop"}}),
        );
    }
    fn finish(&mut self, _text: Option<&str>) {
        if self.rpc {
            emit(json!({"type": "agent_end", "messages": [], "willRetry": false}));
        }
        emit(json!({"type": "agent_settled", "aborted": false}));
    }
    fn auth_error(&mut self) -> i32 {
        eprintln!(
            "Error: No API key found for provider. Authentication required: use /login or set the provider's API key."
        );
        1
    }
}

struct Claude<'a> {
    /// With `--permission-prompt-tool stdio`: where the answers to its questions arrive.
    asks: Option<&'a Lines>,
    session: String,
    denied: Vec<Value>,
    /// With streamed input: the user messages this turn answers.
    answered: Option<Vec<String>>,
    /// What the session cost so far. A resumed session goes on from where it was, as with the
    /// real one.
    cost: f64,
    /// The turn's `init` line is out.
    started: bool,
}
impl<'a> Claude<'a> {
    fn new(resumed: bool, answered: Option<Vec<String>>) -> Claude<'a> {
        let cost = if resumed { 0.02 } else { 0.0 };
        Claude { asks: None, session: String::new(), denied: Vec::new(), answered, cost, started: false }
    }
}
impl Voice for Claude<'_> {
    fn start(&mut self, session: &str) {
        self.session = session.to_string();
        if std::mem::replace(&mut self.started, true) {
            return;
        }
        emit(
            json!({"type": "system", "subtype": "init", "session_id": session, "model": "fake", "tools": ["Read", "Edit", "Bash"]}),
        );
    }
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        let (name, input) = match kind {
            "edit" => ("Write", json!({"file_path": title})),
            "execute" => ("Bash", json!({"command": title})),
            _ => ("Read", json!({"file_path": title})),
        };
        emit(
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}, "session_id": self.session}),
        );
        let mut denied = denied;
        if let Some(lines) = self.asks.filter(|_| denied) {
            let request = format!("ask-{id}");
            emit(
                json!({"type": "control_request", "request_id": request, "request": {"subtype": "can_use_tool", "tool_name": name, "input": input, "decision_reason": "not in the allow list"}}),
            );
            let answer = lines.0.iter().find_map(|line| {
                let v = serde_json::from_str::<Value>(&line).ok()?;
                (v["type"] == "control_response" && v["response"]["request_id"] == request.as_str()).then_some(v)
            });
            denied = answer.is_none_or(|a| a["response"]["response"]["behavior"] != "allow");
        }
        emit(
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "is_error": denied}]}, "session_id": self.session}),
        );
        if denied {
            self.denied.push(json!({"tool_name": name, "tool_use_id": id, "tool_input": input}));
        }
    }
    fn mcp_failed(&mut self, id: &str, server: &str, tool: &str, error: &str) {
        emit(
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": format!("mcp__{server}__{tool}"), "input": {}}]}, "session_id": self.session}),
        );
        emit(
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "is_error": true, "content": [{"type": "text", "text": error}]}]}, "session_id": self.session}),
        );
    }
    fn say(&mut self, text: &str) {
        emit(
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}, "session_id": self.session}),
        );
    }
    fn finish(&mut self, text: Option<&str>) {
        if std::env::var_os("HUFU_FAKE_USED").is_some() {
            let status = if used() >= 100.0 { "rejected" } else { "allowed" };
            emit(
                json!({"type": "rate_limit_event", "rate_limit_info": {"status": status, "rateLimitType": "five_hour",
                "utilization": used() / 100.0, "resetsAt": resets_at()}}),
            );
        }
        self.cost += 0.02;
        let mut result = json!({"type": "result", "subtype": "success", "is_error": false, "result": text.unwrap_or(""), "session_id": self.session, "total_cost_usd": self.cost,
            "usage": {"input_tokens": 50, "output_tokens": 70, "cache_read_input_tokens": 3}, "permission_denials": self.denied});
        if let Some(uuids) = &self.answered {
            result["user_message_uuids"] = json!(uuids);
        }
        emit(result);
    }
    fn auth_error(&mut self) -> i32 {
        emit(
            json!({"type": "result", "subtype": "success", "is_error": true, "result": "Not logged in · Please run /login", "session_id": "s"}),
        );
        1
    }
}

/// The external adapter protocol: the fake is the adapter program itself.
struct External {
    session: String,
    denied: Vec<Value>,
    touched: Vec<String>,
}
impl Voice for External {
    fn start(&mut self, session: &str) {
        self.session = session.to_string();
    }
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        emit(
            json!({"type": "tool.call", "id": id, "kind": kind, "title": title, "status": if denied { "failed" } else { "completed" }}),
        );
        if denied {
            emit(json!({"type": "permission.denied", "tool": title, "kind": kind}));
            self.denied.push(json!({"tool": title, "kind": kind}));
        } else if kind == "edit" {
            self.touched.push(title.to_string());
        }
    }
    fn say(&mut self, text: &str) {
        emit(json!({"type": "agent.message", "text": text, "final": true}));
    }
    fn finish(&mut self, text: Option<&str>) {
        let structured = text.and_then(|t| serde_json::from_str::<Value>(t).ok());
        emit(
            json!({"type": "outcome", "status": "succeeded", "final_message": text, "structured_output": structured, "denied_actions": self.denied,
            "session": {"id": self.session, "resumable": true}, "usage": {"input_tokens": 10, "output_tokens": 5}, "touched_paths": self.touched}),
        );
    }
    fn auth_error(&mut self) -> i32 {
        emit(
            json!({"type": "outcome", "status": "failed", "reason": "auth_required", "detail": "not logged in (run the agent's login command)"}),
        );
        0
    }
}

fn external(args: &[String]) -> i32 {
    let input: Value = serde_json::from_str(&read_stdin()).unwrap_or(Value::Null);
    match args.first().map(String::as_str) {
        Some("probe") => {
            emit(json!({"installed": true, "version": "fake-external 0.0.1", "authenticated": true}));
            0
        }
        Some("capabilities") => {
            emit(
                json!({"permission_tiers": ["read-only", "workspace-write", "full-access"], "efforts": ["low", "high"], "native_effort": false, "checked_at_runtime": false,
                "models": [], "resume": true, "structured_output": "instructed", "reports_usage": true, "reports_denials": true, "accepts_mcp_servers": false, "extra_dirs": true, "command_rules": true, "images": true, "fork": true, "own_mcp_off": true, "asks": true, "reports_quota": true,
                "provides": [], "notes": []}),
            );
            0
        }
        Some("quota") => {
            emit(json!({"windows": [{"name": "day", "used_percent": used()}], "from": "the fake"}));
            0
        }
        Some("run") => {
            let req = &input["request"];
            // What the request carried beside the prompt, as arguments, for the `args` scenario.
            let mut argv = args.to_vec();
            for (key, flag) in [("add_dirs", "--add-dir"), ("allowed_commands", "--allow"), ("images", "--image")] {
                for value in req[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    argv.extend([flag.to_string(), value.to_string()]);
                }
            }
            if req["own_mcp"] == false {
                argv.push("--no-own-mcp".into());
            }
            let script = Script::new(
                "external",
                req["prompt"].as_str().unwrap_or("").to_string(),
                req["cwd"].as_str().map(str::to_string),
                req["resume_session"].as_str().map(str::to_string),
                &argv,
            )
            .forked(req["fork"] == true);
            perform(&script, &mut External { session: String::new(), denied: Vec::new(), touched: Vec::new() })
        }
        _ => 2,
    }
}

// ---------------------------------------------------------------------------------------------
// Claude Code with streamed input
// ---------------------------------------------------------------------------------------------

/// A line Claude Code reads on its streamed input.
enum Input {
    /// A user message: its uuid and text.
    User(String, String),
    /// An `interrupt` control request, by request id.
    Interrupt(String),
    Other,
}

fn claude_input(line: &str) -> Input {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Input::Other;
    };
    match v["type"].as_str() {
        Some("user") => {
            Input::User(v["uuid"].as_str().unwrap_or_default().to_string(), input_text(&v["message"]["content"]))
        }
        Some("control_request") if v["request"]["subtype"] == "interrupt" => {
            Input::Interrupt(v["request_id"].as_str().unwrap_or_default().to_string())
        }
        _ => Input::Other,
    }
}

fn input_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn control_ok(request_id: &str) {
    emit(json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id}}));
}

/// `claude -p --input-format stream-json`: one process for the whole session. A message that
/// arrives during a tool call is read when the call finishes, within the turn; one that arrives
/// otherwise starts the next turn; an interrupt ends the turn with `error_during_execution`.
/// Each result lists the uuids of the messages it answered. Closing stdin ends the process once
/// nothing is left to answer.
fn claude_live(argv: &[String]) -> i32 {
    let lines = Lines::start();
    let resumed = flag(argv, &["--resume"]);
    let copies = argv.iter().any(|a| a == "--fork-session");
    // The images that came with the messages, too.
    let mut argv = argv.to_vec();
    let mut voice = Claude::new(resumed.is_some(), Some(Vec::new()));
    voice.asks = flag(&argv, &["--permission-prompt-tool"]).filter(|t| t == "stdio").map(|_| &lines);
    let mut waiting: Vec<(String, String)> = Vec::new();
    let mut closed = false;
    loop {
        while waiting.is_empty() {
            if closed {
                return 0;
            }
            match lines.0.recv() {
                Ok(line) => match claude_input(&line) {
                    Input::User(uuid, text) => {
                        let said = serde_json::from_str::<Value>(&line).unwrap_or(Value::Null);
                        argv.extend(image_args(&said["message"]["content"], "/source/media_type"));
                        waiting.push((uuid, text));
                    }
                    Input::Interrupt(id) => control_ok(&id),
                    Input::Other => {}
                },
                Err(_) => closed = true,
            }
        }
        // Everything already sent goes into this turn.
        while let Ok(line) = lines.0.try_recv() {
            match claude_input(&line) {
                Input::User(uuid, text) => waiting.push((uuid, text)),
                Input::Interrupt(id) => control_ok(&id),
                Input::Other => {}
            }
        }
        let batch: Vec<(String, String)> = std::mem::take(&mut waiting);
        let mut answered: Vec<String> = batch.iter().map(|(u, _)| u.clone()).collect();
        let mut prompt = batch.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n\n");
        let mut script = Script::new("claude", prompt.clone(), None, resumed.clone(), &argv).forked(copies);
        let session = script.session();
        voice.denied.clear();
        voice.started = false;
        // Waits up to `pause` for input. Returns the request id of an interrupt that ends the turn.
        let listen = |pause: Duration, injected: &mut Vec<(String, String)>, closed: &mut bool| -> Option<String> {
            let until = std::time::Instant::now() + pause;
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                if *closed {
                    std::thread::sleep(left);
                    break;
                }
                match lines.0.recv_timeout(left) {
                    Ok(line) => match claude_input(&line) {
                        Input::User(uuid, text) => injected.push((uuid, text)),
                        Input::Interrupt(id) => return Some(id),
                        Input::Other => {}
                    },
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(_) => *closed = true,
                }
            }
            None
        };
        let stopped = |id: &str, answered: &[String], voice: &mut Claude| {
            control_ok(id);
            voice.cost += 0.01;
            emit(
                json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "session_id": voice.session,
                "total_cost_usd": voice.cost, "usage": {"input_tokens": 20, "output_tokens": 5}, "user_message_uuids": answered}),
            );
        };
        match script.scenario.as_str() {
            "hang" => {
                voice.start(&session);
                // A long answer with no tool calls: a message waits for the turn to end.
                loop {
                    let mut later = Vec::new();
                    let id = listen(Duration::from_secs(3600), &mut later, &mut closed);
                    waiting.extend(later);
                    if let Some(id) = id {
                        stopped(&id, &answered, &mut voice);
                        break;
                    }
                }
                continue;
            }
            "work" => {
                voice.start(&session);
                let (calls, pause) = script
                    .arg
                    .as_deref()
                    .and_then(|a| a.split_once('x'))
                    .and_then(|(c, p)| Some((c.trim().parse().ok()?, p.trim().parse().ok()?)))
                    .unwrap_or((4u32, 400u64));
                let mut interrupted = None;
                let mut injected = Vec::new();
                for i in 1..=calls {
                    let call = format!("w{i}");
                    emit(
                        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": call, "name": "Read", "input": {"file_path": format!("step {i}")}}]}, "session_id": session}),
                    );
                    if let Some(id) = listen(Duration::from_millis(pause), &mut injected, &mut closed) {
                        interrupted = Some(id);
                        break;
                    }
                    emit(
                        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "is_error": false}]}, "session_id": session}),
                    );
                    // The call finished: Claude reads what arrived meanwhile, within this turn.
                    if !injected.is_empty() {
                        for (uuid, text) in injected.drain(..) {
                            answered.push(uuid);
                            prompt = format!("{prompt}\n\n{text}");
                        }
                        script = Script::new("claude", prompt.clone(), None, resumed.clone(), &argv).forked(copies);
                        if script.scenario != "work" {
                            break;
                        }
                    }
                }
                waiting.extend(injected);
                if let Some(id) = interrupted {
                    stopped(&id, &answered, &mut voice);
                    continue;
                }
                if script.scenario == "work" {
                    script.scenario = "ok".into();
                }
            }
            _ => {}
        }
        voice.answered = Some(answered);
        let code = perform(&script, &mut voice);
        if code != 0 || script.scenario == "malformed" {
            return code;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// pi in RPC mode
// ---------------------------------------------------------------------------------------------

/// `pi --mode rpc`: JSONL commands on stdin (`prompt`, `steer`, `follow_up`, `abort`,
/// `get_state`), each answered by a `response`; the JSON-mode events without the session header.
/// A steer message is read when the current tool call finishes; `abort` stops the run and is
/// answered once pi is idle. Closing stdin shuts pi down once its work is done.
fn pi_rpc(argv: &[String]) -> i32 {
    let lines = Lines::start();
    let original = flag(argv, &["--fork"]);
    let copies = original.is_some();
    let resumed = original.or(flag(argv, &["--session"]));
    let mut argv = argv.to_vec();
    let session = match &resumed {
        Some(id) if copies => copy_of(id),
        Some(id) => id.clone(),
        None => "fake-pi-session".to_string(),
    };
    let respond = |v: &Value, data: Value| {
        let mut r = json!({"type": "response", "command": v["type"], "success": true});
        if !v["id"].is_null() {
            r["id"] = v["id"].clone();
        }
        if !data.is_null() {
            r["data"] = data;
        }
        emit(r);
    };
    let state = |streaming: bool, pending: usize| json!({"sessionId": session, "sessionFile": format!("/tmp/{session}.jsonl"), "isStreaming": streaming, "pendingMessageCount": pending});
    let mut waiting: Vec<String> = Vec::new();
    let mut closed = false;
    loop {
        while waiting.is_empty() {
            if closed {
                return 0;
            }
            let Ok(line) = lines.0.recv() else {
                closed = true;
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            match v["type"].as_str().unwrap_or("") {
                "prompt" | "steer" | "follow_up" => {
                    respond(&v, json!({"disposition": "started"}));
                    argv.extend(image_args(&v["images"], "/mimeType"));
                    waiting.push(v["message"].as_str().unwrap_or_default().to_string());
                }
                "get_state" => respond(&v, state(false, 0)),
                "abort" => respond(&v, Value::Null),
                _ => {}
            }
        }
        let mut prompt = waiting.remove(0);
        let mut script = Script::new("pi", prompt.clone(), None, resumed.clone(), &argv).forked(copies);
        let mut voice = Pi { rpc: true };
        // Waits up to `pause` for commands. Returns the `abort` command when one stops the run.
        let listen = |pause: Duration,
                      steered: &mut Vec<String>,
                      later: &mut Vec<String>,
                      closed: &mut bool|
         -> Option<Value> {
            let until = std::time::Instant::now() + pause;
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                if *closed {
                    std::thread::sleep(left);
                    break;
                }
                match lines.0.recv_timeout(left) {
                    Ok(line) => {
                        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                        match v["type"].as_str().unwrap_or("") {
                            "steer" => {
                                respond(&v, json!({"disposition": "queued"}));
                                steered.push(v["message"].as_str().unwrap_or_default().to_string());
                            }
                            "follow_up" => {
                                respond(&v, json!({"disposition": "queued"}));
                                later.push(v["message"].as_str().unwrap_or_default().to_string());
                            }
                            "prompt" if v["streamingBehavior"] == "steer" => {
                                respond(&v, json!({"disposition": "queued"}));
                                steered.push(v["message"].as_str().unwrap_or_default().to_string());
                            }
                            "prompt" if v["streamingBehavior"].is_string() => {
                                respond(&v, json!({"disposition": "queued"}));
                                later.push(v["message"].as_str().unwrap_or_default().to_string());
                            }
                            "prompt" => emit(
                                json!({"id": v["id"], "type": "response", "command": "prompt", "success": false, "error": "Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."}),
                            ),
                            "get_state" => respond(&v, state(true, steered.len() + later.len())),
                            "abort" => return Some(v),
                            _ => {}
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(_) => *closed = true,
                }
            }
            None
        };
        let aborted = |abort: &Value| {
            emit(
                json!({"type": "message_update", "assistantMessageEvent": {"type": "error", "reason": "aborted", "error": {"stopReason": "aborted"}}}),
            );
            emit(
                json!({"type": "message_end", "message": {"role": "assistant", "content": [], "stopReason": "aborted"}}),
            );
            emit(json!({"type": "agent_end", "messages": [], "willRetry": false}));
            emit(json!({"type": "agent_settled", "aborted": true}));
            respond(abort, Value::Null);
        };
        let mut later = Vec::new();
        match script.scenario.as_str() {
            "hang" => {
                voice.start(&session);
                loop {
                    let mut steered = Vec::new();
                    let abort = listen(Duration::from_secs(3600), &mut steered, &mut later, &mut closed);
                    later.extend(steered);
                    if let Some(abort) = abort {
                        aborted(&abort);
                        break;
                    }
                }
                waiting.extend(later);
                continue;
            }
            "work" => {
                voice.start(&session);
                let (calls, pause) = script
                    .arg
                    .as_deref()
                    .and_then(|a| a.split_once('x'))
                    .and_then(|(c, p)| Some((c.trim().parse().ok()?, p.trim().parse().ok()?)))
                    .unwrap_or((4u32, 400u64));
                let mut stop = None;
                let mut steered = Vec::new();
                for i in 1..=calls {
                    let call = format!("w{i}");
                    emit(
                        json!({"type": "tool_execution_start", "toolCallId": call, "toolName": "read", "args": {"path": format!("step {i}")}}),
                    );
                    if let Some(abort) = listen(Duration::from_millis(pause), &mut steered, &mut later, &mut closed) {
                        stop = Some(abort);
                        break;
                    }
                    emit(
                        json!({"type": "tool_execution_end", "toolCallId": call, "toolName": "read", "result": {"content": []}, "isError": false, "durationMs": pause}),
                    );
                    // The tool call finished: pi hands the steer messages to the model now.
                    if !steered.is_empty() {
                        for text in steered.drain(..) {
                            prompt = format!("{prompt}\n\n{text}");
                        }
                        script = Script::new("pi", prompt.clone(), None, resumed.clone(), &argv).forked(copies);
                        if script.scenario != "work" {
                            break;
                        }
                    }
                }
                later.extend(steered);
                if let Some(abort) = stop {
                    aborted(&abort);
                    waiting.extend(later);
                    continue;
                }
                if script.scenario == "work" {
                    script.scenario = "ok".into();
                }
            }
            // An extension asks, and the run goes on once the question is answered. Then a model
            // call fails, and the next try works.
            "ask" => {
                voice.start(&session);
                emit(json!({"type": "extension_ui_request", "id": "n", "method": "notify", "message": "hello"}));
                emit(
                    json!({"type": "extension_ui_request", "id": "q", "method": "confirm", "title": "Run it?", "message": ""}),
                );
                let answer = lines.0.iter().find_map(|line| {
                    let v = serde_json::from_str::<Value>(&line).ok()?;
                    if v["type"] == "get_state" {
                        respond(&v, state(true, 0));
                    }
                    (v["type"] == "extension_ui_response").then_some(v)
                });
                emit(
                    json!({"type": "message_end", "message": {"role": "assistant", "content": [], "stopReason": "error", "errorMessage": "Overloaded"}}),
                );
                emit(json!({"type": "agent_end", "messages": [], "willRetry": true}));
                emit(json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3}));
                voice.say(&format!("cancelled: {}", answer.is_some_and(|a| a["id"] == "q" && a["cancelled"] == true)));
                emit(json!({"type": "auto_retry_end", "success": true, "attempt": 1}));
                voice.finish(None);
                continue;
            }
            // The run has ended but its `agent_settled` is late, as when pi's extensions take a
            // while: a prompt sent meanwhile starts the next run (`started`) before the old
            // run's `agent_settled` is printed. `get_state` is answered after that.
            "late-settle" => {
                voice.start(&session);
                voice.say("first turn done");
                emit(json!({"type": "agent_end", "messages": [], "willRetry": false}));
                let window = script.arg.as_deref().and_then(|a| a.trim().parse().ok()).unwrap_or(4000u64);
                let until = std::time::Instant::now() + Duration::from_millis(window);
                let mut held = Vec::new();
                while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                    match lines.0.recv_timeout(left) {
                        Ok(line) => {
                            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                            match v["type"].as_str().unwrap_or("") {
                                "prompt" | "steer" | "follow_up" => {
                                    respond(&v, json!({"disposition": "started"}));
                                    waiting.push(v["message"].as_str().unwrap_or_default().to_string());
                                    break;
                                }
                                "get_state" => held.push(v),
                                "abort" => respond(&v, Value::Null),
                                _ => {}
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        Err(_) => {
                            closed = true;
                            break;
                        }
                    }
                }
                emit(json!({"type": "agent_settled", "aborted": false}));
                for v in held {
                    respond(&v, state(!waiting.is_empty(), 0));
                }
                continue;
            }
            _ => {}
        }
        let code = perform(&script, &mut voice);
        waiting.extend(later);
        if code != 0 || script.scenario == "malformed" {
            return code;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Codex app server
// ---------------------------------------------------------------------------------------------

/// What the fake app server prints for one turn.
struct CodexApp<'a> {
    lines: &'a Lines,
    turn: String,
    totals: &'a mut (u64, u64),
    approvals: u32,
}

impl Voice for CodexApp<'_> {
    fn start(&mut self, _session: &str) {}
    fn tool(&mut self, id: &str, kind: &str, title: &str, denied: bool) {
        let item = if kind == "edit" {
            json!({"id": id, "type": "fileChange", "changes": [{"path": title, "kind": {"type": "add"}, "diff": ""}], "status": "inProgress"})
        } else {
            json!({"id": id, "type": "commandExecution", "command": title, "cwd": ".", "status": "inProgress"})
        };
        emit(json!({"method": "item/started", "params": {"item": item, "turnId": self.turn}}));
        let mut status = "completed";
        if denied {
            // The sandbox stops the command, and Codex asks to run it again outside of it.
            let mut stopped = item.clone();
            stopped["id"] = json!(format!("{id}-sandboxed"));
            stopped["status"] = json!("failed");
            stopped["exitCode"] = json!(1);
            stopped["aggregatedOutput"] = json!("Operation not permitted");
            emit(json!({"method": "item/completed", "params": {"item": stopped, "turnId": self.turn}}));
            self.approvals += 1;
            let id = format!("approval-{}", self.approvals);
            emit(
                json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {"itemId": item["id"], "turnId": self.turn, "command": title}}),
            );
            for line in self.lines.0.iter() {
                let Ok(answer) = serde_json::from_str::<Value>(&line) else { continue };
                if answer["id"] == id.as_str() {
                    if answer["result"]["decision"] != "accept" {
                        status = "declined";
                    }
                    break;
                }
            }
        }
        let mut done = item;
        done["status"] = json!(status);
        emit(json!({"method": "item/completed", "params": {"item": done, "turnId": self.turn}}));
    }
    fn say(&mut self, text: &str) {
        emit(
            json!({"method": "item/completed", "params": {"item": {"id": "msg", "type": "agentMessage", "text": text}, "turnId": self.turn}}),
        );
    }
    fn finish(&mut self, _text: Option<&str>) {
        self.totals.0 += 120;
        self.totals.1 += 30;
        emit(json!({"method": "thread/tokenUsage/updated", "params": {"turnId": self.turn, "tokenUsage": {
            "total": {"inputTokens": self.totals.0, "cachedInputTokens": 20, "outputTokens": self.totals.1, "reasoningOutputTokens": 5, "totalTokens": self.totals.0 + self.totals.1},
            "last": {"inputTokens": 120, "outputTokens": 30}}}}));
        emit(json!({"method": "turn/completed", "params": {"turn": {"id": self.turn, "status": "completed"}}}));
    }
    fn auth_error(&mut self) -> i32 {
        emit(
            json!({"method": "turn/completed", "params": {"turn": {"id": self.turn, "status": "failed", "error": {"message": "401 Unauthorized: not logged in, run `codex login`"}}}}),
        );
        0
    }
}

/// `codex app-server`: JSON-RPC without the `jsonrpc` field, one message per line. A steer joins
/// the running turn when its current tool call finishes; an interrupt ends the turn as
/// `interrupted`. The server exits when its input closes.
fn codex_app_server(argv: &[String]) -> i32 {
    let lines = Lines::start();
    let reply = |id: &Value, result: Value| emit(json!({"id": id, "result": result}));
    let refuse = |id: &Value, message: &str| emit(json!({"id": id, "error": {"code": -32600, "message": message}}));
    let mut thread: Option<String> = None;
    let mut resumed: Option<String> = None;
    let mut waiting: Vec<(Value, String)> = Vec::new();
    let mut turns = 0u32;
    let mut totals = (0u64, 0u64);
    let mut copies = false;
    let mut argv = argv.to_vec();
    let text_of = |params: &Value| -> String {
        params["input"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    loop {
        while waiting.is_empty() {
            let Ok(line) = lines.0.recv() else { return 0 };
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            let id = msg["id"].clone();
            let params = &msg["params"];
            match msg["method"].as_str().unwrap_or("") {
                "initialize" => reply(&id, json!({"userAgent": "fake-codex/0.0.1"})),
                "thread/start" => {
                    if std::env::var("HUFU_FAKE_SCENARIO").as_deref() == Ok("auth") {
                        emit(
                            json!({"id": id, "error": {"code": -32603, "message": "401 Unauthorized: not logged in, run `codex login`"}}),
                        );
                        continue;
                    }
                    let t = "thr_fake".to_string();
                    thread = Some(t.clone());
                    reply(&id, json!({"thread": {"id": t}}));
                    emit(json!({"method": "thread/started", "params": {"thread": {"id": t}}}));
                }
                "account/rateLimits/read" if std::env::var("HUFU_FAKE_USED").as_deref() == Ok("never") => {}
                "account/rateLimits/read" => reply(
                    &id,
                    json!({"rateLimits": {"planType": "plus", "primary": {"usedPercent": used(), "windowDurationMins": 300, "resetsAt": resets_at()},
                        "secondary": {"usedPercent": 12, "windowDurationMins": 10080, "resetsAt": resets_at() + 86400}}}),
                ),
                "thread/resume" | "thread/fork" => {
                    let original = params["threadId"].as_str().unwrap_or("thr_fake").to_string();
                    copies = msg["method"] == "thread/fork";
                    let t = if copies { copy_of(&original) } else { original.clone() };
                    thread = Some(t.clone());
                    resumed = Some(original);
                    totals = (120, 30);
                    reply(&id, json!({"thread": {"id": t}}));
                }
                "turn/start" if thread.is_some() => {
                    for item in params["input"].as_array().into_iter().flatten().filter(|i| i["type"] == "localImage") {
                        argv.extend(["--image".to_string(), item["path"].as_str().unwrap_or("?").to_string()]);
                    }
                    waiting.push((id, text_of(params)))
                }
                "turn/start" => refuse(&id, "thread not found"),
                "turn/steer" | "turn/interrupt" => refuse(&id, "no active turn"),
                _ => {}
            }
        }
        let (id, mut prompt) = waiting.remove(0);
        turns += 1;
        let turn = format!("turn_{turns}");
        reply(&id, json!({"turn": {"id": turn, "status": "inProgress", "items": []}}));
        emit(json!({"method": "turn/started", "params": {"turn": {"id": turn, "status": "inProgress"}}}));
        let mut script = Script::new("codex", prompt.clone(), None, resumed.clone(), &argv).forked(copies);
        // Waits up to `pause` for requests. Returns true when an interrupt ended the turn.
        let listen = |pause: Duration, steered: &mut Vec<String>, waiting: &mut Vec<(Value, String)>| -> bool {
            let until = std::time::Instant::now() + pause;
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                match lines.0.recv_timeout(left) {
                    Ok(line) => {
                        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                        let id = msg["id"].clone();
                        let params = &msg["params"];
                        match msg["method"].as_str().unwrap_or("") {
                            "turn/steer" if params["expectedTurnId"] == turn.as_str() => {
                                reply(&id, json!({"turnId": turn}));
                                steered.push(text_of(params));
                            }
                            "turn/steer" => refuse(&id, "expectedTurnId does not match the active turn"),
                            "turn/interrupt" => {
                                reply(&id, json!({}));
                                return true;
                            }
                            "turn/start" => waiting.push((id, text_of(params))),
                            _ => {}
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(_) => {
                        std::thread::sleep(left);
                        break;
                    }
                }
            }
            false
        };
        let interrupted = |turn: &str| {
            emit(json!({"method": "turn/completed", "params": {"turn": {"id": turn, "status": "interrupted"}}}));
        };
        match script.scenario.as_str() {
            "hang" => {
                let mut steered = Vec::new();
                while !listen(Duration::from_secs(3600), &mut steered, &mut waiting) {}
                interrupted(&turn);
                continue;
            }
            "work" => {
                let (calls, pause) = script
                    .arg
                    .as_deref()
                    .and_then(|a| a.split_once('x'))
                    .and_then(|(c, p)| Some((c.trim().parse().ok()?, p.trim().parse().ok()?)))
                    .unwrap_or((4u32, 400u64));
                let mut stopped = false;
                let mut steered = Vec::new();
                for i in 1..=calls {
                    let item = json!({"id": format!("w{i}"), "type": "commandExecution", "command": format!("step {i}"), "cwd": ".", "status": "inProgress"});
                    emit(json!({"method": "item/started", "params": {"item": item, "turnId": turn}}));
                    if listen(Duration::from_millis(pause), &mut steered, &mut waiting) {
                        stopped = true;
                        break;
                    }
                    let mut done = item;
                    done["status"] = json!("completed");
                    emit(json!({"method": "item/completed", "params": {"item": done, "turnId": turn}}));
                    // The call finished: the steer joins the turn now.
                    if !steered.is_empty() {
                        for text in steered.drain(..) {
                            prompt = format!("{prompt}\n\n{text}");
                        }
                        script = Script::new("codex", prompt.clone(), None, resumed.clone(), &argv).forked(copies);
                        if script.scenario != "work" {
                            break;
                        }
                    }
                }
                if stopped {
                    interrupted(&turn);
                    continue;
                }
                if script.scenario == "work" {
                    script.scenario = "ok".into();
                }
            }
            // A subagent's thread, whose turn ends before the main one has said anything.
            "subagent" => {
                let child = |mut params: Value| {
                    params["threadId"] = json!("thr_child");
                    params
                };
                emit(
                    json!({"method": "turn/started", "params": child(json!({"turn": {"id": "turn_child", "status": "inProgress"}}))}),
                );
                emit(
                    json!({"method": "item/completed", "params": child(json!({"item": {"id": "c", "type": "agentMessage", "text": "the child's note"}, "turnId": "turn_child"}))}),
                );
                emit(
                    json!({"method": "thread/tokenUsage/updated", "params": child(json!({"turnId": "turn_child", "tokenUsage": {"total": {"inputTokens": 9000}}}))}),
                );
                emit(
                    json!({"method": "turn/completed", "params": child(json!({"turn": {"id": "turn_child", "status": "completed"}}))}),
                );
                // The server ends at once when its input closes, whatever still runs.
                let mut none = Vec::new();
                listen(Duration::from_millis(700), &mut none, &mut waiting);
                if matches!(lines.0.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) {
                    return 0;
                }
            }
            // Codex asks for more than the sandbox allows, and an MCP server asks for a form:
            // the answers are reported in the final message.
            "ask" => {
                let ask = |id: &str, method: &str, params: Value| -> Value {
                    emit(json!({"id": id, "method": method, "params": params}));
                    for line in lines.0.iter() {
                        let Ok(answer) = serde_json::from_str::<Value>(&line) else { continue };
                        if answer["id"] == id {
                            return answer;
                        }
                    }
                    Value::Null
                };
                let granted = ask(
                    "ask-1",
                    "item/permissions/requestApproval",
                    json!({"threadId": thread, "turnId": turn, "itemId": "p1", "cwd": ".", "reason": "write outside the workspace", "permissions": {"fileSystem": {"write": ["/etc"]}}}),
                );
                let form = ask(
                    "ask-2",
                    "mcpServer/elicitation/request",
                    json!({"threadId": thread, "turnId": turn, "serverName": "s", "message": "Your name?"}),
                );
                let text = format!(
                    "permissions={} elicitation={}",
                    granted["result"]["permissions"], form["result"]["action"]
                );
                emit(
                    json!({"method": "item/completed", "params": {"item": {"id": "msg", "type": "agentMessage", "text": text}, "turnId": turn}}),
                );
                emit(json!({"method": "turn/completed", "params": {"turn": {"id": turn, "status": "completed"}}}));
                continue;
            }
            _ => {}
        }
        let mut voice = CodexApp { lines: &lines, turn: turn.clone(), totals: &mut totals, approvals: 0 };
        let code = perform(&script, &mut voice);
        if code != 0 || script.scenario == "malformed" {
            return code;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// ACP
// ---------------------------------------------------------------------------------------------

/// Lines from stdin, read on their own thread so that a fake at work can notice `session/cancel`.
struct Lines(std::sync::mpsc::Receiver<String>);

impl Lines {
    fn start() -> Lines {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Lines(rx)
    }

    fn by_ref(&mut self) -> &mut Self {
        self
    }
}

impl Iterator for Lines {
    type Item = std::io::Result<String>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.recv().ok().map(Ok)
    }
}

/// The tokens one prompt turn used, on the `session/prompt` result (ACP's end-turn usage, as
/// `agy acp` reports it). `usage_update` only says how full the context window is.
fn acp_turn_usage() -> Value {
    json!({"totalTokens": 1500, "inputTokens": 1200, "outputTokens": 300, "thoughtTokens": 50, "cachedReadTokens": 400})
}

/// The login methods the fake offers. `HUFU_FAKE_LOGINS` names them; only `browser` without it.
fn acp_logins() -> Value {
    let ids = std::env::var("HUFU_FAKE_LOGINS").unwrap_or_else(|_| "browser".into());
    Value::Array(ids.split(',').map(|id| json!({"id": id, "name": id})).collect())
}

fn acp(argv: &[String]) -> i32 {
    let steering = std::env::var("HUFU_FAKE_STEERING").as_deref() == Ok("1");
    let mut copies = false;
    let mut lines = Lines::start();
    let mut logged_in = false;
    let mut cwd: Option<String> = None;
    let mut resumed: Option<String> = None;
    let mut next_id = 1000u64;
    // What the client chose, as arguments, for the `args` scenario.
    let mut argv = argv.to_vec();
    let mut busy = true;
    // The large model has a level more, as with agents whose levels depend on the model.
    let options = |model: &str| {
        let mut levels = vec![
            json!({"value": "low", "name": "Low"}),
            json!({"value": "medium", "name": "Medium"}),
            json!({"value": "high", "name": "High"}),
        ];
        if model == "fake-large" {
            levels.push(json!({"value": "xhigh", "name": "Extra"}));
        }
        json!([
            {"id": "model", "category": "model", "currentValue": model, "options": [{"value": "fake-small", "name": "Small"}, {"value": "fake-large", "name": "Large"}]},
            {"id": "effort", "category": "thought_level", "currentValue": "medium", "options": levels}
        ])
    };
    let reply = |id: &Value, result: Value| emit(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let update = |session: &str, u: Value| {
        emit(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": u}}))
    };
    while let Some(Ok(line)) = lines.next() {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        match msg.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => reply(
                &id,
                json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true, "promptCapabilities": {"image": true}, "sessionCapabilities": {"resume": {}, "fork": {}, "additionalDirectories": {}}},
                    "_meta": {"steering": {"supported": steering}},
                    "agentInfo": {"name": "fake-acp", "version": "0.0.1"}, "authMethods": acp_logins()}),
            ),
            // A method that would open a browser must never be called.
            "authenticate" if params["methodId"] == "browser" => {
                eprintln!("a browser window opened");
                return 3;
            }
            "authenticate" => {
                logged_in = true;
                reply(&id, json!({}));
            }
            "session/new" | "session/load" | "session/resume" | "session/fork" => {
                cwd = params["cwd"].as_str().map(str::to_string);
                let scenario = std::env::var("HUFU_FAKE_SCENARIO").unwrap_or_default();
                if scenario == "auth" || (scenario == "login" && !logged_in) {
                    emit(
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": "Authentication required"}}),
                    );
                    continue;
                }
                let mut session = params["sessionId"].as_str().map(str::to_string);
                resumed = session.clone();
                copies = msg["method"] == "session/fork";
                if copies {
                    session = session.map(|id| copy_of(&id));
                }
                for dir in params["additionalDirectories"].as_array().into_iter().flatten() {
                    argv.extend(["--add-dir".to_string(), dir.as_str().unwrap_or_default().to_string()]);
                }
                reply(
                    &id,
                    json!({"sessionId": session.unwrap_or_else(|| "fake-acp-session".into()),
                        "configOptions": options("fake-small"),
                        "modes": {"currentModeId": "agent", "availableModes": [{"id": "agent", "name": "Agent"}, {"id": "plan", "name": "Plan"}]}}),
                );
            }
            "session/set_config_option" => {
                let value = params["value"].as_str().unwrap_or_default().to_string();
                argv.extend([format!("--{}", params["configId"].as_str().unwrap_or("option")), value.clone()]);
                reply(&id, json!({"configOptions": options(&value)}));
            }
            "session/set_mode" => {
                argv.extend(["--mode".to_string(), params["modeId"].as_str().unwrap_or_default().to_string()]);
                reply(&id, json!({}));
            }
            "session/prompt" => {
                let session = params["sessionId"].as_str().unwrap_or("fake-acp-session").to_string();
                let mut prompt: String = params["prompt"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                argv.extend(image_args(&params["prompt"], "/mimeType"));
                let mut script = Script::new("acp", prompt.clone(), cwd.clone(), resumed.clone(), &argv).forked(copies);
                match script.scenario.as_str() {
                    // A turn the agent started itself is still running (Kimi), and it says so.
                    "busy" if std::mem::take(&mut busy) => {
                        update(
                            &session,
                            json!({"sessionUpdate": "notice", "severity": "warning", "title": "Retrying", "description": "attempt 2"}),
                        );
                        emit(
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "another turn is already in progress", "data": {"code": "turn.agent_busy"}}}),
                        );
                        continue;
                    }
                    "hang" | "silent" => {
                        // Wait for session/cancel, as a well-behaved agent does.
                        for line in lines.by_ref() {
                            let Ok(line) = line else { break };
                            if line.contains("session/cancel") {
                                reply(&id, json!({"stopReason": "cancelled"}));
                                break;
                            }
                        }
                        continue;
                    }
                    "crash" => return 2,
                    "malformed" => {
                        out("this is not json");
                        out("{\"unterminated\": ");
                        return 0;
                    }
                    "empty" => {
                        reply(&id, json!({"stopReason": "end_turn"}));
                        continue;
                    }
                    "rate-limit" => {
                        emit(
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "429 Too Many Requests: rate limit exceeded"}}),
                        );
                        continue;
                    }
                    "refuse" => {
                        reply(&id, json!({"stopReason": "refusal"}));
                        continue;
                    }
                    "slow" => std::thread::sleep(Duration::from_millis(
                        script.arg.as_deref().and_then(|a| a.parse().ok()).unwrap_or(1500),
                    )),
                    "work" => {
                        let (calls, pause) = script
                            .arg
                            .as_deref()
                            .and_then(|a| a.split_once('x'))
                            .and_then(|(c, p)| Some((c.trim().parse().ok()?, p.trim().parse().ok()?)))
                            .unwrap_or((4u32, 400u64));
                        let mut cancelled = false;
                        'work: for i in 1..=calls {
                            let until = std::time::Instant::now() + Duration::from_millis(pause);
                            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                                match lines.0.recv_timeout(left) {
                                    Ok(line) if line.contains("session/cancel") => {
                                        cancelled = true;
                                        break 'work;
                                    }
                                    Ok(line) if line.contains("_session/steering") => {
                                        let said = serde_json::from_str::<Value>(&line).unwrap_or(Value::Null);
                                        reply(&said["id"], json!({"outcome": "injected"}));
                                        prompt = format!("{prompt}\n\n{}", input_text(&said["params"]["prompt"]));
                                    }
                                    Ok(_) => {}
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                                    Err(_) => return 0,
                                }
                            }
                            let call = format!("w{i}");
                            update(
                                &session,
                                json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": format!("step {i}"), "kind": "read", "status": "in_progress"}),
                            );
                            update(
                                &session,
                                json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed"}),
                            );
                        }
                        if cancelled {
                            reply(&id, json!({"stopReason": "cancelled", "usage": acp_turn_usage()}));
                            continue;
                        }
                        script = Script::new("acp", prompt.clone(), cwd.clone(), resumed.clone(), &argv).forked(copies);
                        if script.scenario == "work" {
                            script.scenario = "ok".into();
                        }
                    }
                    _ => {}
                }
                update(
                    &session,
                    json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking"}}),
                );
                update(
                    &session,
                    json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "README.md", "kind": "read", "status": "completed"}),
                );
                // Ask before acting, the way a real agent does: once for an edit, once for a command.
                let mut choose = |call: Value, options: Value, lines: &mut Lines| -> String {
                    next_id += 1;
                    emit(
                        json!({"jsonrpc": "2.0", "id": next_id, "method": "session/request_permission", "params": {"sessionId": session, "toolCall": call, "options": options}}),
                    );
                    for line in lines.by_ref() {
                        let Ok(line) = line else { break };
                        let Ok(answer) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        if answer["id"].as_u64() == Some(next_id) {
                            return answer["result"]["outcome"]["optionId"].as_str().unwrap_or("none").to_string();
                        }
                    }
                    "none".to_string()
                };
                let no = json!({"optionId": "no", "name": "Reject", "kind": "reject_once"});
                let yes = |id: &str| json!({"optionId": id, "name": id, "kind": "allow_once"});
                if script.scenario == "question" {
                    let call = json!({"toolCallId": "q1", "title": "AskUserQuestion", "content": []});
                    let chosen = choose(call, json!([yes("blue"), yes("red"), no]), &mut lines);
                    let text = format!("chosen: {chosen}");
                    update(
                        &session,
                        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
                    );
                    reply(&id, json!({"stopReason": "end_turn"}));
                    continue;
                }
                let mut ask = |call: Value, lines: &mut Lines| choose(call, json!([yes("yes"), no]), lines) == "yes";
                // Kimi announces a call with its input as text, and asks without it. OpenCode and
                // Grok end the turn as cancelled when the answer is no.
                if script.scenario == "deny-stop" && resumed.is_none() {
                    update(
                        &session,
                        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "I will run the tests."}}),
                    );
                    update(
                        &session,
                        json!({"sessionUpdate": "tool_call", "toolCallId": "t4", "title": "Bash", "kind": "execute", "status": "pending",
                        "content": [{"type": "content", "content": {"type": "text", "text": "{\"command\":\"npm test\"}"}}]}),
                    );
                    if !ask(json!({"toolCallId": "t4", "title": "Bash"}), &mut lines) {
                        reply(&id, json!({"stopReason": "cancelled"}));
                        continue;
                    }
                }
                if matches!(script.scenario.as_str(), "write" | "permission") {
                    let name = script.arg.clone().unwrap_or_else(|| "fake-output.txt".into());
                    let path = script.cwd.join(&name);
                    let call = json!({"toolCallId": "t2", "title": format!("Write {name}"), "kind": "edit", "status": "pending", "locations": [{"path": path}]});
                    update(
                        &session,
                        json!({"sessionUpdate": "tool_call", "toolCallId": "t2", "title": format!("Write {name}"), "kind": "edit", "status": "pending", "locations": [{"path": path}]}),
                    );
                    if ask(call, &mut lines) {
                        let _ = std::fs::write(&path, "written by fake acp\n");
                        update(
                            &session,
                            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "completed", "locations": [{"path": path}]}),
                        );
                    } else {
                        update(
                            &session,
                            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "failed"}),
                        );
                    }
                }
                if matches!(script.scenario.as_str(), "deny" | "permission") {
                    let call = json!({"toolCallId": "t3", "title": "npm test", "kind": "execute", "status": "pending", "rawInput": {"command": "npm test"}});
                    update(
                        &session,
                        json!({"sessionUpdate": "tool_call", "toolCallId": "t3", "title": "npm test", "kind": "execute", "status": "pending", "rawInput": {"command": "npm test"}}),
                    );
                    let allowed = ask(call, &mut lines);
                    update(
                        &session,
                        json!({"sessionUpdate": "tool_call_update", "toolCallId": "t3", "status": if allowed { "completed" } else { "failed" }}),
                    );
                }
                let text = script.answer();
                let (a, b) =
                    text.split_at(text.char_indices().nth(text.chars().count() / 2).map(|(i, _)| i).unwrap_or(0));
                update(
                    &session,
                    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": a}}),
                );
                update(
                    &session,
                    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": b}}),
                );
                update(
                    &session,
                    json!({"sessionUpdate": "usage_update", "used": 321, "size": 100000, "cost": {"amount": 0.03, "currency": "USD"}}),
                );
                reply(&id, json!({"stopReason": "end_turn", "usage": acp_turn_usage()}));
            }
            "session/cancel" => {}
            "" => {}
            other => {
                if !id.is_null() {
                    emit(
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {other}")}}),
                    );
                }
            }
        }
    }
    0
}

// ---------------------------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------------------------

/// Runs a fake agent. `args` are the arguments after `__fake-agent`. Returns the exit code.
pub fn fake_agent_main(args: &[String]) -> i32 {
    let Some(flavor) = args.first().map(String::as_str) else {
        eprintln!("usage: hufu __fake-agent <{}> [agent arguments]", FLAVORS.join("|"));
        return 2;
    };
    let rest = &args[1..];
    if rest.iter().any(|a| a == "--version") {
        // `HUFU_FAKE_VERSION` lets a test pose as another program, such as Grok Build's unified
        // CLI behind `cursor-agent`.
        out(&std::env::var("HUFU_FAKE_VERSION").unwrap_or_else(|_| format!("fake-{flavor} 1.0.0")));
        return 0;
    }
    match flavor {
        "lcu" => {
            // `lcu apps`: the applications the runtime already allows.
            if rest.first().map(String::as_str) == Some("apps") && rest.len() == 1 {
                for app in std::env::var("HUFU_FAKE_LCU_APPS").unwrap_or_else(|_| "Figma,Notes".into()).split(',') {
                    out(app.trim());
                }
                return 0;
            }
            2
        }
        "external" => external(rest),
        "acp" => acp(rest),
        "codex" => {
            if rest.first().map(String::as_str) == Some("debug") && rest.get(1).map(String::as_str) == Some("models") {
                out(&json!({"models": [
                    {"slug": "fake-codex-hidden", "display_name": "Hidden", "visibility": "hide", "priority": 0},
                    {"slug": "fake-codex-large", "display_name": "Fake Large", "default_reasoning_level": "medium",
                     "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "xhigh"}], "visibility": "list", "priority": 2},
                    {"slug": "fake-codex-small", "display_name": "Fake Small", "default_reasoning_level": "low",
                     "supported_reasoning_levels": [{"effort": "low"}, {"effort": "ultra"}], "visibility": "list", "priority": 1}
                ]}).to_string());
                return 0;
            }
            if rest.iter().any(|a| a == "app-server") {
                return codex_app_server(rest);
            }
            if rest.first().map(String::as_str) != Some("exec") {
                return 0; // `login status` and friends
            }
            let session = rest.iter().position(|a| a == "resume" || a == "fork");
            let copies = session.is_some_and(|i| rest[i] == "fork");
            let resumed = session.and_then(|i| rest.get(i + 1)).cloned();
            let script = Script::new("codex", read_stdin(), flag(rest, &["--cd", "-C"]), resumed, rest).forked(copies);
            let last_message = flag(rest, &["-o", "--output-last-message"]);
            perform(&script, &mut Codex { last_message, resumed: script.resumed.is_some() })
        }
        "agy" => {
            if rest.first().map(String::as_str) == Some("models") {
                // `HUFU_FAKE_SCENARIO=slow[=ms]` makes the listing take its time.
                if let Some(slow) = std::env::var("HUFU_FAKE_SCENARIO").ok().filter(|s| s.starts_with("slow")) {
                    let ms = slow.split_once('=').and_then(|(_, ms)| ms.trim().parse().ok()).unwrap_or(3000);
                    std::thread::sleep(Duration::from_millis(ms));
                }
                eprintln!("Fetching available models...");
                out("fake-agy-high\tFake Agy (High)");
                out("fake-agy-low\tFake Agy (Low)");
                return 0;
            }
            if rest.first().map(String::as_str) == Some("usage") {
                let left = 1.0 - used() / 100.0;
                let groups: Vec<Value> = ["Fast", "Thinking"]
                    .iter()
                    .map(|g| json!({"name": g, "buckets": [{"id": "b", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": left, "reset_time": {"seconds": resets_at()}}]}))
                    .collect();
                emit(json!({"command": {"name": "usage", "data": {"groups": groups}}}));
                return 0;
            }
            let given = flag(rest, &["-p"]);
            if let Some(option) = given.as_deref().filter(|p| p.starts_with("--")) {
                // As agy 1.6.4 does.
                eprintln!(
                    "Error: -p took \"{option}\" as its prompt, so the intended prompt was left as an argument and ignored."
                );
                return 1;
            }
            let prompt = if flag(rest, &["--input-format"]).as_deref() == Some("stream-json") {
                let said = serde_json::from_str::<Value>(read_stdin().trim()).unwrap_or(Value::Null);
                input_text(&said["message"]["content"])
            } else if let Some(prompt) = given {
                prompt
            } else {
                return 0;
            };
            // Hufu's note on what the run may do comes first, as `[Hufu: ...]` and a blank line.
            let prompt = match prompt.strip_prefix("[Hufu:").and_then(|r| r.split_once("]\n\n")) {
                Some((_, task)) => task.to_string(),
                None => prompt,
            };
            let script = Script::new("agy", prompt, None, flag(rest, &["--conversation"]), rest);
            if script.scenario == "deny-stop" {
                return agy_deny_stop(&script);
            }
            if script.scenario == "subagent-stop" {
                return agy_subagent_stop(&script);
            }
            agy_on_interrupt(script.resumed.clone().unwrap_or_else(|| "fake-session-1".to_string()));
            perform(&script, &mut Agy::new(&script))
        }
        "cursor" => {
            if rest.first().map(String::as_str) == Some("status") {
                out("Logged in as fake@example.invalid");
                return 0;
            }
            if rest.first().map(String::as_str) == Some("models") {
                out("Available models:");
                out("");
                out("  - auto (current)");
                out("  - fake-composer - Fake Composer");
                return 0;
            }
            let prompt = rest.last().cloned().unwrap_or_default();
            let script = Script::new("cursor", prompt, flag(rest, &["--workspace"]), flag(rest, &["--resume"]), rest);
            perform(&script, &mut Cursor { session: String::new() })
        }
        "grok" => {
            // `HUFU_FAKE_SCENARIO=auth`: nobody is logged in, and only a line of text says so.
            let nobody = std::env::var("HUFU_FAKE_SCENARIO").is_ok_and(|s| s == "auth");
            if nobody && rest.first().map(String::as_str) == Some("models") {
                out("You are not authenticated.\n\nDefault model: grok-4.7\n\nAvailable models:");
                return 0;
            }
            if nobody && rest.first().map(String::as_str) == Some("usage") {
                eprintln!("Error: `grok usage` can't show your plan's usage here yet. Run /usage inside grok instead.");
                return 1;
            }
            if rest.first().map(String::as_str) == Some("models") {
                out("You are logged in with grok.com.\n\nDefault model: grok-4.7\n\nAvailable models:");
                out("  * grok-4.7\n  - fake-grok-fast");
                return 0;
            }
            if rest.first().map(String::as_str) == Some("usage") {
                emit(json!({"status": "ok", "plan": "SuperGrok", "period": "weekly", "usedPercent": used(),
                    "resetsAt": resets_at(), "payAsYouGo": {"mode": "off", "usedCents": 0}}));
                return 0;
            }
            let Some(prompt) = flag(rest, &["--prompt-file"]).and_then(|f| std::fs::read_to_string(f).ok()) else {
                return 0;
            };
            let copies = rest.iter().any(|a| a == "--fork-session");
            let resumed = flag(rest, &["-r", "--resume"]);
            let named = flag(rest, &["-s", "--session-id"]);
            let script = Script::new("grok", prompt, flag(rest, &["--cwd"]), resumed, rest).forked(copies);
            let session = named.unwrap_or_else(|| script.session());
            perform(&script, &mut Grok { session })
        }
        "kimi" => {
            let file = flag(rest, &["--file"]).and_then(|f| std::fs::read_to_string(f).ok());
            let Some(prompt) = file.or(flag(rest, &["-p"])) else {
                return 0;
            };
            let script = Script::new("kimi", prompt, None, flag(rest, &["-S", "--session"]), rest);
            perform(&script, &mut Kimi { session: String::new() })
        }
        "pi" => {
            // `auth check`: 0 for ready, 1 for not ready.
            if rest.first().map(String::as_str) == Some("auth") {
                return if flag(rest, &["--provider"]).as_deref() == Some("openai-codex") { 1 } else { 0 };
            }
            if rest.first().map(String::as_str) == Some("--list-models") {
                out("provider    model           context  max-out  thinking  images");
                out("openrouter  vendor/fake-a   200K     32K      yes       no");
                out("deepseek    fake-deep       128K     8K       no        no");
                return 0;
            }
            if rest.windows(2).any(|w| w[0] == "--mode" && w[1] == "rpc") {
                return pi_rpc(rest);
            }
            let original = flag(rest, &["--fork"]);
            let copies = original.is_some();
            let resumed = original.or(flag(rest, &["--session"]));
            let script = Script::new("pi", read_stdin(), None, resumed, rest).forked(copies);
            perform(&script, &mut Pi { rpc: false })
        }
        "claude" => {
            if rest.first().map(String::as_str) == Some("auth") {
                return if std::env::var("HUFU_FAKE_SCENARIO").as_deref() == Ok("auth") { 1 } else { 0 };
            }
            if rest.first().map(String::as_str) == Some("mcp") {
                return 0;
            }
            if rest.windows(2).any(|w| w[0] == "--input-format" && w[1] == "stream-json") {
                return claude_live(rest);
            }
            let copies = rest.iter().any(|a| a == "--fork-session");
            let script = Script::new("claude", read_stdin(), None, flag(rest, &["--resume"]), rest).forked(copies);
            perform(&script, &mut Claude::new(script.resumed.is_some(), None))
        }
        other => {
            eprintln!("unknown fake agent `{other}`; accepted: {}", FLAVORS.join(", "));
            2
        }
    }
}

/// The adapter kind that drives a fake flavor.
pub fn adapter_of(flavor: &str) -> &'static str {
    match flavor {
        "codex" => "codex-cli",
        "agy" => "agy-cli",
        "cursor" => "cursor-cli",
        "grok" => "grok-cli",
        "kimi" => "kimi-cli",
        "pi" => "pi",
        "claude" => "claude-cli",
        "acp" => "acp",
        _ => "external",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directives_are_read_from_the_prompt() {
        assert_eq!(directive("do it [[fake:write=a.txt]] now", "fake").as_deref(), Some("write=a.txt"));
        assert_eq!(directive("x [[review: revise]]", "review").as_deref(), Some("revise"));
        assert_eq!(directive("nothing here", "fake"), None);
        let s = Script::new("codex", "hello [[fake:reply=custom text]]".into(), None, None, &[]);
        assert_eq!((s.scenario.as_str(), s.answer().as_str()), ("reply", "custom text"));
        let plan =
            Script::new("codex", format!("<!-- {PLAN_MARKER} -->\n- `worker` does things\n"), None, None, &[]).answer();
        assert!(plan.contains("\"agent\":\"worker\""), "{plan}");
        let review = Script::new(
            "codex",
            format!("<!-- {REVIEW_MARKER} -->\nRound: 2\n[[review: revise-then-accept]]"),
            None,
            None,
            &[],
        )
        .answer();
        assert!(review.contains("\"verdict\":\"accept\""), "{review}");
    }
}
