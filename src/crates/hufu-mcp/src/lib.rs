//! Hufu's MCP server: the same operations as the command line, as tools any MCP host can call.
//!
//! Transport is stdio, one JSON-RPC message per line. The server speaks the handshake revisions
//! of MCP (`initialize`, then `notifications/initialized`) and also answers hosts that use the
//! handshake-free revision, where each request carries its protocol version in `_meta`.
//!
//! Every tool call runs on a thread of its own, so a slow one (a doctor run, a model listing, a
//! long wait) holds up no other call, answers may come in any order, and a host can cancel any of
//! them (`notifications/cancelled`). Waits run beside a limited number of other calls; tools that
//! change the configuration take turns. A host on the handshake-free revision that takes background
//! tasks (the MCP tasks extension) gets a wait as a task: answered at once, and followed with
//! `tasks/get` until the wait is over. A doctor run, model listing or cleanup still running after a
//! few seconds becomes such a task too.
//!
//! Started as `hufu mcp --child-of <job>` it serves a single tool, `computer_use`, to the executor
//! of that job: the hand-over to the agent configured for desktop control.

mod tasks;
mod tools;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::Duration;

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
hufu_submit to start a job (it returns at once), hufu_wait or hufu_status to follow it, and hufu_result to read the outcome. hufu_wait returns as soon as one \
of its jobs ends, with the end of that job's answer; in a host that takes background tasks it runs as one and tells you when it is over. Read both `state` (did the run finish) \
and `verdict` (did it pass its acceptance checks). To correct or add to a job you already started, call hufu_send with the job instead of starting \
another one: the agent gets the message as soon as its current tool calls finish, the way Claude Code takes what you type while it works \
(mode interrupt stops it first, like Esc). A finished job answers with `continued_as`, a new job that goes on in its session. Ask for the lowest permission tier that works. hufu_doctor, hufu_profile_set, hufu_pool_set and hufu_config_set \
inspect and change Hufu's configuration; every change is validated before it is written. hufu_prune frees the disk space finished work left behind \
(old worktrees and records; branches are kept): call it with dry_run first. hufu_mission_start runs a whole goal as a mission; with advisor `caller` \
you write the plan and judge each task yourself: hufu_mission_wait returns when the mission needs you, hufu_mission_answer answers.";

/// Tools that block until something happens. They run beside the loop that reads requests, so a
/// long wait holds up no other call, and a host that cancels one stops it.
const BLOCKING: &[&str] = &["hufu_wait", "hufu_mission_wait"];

/// How many calls of the other tools run at once; more wait for a turn. Waits are not counted:
/// they mostly sleep.
const WORKERS: usize = 8;

/// Tools that change Hufu's configuration or an agent host's settings. They take turns, so two
/// changes made at once cannot undo one another.
const WRITES: &[&str] = &[
    "hufu_config_set",
    "hufu_profile_set",
    "hufu_profile_remove",
    "hufu_pool_set",
    "hufu_pool_remove",
    "hufu_init",
    "hufu_setup",
];

/// Tools that can take long: they start agents or clean up the disk. For a host that takes
/// background tasks, one still running after [`TASK_AFTER`] is answered with a task.
const SLOW: &[&str] = &["hufu_doctor", "hufu_models", "hufu_prune"];
const TASK_AFTER: Duration = Duration::from_secs(8);

/// [`TASK_AFTER`], unless `HUFU_MCP_TASK_AFTER_MS` shortens it (tests do, so they need not wait).
fn task_after() -> Duration {
    std::env::var("HUFU_MCP_TASK_AFTER_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(TASK_AFTER)
}

/// Answers a slow call with a task, given the tool and its arguments; gives the task's id.
type Defer<'a> = &'a dyn Fn(&str, &Value) -> Option<String>;

/// A limit on how many calls run at once.
struct Gate {
    free: Mutex<usize>,
    freed: Condvar,
}

/// A turn to run, given back when dropped.
struct Slot<'a>(&'a Gate);

impl Gate {
    fn new(n: usize) -> Gate {
        Gate { free: Mutex::new(n), freed: Condvar::new() }
    }

