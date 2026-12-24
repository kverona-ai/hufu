//! What a task can ask of an agent beyond its prompt, mapped onto every agent that has it: images,
//! a copy of a session, a run without the agent's own MCP servers, questions to the requester, and
//! what Hufu knows about the usage limits of an account.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::{Env, fake, strings};
use crate::mcp::Host;

/// The profiles every environment has, and Codex's app server beside them.
fn with_codex_app(name: &str, extra: Value) -> Env {
    let env = Env::new(name);
    let mut doc = json!({"profiles": {"codex-app": {"adapter": "codex-app", "command": fake("codex")}}});
    crate::common::merge(&mut doc, extra);
    env.config(doc);
    env
}

/// The arguments a fake reports with the `args` scenario.
fn args_of(result: &Value) -> Vec<String> {
    serde_json::from_str(result["final_message"].as_str().unwrap_or_default())
        .unwrap_or_else(|e| panic!("no arguments ({e}): {result}"))
}

#[test]
fn images_reach_every_agent_that_takes_them() {
    let env = with_codex_app("images", json!({}));
    std::fs::write(env.work.join("shot.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    for agent in ["codex", "codex-app", "claude", "grok", "pi", "acp", "ext"] {
        let (code, r) = env.run(&["-a", agent, "--image", "shot.png", "[[fake:args]] what is wrong here?"]);
        assert_eq!(code, 0, "{agent}: {r}");
        let args = args_of(&r);
        assert_eq!(args.iter().filter(|a| a.starts_with("--image")).count(), 1, "{agent}: {args:?}");
        // As a file, or as its bytes with the media type.
        let sent = args.iter().any(|a| a.ends_with("shot.png") || a == "image/png:iVBORw0KGgpyZXN0");
        assert!(sent, "{agent}: {args:?}");
    }
    for agent in ["agy", "kimi", "cursor"] {
        let r = env.hufu(&["run", "-a", agent, "-p", "full-access", "--image", "shot.png", "look"]).expect(2);
        assert!(r.stderr.contains("takes no images"), "{agent}: {}", r.stderr);
    }
    // A wrong file is found at submission.
    std::fs::write(env.work.join("notes.png"), "just text").unwrap();
    std::fs::write(env.work.join("notes.txt"), "just text").unwrap();
    for (file, why) in [("notes.png", "does not hold"), ("notes.txt", "not an image type"), ("gone.png", "images[0]")] {
        let r = env.hufu(&["run", "-a", "claude", "--image", file, "look"]).expect(2);
        assert!(r.stderr.contains(why), "{file}: {}", r.stderr);
    }
}

#[test]
fn an_image_goes_with_the_first_turn_only() {
    let env = Env::new("images-turns");
    std::fs::write(env.work.join("shot.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    let (_, first) = env.run(&["-a", "codex", "--image", "shot.png", "look"]);
    let (code, r) = env.json(&["resume", first["job"].as_str().unwrap(), "--wait", "[[fake:args]] go on"]);
    assert_eq!(code, 0, "{r}");
    assert!(!args_of(&r).iter().any(|a| a.starts_with("--image")), "{r}");
}

#[test]
fn a_fork_leaves_the_session_as_it_was() {
    let env = with_codex_app("fork", json!({}));
    for agent in ["codex", "codex-app", "claude", "grok", "pi", "acp", "ext"] {
        let (_, first) = env.run(&["-a", agent, "start"]);
        let job = first["job"].as_str().unwrap();
        let original = first["session"]["id"].as_str().unwrap_or_else(|| panic!("{agent}: {first}"));
        let (code, forked) = env.json(&["resume", job, "--fork", "--wait", "the other way"]);
        assert_eq!(code, 0, "{agent}: {forked}");
        let said = forked["final_message"].as_str().unwrap();
        assert!(said.contains(&format!("(copy of {original})")), "{agent}: {said}");
        let copy = forked["session"]["id"].as_str().unwrap();
        assert_ne!(copy, original, "{agent}");
        // A follow-up of the fork goes on in the copy, and one of the first job in the original.
        for (from, session) in [(forked["job"].as_str().unwrap(), copy), (job, original)] {
            let (_, next) = env.json(&["resume", from, "--wait", "go on"]);
            let said = next["final_message"].as_str().unwrap();
            assert!(said.contains(&format!("(resumed {session})")), "{agent}: {said}");
        }
    }
    let (_, first) = env.run(&["-a", "agy", "start"]);
    let r = env.hufu(&["resume", first["job"].as_str().unwrap(), "--fork", "other"]).expect(2);
    assert!(r.stderr.contains("cannot copy a session"), "{}", r.stderr);
}

/// Codex counts the whole thread, and a copy begins with the count of the original.
#[test]
fn a_fork_is_charged_for_its_own_turns_only() {
    let env = Env::new("fork-usage");
    let (_, first) = env.run(&["-a", "codex", "start"]);
    let (_, forked) = env.json(&["resume", first["job"].as_str().unwrap(), "--fork", "--wait", "other"]);
    assert_eq!(forked["usage"]["input_tokens"], first["usage"]["input_tokens"], "{forked}");
}

#[test]
fn a_job_can_leave_out_the_agents_own_mcp_servers() {
    let env = Env::new("own-mcp");
    let (_, r) = env.run(&["-a", "claude", "--no-own-mcp", "[[fake:args]]"]);
    assert!(args_of(&r).contains(&"--strict-mcp-config".to_string()), "{r}");
    let (_, r) = env.run(&["-a", "claude", "[[fake:args]]"]);
    assert!(!args_of(&r).contains(&"--strict-mcp-config".to_string()), "{r}");
    let r = env.hufu(&["run", "-a", "agy", "--no-own-mcp", "x"]).expect(2);
    assert!(r.stderr.contains("own_mcp"), "{}", r.stderr);
    // On a profile it holds for every job, and a task can ask for them again.
    env.hufu(&["profile", "set", "claude", "--own-mcp", "false"]).expect(0);
    let (_, r) = env.run(&["-a", "claude", "[[fake:args]]"]);
    assert!(args_of(&r).contains(&"--strict-mcp-config".to_string()), "{r}");
    std::fs::write(env.work.join("t.yaml"), "agent: claude\nown_mcp: true\nprompt: '[[fake:args]]'\n").unwrap();
    let (_, r) = env.run(&["-f", "t.yaml"]);
    assert!(!args_of(&r).contains(&"--strict-mcp-config".to_string()), "{r}");
    let r = env.hufu(&["profile", "set", "agy", "--own-mcp", "false"]).expect(2);
    assert!(r.stderr.contains("profiles.agy.own_mcp"), "{}", r.stderr);
}

#[test]
fn the_requester_answers_for_every_agent_that_asks() {
    let env = with_codex_app("approve", json!({}));
    for agent in ["acp", "claude", "codex-app"] {
        // The wait ends with the question, in place of a result.
        let (code, asked) = env.run(&["-a", agent, "--approvals", "ask", "[[fake:deny]] run the tests"]);
        assert_eq!(code, 9, "{agent}: {asked}");
        let ask = &asked["ask"];
        assert_eq!(
            (ask["kind"].as_str(), ask["detail"].as_str()),
            (Some("execute"), Some("npm test")),
            "{agent}: {ask}"
        );
        let job = asked["job"].as_str().unwrap();
        let shown = env.hufu(&["status", job]).expect(0).stdout;
        assert!(shown.contains(&format!("hufu approve {job}")), "{shown}");
        env.hufu(&["approve", job]).expect(0);
        assert_eq!(env.hufu(&["wait", job]).code, 0, "{agent}");
        let (_, r) = env.json(&["result", job]);
        assert_eq!(
            strings(&r["denied_actions"]).len() + r["denied_actions"].as_array().map_or(0, Vec::len),
            0,
            "{agent}: {r}"
        );
        // Nothing is asked any more.
        env.hufu(&["approve", job]).expect(2);

        let (code, asked) = env.run(&["-a", agent, "--approvals", "ask", "[[fake:deny]] run the tests"]);
        assert_eq!(code, 9, "{agent}: {asked}");
        let job = asked["job"].as_str().unwrap();
        env.hufu(&["approve", job, "--deny", "--reason", "CI runs them"]).expect(0);
        assert_eq!(env.hufu(&["wait", job]).code, 0, "{agent}");
        let (_, r) = env.json(&["result", job]);
        assert_eq!(r["denied_actions"].as_array().map(Vec::len), Some(1), "{agent}: {r}");
        if agent == "codex-app" {
            assert_eq!(r["denied_actions"][0]["detail"], "the requester refused it: CI runs them", "{r}");
        }
        let events = std::fs::read_to_string(env.job_file(job, "events.ndjson")).unwrap();
        assert!(events.contains("CI runs them"), "{agent}: {events}");

        // Without `ask` the tier answers, as ever.
        let (code, r) = env.run(&["-a", agent, "[[fake:deny]] run the tests"]);
        assert_eq!((code, r["denied_actions"].as_array().map(Vec::len)), (0, Some(1)), "{agent}: {r}");
    }
    let r = env.hufu(&["run", "-a", "codex", "--approvals", "ask", "x"]).expect(2);
    assert!(r.stderr.contains("cannot wait for an answer"), "{}", r.stderr);
}

#[test]
fn a_question_nobody_answers_is_refused_in_time() {
    let env = Env::new("approve-late");
    env.config(json!({"defaults": {"approval_timeout": "1s"}, "profiles": {"acp": {"approvals": "ask"}}}));
    // The profile asks on its own; an edit at read-only is no question, whoever would allow it.
    let job = env.start(&["-a", "acp", "[[fake:permission]] do both"]);
    env.until(&job, "it ended", |s| s["finished_at"].is_string());
    let (_, r) = env.json(&["result", &job]);
    assert_eq!(
        (r["state"].as_str(), r["denied_actions"].as_array().map(Vec::len)),
        (Some("succeeded"), Some(2)),
        "{r}"
    );
    let events = std::fs::read_to_string(env.job_file(&job, "events.ndjson")).unwrap();
    assert_eq!(events.matches("\"decision\":\"ask\"").count(), 1, "{events}");
    assert!(events.contains("did not answer within 1s"), "{events}");
}

#[test]
fn a_waiting_question_ends_with_a_cancel_and_with_an_interrupt() {
    let env = Env::new("approve-stop");
    let asking = |job: &str| env.until(job, "it asks", |s| s["ask"].is_object());
    let job = env.start(&["-a", "claude", "--approvals", "ask", "[[fake:deny]] run the tests"]);
    asking(&job);
    let started = Instant::now();
    env.hufu(&["cancel", &job]).expect(0);
    env.until(&job, "it is cancelled", |s| s["state"] == "cancelled");
    assert!(started.elapsed() < Duration::from_secs(20));
    let job = env.start(&["-a", "claude", "--approvals", "ask", "[[fake:deny]] run the tests"]);
    asking(&job);
    env.hufu(&["send", &job, "--interrupt", "[[fake:ok]] leave the tests"]).expect(0);
    env.until(&job, "it ended", |s| s["state"] == "succeeded");
    let (_, r) = env.json(&["result", &job]);
    assert!(r["final_message"].as_str().unwrap().contains("leave the tests"), "{r}");
}

#[test]
fn an_agent_answers_for_its_job_over_mcp() {
    let env = Env::new("approve-mcp");
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let job = host.call("hufu_submit", json!({"agent": "acp", "prompt": "[[fake:deny]] test it", "approvals": "ask"}));
    let job = job["job"].as_str().unwrap().to_string();
    let waited = host.call("hufu_wait", json!({"job": job, "until": "all"}));
    assert_eq!(waited["wait_timed_out"], false, "{waited}");
    assert_eq!(waited["jobs"][0]["ask"]["detail"], "npm test", "{waited}");
    assert!(waited["next"].as_str().unwrap().contains("hufu_approve"), "{waited}");
    let said = host.call("hufu_approve", json!({"job": job, "allow": true}));
    assert_eq!(said["allowed"], true, "{said}");
    let ended = host.call("hufu_wait", json!({"job": job}));
    assert_eq!(ended["jobs"][0]["state"], "succeeded", "{ended}");
    let forked = host.call("hufu_resume", json!({"job": job, "prompt": "the other way", "fork": true}));
    let ended = host.call("hufu_wait", json!({"job": forked["job"]}));
    assert!(ended["jobs"][0]["final_message"].as_str().unwrap().contains("copy of"), "{ended}");
    let usage = host.call("hufu_usage", json!({"agents": ["codex"]}));
    assert_eq!(usage["usage"][0]["quota"]["windows"][0]["used_percent"], 40.0, "{usage}");
}

#[test]
fn a_mission_asks_nobody() {
    let env = Env::new("approve-mission");
    env.config(
        json!({"profiles": {"acp": {"approvals": "ask"}}, "roles": {"advisor": "claude", "executors": ["acp"]}}),
    );
    let plan = r#"{"tasks": [{"id": "t1", "title": "T", "prompt": "[[fake:deny]] test", "agent": "acp"}]}"#;
    std::fs::write(env.work.join("plan.json"), plan).unwrap();
    let (code, m) = env.json(&["mission", "start", "--plan", "plan.json", "--wait", "test it"]);
    assert_eq!(code, 0, "{m}");
}

#[test]
fn usage_limits_are_read_from_every_agent_that_says() {
    let env = with_codex_app("usage", json!({"profiles": {"agy": {"vars": {"HUFU_FAKE_USED": "100"}}}}));
    let (code, v) = env.json(&["usage", "codex", "codex-app", "agy", "grok", "ext", "kimi"]);
    assert_eq!(code, 0, "{v}");
    let of = |name: &str| v["usage"].as_array().unwrap().iter().find(|u| u["profile"] == name).unwrap().clone();
    for agent in ["codex", "codex-app", "grok", "ext"] {
        let u = of(agent);
        assert_eq!(
            (u["source"].as_str(), u["quota"]["windows"][0]["used_percent"].as_f64()),
            (Some("agent"), Some(40.0)),
            "{u}"
        );
        assert!(u["used_up_until"].is_null(), "{u}");
    }
    assert_eq!(of("codex")["quota"]["windows"].as_array().map(Vec::len), Some(2));
    assert!(of("agy")["used_up_until"].is_string(), "{v}");
    assert_eq!(of("kimi")["source"], "none");
    let text = env.hufu(&["usage"]).expect(0).stdout;
    assert!(text.contains("used up until") && text.contains("weekly"), "{text}");
    assert!(env.hufu(&["agents"]).expect(0).stdout.contains("agy: the usage limit is used up"), "agents says so too");
    env.hufu(&["usage", "nobody"]).expect(2);
}

#[test]
fn a_grok_nobody_is_logged_in_to_is_reported_before_a_job_runs() {
    let env = Env::new("grok-login");
    env.config(json!({"profiles": {"grok": {"vars": {"HUFU_FAKE_SCENARIO": "auth"}}}}));
    let (_, shown) = env.json(&["profile", "show", "grok"]);
    let probe = &shown["agent"]["probe"];
    assert_eq!(probe["authenticated"], false, "{probe}");
    assert!(probe["hint"].as_str().unwrap().contains("grok login"), "{probe}");
    let (_, v) = env.json(&["usage", "grok"]);
    assert!(v.to_string().contains("Grok is not logged in"), "{v}");
}

#[test]
fn a_prompt_too_long_for_an_argument_reaches_antigravity() {
    let env = Env::new("agy-long");
    let filler = "filler words ".repeat(11_000);
    std::fs::write(env.work.join("long.md"), format!("{filler}\n[[fake:reply=read to the end]]")).unwrap();
    let (code, r) = env.run(&["-a", "agy", "--prompt-file", "long.md"]);
    assert_eq!((code, r["final_message"].as_str()), (0, Some("read to the end")), "{r}");
}

#[test]
fn a_pool_tries_an_account_without_quota_last() {
    let env = Env::new("usage-pool");
    env.config(json!({
        "profiles": {
            "first": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "rate-limit", "HUFU_FAKE_USED": "100"}},
            "said": {"adapter": "claude-cli", "command": fake("claude"), "vars": {"HUFU_FAKE_USED": "100"}},
        },
        "pools": {"all": {"members": ["first", "said", "grok"]}},
    }));
    // The first job finds out, the hard way.
    let (code, r) = env.run(&["-a", "all", "one"]);
    assert_eq!((code, r["agent"]["profile"].as_str(), r["attempts"].as_u64()), (0, Some("said"), Some(2)), "{r}");
    // Claude Code said during the job that its limit is used up now.
    let (_, r) = env.run(&["-a", "all", "two"]);
    assert_eq!((r["agent"]["profile"].as_str(), r["attempts"].as_u64()), (Some("grok"), Some(1)), "{r}");
    assert!(strings(&r["warnings"]).iter().any(|w| w.contains("`first` is used up")), "{r}");
    let (_, v) = env.json(&["usage", "said"]);
    assert_eq!(
        (v["usage"][0]["source"].as_str(), v["usage"][0]["used_up_until"].is_string()),
        (Some("last"), true),
        "{v}"
    );
    // The report goes with its profile.
    let file = env.home.join("run").join("quota").join("first.json");
    assert!(file.exists());
    env.config(json!({}));
    env.hufu(&["prune"]).expect(0);
    assert!(!file.exists());
}

/// The turn of the used-up account does not always go to the member after it.
#[test]
fn a_round_robin_pool_shares_out_the_turns_of_a_used_up_account() {
    let env = Env::new("usage-turns");
    let codex =
        |used: &str| json!({"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_USED": used}});
    env.config(json!({
        "profiles": {"spent": codex("100"), "one": codex("10"), "two": codex("10")},
        "pools": {"all": {"members": ["spent", "one", "two"], "strategy": "round-robin"}},
    }));
    env.hufu(&["usage", "all"]).expect(0);
    let served: Vec<String> = (0..4)
        .map(|_| env.run(&["-a", "all", "x"]).1["agent"]["profile"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(served, ["one", "two", "one", "two"]);
}

/// After a limit the runner asks the agent when it ends. An agent that does not answer must not hold
/// up whoever cancels the job.
#[test]
fn a_cancel_does_not_wait_for_an_agent_that_is_asked_for_its_limits() {
    let env = Env::new("usage-cancel");
    let vars = json!({"HUFU_FAKE_SCENARIO": "rate-limit", "HUFU_FAKE_USED": "never"});
    env.config(json!({"profiles": {"codex": {"vars": vars}}}));
    let job = env.start(&["-a", "codex", "x"]);
    env.until(&job, "the agent ended", |s| s["state"] == "running" && s["last_activity"].is_string());
    std::thread::sleep(Duration::from_millis(1500));
    let started = Instant::now();
    env.hufu(&["cancel", &job]).expect(0);
    env.until(&job, "it is cancelled", |s| s["finished_at"].is_string());
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    assert_eq!(env.state(&job)["state"], "cancelled");
}

/// A prompt on the command line shows in the machine's process list and has a length limit.
#[test]
fn long_prompts_and_prompts_in_files() {
    let env = Env::new("long-prompt");
    env.config(json!({"profiles": {"kimi-new": {"adapter": "kimi-cli", "command": fake("kimi"), "vars": {"HUFU_FAKE_VERSION": "kimi 2.12.0"}, "allow_full_access": true}}}));
    let long = format!("[[fake:reply=read it]] {}", "word ".repeat(60_000));
    std::fs::write(env.work.join("long.md"), &long).unwrap();
    for agent in ["agy", "grok", "kimi-new"] {
        let (code, r) = env.run(&["-a", agent, "-p", "full-access", "--prompt-file", "long.md"]);
        assert_eq!((code, r["final_message"].as_str()), (0, Some("read it")), "{agent}: {r}");
        assert_ne!(r["state"], "failed");
    }
    let (code, r) = env.run(&["-a", "kimi", "-p", "full-access", "--prompt-file", "long.md"]);
    assert_eq!(code, 3, "{r}");
    assert!(r["detail"].as_str().unwrap().contains("2.11.0"), "{r}");
    for agent in ["grok", "kimi-new"] {
        let (_, r) = env.run(&["-a", agent, "-p", "full-access", "[[fake:args]] a secret plan"]);
        assert!(!args_of(&r).iter().any(|a| a.contains("secret")), "{agent}: {r}");
    }
}

#[test]
fn an_acp_agent_with_steering_takes_a_message_into_its_turn() {
    let env = Env::new("acp-steering");
    env.config(json!({"profiles": {"acp": {"vars": {"HUFU_FAKE_STEERING": "1"}}}}));
    let job = env.start(&["-a", "acp", "[[fake:work=20x250]] build it"]);
    env.until(&job, "it works", |s| s["last_activity"].as_str().is_some_and(|a| a.contains("step")));
    env.hufu(&["send", &job, "in blue"]).expect(0);
    env.until(&job, "it ended", |s| s["finished_at"].is_string());
    let (_, r) = env.json(&["result", &job]);
    assert!(r["final_message"].as_str().unwrap().contains("in blue"), "{r}");
    let events = std::fs::read_to_string(env.job_file(&job, "events.ndjson")).unwrap();
    // Every step was done: the turn went on with the message instead of starting over.
    assert!(events.contains("step 20") && events.contains("\"via\":\"steer\""), "{events}");
    assert!(!events.contains("\"type\":\"turn\""), "{events}");
}
