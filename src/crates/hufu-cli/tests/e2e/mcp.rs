//! The MCP server over stdio, driven the way a host drives it.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use serde_json::{Value, json};

use crate::common::{Env, HUFU, fake, strings};

/// A minimal MCP host.
pub struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Host {
    pub fn start(env: &Env, args: &[&str]) -> Host {
        Host::start_with(env.command(&env.work), args)
    }

    /// Starts the server from a prepared command, for example one of an installed copy.
    pub fn start_with(mut command: std::process::Command, args: &[&str]) -> Host {
        let mut child = command
            .arg("mcp")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("hufu mcp starts");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Host { child, stdin, stdout, next: 0 }
    }

    pub fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    pub fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("the server wrote something that is not JSON ({e}): {line:?}"))
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let answer = self.read();
        assert_eq!(answer["id"], id, "{answer}");
        assert_eq!(answer["jsonrpc"], "2.0");
        answer
    }

    pub fn handshake(&mut self) -> Value {
        let answer = self.request("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test-host", "version": "1"}}));
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        answer["result"].clone()
    }

    /// Calls a tool and returns its structured content, failing the test on a tool error.
    #[track_caller]
    pub fn call(&mut self, name: &str, arguments: Value) -> Value {
        let answer = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        let result = &answer["result"];
        assert_eq!(result["isError"], false, "{name} failed: {answer}");
        assert_eq!(result["content"][0]["type"], "text");
        match result.get("structuredContent") {
            Some(v) => v.clone(),
            None => result["content"][0]["text"].clone(),
        }
    }

    /// Calls a tool that is expected to fail and returns the error text.
    #[track_caller]
    pub fn call_err(&mut self, name: &str, arguments: Value) -> String {
        let answer = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_eq!(answer["result"]["isError"], true, "{name} should have failed: {answer}");
        answer["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

#[test]
fn the_handshake_and_the_tool_list_follow_the_protocol() {
    let env = Env::new("mcp-handshake");
    let mut host = Host::start(&env, &[]);
    let init = host.handshake();
    assert_eq!(init["protocolVersion"], "2025-11-25");
    assert_eq!(init["serverInfo"]["name"], "hufu");
    assert!(init["capabilities"]["tools"].is_object());
    assert!(init["instructions"].as_str().unwrap().contains("hufu_submit"));
    assert!(
        init["instructions"].as_str().unwrap().contains("hufu_send"),
        "the advisor is told to talk to running jobs"
    );
    assert_eq!(host.request("ping", json!({}))["result"], json!({}));

    let tools = host.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for wanted in [
        "hufu_agents",
        "hufu_models",
        "hufu_submit",
        "hufu_status",
        "hufu_wait",
        "hufu_result",
        "hufu_logs",
        "hufu_cancel",
        "hufu_resume",
        "hufu_send",
        "hufu_mission_start",
        "hufu_mission_status",
        "hufu_mission_wait",
        "hufu_mission_answer",
        "hufu_mission_abort",
        "hufu_mission_pause",
        "hufu_mission_resume",
        "hufu_doctor",
        "hufu_config_get",
        "hufu_config_set",
        "hufu_profile_set",
        "hufu_profile_remove",
        "hufu_pool_set",
        "hufu_pool_remove",
        "hufu_init",
        "hufu_setup",
    ] {
        assert!(names.contains(&wanted), "tool `{wanted}` is missing: {names:?}");
    }
    assert!(!names.contains(&"computer_use"), "the hand-over tool belongs to jobs only");
    for tool in &tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"].as_str().unwrap().len() > 20);
    }

    // An older host gets its own revision back; an unknown one gets the newest the server knows.
    let old = host.request(
        "initialize",
        json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "old", "version": "1"}}),
    );
    assert_eq!(old["result"]["protocolVersion"], "2024-11-05");
    let odd = host.request(
        "initialize",
        json!({"protocolVersion": "1999-01-01", "capabilities": {}, "clientInfo": {"name": "odd", "version": "1"}}),
    );
    assert_eq!(odd["result"]["protocolVersion"], "2025-11-25");

    // Errors use the protocol's codes, and garbage does not end the session.
    assert_eq!(host.request("no/such/method", json!({}))["error"]["code"], -32601);
    assert_eq!(host.request("tools/call", json!({"name": "hufu_nope", "arguments": {}}))["error"]["code"], -32602);
    host.send(&json!("not a request"));
    let stdin = host.stdin.as_mut().unwrap();
    writeln!(stdin, "{{ this is not json").unwrap();
    stdin.flush().unwrap();
    assert_eq!(host.read()["error"]["code"], -32700);
    assert_eq!(host.request("ping", json!({}))["result"], json!({}));

    // A batch gets a batch back; notifications get nothing.
    host.send(&json!([{"jsonrpc": "2.0", "id": 901, "method": "ping"}, {"jsonrpc": "2.0", "method": "notifications/cancelled"}, {"jsonrpc": "2.0", "id": 902, "method": "ping"}]));
    let batch = host.read();
    assert_eq!(batch.as_array().map(Vec::len), Some(2), "{batch}");
}