    /// Waits for a turn; `None` once `stopped` says the call was cancelled meanwhile.
    fn enter(&self, stopped: &dyn Fn() -> bool) -> Option<Slot<'_>> {
        let mut free = lock(&self.free);
        loop {
            if stopped() {
                return None;
            }
            if *free > 0 {
                *free -= 1;
                return Some(Slot(self));
            }
            free = match self.freed.wait_timeout(free, Duration::from_millis(200)) {
                Ok((guard, _)) => guard,
                Err(e) => e.into_inner().0,
            };
        }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *lock(&self.0.free) += 1;
        self.0.freed.notify_one();
    }
}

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

/// The `CallToolResult` in an answer to `tools/call`, for a task to hold; an error answer becomes
/// a tool error.
fn call_result(answer: &Value) -> Value {
    match answer.get("result").cloned() {
        Some(mut result) => {
            if let Some(obj) = result.as_object_mut() {
                obj.remove("resultType");
            }
            result
        }
        None => {
            let message = answer.pointer("/error/message").and_then(Value::as_str).unwrap_or("the call failed");
            json!({"content": [{"type": "text", "text": message}], "isError": true})
        }
    }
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
        self.handle_with(msg, &tools::Ctl { stop: &|| false, background: false })
    }

    /// The tool a request calls, when the message is a request of `tools/call`.
    fn tool_called<'m>(&self, msg: &'m Value) -> Option<&'m str> {
        (msg.get("id").is_some_and(|id| !id.is_null())
            && msg.get("method").and_then(Value::as_str) == Some("tools/call"))
        .then(|| msg.pointer("/params/name").and_then(Value::as_str).unwrap_or(""))
    }

    /// Whether the message is a call of a tool that blocks.
    fn blocks(&self, msg: &Value) -> bool {
        self.child_of.is_none() && self.tool_called(msg).is_some_and(|n| BLOCKING.contains(&n))
    }

    /// Runs a tool and gives its answer as a `CallToolResult`. A failure is a tool error the
    /// model can read, and a bug in one tool must not take the server, and the host's session,
    /// down with it.
    fn call_tool(&self, name: &str, args: &Value, ctl: &tools::Ctl) -> Value {
        let called = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tools::call(self, name, args, ctl)))
            .unwrap_or_else(|_| Err(hufu_core::error::HufuError::internal(format!("`{name}` hit a bug in Hufu"))));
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
                result
            }
            Err(e) => {
                json!({"content": [{"type": "text", "text": format!("{}: {}", e.kind_str(), e.message)}], "isError": true})
            }
        }
    }

    /// Handles one message; a tool that blocks returns early once the host stops it.
    fn handle_with(&self, msg: &Value, ctl: &tools::Ctl) -> Option<Value> {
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
                let mut capabilities = self.capabilities();
                if self.child_of.is_none() {
                    capabilities["extensions"] = json!({tasks::EXTENSION: {}});
                }
                // How long the answer may be kept is required here. Codex, which asks this first
                // since 0.173, cannot read an answer without it and gives the server up.
                done(
                    json!({"supportedVersions": supported, "capabilities": capabilities, "serverInfo": self.info(), "instructions": INSTRUCTIONS,
                        "ttlMs": 0, "cacheScope": "private", "_meta": {"io.modelcontextprotocol/serverInfo": self.info()}}),
                )
            }
            "ping" => done(json!({})),
            // The handshake-free revision says how long a list may be kept. Asking again costs
            // nothing and a new Hufu brings a new list, so a host keeps none.
            "tools/list" | "resources/list" | "prompts/list" => {
                let mut list = match method {
                    "tools/list" => json!({"tools": tools::list(self.child_of.is_some())}),
                    "resources/list" => json!({"resources": []}),
                    _ => json!({"prompts": []}),
                };
                if stateless {
                    list["ttlMs"] = json!(0);
                    list["cacheScope"] = json!("private");
                }
                done(list)
            }
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                if !tools::names(self.child_of.is_some()).contains(&name) {
                    return Some(error(&id, -32602, format!("unknown tool: {name}")));
                }
                done(self.call_tool(name, &args, ctl))
            }
            other => Some(error(&id, -32601, format!("method not found: {other}"))),
        }
    }

    /// Answers the methods of the tasks extension.
    fn task_method(&self, msg: &Value, tasks: &tasks::Tasks, spawn: &dyn Fn(tasks::Started)) -> Option<Value> {
        let id = msg.get("id").cloned().filter(|id| !id.is_null())?;
        let method = msg.get("method").and_then(Value::as_str)?;
        let task = msg.pointer("/params/taskId").and_then(Value::as_str).unwrap_or("");
        let unknown = || Some(error(&id, -32602, format!("no such task: {task}")));
        let done = |mut result: Value| {
            result["resultType"] = json!("complete");
            Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
        };
        match method {
            "tasks/get" => {
                // A task an earlier server opened: the host was restarted and resumed its session.
                if let Some(started) = tasks.revive(task) {
                    spawn(started);
                }
                match tasks.view(task, &|name, args| tools::describe(self, name, args)) {
                    Some(view) => done(view),
                    None => unknown(),
                }
            }
            "tasks/cancel" => {
                if tasks.cancel(task) {
                    done(json!({}))
                } else {
                    unknown()
                }
            }
            // Hufu never asks a host for input, so there is nothing to update.
            "tasks/update" => done(json!({})),
            other => Some(error(&id, -32601, format!("method not found: {other}"))),
        }
    }

    /// Runs a call of a tool that does not block, on the thread of its own it was given: after
    /// its turn, and after the configuration if it changes that. Gives the answer, or `None` when
    /// the host cancelled the call or it became a task. A slow tool still running after
    /// [`TASK_AFTER`] in a host that takes tasks is handed to `defer`, which opens a task and
    /// answers the call with it; the tool's result then goes to that task.
    fn run_call(
        &self,
        msg: &Value,
        stop: &AtomicBool,
        gate: &Gate,
        config: &Mutex<()>,
        tasks: &tasks::Tasks,
        defer: Option<Defer<'_>>,
    ) -> Option<Value> {
        let stopped = || stop.load(Ordering::Relaxed);
        let _slot = gate.enter(&stopped)?;
        let name = self.tool_called(msg).unwrap_or("");
        let _writing = WRITES.contains(&name).then(|| lock(config));
        let Some(defer) = defer.filter(|_| SLOW.contains(&name)) else {
            return self.handle_with(msg, &tools::Ctl { stop: &stopped, background: false }).filter(|_| !stopped());
        };
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            scope.spawn(move || {
                let stopped = || stop.load(Ordering::Relaxed);
                let _ = tx.send(self.handle_with(msg, &tools::Ctl { stop: &stopped, background: false }));
            });
            match rx.recv_timeout(task_after()) {
                Ok(answer) => answer.filter(|_| !stopped()),
                Err(_) if stopped() => {
                    let _ = rx.recv();
                    None
                }
                Err(_) => {
                    let args = msg.pointer("/params/arguments").cloned().unwrap_or(json!({}));
                    let task = defer(name, &args)?;
                    if let Ok(Some(late)) = rx.recv() {
                        tasks.finish(&task, call_result(&late));
                    }
                    None
                }
            }
        })
    }

    /// Serves until stdin closes. Every tool call runs on a thread of its own; a call of a tool
    /// that blocks runs as a background task when the host takes one.
    pub fn serve(&self) -> std::io::Result<()> {
        let out = Mutex::new(std::io::stdout());
        // The calls running on their own thread, by request id, with the flag that stops them.
        let running: Mutex<HashMap<String, Arc<AtomicBool>>> = Mutex::default();
        let tasks = tasks::Tasks::default();
        let gate = Gate::new(WORKERS);
        let config = Mutex::new(());
        std::thread::scope(|scope| {
            let (out, running, tasks, gate, config) = (&out, &running, &tasks, &gate, &config);
            let spawn = |started: tasks::Started| {
                scope.spawn(move || {
                    let stop = || started.stop.load(Ordering::Relaxed);
                    let ctl = tools::Ctl { stop: &stop, background: true };
                    tasks.finish(&started.id, self.call_tool(&started.name, &started.args, &ctl));
                });
            };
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
                                if let Some(flag) = lock(running).get(&request) {
                                    flag.store(true, Ordering::Relaxed);
                                }
                                continue;
                            }
                            if msg.get("method").and_then(Value::as_str).is_some_and(|m| m.starts_with("tasks/")) {
                                self.task_method(&msg, tasks, &spawn)
                            } else if self.blocks(&msg) && tasks::wanted(&msg["params"]) {
                                // A background task: answered now, followed with tasks/get.
                                let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
                                let args = msg.pointer("/params/arguments").cloned().unwrap_or(json!({}));
                                let started = tasks.open(name, &args);
                                let id = started.id.clone();
                                spawn(started);
                                tasks.view(&id, &|name, args| tools::describe(self, name, args)).map(|mut task| {
                                    task["resultType"] = json!("task");
                                    json!({"jsonrpc": "2.0", "id": msg["id"], "result": task})
                                })
                            } else if self.blocks(&msg) {
                                let flag = Arc::new(AtomicBool::new(false));
                                let request = key(&msg);
                                lock(running).insert(request.clone(), flag.clone());
                                scope.spawn(move || {
                                    let stop = || flag.load(Ordering::Relaxed);
                                    let answer = self.handle_with(&msg, &tools::Ctl { stop: &stop, background: false });
                                    lock(running).remove(&request);
                                    // A cancelled call gets no answer, and a host that left reads none.
                                    if let Some(answer) = answer
                                        && !stop()
                                    {
                                        let _ = send(out, &answer);
                                    }
                                });
                                continue;
                            } else if self.child_of.is_none() && self.tool_called(&msg).is_some() {
                                let flag = Arc::new(AtomicBool::new(false));
                                let request = key(&msg);
                                lock(running).insert(request.clone(), flag.clone());
                                let takes_tasks = tasks::wanted(&msg["params"]);
                                scope.spawn(move || {
                                    // A slow call that outlasts its time is answered with a task
                                    // that shares the call's stop flag, so tasks/cancel stops it.
                                    let defer = |name: &str, args: &Value| -> Option<String> {
                                        let task = tasks.adopt(name, args, flag.clone());
                                        let mut view =
                                            tasks.view(&task, &|name, args| tools::describe(self, name, args))?;
                                        view["resultType"] = json!("task");
                                        let _ = send(out, &json!({"jsonrpc": "2.0", "id": msg["id"], "result": view}));
                                        Some(task)
                                    };
                                    let defer: Option<Defer<'_>> = if takes_tasks { Some(&defer) } else { None };
                                    let answer = self.run_call(&msg, &flag, gate, config, tasks, defer);
                                    lock(running).remove(&request);
                                    if let Some(answer) = answer {
                                        let _ = send(out, &answer);
                                    }
                                });
                                continue;
                            } else {
                                self.handle(&msg)
                            }
                        }
                    };
                    if let Some(answer) = answer {
                        send(out, &answer)?;
                    }
                }
                Ok(())
            })();
            // The host is gone: whatever still waits stops, so the server exits now.
            for flag in lock(running).values() {
                flag.store(true, Ordering::Relaxed);
            }
            tasks.stop_all();
            read
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_lets_so_many_through_and_a_cancelled_call_stops_waiting() {
        let gate = Gate::new(2);
        let never = || false;
        let a = gate.enter(&never).unwrap();
        let _b = gate.enter(&never).unwrap();
        assert_eq!(*lock(&gate.free), 0);
        // A call waiting for a turn gives up when it is cancelled.
        let cancelled = || true;
        assert!(gate.enter(&cancelled).is_none());
        // A turn given back is taken by the next call.
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| gate.enter(&never).is_some());
            std::thread::sleep(Duration::from_millis(50));
            drop(a);
            assert!(waiting.join().unwrap());
        });
        assert_eq!(*lock(&gate.free), 1);
    }
}
