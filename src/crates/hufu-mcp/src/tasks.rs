//! Background tasks, the MCP tasks extension (`io.modelcontextprotocol/tasks`).
//!
//! A host that takes tasks gets a long wait answered at once with a task. It then follows the
//! task with `tasks/get`, which brings the tool's answer once the wait is over. Claude Code runs
//! such a call in the background and tells the model when it ends, so the outcome of a job
//! reaches the caller without it holding a call open or remembering to wait again.
//!
//! A task's id names what it waits for, so a server started anew, after the host was restarted
//! and resumed its session, takes the task up again instead of reporting it unknown.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use hufu_contract::time::now_rfc3339;
use serde_json::{Value, json};

/// The extension's name, in the server's capabilities and in a request's client capabilities.
pub const EXTENSION: &str = "io.modelcontextprotocol/tasks";
const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// How often a host should look again, in milliseconds. A look costs a few file reads, and the
/// sooner it comes after a job ends, the sooner the caller hears of it.
pub const POLL_MS: u64 = 1000;
/// Hosts show ids up to this long in full.
const MAX_ID: usize = 128;

/// Whether the request's host takes a task for an answer.
pub fn wanted(params: &Value) -> bool {
    params
        .get("_meta")
        .and_then(|m| m.get(CLIENT_CAPABILITIES))
        .and_then(|c| c.get("extensions"))
        .and_then(|e| e.get(EXTENSION))
        .is_some()
}

enum Status {
    Working,
    /// The tool's answer, a `CallToolResult`.
    Completed(Value),
    Cancelled,
}

struct Task {
    name: String,
    args: Value,
    created_at: String,
    updated_at: String,
    stop: Arc<AtomicBool>,
    status: Status,
}

/// What a worker needs to run a task.
pub struct Started {
    pub id: String,
    pub name: String,
    pub args: Value,
    pub stop: Arc<AtomicBool>,
}