#[test]
fn a_host_without_a_handshake_is_served_too() {
    let env = Env::new("mcp-stateless");
    let mut host = Host::start(&env, &[]);
    let meta = |version: &str| json!({"_meta": {"io.modelcontextprotocol/protocolVersion": version}});
    let discover = host.request("server/discover", meta("2026-07-28"));
    assert!(strings(&discover["result"]["supportedVersions"]).contains(&"2026-07-28".to_string()), "{discover}");
    assert_eq!(discover["result"]["resultType"], "complete");
    // Both are required: Codex gives up a server whose answer lacks them.
    assert_eq!((&discover["result"]["ttlMs"], &discover["result"]["cacheScope"]), (&json!(0), &json!("private")));
    let list = host.request("tools/list", meta("2026-07-28"));
    assert_eq!(list["result"]["resultType"], "complete");
    let read_only = |name: &str| {
        let tools = list["result"]["tools"].as_array().unwrap();
        tools.iter().find(|t| t["name"] == name).unwrap()["annotations"]["readOnlyHint"] == true
    };
    assert!(read_only("hufu_status") && read_only("hufu_wait"));
    assert!(!read_only("hufu_submit") && !read_only("hufu_cancel") && !read_only("hufu_prune"));
    let mut call = meta("2026-07-28");
    call["name"] = json!("hufu_agents");
    call["arguments"] = json!({});
    let agents = host.request("tools/call", call);
    assert_eq!(agents["result"]["isError"], false, "{agents}");
    assert_eq!(agents["result"]["resultType"], "complete");

    let refused = host.request("tools/list", meta("2031-01-01"));
    assert_eq!(refused["error"]["code"], -32022, "{refused}");
    assert!(strings(&refused["error"]["data"]["supported"]).contains(&"2025-11-25".to_string()));
}

