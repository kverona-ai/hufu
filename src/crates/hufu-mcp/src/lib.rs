//! Hufu's MCP server: the same operations as the command line, as tools any MCP host can call.
//!
//! Transport is stdio, one JSON-RPC message per line. The server speaks the handshake revisions
//! of MCP (`initialize`, then `notifications/initialized`) and also answers hosts that use the
//! handshake-free revision, where each request carries its protocol version in `_meta`.
//!
//! Started as `hufu mcp --child-of <job>` it serves a single tool, `computer_use`, to the executor
//! of that job: the hand-over to the agent configured for desktop control.

mod tools;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use hufu_contract::AdapterRegistry;
use hufu_core::config::Home;
use serde_json::{Value, json};

/// Revisions with the `initialize` handshake, newest first.
pub const HANDSHAKE_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The revision without a handshake.
pub const STATELESS_VERSION: &str = "2026-07-28";
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";

pub struct Server<'a> {
    pub home: Home,
    pub adapters: &'a dyn AdapterRegistry,
    pub version: &'a str,
    /// Set when serving the hand-over tool to the executor of this job.
    pub child_of: Option<String>,
    /// The directory relative paths in tool calls are resolved against.
    pub cwd: PathBuf,
}

const INSTRUCTIONS: &str = "Hufu dispatches work to other coding agents as background jobs. Call hufu_agents to see the available profiles and pools, \
hufu_submit to start a job (it returns at once), hufu_wait or hufu_status to follow it, and hufu_result to read the outcome. Read both `state` (did the run finish) \
and `verdict` (did it pass its acceptance checks). To correct or add to a job you already started, call hufu_send with the job instead of starting \
another one: the agent gets the message as soon as its current tool calls finish, the way Claude Code takes what you type while it works \
(mode interrupt stops it first, like Esc). A finished job answers with `continued_as`, a new job that goes on in its session. Ask for the lowest permission tier that works. hufu_doctor, hufu_profile_set, hufu_pool_set and hufu_config_set \
inspect and change Hufu's configuration; every change is validated before it is written. hufu_prune frees the disk space finished work left behind \
(old worktrees and records; branches are kept): call it with dry_run first. hufu_mission_start runs a whole goal as a mission; with advisor `caller` \
you write the plan and judge each task yourself: hufu_mission_wait returns when the mission needs you, hufu_mission_answer answers.";

/// Tools that block until something happens. They run beside the loop that reads requests, so a
/// long wait holds up no other call, and a host that cancels one stops it.
const BLOCKING: &[&str] = &["hufu_wait", "hufu_mission_wait"];

