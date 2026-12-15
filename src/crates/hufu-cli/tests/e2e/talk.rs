//! Talking to a job while it works (`hufu send`), as Claude Code takes input while it works, and
//! the lifecycle around it: a job never waits for messages, never loses one, and its inbox closes
//! with it.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::common::Env;

fn events(env: &Env, job: &str) -> Vec<Value> {
    std::fs::read_to_string(env.job_file(job, "events.ndjson"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn of_type<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["type"] == kind).collect()
}

fn send(env: &Env, args: &[&str]) -> Value {
    let mut all = vec!["--json", "send"];
    all.extend_from_slice(args);
    env.hufu(&all).expect(0).json()
}

fn result(env: &Env, job: &str) -> Value {
    env.hufu(&["--json", "wait", job]);
    env.json(&["result", job]).1
}

/// Waits until the agent is at work: its process runs, so its first prompt is out. A message
/// sent earlier joins that prompt instead.
fn running(env: &Env, job: &str) {
    let file = env.job_file(job, "state.json");
    let started = Instant::now();
    loop {
        let state: Value =
            std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        if state["state"] == "running" && state["agent_pid"].is_u64() {
            // A moment for the agent to read its prompt and start.
            std::thread::sleep(Duration::from_millis(200));
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "{job}: the agent never started: {state}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_message_reaches_the_agent_when_its_tool_call_finishes() {
    let env = Env::new("talk-steer");
    let job = env.start(&["-a", "codex", "-p", "workspace-write", "[[fake:work=40x250]] build the page"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "use the blue theme"]);
    assert_eq!((sent["status"].as_str(), sent["mode"].as_str()), (Some("sent"), Some("steer")), "{sent}");
    let started = Instant::now();
    let r = result(&env, &job);
    assert_eq!(r["state"], "succeeded", "{r}");
    // Delivered at the next tool-call boundary, not after the forty calls of the first turn.
    assert!(started.elapsed() < Duration::from_secs(8), "the message waited for the turn to end");
    assert_eq!(r["turns"], 2, "{r}");
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("use the blue theme") && answer.contains("(resumed fake-session-1)"), "{answer}");
    let all = events(&env, &job);
    let messages = of_type(&all, "requester.message");
    assert!(messages.iter().any(|e| e["status"] == "delivered" && e["via"] == "steer"), "{all:?}");
    let turn = of_type(&all, "turn");
    assert_eq!((turn.len(), turn[0]["n"].as_u64(), turn[0]["resumed"].as_bool()), (1, Some(2), Some(true)));
    // The job ended with nothing waiting, and its inbox closed with it.
    assert!(env.job_file(&job, "inbox.closed").exists());
}

#[test]
fn an_interrupt_stops_the_agent_and_continues_its_session() {
    let env = Env::new("talk-interrupt");
    let job = env.start(&["-a", "codex", "[[fake:hang]] look around"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "--interrupt", "stop, read the docs first"]);
    assert_eq!(sent["status"], "sent", "{sent}");
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    assert!(r["final_message"].as_str().unwrap().contains("read the docs first"), "{r}");
    let all = events(&env, &job);
    assert!(of_type(&all, "requester.message").iter().any(|e| e["via"] == "interrupt"), "{all:?}");
}

/// Antigravity reports Ctrl-C as a failed result; for a stop that hands it a message that is the
/// expected end of the turn, so the job shows no error.
#[test]
fn antigravity_is_interrupted_for_a_message_without_an_error() {
    let env = Env::new("talk-agy");
    for (mode, via) in [(None, "steer"), (Some("--interrupt"), "interrupt")] {
        let job = env.start(&["-a", "agy", "-p", "workspace-write", "[[fake:work=40x250]] write the files"]);
        running(&env, &job);
        let mut args = vec![job.as_str()];
        args.extend(mode);
        args.push("also write NOTE.md");
        send(&env, &args);
        let r = result(&env, &job);
        assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{via}: {r}");
        let answer = r["final_message"].as_str().unwrap();
        assert!(answer.contains("also write NOTE.md") && answer.contains("(resumed fake-session-1)"), "{answer}");
        let all = events(&env, &job);
        assert!(of_type(&all, "requester.message").iter().any(|e| e["via"] == via), "{via}: {all:?}");
        assert!(of_type(&all, "error").is_empty(), "{via}: the stop is not an error: {all:?}");
        #[cfg(unix)]
        {
            // agy answered the interrupt itself, as it does for Ctrl-C.
            let out = std::fs::read_to_string(env.job_file(&job, "raw/stdout.log")).unwrap();
            assert!(out.contains("\"interrupted\""), "{via}: {out}");
        }
    }
}

#[test]
fn a_queued_message_waits_for_the_turn_to_end() {
    let env = Env::new("talk-queue");
    let job = env.start(&["-a", "codex", "[[fake:work=8x350]] count to eight"]);
    running(&env, &job);
    send(&env, &[&job, "--queue", "then count back"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    let all = events(&env, &job);
    let seq = |pred: &dyn Fn(&Value) -> bool| all.iter().find(|e| pred(e)).and_then(|e| e["seq"].as_u64()).unwrap();
    // All eight calls of the first turn ran before the second turn began.
    let last_call = seq(&|e: &Value| e["type"] == "tool.call" && e["title"] == "step 8");
    let second = seq(&|e: &Value| e["type"] == "turn");
    assert!(last_call < second, "{all:?}");
}

#[test]
fn messages_to_a_job_that_has_not_started_join_its_prompt() {
    let env = Env::new("talk-queued-job");
    let first = env.start(&["-a", "codex", "[[fake:slow=2500]] first"]);
    let job = env.start(&["-a", "codex", "--depends-on", &first, "second"]);
    let sent = send(&env, &[&job, "and mention the date"]);
    assert_eq!(sent["status"], "sent", "{sent}");
    assert!(sent["how"].as_str().unwrap().contains("not started"), "{sent}");
    let r = result(&env, &job);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert_eq!(r["turns"], 1, "one turn: the message was part of the prompt");
    assert!(r["final_message"].as_str().unwrap().contains("mention the date"), "{r}");
}

#[test]
fn a_message_to_an_ended_job_continues_it_in_a_new_job() {
    let env = Env::new("talk-continue");
    env.git_init();
    let (_, first) =
        env.run(&["-a", "codex", "-p", "workspace-write", "--isolation", "worktree", "[[fake:write=a.txt]] go"]);
    let job = first["job"].as_str().unwrap();
    let tree = first["changes"]["worktree"].as_str().unwrap().to_string();
    let sent = send(&env, &[job, "now polish it"]);
    assert_eq!(sent["status"], "continued", "{sent}");
    let next = sent["continued_as"].as_str().unwrap();
    assert_ne!(next, job);
    let r = result(&env, next);
    assert_eq!(r["state"], "succeeded", "{r}");
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("now polish it") && answer.contains("(resumed fake-session-1)"), "{answer}");
    // It went on in the first job's worktree.
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(env.job_file(next, "spec.json")).unwrap()).unwrap();
    assert_eq!(spec["continues"], job);
    let state = env.state(next);
    assert!(
        state["workspace"]["path"].as_str().unwrap_or_default().starts_with(&tree) || state.to_string().contains(&tree),
        "{state}"
    );
}

#[test]
fn a_continuation_brings_back_a_worktree_that_was_cleaned_up() {
    let env = Env::new("talk-reattach");
    env.git_init();
    let (_, first) =
        env.run(&["-a", "codex", "-p", "workspace-write", "--isolation", "worktree", "[[fake:write=kept.txt]] go"]);
    let job = first["job"].as_str().unwrap();
    let tree = std::path::PathBuf::from(first["changes"]["worktree"].as_str().unwrap());
    // The cleanup removes the worktree; its branch keeps the work.
    env.hufu(&["prune", "--worktrees-older-than", "0s"]).expect(0);
    assert!(!tree.exists(), "the worktree was not removed");
    let sent = send(&env, &[job, "carry on"]);
    let r = result(&env, sent["continued_as"].as_str().unwrap());
    assert_eq!(r["state"], "succeeded", "{r}");
    assert!(tree.join("kept.txt").exists(), "the follow-up did not get the first job's work back");
}

#[test]
fn a_message_that_arrives_as_a_job_ends_is_reported_not_lost() {
    let env = Env::new("talk-late");
    let job = env.start(&["-a", "codex", "[[fake:hang]] wait"]);
    running(&env, &job);
    // Queued for after the turn, which never ends on its own; then the job is cancelled.
    send(&env, &[&job, "--queue", "afterwards, summarize"]);
    env.hufu(&["cancel", &job]);
    let r = result(&env, &job);
    assert_eq!(r["state"], "cancelled", "{r}");
    let warnings = r["warnings"].to_string();
    assert!(warnings.contains("was not delivered"), "{r}");
    assert!(env.job_file(&job, "inbox.closed").exists());
    // The next message continues the cancelled job's session in a new job.
    let sent = send(&env, &[&job, "please summarize now"]);
    assert_eq!(sent["status"], "continued", "{sent}");
    let next = result(&env, sent["continued_as"].as_str().unwrap());
    assert!(next["final_message"].as_str().unwrap().contains("summarize now"), "{next}");
}

#[test]
fn the_time_limit_spans_every_turn() {
    let env = Env::new("talk-timeout");
    let job = env.start(&["-a", "codex", "--timeout", "4s", "[[fake:work=40x200]] start"]);
    running(&env, &job);
    // The second turn would take far longer than what is left of the limit.
    send(&env, &[&job, "[[fake:slow=30000]] keep going"]);
    let started = Instant::now();
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["reason"].as_str()), (Some("timed_out"), Some("timeout")), "{r}");
    assert!(started.elapsed() < Duration::from_secs(15), "the second turn got a fresh time limit");
}