#[test]
fn an_agent_can_dispatch_a_job_and_read_its_result() {
    let env = Env::new("mcp-jobs");
    let mut host = Host::start(&env, &[]);
    host.handshake();

    let agents = host.call("hufu_agents", json!({}));
    let names: Vec<&str> = agents["agents"].as_array().unwrap().iter().filter_map(|a| a["name"].as_str()).collect();
    assert!(names.contains(&"codex") && names.contains(&"acp"), "{names:?}");
    assert_eq!(agents["roles"]["advisor"], "claude");
    let models = host.call("hufu_models", json!({"agent": "codex"}));
    assert_eq!(models["models"][0]["id"], "fake-codex-small", "{models}");
    assert_eq!(models["profile"], "codex");

    let dry = host.call("hufu_submit", json!({"agent": "codex", "prompt": "x", "dry_run": true}));
    assert_eq!(dry["dry_run"], true);
    // More directories beside the workspace reach the agent's command line.
    let other = env.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let dry = host.call("hufu_submit", json!({"agent": "agy", "prompt": "x", "add_dirs": [other], "dry_run": true}));
    let args = strings(&dry["launch"]["args"]);
    assert!(args.windows(2).any(|w| w[0] == "--add-dir" && w[1] == other.to_string_lossy()), "{dry}");
    assert!(
        host.call_err("hufu_submit", json!({"agent": "cursor", "prompt": "x", "add_dirs": [other]}))
            .contains("more directories")
    );
    assert!(host.call("hufu_status", json!({}))["recent"].as_array().unwrap().is_empty());

    let job = host.call("hufu_submit", json!({"agent": "codex", "prompt": "write it [[fake:write=from-mcp.txt]]", "permission": "workspace-write", "labels": {"via": "mcp"},
        "acceptance": [{"paths": {"allow": ["*.txt"]}}]}));
    let id = job["job"].as_str().unwrap().to_string();
    let waited = host.call("hufu_wait", json!({"job": id, "timeout_s": 30}));
    assert_eq!(waited["wait_timed_out"], false);
    assert_eq!(waited["jobs"][0]["state"], "succeeded");
    let result = host.call("hufu_result", json!({"job": id}));
    assert_eq!(result["verdict"], "accepted");
    assert_eq!(strings(&result["changes"]["files"]), vec!["from-mcp.txt"]);
    let logs = host.call("hufu_logs", json!({"job": id, "limit": 3}));
    assert_eq!(logs["events"].as_array().unwrap().len(), 3);
    assert_eq!(logs["more"], true);
    let rest = host.call("hufu_logs", json!({"job": id, "after": logs["last_seq"]}));
    assert!(rest["events"][0]["seq"].as_u64() > logs["last_seq"].as_u64());

    let follow = host.call("hufu_resume", json!({"job": id, "prompt": "one more thing"}));
    let follow_id = follow["job"].as_str().unwrap().to_string();
    host.call("hufu_wait", json!({"jobs": [follow_id]}));
    assert!(
        host.call("hufu_result", json!({"job": follow_id}))["final_message"]
            .as_str()
            .unwrap()
            .contains("resumed fake-session-1")
    );

    // A structured answer, a still-running job, and a cancellation.
    let structured = host.call("hufu_submit", json!({"agent": "claude", "prompt": "[[fake:json={\"n\":3}]]", "output_schema": {"type": "object", "required": ["n"], "properties": {"n": {"type": "integer"}}}}));
    host.call("hufu_wait", json!({"job": structured["job"]}));
    assert_eq!(host.call("hufu_result", json!({"job": structured["job"]}))["structured_output"], json!({"n": 3}));

    let hanging = host.call("hufu_submit", json!({"agent": "codex", "prompt": "[[fake:hang]]"}));
    let hid = hanging["job"].as_str().unwrap().to_string();
    assert_eq!(host.call("hufu_wait", json!({"job": hid, "timeout_s": 1}))["wait_timed_out"], true);
    assert_eq!(host.call("hufu_result", json!({"job": hid}))["finished"], false);
    assert_eq!(host.call("hufu_status", json!({}))["active"][0]["job"], hid);
    host.call("hufu_cancel", json!({"job": hid}));
    assert_eq!(host.call("hufu_wait", json!({"job": hid, "timeout_s": 30}))["jobs"][0]["state"], "cancelled");

    // A correction goes to the job already working, which takes it as its next turn.
    let busy = host.call("hufu_submit", json!({"agent": "codex", "prompt": "[[fake:hang]] start"}));
    let bid = busy["job"].as_str().unwrap().to_string();
    // Once the agent is at work; a message sent before it starts joins its prompt instead.
    let out = env.job_file(&bid, "raw/stdout.log");
    let since = std::time::Instant::now();
    while std::fs::metadata(&out).map(|m| m.len() == 0).unwrap_or(true) {
        assert!(since.elapsed() < std::time::Duration::from_secs(30), "the agent never started");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let sent = host.call("hufu_send", json!({"job": bid, "message": "no, the other file", "mode": "interrupt"}));
    assert_eq!((sent["status"].as_str(), sent["job"].as_str()), (Some("sent"), Some(bid.as_str())), "{sent}");
    assert!(sent["how"].as_str().is_some(), "{sent}");
    assert_eq!(host.call("hufu_wait", json!({"job": bid, "timeout_s": 30}))["jobs"][0]["state"], "succeeded");
    let answer = host.call("hufu_result", json!({"job": bid}));
    assert!(answer["final_message"].as_str().unwrap().contains("the other file"), "{answer}");
    assert_eq!(answer["turns"], 2, "{answer}");
    // Once it has ended, a message continues it in a new job.
    let later = host.call("hufu_send", json!({"job": bid, "message": "and one more"}));
    assert_eq!(later["status"], "continued", "{later}");
    let next = later["continued_as"].as_str().unwrap().to_string();
    host.call("hufu_wait", json!({"job": next, "timeout_s": 30}));
    assert!(host.call("hufu_result", json!({"job": next}))["final_message"].as_str().unwrap().contains("resumed"));

    // Refusals come back as tool errors the model can read, not as protocol errors.
    assert!(host.call_err("hufu_submit", json!({"agent": "kimi", "prompt": "x"})).contains("full-access"));
    assert!(host.call_err("hufu_submit", json!({"agent": "codex"})).contains("prompt"));
    assert!(host.call_err("hufu_result", json!({"job": "j_nope"})).contains("j_nope"));
    assert!(host.call_err("hufu_submit", json!({"agent": "codex", "prompt": "x", "surprise": 1})).contains("surprise"));
}

#[test]
fn an_agent_can_configure_hufu() {
    let env = Env::new("mcp-config");
    let mut host = Host::start(&env, &[]);
    host.handshake();

    // Two accounts of one agent, a pool over them, and the roles.
    let home_a = env.root.join("acct-a").display().to_string();
    host.call("hufu_profile_set", json!({"name": "codex-work", "profile": {"adapter": "codex-cli", "command": fake("codex"), "account": "work", "home": home_a}}));
    host.call("hufu_profile_set", json!({"name": "codex-home", "profile": {"adapter": "codex-cli", "command": fake("codex"), "account": "home", "env_from": {"OPENAI_API_KEY": "HOME_KEY"}}}));
    host.call(
        "hufu_pool_set",
        json!({"name": "codex-any", "members": ["codex-work", "codex-home"], "strategy": "round-robin"}),
    );
    host.call("hufu_config_set", json!({"key": "roles.executors", "value": ["codex-any", "agy"]}));
    host.call("hufu_config_set", json!({"key": "roles.advisor", "value": "claude"}));
    host.call("hufu_config_set", json!({"key": "limits.max_concurrent_jobs", "value": 2}));

    assert_eq!(host.call("hufu_config_get", json!({"key": "roles.executors"}))["value"], json!(["codex-any", "agy"]));
    assert_eq!(host.call("hufu_config_get", json!({"key": "pools.codex-any.strategy"}))["value"], "round-robin");
    assert_eq!(host.call("hufu_config_get", json!({}))["value"]["limits"]["max_concurrent_jobs"], 2);
    let agents = host.call("hufu_agents", json!({}));
    let pool = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "codex-any")
        .expect("the pool is listed")
        .clone();
    assert_eq!(pool["kind"], "pool");
    assert_eq!(strings(&pool["members"]), vec!["codex-work", "codex-home"]);

    // A merge keeps what is not named; the new settings take effect for the next job.
    host.call("hufu_profile_set", json!({"name": "codex-work", "profile": {"model": "gpt-big"}}));
    assert_eq!(host.call("hufu_config_get", json!({"key": "profiles.codex-work.account"}))["value"], "work");
    let job = host.call("hufu_submit", json!({"agent": "codex-work", "prompt": "[[fake:env=CODEX_HOME]]"}));
    host.call("hufu_wait", json!({"job": job["job"]}));
    let result = host.call("hufu_result", json!({"job": job["job"]}));
    assert_eq!(result["final_message"], format!("CODEX_HOME={home_a}"));
    assert_eq!(result["agent"]["model"], "gpt-big");

    // A model and an effort for one job override the profile; a dry run shows what would be passed.
    let plan = host.call(
        "hufu_submit",
        json!({"agent": "codex-work", "prompt": "x", "model": "gpt-small", "effort": "high", "dry_run": true}),
    );
    let args = strings(&plan["launch"]["args"]);
    assert_eq!((plan["profile"].as_str(), plan["effort"].as_str()), (Some("codex-work"), Some("high")));
    assert!(args.windows(2).any(|w| w == ["-m", "gpt-small"]), "{args:?}");
    assert!(args.iter().any(|a| a == "model_reasoning_effort=\"high\""), "{args:?}");
    // The default effort, and a profile that takes the nearest level instead of refusing.
    host.call("hufu_config_set", json!({"key": "defaults.effort", "value": "medium"}));
    assert_eq!(
        host.call("hufu_submit", json!({"agent": "codex-home", "prompt": "x", "dry_run": true}))["effort"],
        "medium"
    );
    assert!(host.call_err("hufu_submit", json!({"agent": "agy", "prompt": "x", "effort": "off"})).contains("nearest"));
    host.call(
        "hufu_profile_set",
        json!({"name": "agy", "profile": {"adapter": "agy-cli", "effort_fallback": "nearest"}}),
    );
    let near = host.call("hufu_submit", json!({"agent": "agy", "prompt": "x", "effort": "off", "dry_run": true}));
    assert_eq!(near["effort"], "low");
    assert!(strings(&near["warnings"]).iter().any(|w| w.contains("nearest level `low`")), "{near}");
    host.call("hufu_config_set", json!({"key": "defaults.effort", "value": null}));

    // Invalid changes are refused and leave the file as it was.
    let before = std::fs::read_to_string(env.home.join("config.yaml")).unwrap();
    assert!(host.call_err("hufu_config_set", json!({"key": "roles.advisor", "value": "nobody"})).contains("nobody"));
    assert!(host.call_err("hufu_config_set", json!({"key": "roles.advisor", "value": "codex-any"})).contains("pool"));
    assert!(
        host.call_err("hufu_config_set", json!({"key": "defaults.permission", "value": "full-access"}))
            .contains("full-access")
    );
    assert!(
        host.call_err("hufu_profile_set", json!({"name": "bad", "profile": {"adapter": "telepathy"}}))
            .contains("telepathy")
    );
    assert!(host.call_err("hufu_pool_set", json!({"name": "p2", "members": ["ghost"]})).contains("ghost"));
    assert!(host.call_err("hufu_profile_remove", json!({"name": "codex-work"})).contains("codex-any"));
    assert!(host.call_err("hufu_profile_set", json!({"name": "leaky", "profile": {"adapter": "codex-cli", "vars": {"OPENAI_API_KEY": "sk-live-abcdefghijklmnop"}}})).to_lowercase().contains("secret"));
    assert_eq!(std::fs::read_to_string(env.home.join("config.yaml")).unwrap(), before);

    host.call("hufu_config_set", json!({"key": "roles.executors", "value": ["agy"]}));
    host.call("hufu_pool_remove", json!({"name": "codex-any"}));
    host.call("hufu_profile_remove", json!({"name": "codex-work"}));
    host.call("hufu_config_set", json!({"key": "limits.max_concurrent_jobs", "value": null}));
    assert_eq!(host.call("hufu_config_get", json!({"key": "limits.max_concurrent_jobs"}))["value"], 4);

    // Doctor, with the self-test, and registration with another agent.
    let doctor = host.call("hufu_doctor", json!({"self_test": true}));
    assert!(
        doctor["profiles"].as_array().unwrap().iter().any(|p| p["name"] == "codex" && p["installed"] == true),
        "{doctor}"
    );
    assert!(doctor["self_test"].as_array().unwrap().iter().all(|t| t["ok"] == true), "{}", doctor["self_test"]);
    let printed = host.call("hufu_setup", json!({"agents": ["generic", "cursor"], "print": true}));
    assert!(printed["actions"][0]["detail"].as_str().unwrap().contains("mcpServers"));
    assert_eq!(printed["actions"][1]["action"], "manual");
}