fn error(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn send(out: &Mutex<std::io::Stdout>, answer: &Value) -> std::io::Result<()> {
    let mut out = lock(out);
    writeln!(out, "{answer}")?;
    out.flush()
}

/// The request a `notifications/cancelled` names, keyed like [`key`].
fn cancelled(msg: &Value) -> Option<String> {
    (msg.get("method").and_then(Value::as_str) == Some("notifications/cancelled"))
        .then(|| msg.pointer("/params/requestId").map(Value::to_string))
        .flatten()
}

/// A request id as a key: `5` and `"5"` stay apart.
fn key(msg: &Value) -> String {
    msg.get("id").map(Value::to_string).unwrap_or_default()
}

impl Server<'_> {
    fn info(&self) -> Value {
        json!({"name": "hufu", "title": "Hufu", "version": self.version})
    }

    fn capabilities(&self) -> Value {
        json!({"tools": {"listChanged": false}})
    }

    /// Handles one message. Notifications produce no answer.
    pub fn handle(&self, msg: &Value) -> Option<Value> {
        self.handle_until(msg, &|| false)
    }

    /// Whether the message is a call of a tool that blocks.
    fn blocks(&self, msg: &Value) -> bool {
        self.child_of.is_none()
            && msg.get("id").is_some_and(|id| !id.is_null())
            && msg.get("method").and_then(Value::as_str) == Some("tools/call")
            && msg.pointer("/params/name").and_then(Value::as_str).is_some_and(|n| BLOCKING.contains(&n))
    }

    /// Handles one message; a tool that blocks returns early once `stop` answers true.
    fn handle_until(&self, msg: &Value, stop: &dyn Fn() -> bool) -> Option<Value> {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            // A response to something we never asked, or garbage with an id.
            return (!id.is_null() && msg.get("result").is_none() && msg.get("error").is_none())
                .then(|| error(&id, -32600, "invalid request: no method"));
        };
        if id.is_null() {
            return None;
        }
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        // Hosts on the handshake-free revision name their version on every request.
        let stated = params
            .pointer(&format!("/_meta/{}", VERSION_META.replace('/', "~1")))
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(v) = &stated
            && v != STATELESS_VERSION
            && !HANDSHAKE_VERSIONS.contains(&v.as_str())
        {
            let mut supported = vec![STATELESS_VERSION];
            supported.extend(HANDSHAKE_VERSIONS);
            return Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32022, "message": format!("unsupported protocol version `{v}`"), "data": {"supported": supported}}}),
            );
        }
        let stateless = stated.as_deref() == Some(STATELESS_VERSION);
        let done = |mut result: Value| {
            if stateless && let Some(obj) = result.as_object_mut() {
                obj.insert("resultType".into(), json!("complete"));
            }
            Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
        };
        match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
                let version = if HANDSHAKE_VERSIONS.contains(&asked) { asked } else { HANDSHAKE_VERSIONS[0] };
                done(
                    json!({"protocolVersion": version, "capabilities": self.capabilities(), "serverInfo": self.info(), "instructions": INSTRUCTIONS}),
                )
            }
            "server/discover" => {
                let mut supported = vec![STATELESS_VERSION];
                supported.extend(HANDSHAKE_VERSIONS);
                done(
                    json!({"supportedVersions": supported, "capabilities": self.capabilities(), "serverInfo": self.info(), "instructions": INSTRUCTIONS}),
                )
            }
            "ping" => done(json!({})),
            "tools/list" => done(json!({"tools": tools::list(self.child_of.is_some())})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                if !tools::names(self.child_of.is_some()).contains(&name) {
                    return Some(error(&id, -32602, format!("unknown tool: {name}")));
                }
                // A bug in one tool must not take the server, and the host's session, down with it.
                let called =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tools::call(self, name, &args, stop)))
                        .unwrap_or_else(|_| {
                            Err(hufu_core::error::HufuError::internal(format!("`{name}` hit a bug in Hufu")))
                        });
                match called {
                    Ok(value) => {
                        let text = match &value {
                            Value::String(s) => s.clone(),
                            other => serde_json::to_string_pretty(other).unwrap_or_default(),
                        };
                        let mut result = json!({"content": [{"type": "text", "text": text}], "isError": false});
                        if value.is_object() {
                            result["structuredContent"] = value;
                        }
                        done(result)
                    }
                    Err(e) => done(
                        json!({"content": [{"type": "text", "text": format!("{}: {}", e.kind_str(), e.message)}], "isError": true}),
                    ),
                }
            }
            "resources/list" => done(json!({"resources": []})),
            "prompts/list" => done(json!({"prompts": []})),
            other => Some(error(&id, -32601, format!("method not found: {other}"))),
        }
    }

    /// Serves until stdin closes. Calls of tools that block each run on a thread of their own.
    pub fn serve(&self) -> std::io::Result<()> {
        let out = Mutex::new(std::io::stdout());
        // The calls running on their own thread, by request id, with the flag that stops them.
        let running: Mutex<HashMap<String, Arc<AtomicBool>>> = Mutex::default();
        std::thread::scope(|scope| {
            let read = (|| -> std::io::Result<()> {
                for line in std::io::stdin().lock().lines() {
                    let line = line?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    let answer = match serde_json::from_str::<Value>(&line) {
                        Err(e) => Some(error(&Value::Null, -32700, format!("parse error: {e}"))),
                        Ok(Value::Array(batch)) => {
                            let answers: Vec<Value> = batch.iter().filter_map(|m| self.handle(m)).collect();
                            (!answers.is_empty()).then_some(Value::Array(answers))
                        }
                        Ok(msg) => {
                            if let Some(request) = cancelled(&msg) {
                                if let Some(flag) = lock(&running).get(&request) {
                                    flag.store(true, Ordering::Relaxed);
                                }
                                continue;
                            }
                            if self.blocks(&msg) {
                                let flag = Arc::new(AtomicBool::new(false));
                                let request = key(&msg);
                                lock(&running).insert(request.clone(), flag.clone());
                                let (out, running) = (&out, &running);
                                scope.spawn(move || {
                                    let answer = self.handle_until(&msg, &|| flag.load(Ordering::Relaxed));
                                    lock(running).remove(&request);
                                    // A cancelled call gets no answer, and a host that left reads none.
                                    if let Some(answer) = answer
                                        && !flag.load(Ordering::Relaxed)
                                    {
                                        let _ = send(out, &answer);
                                    }
                                });
                                continue;
                            }
                            self.handle(&msg)
                        }
                    };
                    if let Some(answer) = answer {
                        send(&out, &answer)?;
                    }
                }
                Ok(())
            })();
            // The host is gone: whatever still waits stops, so the server exits now.
            for flag in lock(&running).values() {
                flag.store(true, Ordering::Relaxed);
            }
            read
        })
    }
}