#[test]
fn an_agent_that_cannot_continue_a_stopped_session_starts_again_with_every_message() {
    let env = Env::new("talk-fresh");
    // Kimi's print mode names its session only at the end, so a stopped turn leaves none.
    let job = env.start(&["-a", "kimi", "-p", "full-access", "[[fake:hang]] first try"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "--interrupt", "[[fake:reply=second try done]] do it differently"]);
    assert!(sent["how"].as_str().unwrap().contains("starts it again"), "{sent}");
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    assert_eq!(r["final_message"], "second try done", "{r}");
    let all = events(&env, &job);
    assert_eq!(of_type(&all, "turn")[0]["resumed"], false, "{all:?}");
}

#[test]
fn sending_is_refused_for_empty_or_oversized_messages() {
    let env = Env::new("talk-refuse");
    let (_, done) = env.run(&["-a", "codex", "x"]);
    let job = done["job"].as_str().unwrap();
    let r = env.hufu(&["send", job, "   "]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    // Through stdin: a command line this long does not fit on Windows.
    let big = "x".repeat(70 * 1024);
    let r = env.with_stdin(&["send", job, "-"], &big);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("limit"), "{}", r.stderr);
}

#[test]
fn a_job_takes_a_bounded_number_of_messages() {
    let env = Env::new("talk-cap");
    let job = env.start(&["-a", "codex", "[[fake:hang]] wait"]);
    running(&env, &job);
    // Queued messages stay in the inbox while the turn runs, so each one counts.
    for i in 0..50 {
        send(&env, &[&job, "--queue", &format!("note {i}")]);
    }
    let r = env.hufu(&["send", &job, "--queue", "one too many"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("most messages"), "{}", r.stderr);
    env.hufu(&["cancel", &job]).expect(0);
}

#[test]
fn an_acp_agent_gets_messages_in_the_same_process() {
    let env = Env::new("talk-acp");
    let job = env.start(&["-a", "acp", "[[fake:work=40x250]] survey the code"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "skip the tests folder"]);
    assert!(sent["how"].as_str().unwrap().contains("within its current turn"), "{sent}");
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    assert!(r["final_message"].as_str().unwrap().contains("skip the tests folder"), "{r}");
    // One agent process served both turns: it was initialized once.
    let out = std::fs::read_to_string(env.job_file(&job, "raw/stdout.log")).unwrap();
    assert_eq!(out.matches("\"agentInfo\"").count(), 1, "{out}");
    let all = events(&env, &job);
    assert!(of_type(&all, "requester.message").iter().any(|e| e["via"] == "steer"), "{all:?}");
    // Usage adds up what each prompt's result reports; how full the context is (`usage_update`)
    // is not tokens spent, but its cost is the session's running total.
    let usage = &r["usage"];
    assert_eq!((usage["total_tokens"].as_u64(), usage["input_tokens"].as_u64()), (Some(3000), Some(2400)), "{r}");
    assert_eq!(
        (usage["cached_input_tokens"].as_u64(), usage["reasoning_tokens"].as_u64()),
        (Some(800), Some(100)),
        "{r}"
    );
    assert!((usage["cost_usd"].as_f64().unwrap() - 0.03).abs() < 1e-9, "{r}");

    // An interrupt cancels the prompt and prompts the session again, in the same process.
    let job = env.start(&["-a", "acp", "[[fake:hang]] wait for it"]);
    running(&env, &job);
    send(&env, &[&job, "--interrupt", "never mind, answer now"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    assert!(r["final_message"].as_str().unwrap().contains("answer now"), "{r}");
}

#[test]
fn claude_code_gets_messages_as_streamed_input_in_one_process() {
    let env = Env::new("talk-claude");
    let job = env.start(&["-a", "claude", "[[fake:work=40x250]] survey the code"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "[[fake:reply=changed course]] look at the docs instead"]);
    assert!(sent["how"].as_str().unwrap().contains("within its current turn"), "{sent}");
    let started = Instant::now();
    let r = result(&env, &job);
    assert_eq!(r["state"], "succeeded", "{r}");
    // Read when the tool call finished, within the same turn: no second turn, no new process.
    assert!(started.elapsed() < Duration::from_secs(8), "the message waited for the turn to end");
    assert_eq!((r["final_message"].as_str(), r["turns"].as_u64()), (Some("changed course"), Some(1)), "{r}");
    let out = std::fs::read_to_string(env.job_file(&job, "raw/stdout.log")).unwrap();
    assert_eq!(out.matches("\"subtype\":\"init\"").count(), 1, "{out}");
    let all = events(&env, &job);
    assert!(
        of_type(&all, "requester.message").iter().any(|e| e["status"] == "delivered" && e["via"] == "steer"),
        "{all:?}"
    );

    // An interrupt stops the turn like Esc, and the session goes on in the same process.
    let job = env.start(&["-a", "claude", "[[fake:hang]] wait for it"]);
    running(&env, &job);
    send(&env, &[&job, "--interrupt", "never mind, answer now"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    // Not resumed in a new process: the same one answered.
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("answer now") && !answer.contains("(resumed"), "{r}");
    let out = std::fs::read_to_string(env.job_file(&job, "raw/stdout.log")).unwrap();
    assert_eq!(out.matches("\"subtype\":\"init\"").count(), 2, "two turns: {out}");
    assert!(out.contains("error_during_execution"), "{out}");
    let all = events(&env, &job);
    assert!(of_type(&all, "requester.message").iter().any(|e| e["via"] == "interrupt"), "{all:?}");
    // Usage covers both turns; the cost is Claude Code's running total, not a sum.
    let usage = &r["usage"];
    assert_eq!(usage["input_tokens"], 70, "{r}");
    assert!((usage["cost_usd"].as_f64().unwrap() - 0.03).abs() < 1e-9, "{r}");

    // A queued message waits for the turn to end, then Claude Code answers it in the same process.
    let job = env.start(&["-a", "claude", "[[fake:work=6x300]] count to six"]);
    running(&env, &job);
    send(&env, &[&job, "--queue", "then count back"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("then count back") && !answer.contains("(resumed"), "{r}");
}

/// A message sent as pi's run ends starts the next run before pi reports the old one settled;
/// that late report must not end the job while the new run works.
#[test]
fn pi_keeps_the_job_open_for_a_message_that_starts_its_next_run() {
    let env = Env::new("talk-pi-late");
    let job = env.start(&["-a", "pi", "[[fake:late-settle=8000]] finish quickly"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "[[fake:work=8x300]] now the docs"]);
    assert!(sent["continued_as"].is_null(), "{sent}");
    // While that run works, a queued message still reaches the same job.
    std::thread::sleep(Duration::from_millis(600));
    let sent = send(&env, &[&job, "--queue", "[[fake:reply=all done]] wrap up"]);
    assert!(sent["continued_as"].is_null(), "the job closed its inbox while pi worked: {sent}");
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(3)), "{r}");
    assert_eq!(r["final_message"], "all done", "{r}");
    // All three turns ran in the one pi process.
    let out = std::fs::read_to_string(env.job_file(&job, "raw/stdout.log")).unwrap();
    assert_eq!(out.matches("\"hufu-prompt-1\"").count(), 1, "pi was started again: {out}");
    let all = events(&env, &job);
    let delivered = of_type(&all, "requester.message");
    assert!(delivered.iter().any(|e| e["status"] == "delivered" && e["via"] == "turn"), "{all:?}");
    assert!(delivered.iter().all(|e| e["status"] != "undelivered"), "{all:?}");
}

#[test]
fn pi_gets_messages_through_its_rpc_mode_in_one_process() {
    let env = Env::new("talk-pi");
    let job = env.start(&["-a", "pi", "[[fake:work=40x250]] survey the code"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "[[fake:reply=changed course]] look at the docs instead"]);
    assert!(sent["how"].as_str().unwrap().contains("within its current turn"), "{sent}");
    let started = Instant::now();
    let r = result(&env, &job);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert!(started.elapsed() < Duration::from_secs(8), "the message waited for the run to end");
    assert_eq!((r["final_message"].as_str(), r["turns"].as_u64()), (Some("changed course"), Some(1)), "{r}");
    let all = events(&env, &job);
    assert!(
        of_type(&all, "requester.message").iter().any(|e| e["status"] == "delivered" && e["via"] == "steer"),
        "{all:?}"
    );
    assert_eq!(r["session"]["id"], "fake-pi-session", "{r}");

    // An interrupt aborts the run, and the next prompt goes to the same process.
    let job = env.start(&["-a", "pi", "[[fake:hang]] wait for it"]);
    running(&env, &job);
    send(&env, &[&job, "--interrupt", "never mind, answer now"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("answer now") && !answer.contains("(resumed"), "{r}");
    let all = events(&env, &job);
    assert!(of_type(&all, "requester.message").iter().any(|e| e["via"] == "interrupt"), "{all:?}");
    assert!(of_type(&all, "error").is_empty(), "the abort is not an error: {all:?}");

    // A queued message waits until pi settles, then becomes its next prompt.
    let job = env.start(&["-a", "pi", "[[fake:work=6x300]] count to six"]);
    running(&env, &job);
    send(&env, &[&job, "--queue", "then count back"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("then count back") && !answer.contains("(resumed"), "{r}");
}

#[test]
fn codex_through_its_app_server_takes_messages_into_the_running_turn() {
    let env = Env::new("talk-codex-app");
    env.config(serde_json::json!({"profiles": {"codex-app": {"adapter": "codex-app", "command": crate::common::fake("codex")}}}));
    let job = env.start(&["-a", "codex-app", "-p", "workspace-write", "[[fake:work=40x250]] survey the code"]);
    running(&env, &job);
    let sent = send(&env, &[&job, "[[fake:reply=changed course]] look at the docs instead"]);
    assert!(sent["how"].as_str().unwrap().contains("within its current turn"), "{sent}");
    let started = Instant::now();
    let r = result(&env, &job);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert!(started.elapsed() < Duration::from_secs(8), "the message waited for the turn to end");
    assert_eq!((r["final_message"].as_str(), r["turns"].as_u64()), (Some("changed course"), Some(1)), "{r}");
    assert_eq!(r["session"]["id"], "thr_fake", "{r}");
    let all = events(&env, &job);
    assert!(
        of_type(&all, "requester.message").iter().any(|e| e["status"] == "delivered" && e["via"] == "steer"),
        "{all:?}"
    );
    let out = std::fs::read_to_string(env.job_file(&job, "raw/stdout.log")).unwrap();
    assert_eq!(out.matches("\"turn/started\"").count(), 1, "{out}");

    // An interrupt ends the turn; the next turn goes to the same thread and process.
    let job = env.start(&["-a", "codex-app", "[[fake:hang]] wait for it"]);
    running(&env, &job);
    send(&env, &[&job, "--interrupt", "never mind, answer now"]);
    let r = result(&env, &job);
    assert_eq!((r["state"].as_str(), r["turns"].as_u64()), (Some("succeeded"), Some(2)), "{r}");
    let answer = r["final_message"].as_str().unwrap();
    assert!(answer.contains("answer now") && !answer.contains("(resumed"), "{r}");
    assert!(of_type(&events(&env, &job), "requester.message").iter().any(|e| e["via"] == "interrupt"));

    // Below full-access an approval request is declined and reported as a denied action.
    let (_, r) = env.run(&["-a", "codex-app", "-p", "workspace-write", "[[fake:deny]] run the tests"]);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert_eq!(r["denied_actions"].as_array().map(Vec::len), Some(1), "{r}");
    // Usage is the thread's running total.
    assert_eq!(r["usage"]["input_tokens"], 120, "{r}");

    // The server reports a subagent's thread too; its end is not the end of the job's own turn.
    let (_, r) = env.run(&["-a", "codex-app", "[[fake:subagent]] survey the code"]);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert!(r["final_message"].as_str().unwrap().starts_with("fake codex ok"), "{r}");
    assert_eq!(r["usage"]["input_tokens"], 120, "{r}");

    // A request for more than the sandbox allows gets nothing below full-access and counts as
    // a denied action; an MCP server's form is declined, since nobody is there to fill it in.
    let (_, r) = env.run(&["-a", "codex-app", "-p", "workspace-write", "[[fake:ask]] fix /etc/hosts"]);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert_eq!(r["final_message"], "permissions={} elicitation=\"decline\"", "{r}");
    let denied = r["denied_actions"].as_array().unwrap();
    assert_eq!(denied.len(), 1, "{r}");
    assert_eq!((denied[0]["tool"].as_str(), denied[0]["kind"].as_str()), (Some("permissions"), Some("other")), "{r}");
    let (_, r) = env.run(&["-a", "codex-app", "-p", "full-access", "[[fake:ask]] fix /etc/hosts"]);
    assert_eq!(r["state"], "succeeded", "{r}");
    assert!(r["final_message"].as_str().unwrap().contains("/etc"), "{r}");
    assert_eq!(r["denied_actions"].as_array().map(Vec::len), Some(0), "{r}");
}