#[test]
fn an_agent_can_run_a_mission() {
    let env = Env::new("mcp-mission");
    env.config(json!({"profiles": {"slow": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "slow=1200"}}}}));
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let plan = json!({"tasks": [
        {"id": "a", "title": "A", "prompt": "p", "agent": "slow"},
        {"id": "b", "title": "B", "prompt": "p", "agent": "codex", "depends_on": ["a"]},
    ]});
    let started = host.call(
        "hufu_mission_start",
        json!({"goal": format!("Do both [[plan: {plan}]]"), "executors": ["slow", "codex"], "review": "never"}),
    );
    let id = started["mission"].as_str().unwrap().to_string();
    assert_eq!(started["advisor"], "claude");
    let poll = |host: &mut Host, done: &dyn Fn(&Value) -> bool| -> Value {
        let began = std::time::Instant::now();
        loop {
            let status = host.call("hufu_mission_status", json!({"mission": id}));
            if done(&status) {
                return status;
            }
            assert!(began.elapsed().as_secs() < 60, "{status}");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    poll(&mut host, &|s| s["tasks"].get(0).map(|t| !t["jobs"].as_array().unwrap().is_empty()).unwrap_or(false));
    host.call("hufu_mission_pause", json!({"mission": id}));
    let paused = poll(&mut host, &|s| s["state"] == "paused");
    assert!(paused["tasks"][1]["jobs"].as_array().unwrap().is_empty());
    host.call("hufu_mission_resume", json!({"mission": id}));
    let done = poll(&mut host, &|s| s["state"] == "succeeded" || s["state"] == "failed");
    assert_eq!(done["state"], "succeeded", "{done}");
    assert!(done["report"].as_str().unwrap().contains("Do both"));
    assert_eq!(host.call("hufu_mission_status", json!({}))["missions"][0]["mission"], id);
    assert_eq!(
        host.call("hufu_mission_abort", json!({"mission": id}))["state"],
        "succeeded",
        "aborting an ended mission changes nothing"
    );
    assert!(host.call_err("hufu_mission_start", json!({"goal": "x", "advisor": "nobody"})).contains("nobody"));
}

#[test]
fn an_agent_hufu_cannot_start_can_advise_its_own_mission() {
    // Claude Desktop, for one: Hufu cannot start it, so a mission it advises asks it instead.
    let env = Env::new("mcp-caller");
    env.config(json!({"roles": {"advisor": "caller", "executors": ["codex"]}}));
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let started = host.call("hufu_mission_start", json!({"goal": "Fix the parser", "review": "always"}));
    let id = started["mission"].as_str().unwrap().to_string();
    assert_eq!(started["advisor"], "caller");
    assert_eq!(started["needs"][0]["kind"], "plan", "{started}");
    assert!(started["needs"][0]["brief"].as_str().unwrap().contains("`codex`"), "{started}");

    let refused = host.call_err(
        "hufu_mission_answer",
        json!({"mission": id, "plan": {"tasks": [{"id": "t1", "title": "T", "prompt": "p", "agent": "agy"}]}}),
    );
    assert!(refused.contains("not on the roster"), "{refused}");
    let plan = json!({"summary": "one fix", "tasks": [{"id": "fix", "title": "Fix it", "prompt": "fix the parser", "agent": "codex", "permission": "read-only"}]});
    assert_eq!(host.call("hufu_mission_answer", json!({"mission": id, "plan": plan}))["answered"], true);

    let waited = host.call("hufu_mission_wait", json!({"mission": id, "timeout_s": 60}));
    assert_eq!(waited["wait_timed_out"], false, "{waited}");
    let review = &waited["needs"][0];
    assert_eq!((review["kind"].as_str(), review["task"].as_str()), (Some("review"), Some("fix")), "{waited}");
    let result = host.call("hufu_result", json!({"job": review["job"]}));
    assert_eq!(result["state"], "succeeded");

    // A pause does not wait for the caller; the review keeps until the mission resumes.
    host.call("hufu_mission_pause", json!({"mission": id}));
    let paused = host.call("hufu_mission_wait", json!({"mission": id, "timeout_s": 60}));
    assert_eq!(paused["state"], "paused", "{paused}");
    let answered = host.call(
        "hufu_mission_answer",
        json!({"mission": id, "task": "fix", "verdict": "accept", "reason": "the parser handles the case now"}),
    );
    assert!(answered["note"].as_str().unwrap().contains("paused"), "{answered}");
    let status = host.call("hufu_mission_status", json!({"mission": id}));
    assert!(status.get("needs").is_none(), "an answer that waits to be taken up is no open question: {status}");
    host.call("hufu_mission_resume", json!({"mission": id}));
    let done = host.call("hufu_mission_wait", json!({"mission": id, "timeout_s": 60}));
    assert_eq!(done["state"], "succeeded", "{done}");
    assert!(done["report"].as_str().unwrap().contains("the parser handles the case now"), "{done}");
    let listed = host.call("hufu_mission_status", json!({}));
    assert_eq!(listed["missions"][0]["waiting_for_you"], false);

    // With the plan given up front and no review, nothing is asked at all.
    let started = host.call("hufu_mission_start", json!({"goal": "Again", "plan": plan, "review": "never"}));
    assert!(started.get("needs").is_none(), "{started}");
    let done = host.call("hufu_mission_wait", json!({"mission": started["mission"], "timeout_s": 60}));
    assert_eq!(done["state"], "succeeded", "{done}");
    let err = host
        .call_err("hufu_mission_answer", json!({"mission": started["mission"], "task": "fix", "verdict": "accept"}));
    assert!(err.contains("already ended"), "{err}");
    let err = host.call_err(
        "hufu_mission_start",
        json!({"goal": "x", "plan": {"tasks": [{"id": "t1", "title": "T", "prompt": "p", "agent": "nobody"}]}}),
    );
    assert!(err.contains("no mission was started"), "{err}");
}

#[test]
fn a_fresh_home_is_served_and_can_be_initialized() {
    // `hufu mcp` must answer on a fresh home with no configuration at all.
    let mut env = Env::new("mcp-empty");
    std::fs::remove_file(env.home.join("config.yaml")).unwrap();
    // With no agent installed there is nothing to name: no file is written, and the result says why.
    env.only_agents(&[]);
    {
        let mut host = Host::start(&env, &[]);
        host.handshake();
        let init = host.call("hufu_init", json!({}));
        assert_eq!(init["action"], "skipped", "{init}");
        assert!(init["hints"][0].as_str().unwrap().contains("no supported agent is installed"), "{init}");
        assert!(!env.home.join("config.yaml").exists());
    }
    env.only_agents(&["codex"]);
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let agents = host.call("hufu_agents", json!({}));
    assert!(
        agents["agents"].as_array().unwrap().iter().any(|a| a["name"] == "codex" && a["builtin"] == true),
        "the presets are there without a file: {agents}"
    );
    let init = host.call("hufu_init", json!({}));
    assert_eq!(init["action"], "created");
    assert!(init["hints"][0].as_str().unwrap().contains("only one agent is in use"), "{init}");
    assert!(env.home.join("config.yaml").exists());
    assert_eq!(host.call("hufu_init", json!({}))["action"], "kept");
    let _ = HUFU;
}

/// The id of a job hufu_submit started.
#[track_caller]
fn submit(host: &mut Host, prompt: &str) -> String {
    host.call("hufu_submit", json!({"agent": "codex", "prompt": prompt}))["job"].as_str().unwrap().to_string()
}

#[test]
fn a_wait_comes_back_with_the_first_job_that_ends_and_its_answer() {
    let env = Env::new("mcp-wait-any");
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let slow = submit(&mut host, "[[fake:hang]]");
    let answer = format!("{}THE CONCLUSION", "step. ".repeat(1000));
    let fast = submit(&mut host, &format!("[[fake:reply={answer}]]"));

    // One wait on both returns once the fast one ended, long before its timeout.
    let started = std::time::Instant::now();
    let waited = host.call("hufu_wait", json!({"jobs": [slow, fast], "timeout_s": 120}));
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{waited}");
    assert_eq!(waited["wait_timed_out"], false, "{waited}");
    assert_eq!(strings(&waited["pending"]), vec![slow.clone()], "{waited}");
    assert!(waited["next"].as_str().unwrap().contains(&slow), "{waited}");
    assert!(!["succeeded", "failed", "cancelled"].contains(&waited["jobs"][0]["state"].as_str().unwrap()));
    // The job that ended brings the end of its answer, where the conclusion is.
    let done = &waited["jobs"][1];
    assert_eq!((done["job"].as_str(), done["state"].as_str()), (Some(fast.as_str()), Some("succeeded")), "{done}");
    let shown = done["final_message"].as_str().unwrap();
    assert!(shown.ends_with("THE CONCLUSION") && shown.chars().count() < 1600, "{shown}");
    assert_eq!(done["final_message_clipped"], true);
    assert_eq!(done["final_message_chars"], json!(answer.chars().count()));

    // A job that had already ended counts: nothing finished waits unseen behind a running one.
    let again = host.call("hufu_wait", json!({"jobs": [slow, fast], "timeout_s": 120}));
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{again}");
    assert_eq!(again["jobs"][1]["state"], "succeeded");
    // `until: all` waits for every job.
    let all = host.call("hufu_wait", json!({"jobs": [fast, slow], "until": "all", "timeout_s": 1}));
    assert_eq!(all["wait_timed_out"], true, "{all}");
    assert!(all["next"].as_str().unwrap().contains("not failed"), "{all}");
    assert!(host.call_err("hufu_wait", json!({"job": fast, "until": "some"})).contains("until"));

    // hufu_result keeps the start and the end of a long answer, and all of it with `full`.
    let result = host.call("hufu_result", json!({"job": fast}));
    let clipped = result["final_message"].as_str().unwrap();
    assert!(clipped.starts_with("step.") && clipped.ends_with("THE CONCLUSION"), "{clipped}");
    assert!(clipped.contains("characters left out"), "{clipped}");
    assert_eq!(
        (result["final_message_clipped"].as_bool(), result["final_message_chars"].as_u64()),
        (Some(true), Some(answer.chars().count() as u64))
    );
    let full = host.call("hufu_result", json!({"job": fast, "full": true}));
    assert_eq!(full["final_message"].as_str().unwrap().chars().count(), answer.chars().count());
    host.call("hufu_cancel", json!({"job": slow}));
}

#[test]
fn a_long_wait_holds_up_no_other_call_and_a_cancelled_one_stops() {
    let env = Env::new("mcp-wait-thread");
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let hung = submit(&mut host, "[[fake:hang]]");
    let wait = |id: &str| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "hufu_wait", "arguments": {"job": hung, "timeout_s": 120}}});
    host.send(&wait("w1"));

    // Other calls answer while it waits.
    let started = std::time::Instant::now();
    assert_eq!(host.call("hufu_status", json!({"job": hung}))["job"], hung.as_str());
    assert!(started.elapsed() < std::time::Duration::from_secs(10));

    // A cancelled wait stops and gets no answer; the server goes on. A ping would read the
    // wait's answer instead of its own if one came.
    host.send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "w1", "reason": "the user pressed Esc"}}));
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(host.request("ping", json!({}))["result"], json!({}));

    // A host that leaves does not keep the server waiting.
    host.send(&wait("w2"));
    std::thread::sleep(std::time::Duration::from_millis(300));
    drop(host.stdin.take());
    let gone = std::time::Instant::now();
    host.child.wait().unwrap();
    assert!(gone.elapsed() < std::time::Duration::from_secs(10), "the server waited out the call");
    env.hufu(&["cancel", &hung]);
}