/// The tasks of one connection.
#[derive(Default)]
pub struct Tasks {
    map: Mutex<HashMap<String, Task>>,
    next: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A reference to a job or mission as it may appear in an id: nothing that separates parts.
fn plain(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// An id that says what the task waits for, or `None` when its arguments cannot be put in one.
fn encode(name: &str, args: &Value, n: u64) -> Option<String> {
    let parts: Vec<String> = match name {
        "hufu_wait" => {
            let until = args.get("until").and_then(Value::as_str).unwrap_or("any");
            let mut parts = vec![until.to_string()];
            parts.extend(args.get("job").and_then(Value::as_str).map(str::to_string));
            parts.extend(
                args.get("jobs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string),
            );
            parts
        }
        "hufu_mission_wait" => vec![args.get("mission").and_then(Value::as_str)?.to_string()],
        _ => return None,
    };
    if (name == "hufu_wait" && parts.len() < 2) || !parts.iter().all(|p| plain(p)) {
        return None;
    }
    let id = format!("{name}.{}~{n}", parts.join("."));
    (id.len() <= MAX_ID).then_some(id)
}

/// The call a task id stands for: the tool and its arguments.
fn decode(id: &str) -> Option<(String, Value)> {
    let (head, _) = id.split_once('~')?;
    let mut parts = head.split('.');
    let name = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    if !rest.iter().all(|p| plain(p)) {
        return None;
    }
    match (name, rest.as_slice()) {
        ("hufu_wait", [until @ ("any" | "all"), jobs @ ..]) if !jobs.is_empty() => {
            Some((name.to_string(), json!({"jobs": jobs, "until": until})))
        }
        ("hufu_mission_wait", [mission]) => Some((name.to_string(), json!({"mission": mission}))),
        _ => None,
    }
}

impl Tasks {
    fn insert(&self, id: String, name: String, args: Value) -> Started {
        self.insert_with(id, name, args, Arc::new(AtomicBool::new(false)))
    }

    fn insert_with(&self, id: String, name: String, args: Value, stop: Arc<AtomicBool>) -> Started {
        let now = now_rfc3339();
        let task = Task {
            name: name.clone(),
            args: args.clone(),
            created_at: now.clone(),
            updated_at: now,
            stop: stop.clone(),
            status: Status::Working,
        };
        lock(&self.map).insert(id.clone(), task);
        Started { id, name, args, stop }
    }

    /// Opens a task for a call of `name`.
    pub fn open(&self, name: &str, args: &Value) -> Started {
        loop {
            let n = self.next.fetch_add(1, Ordering::Relaxed);
            let id = encode(name, args, n).unwrap_or_else(|| format!("{name}~{}-{n}", std::process::id()));
            // A task taken up from an earlier server may hold the id already.
            if !lock(&self.map).contains_key(&id) {
                return self.insert(id, name.to_string(), args.clone());
            }
        }
    }

    /// Opens a task for a call that is already running and stops when `stop` is set: a slow call
    /// that outlasted the time it is answered in. Its id names nothing to take up again.
    pub fn adopt(&self, name: &str, args: &Value, stop: Arc<AtomicBool>) -> String {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let id = format!("{name}~{}-{n}", std::process::id());
        self.insert_with(id.clone(), name.to_string(), args.clone(), stop);
        id
    }

    /// Takes up a task this server does not know but whose id says what it waits for: one a
    /// server before it opened.
    pub fn revive(&self, id: &str) -> Option<Started> {
        if lock(&self.map).contains_key(id) {
            return None;
        }
        let (name, args) = decode(id)?;
        Some(self.insert(id.to_string(), name, args))
    }

    /// Records the tool's answer, unless the task was cancelled meanwhile.
    pub fn finish(&self, id: &str, result: Value) {
        if let Some(task) = lock(&self.map).get_mut(id)
            && matches!(task.status, Status::Working)
        {
            task.status = Status::Completed(result);
            task.updated_at = now_rfc3339();
        }
    }

    /// Stops a task's wait; the jobs it waits for go on. False when there is no such task.
    pub fn cancel(&self, id: &str) -> bool {
        let mut map = lock(&self.map);
        let Some(task) = map.get_mut(id) else {
            return false;
        };
        task.stop.store(true, Ordering::Relaxed);
        if matches!(task.status, Status::Working) {
            task.status = Status::Cancelled;
            task.updated_at = now_rfc3339();
        }
        true
    }

    /// Stops every wait: the host is gone.
    pub fn stop_all(&self) {
        for task in lock(&self.map).values() {
            task.stop.store(true, Ordering::Relaxed);
        }
    }

    /// The task as `tasks/get` and the answer to the call that opened it show it. `describe`
    /// says what a running task waits for, from its tool and arguments.
    pub fn view(&self, id: &str, describe: &dyn Fn(&str, &Value) -> Option<String>) -> Option<Value> {
        let map = lock(&self.map);
        let task = map.get(id)?;
        let mut v = json!({
            "taskId": id, "createdAt": task.created_at, "lastUpdatedAt": task.updated_at,
            "ttlMs": null, "pollIntervalMs": POLL_MS,
        });
        match &task.status {
            Status::Working => {
                v["status"] = json!("working");
                if let Some(message) = describe(&task.name, &task.args) {
                    v["statusMessage"] = json!(message);
                }
            }
            Status::Completed(result) => {
                v["status"] = json!("completed");
                v["result"] = result.clone();
            }
            Status::Cancelled => {
                v["status"] = json!("cancelled");
                let message = if task.name.ends_with("wait") {
                    "the wait was stopped; the jobs keep running"
                } else {
                    "the call was stopped"
                };
                v["statusMessage"] = json!(message);
            }
        }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_says_what_the_task_waits_for() {
        let id = encode("hufu_wait", &json!({"jobs": ["j_1", "j_2"], "timeout_s": 600}), 3).unwrap();
        assert_eq!(id, "hufu_wait.any.j_1.j_2~3");
        assert_eq!(decode(&id).unwrap(), ("hufu_wait".to_string(), json!({"jobs": ["j_1", "j_2"], "until": "any"})));
        let one = encode("hufu_wait", &json!({"job": "j_1", "until": "all"}), 0).unwrap();
        assert_eq!(decode(&one).unwrap().1, json!({"jobs": ["j_1"], "until": "all"}));
        let mission = encode("hufu_mission_wait", &json!({"mission": "m_9"}), 1).unwrap();
        assert_eq!(decode(&mission).unwrap(), ("hufu_mission_wait".to_string(), json!({"mission": "m_9"})));

        // What cannot be put in an id gets one that names nothing to take up again.
        assert!(encode("hufu_wait", &json!({"job": "j 1"}), 0).is_none());
        assert!(encode("hufu_wait", &json!({}), 0).is_none());
        let many: Vec<String> = (0..20).map(|i| format!("j_1t8vys81w{i}")).collect();
        assert!(encode("hufu_wait", &json!({"jobs": many}), 0).is_none());
        for id in ["hufu_wait~123-0", "hufu_wait.some.j_1~0", "hufu_wait.any~0", "nope.j_1~0", "hufu_wait.any.j_1", ""]
        {
            assert!(decode(id).is_none(), "{id}");
        }
    }

    #[test]
    fn a_task_runs_ends_and_can_be_stopped() {
        let tasks = Tasks::default();
        let none = |_: &str, _: &Value| None;
        let a = tasks.open("hufu_wait", &json!({"job": "j_1"}));
        assert_eq!(tasks.view(&a.id, &none).unwrap()["status"], "working");
        tasks.finish(&a.id, json!({"content": [], "isError": false}));
        let done = tasks.view(&a.id, &none).unwrap();
        assert_eq!((done["status"].as_str(), done["result"]["isError"].as_bool()), (Some("completed"), Some(false)));
        assert!(tasks.revive(&a.id).is_none(), "a known task is not started twice");

        let b = tasks.open("hufu_wait", &json!({"job": "j_2"}));
        assert!(tasks.cancel(&b.id) && b.stop.load(Ordering::Relaxed));
        tasks.finish(&b.id, json!({}));
        assert_eq!(tasks.view(&b.id, &none).unwrap()["status"], "cancelled", "a late answer does not undo a cancel");
        assert!(!tasks.cancel("hufu_wait.any.j_3~0"));

        // A call that outlasted its time becomes a task that stops it when cancelled, and whose
        // id names nothing to take up again.
        let flag = Arc::new(AtomicBool::new(false));
        let slow = tasks.adopt("hufu_doctor", &json!({}), flag.clone());
        assert!(decode(&slow).is_none() && tasks.cancel(&slow) && flag.load(Ordering::Relaxed));
        assert_eq!(tasks.view(&slow, &none).unwrap()["statusMessage"], "the call was stopped");

        // A server started anew takes up a task it never saw.
        let fresh = Tasks::default();
        let again = fresh.revive(&b.id).unwrap();
        assert_eq!((again.name.as_str(), &again.args), ("hufu_wait", &json!({"jobs": ["j_2"], "until": "any"})));
        assert!(fresh.revive("hufu_wait~1-0").is_none());
    }
}