/// The `_meta` of a request from a host on the handshake-free revision that takes background tasks.
fn tasks_meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {"extensions": {"io.modelcontextprotocol/tasks": {}}}})
}

/// Follows a task with tasks/get until it is no longer working.
#[track_caller]
fn task_outcome(host: &mut Host, task: &str) -> Value {
    let since = std::time::Instant::now();
    loop {
        let got = host.request("tasks/get", json!({"taskId": task, "_meta": tasks_meta()}))["result"].clone();
        assert_eq!(got["resultType"], "complete", "{got}");
        if got["status"] != "working" {
            return got;
        }
        assert!(since.elapsed() < std::time::Duration::from_secs(60), "the task never ended: {got}");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn a_host_that_takes_tasks_gets_a_wait_as_one_and_its_outcome_when_a_job_ends() {
    let env = Env::new("mcp-tasks");
    let mut host = Host::start(&env, &[]);
    let found = host.request("server/discover", json!({"_meta": tasks_meta()}))["result"].clone();
    assert_eq!(found["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"], json!({}), "{found}");
    assert_eq!(found["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "hufu");
    let tools = host.request("tools/list", json!({"_meta": tasks_meta()}))["result"].clone();
    assert_eq!((tools["ttlMs"].as_u64(), tools["cacheScope"].as_str()), (Some(0), Some("private")));

    let call = |host: &mut Host, name: &str, arguments: Value| {
        host.request("tools/call", json!({"name": name, "arguments": arguments, "_meta": tasks_meta()}))["result"]
            .clone()
    };
    let job = call(
        &mut host,
        "hufu_submit",
        json!({"agent": "codex", "prompt": "[[fake:slow=1500]] [[fake:reply=all done]]"}),
    );
    let job = job["structuredContent"]["job"].as_str().unwrap().to_string();

    // The wait is answered at once with a task, which brings the outcome once the job ended,
    // however short the timeout asked for.
    let task = call(&mut host, "hufu_wait", json!({"job": job, "timeout_s": 1}));
    assert_eq!((task["resultType"].as_str(), task["status"].as_str()), (Some("task"), Some("working")), "{task}");
    let id = task["taskId"].as_str().unwrap().to_string();
    assert!(id.chars().all(|c| ('\x21'..='\x7e').contains(&c)) && id.len() <= 128, "{id}");
    assert!(task["pollIntervalMs"].as_u64().is_some() && task.get("ttlMs").is_some() && task["createdAt"].is_string());
    let done = task_outcome(&mut host, &id);
    assert_eq!(done["status"], "completed", "{done}");
    let waited = &done["result"]["structuredContent"];
    assert_eq!((done["result"]["isError"].as_bool(), waited["wait_timed_out"].as_bool()), (Some(false), Some(false)));
    assert_eq!(
        (waited["jobs"][0]["state"].as_str(), waited["jobs"][0]["final_message"].as_str()),
        (Some("succeeded"), Some("all done"))
    );

    // Without the extension in the request, the wait is answered as before.
    let plain = host.request("tools/call", json!({"name": "hufu_wait", "arguments": {"job": job}, "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}))["result"].clone();
    assert_eq!(
        (plain["resultType"].as_str(), plain["structuredContent"]["jobs"][0]["state"].as_str()),
        (Some("complete"), Some("succeeded"))
    );

    // A running task says what it waits for; cancelling it stops the wait, not the job.
    let hung = call(&mut host, "hufu_submit", json!({"agent": "codex", "prompt": "[[fake:hang]]"}));
    let hung = hung["structuredContent"]["job"].as_str().unwrap().to_string();
    let task = call(&mut host, "hufu_wait", json!({"jobs": [hung]}));
    let id = task["taskId"].as_str().unwrap().to_string();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let running = host.request("tasks/get", json!({"taskId": id, "_meta": tasks_meta()}))["result"].clone();
    assert_eq!(running["status"], "working", "{running}");
    assert!(running["statusMessage"].as_str().unwrap().contains(&hung), "{running}");
    assert_eq!(
        host.request("tasks/cancel", json!({"taskId": id, "_meta": tasks_meta()}))["result"],
        json!({"resultType": "complete"})
    );
    let stopped = task_outcome(&mut host, &id);
    assert_eq!(stopped["status"], "cancelled", "{stopped}");
    assert!(
        !["cancelled", "failed"].contains(&host.call("hufu_status", json!({"job": hung}))["state"].as_str().unwrap())
    );

    // A task unknown to this server is an error, unless its id says what it waits for: a server
    // started anew, after the host was restarted, takes it up again.
    let unknown = host.request("tasks/get", json!({"taskId": "nothing~0", "_meta": tasks_meta()}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let listed = host.request("tasks/list", json!({"_meta": tasks_meta()}));
    assert_eq!(listed["error"]["code"], -32601, "a method of the extension Hufu does not serve is answered: {listed}");
    let open = call(&mut host, "hufu_wait", json!({"jobs": [hung]}));
    let open = open["taskId"].as_str().unwrap().to_string();
    drop(host);
    let mut again = Host::start(&env, &[]);
    let taken = again.request("tasks/get", json!({"taskId": open, "_meta": tasks_meta()}))["result"].clone();
    assert_eq!(taken["status"], "working", "{taken}");
    env.hufu(&["cancel", &hung]).expect(0);
    let ended = task_outcome(&mut again, &open);
    assert_eq!(ended["result"]["structuredContent"]["jobs"][0]["state"], "cancelled", "{ended}");
}

/// A `tools/call` request with its own id.
fn tool_call(id: &str, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}

#[test]
fn a_slow_call_holds_up_no_other_call_and_a_cancelled_one_gets_no_answer() {
    let env = Env::new("mcp-parallel");
    env.config(json!({"profiles": {"agy-slow": {"adapter": "agy-cli", "command": fake("agy"), "vars": {"HUFU_FAKE_SCENARIO": "slow=2500"}}}}));
    let mut host = Host::start(&env, &[]);
    host.handshake();
    // A model listing that takes its time does not hold up the calls after it: their answers come
    // first, each with its own id, and the listing's after them.
    host.send(&tool_call("slow", "hufu_models", json!({"agent": "agy-slow"})));
    let started = std::time::Instant::now();
    assert!(host.call("hufu_agents", json!({}))["agents"].is_array());
    assert_eq!(host.request("ping", json!({}))["result"], json!({}));
    assert!(started.elapsed() < std::time::Duration::from_millis(2000), "{:?}", started.elapsed());
    let late = host.read();
    assert_eq!(late["id"], "slow", "{late}");
    assert_eq!(late["result"]["structuredContent"]["models"][0]["id"], "fake-agy-high", "{late}");

    // A cancelled call gets no answer; the next answer read is the ping's.
    host.send(&tool_call("dropped", "hufu_models", json!({"agent": "agy-slow"})));
    host.send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "dropped"}}));
    std::thread::sleep(std::time::Duration::from_millis(3000));
    assert_eq!(host.request("ping", json!({}))["result"], json!({}));

    // Changes to the configuration made at the same time all land.
    for n in 0..6 {
        host.send(&tool_call(
            &format!("set{n}"),
            "hufu_profile_set",
            json!({"name": format!("p{n}"), "profile": {"adapter": "codex-cli", "command": fake("codex")}}),
        ));
    }
    let mut answered = Vec::new();
    for _ in 0..6 {
        let answer = host.read();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answered.push(answer["id"].as_str().unwrap().to_string());
    }
    answered.sort();
    assert_eq!(answered, ["set0", "set1", "set2", "set3", "set4", "set5"]);
    let agents = host.call("hufu_agents", json!({}));
    let names: Vec<&str> = agents["agents"].as_array().unwrap().iter().filter_map(|a| a["name"].as_str()).collect();
    for n in 0..6 {
        assert!(names.contains(&format!("p{n}").as_str()), "p{n} was lost: {names:?}");
    }
}

#[test]
fn a_slow_call_in_a_host_that_takes_tasks_becomes_one() {
    let mut env = Env::new("mcp-slow-task");
    env.set("HUFU_MCP_TASK_AFTER_MS", "500");
    env.config(json!({"profiles": {"agy-slow": {"adapter": "agy-cli", "command": fake("agy"), "vars": {"HUFU_FAKE_SCENARIO": "slow=2000"}}}}));
    let mut host = Host::start(&env, &[]);
    let call = |host: &mut Host, name: &str, arguments: Value| {
        host.request("tools/call", json!({"name": name, "arguments": arguments, "_meta": tasks_meta()}))["result"]
            .clone()
    };
    // A quick call is answered as it is.
    assert_eq!(call(&mut host, "hufu_agents", json!({}))["resultType"], "complete");
    // One that outlasts its time is answered with a task, which brings the answer later.
    let task = call(&mut host, "hufu_models", json!({"agent": "agy-slow"}));
    assert_eq!((task["resultType"].as_str(), task["status"].as_str()), (Some("task"), Some("working")), "{task}");
    assert!(task["statusMessage"].as_str().unwrap_or_default().contains("agy-slow"), "{task}");
    assert_eq!(task["pollIntervalMs"], 1000);
    let id = task["taskId"].as_str().unwrap().to_string();
    let done = task_outcome(&mut host, &id);
    assert_eq!(done["status"], "completed", "{done}");
    assert_eq!(done["result"]["structuredContent"]["models"][0]["id"], "fake-agy-high", "{done}");
    assert!(done["result"].get("resultType").is_none(), "{done}");
    // Cancelling such a task stops it.
    let task = call(&mut host, "hufu_models", json!({"agent": "agy-slow"}));
    let id = task["taskId"].as_str().unwrap().to_string();
    host.request("tasks/cancel", json!({"taskId": id, "_meta": tasks_meta()}));
    let stopped = task_outcome(&mut host, &id);
    assert_eq!(
        (stopped["status"].as_str(), stopped["statusMessage"].as_str()),
        (Some("cancelled"), Some("the call was stopped"))
    );
}
