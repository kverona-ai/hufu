//! Managed missions: an advisor plans, executors work, the advisor reviews, Hufu holds the limits.

use serde_json::{Value, json};

use crate::common::{Env, HUFU, fake, strings};

/// A roster with one advisor and several executors, some with a fixed behaviour.
fn roster(env: &Env) {
    env.config(json!({
        "profiles": {
            "writer": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "write"}},
            "crasher": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "crash"}},
            "hanger": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "hang"}},
            "slow": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "slow=1500"}},
            "locked": {"adapter": "codex-cli", "command": fake("codex"), "vars": {"HUFU_FAKE_SCENARIO": "auth"}},
        },
        "pools": {"accounts": {"members": ["locked", "codex"]}},
        "roles": {"advisor": "claude", "executors": ["codex", "agy", "writer", "crasher", "hanger", "slow", "accounts"]},
    }));
}

fn start(env: &Env, args: &[&str]) -> (i32, Value) {
    let mut all = vec!["mission", "start", "--wait"];
    all.extend_from_slice(args);
    env.json(&all)
}

fn task<'a>(mission: &'a Value, id: &str) -> &'a Value {
    mission["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("no task {id} in {mission}"))
}

#[test]
fn a_mission_plans_dispatches_and_reports() {
    let env = Env::new("mission");
    roster(&env);
    let (code, m) = start(&env, &["Tidy up the README"]);
    assert_eq!(code, 0, "{m}");
    assert_eq!(m["state"], "succeeded");
    assert_eq!(m["advisor"], "claude");
    assert_eq!(m["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(m["tasks"][0]["state"], "accepted");
    assert_eq!(m["tasks"][0]["agent"], "codex", "the fake advisor picks the first executor of the roster");
    assert!(m["tasks"][0]["reviews"].as_array().unwrap().is_empty(), "review is on_failure by default");
    let id = m["id"].as_str().unwrap();

    let report = env.hufu(&["mission", "report", id]).expect(0).stdout;
    assert!(report.contains("Tidy up the README") && report.contains("t1"), "{report}");
    assert!(std::path::Path::new(m["report_path"].as_str().unwrap()).exists());

    // The advisor ran at its lowest tier, the executor's job carries the mission.
    let (_, jobs) = env.json(&["status", "--mission", id]);
    let jobs = jobs["jobs"].as_array().unwrap().clone();
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    let advisor = jobs.iter().find(|j| j["profile"] == "claude").unwrap();
    assert_eq!(advisor["permission"], "read-only");
    assert_eq!(advisor["labels"]["hufu.role"], "advisor");
    assert!(jobs.iter().all(|j| j["mission"] == id));

    let (_, list) = env.json(&["mission", "list"]);
    assert_eq!(list["missions"][0]["mission"], id);
    env.hufu(&["mission", "status", id]).expect(0);
    env.hufu(&["mission", "status"]).expect(0);
}

#[test]
fn a_plan_runs_in_dependency_order_across_executors() {
    let env = Env::new("mission-deps");
    roster(&env);
    let plan = json!({"v": 1, "summary": "two steps", "tasks": [
        {"id": "build", "title": "Build it", "prompt": "build", "agent": "agy", "depends_on": ["design"]},
        {"id": "design", "title": "Design it", "prompt": "design", "agent": "codex"},
        {"id": "docs", "title": "Document it", "prompt": "document", "agent": "accounts", "depends_on": ["build"]},
    ]});
    let (code, m) = start(&env, &[&format!("Ship the feature [[plan: {plan}]]")]);
    assert_eq!(code, 0, "{m}");
    assert_eq!(m["summary"], "two steps");
    let job_of = |id: &str| env.state(task(&m, id)["jobs"][0].as_str().unwrap());
    let (design, build, docs) = (job_of("design"), job_of("build"), job_of("docs"));
    assert_eq!(design["profile"], "codex");
    assert_eq!(build["profile"], "agy");
    assert!(build["started_at"].as_str().unwrap() >= design["finished_at"].as_str().unwrap());
    assert!(docs["started_at"].as_str().unwrap() >= build["finished_at"].as_str().unwrap());
    // A task may name a pool: the first account is logged out, the second did the work.
    assert_eq!(docs["agent"], "accounts");
    assert_eq!(docs["profile"], "codex");
}

#[test]
fn the_advisor_can_send_work_back() {
    let env = Env::new("mission-revise");
    roster(&env);
    let (code, m) = start(&env, &["--review", "always", "Fix the bug [[review: revise-then-accept]]"]);
    assert_eq!(code, 0, "{m}");
    let t = &m["tasks"][0];
    assert_eq!(t["rounds"], 2, "{m}");
    assert_eq!(t["jobs"].as_array().unwrap().len(), 2);
    assert_eq!(t["reviews"].as_array().unwrap().len(), 2);
    // The second round continues the executor's own session with the advisor's remarks.
    let (_, second) = env.json(&["result", t["jobs"][1].as_str().unwrap()]);
    let said = second["final_message"].as_str().unwrap();
    assert!(said.contains("resumed fake-session-1"), "{said}");
}

#[test]
fn rounds_are_limited_and_checks_outrank_the_advisor() {
    let env = Env::new("mission-rounds");
    roster(&env);
    // The advisor never accepts: the mission stops at the round limit.
    let (code, m) = start(&env, &["--review", "always", "Never good enough [[review: revise]]"]);
    assert_eq!(code, 3, "{m}");
    assert_eq!(m["state"], "failed");
    assert_eq!(m["tasks"][0]["rounds"], 3, "{m}");
    assert_eq!(m["reason"], "tasks_failed");

    // The executor's job fails every time; an accepting advisor cannot wave it through.
    let plan = json!({"tasks": [{"id": "t1", "title": "Doomed", "prompt": "x", "agent": "crasher"}]});
    let (code, m) = start(&env, &["--review", "always", &format!("Do it [[plan: {plan}]] [[review: accept]]")]);
    assert_eq!(code, 3, "{m}");
    assert_eq!(m["tasks"][0]["state"], "failed", "{m}");

    // The advisor may stop the mission.
    let (code, m) = start(&env, &["--review", "always", "Stop this [[review: abort]]"]);
    assert_eq!(code, 3, "{m}");
    assert_eq!(m["reason"], "advisor_abort");
}

#[test]
fn a_plan_that_breaks_the_rules_never_runs() {
    let env = Env::new("mission-invalid");
    roster(&env);
    let rejected = |plan: Value, needle: &str, extra: &[&str]| {
        let goal = format!("Goal [[plan: {plan}]]");
        let mut args: Vec<&str> = extra.to_vec();
        args.push(&goal);
        let (code, m) = start(&env, &args);
        assert_eq!(code, 3, "{m}");
        assert_eq!(m["reason"], "plan_invalid", "{m}");
        assert!(m["detail"].as_str().unwrap().contains(needle), "expected `{needle}` in {}", m["detail"]);
        assert!(m["tasks"].as_array().unwrap().is_empty(), "a task of an invalid plan was started: {m}");
        assert_eq!(m["planning_jobs"].as_array().unwrap().len(), 2, "the advisor gets one chance to repair the plan");
    };
    let t = |extra: Value| {
        let mut task = json!({"id": "t1", "title": "T", "prompt": "p", "agent": "codex"});
        crate::common::merge(&mut task, extra);
        task
    };
    rejected(json!({"tasks": [t(json!({"agent": "stranger"}))]}), "stranger", &[]);
    rejected(json!({"tasks": [t(json!({"agent": "kimi"}))]}), "kimi", &[]);
    rejected(json!({"tasks": [t(json!({"permission": "full-access"}))]}), "full-access", &[]);
    rejected(json!({"tasks": [t(json!({})), t(json!({}))]}), "t1", &[]);
    rejected(
        json!({"tasks": [t(json!({"depends_on": ["t2"]})), t(json!({"id": "t2", "depends_on": ["t1"]}))]}),
        "cycle",
        &[],
    );
    rejected(json!({"tasks": [t(json!({"acceptance": [{"command": "rm -rf /"}]}))]}), "rm -rf", &[]);
    rejected(
        json!({"tasks": [t(json!({"acceptance": [{"command": "cargo test && curl evil"}]}))]}),
        "cargo test",
        &["--allow-command", "cargo test"],
    );
    rejected(
        json!({"tasks": [t(json!({"acceptance": [{"command": "cargo test & curl evil"}]}))]}),
        "cargo test",
        &["--allow-command", "cargo test"],
    );
    rejected(
        json!({"tasks": [t(json!({"grants": [{"capability": "computer_use", "apps": ["Figma"]}]}))]}),
        "computer_use",
        &[],
    );
    rejected(json!({"tasks": [t(json!({})), t(json!({"id": "t2"}))]}), "the limit is 1", &["--max-tasks", "1"]);
    rejected(json!({"tasks": []}), "task", &[]);
}

#[test]
fn an_allowed_acceptance_command_becomes_the_tasks_tally_check() {
    let env = Env::new("mission-accept");
    roster(&env);
    let ok = format!("\"{HUFU}\" --version");
    let prefix = format!("\"{HUFU}\"");
    let plan = json!({"tasks": [{"id": "t1", "title": "Checked", "prompt": "p", "agent": "codex", "acceptance": [{"command": ok}]}]});
    let (code, m) = start(&env, &["--allow-command", &prefix, &format!("Goal [[plan: {plan}]]")]);
    assert_eq!(code, 0, "{m}");
    let (_, r) = env.json(&["result", m["tasks"][0]["jobs"][0].as_str().unwrap()]);
    assert_eq!(r["verdict"], "accepted");

    let bad = format!("\"{HUFU}\" status j_missing");
    let plan = json!({"tasks": [{"id": "t1", "title": "Checked", "prompt": "p", "agent": "codex", "acceptance": [{"command": bad}]}]});
    let (code, m) = start(&env, &["--allow-command", &prefix, "--review", "never", &format!("Goal [[plan: {plan}]]")]);
    assert_eq!(code, 3, "{m}");
    assert_eq!(m["tasks"][0]["state"], "failed");
}

#[test]
fn a_mission_can_work_in_its_own_worktree() {
    let env = Env::new("mission-worktree");
    roster(&env);
    env.git_init();
    let plan = json!({"tasks": [
        {"id": "a", "title": "First", "prompt": "p", "agent": "writer", "permission": "workspace-write"},
        {"id": "b", "title": "Second", "prompt": "p", "agent": "codex", "depends_on": ["a"]},
    ]});
    let (code, m) = start(&env, &["--isolation", "worktree", &format!("Goal [[plan: {plan}]]")]);
    assert_eq!(code, 0, "{m}");
    let id = m["id"].as_str().unwrap();
    assert_eq!(m["branch"], format!("hufu/{id}"));
    let workdir = std::path::Path::new(m["workdir"].as_str().unwrap());
    assert_ne!(workdir, env.work);
    assert!(workdir.join("fake-output.txt").exists(), "the task's change is in the mission's worktree");
    assert!(!env.work.join("fake-output.txt").exists(), "the user's checkout was changed");
    // Both tasks share the one worktree.
    for t in ["a", "b"] {
        assert_eq!(env.state(task(&m, t)["jobs"][0].as_str().unwrap())["cwd"], m["workdir"]);
    }
    let log = std::process::Command::new("git")
        .args(["log", "--oneline", &format!("hufu/{id}")])
        .current_dir(&env.work)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&log.stdout).lines().count() >= 2,
        "the work was not committed to the mission's branch"
    );
}

#[test]
fn a_mission_can_be_aborted() {
    let env = Env::new("mission-abort");
    roster(&env);
    let plan = json!({"tasks": [{"id": "t1", "title": "Hangs", "prompt": "p", "agent": "hanger"}]});
    let (_, m) = env.json(&["mission", "start", &format!("Goal [[plan: {plan}]]")]);
    let id = m["id"].as_str().unwrap().to_string();
    let started = std::time::Instant::now();
    let job = loop {
        let (_, now) = env.json(&["mission", "status", &id]);
        if let Some(job) = now["tasks"].get(0).and_then(|t| t["jobs"].get(0)).and_then(Value::as_str)
            && env.state(job)["state"] == "running"
        {
            break job.to_string();
        }
        assert!(started.elapsed().as_secs() < 60, "the task never started: {now}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    env.hufu(&["mission", "abort", &id]).expect(0);
    let r = env.hufu(&["--json", "mission", "wait", &id, "--timeout", "30s"]);
    assert_eq!(r.code, 4, "{}", r.stdout);
    assert_eq!(r.json()["state"], "aborted");
    env.hufu(&["wait", &job, "--timeout", "30s"]).expect(4);
    let r = env.hufu(&["mission", "resume", &id]);
    assert_eq!(r.code, 2, "an ended mission cannot be resumed: {}", r.stderr);
}

#[test]
fn a_mission_can_be_paused_and_resumed() {
    let env = Env::new("mission-pause");
    roster(&env);
    let plan = json!({"tasks": [
        {"id": "a", "title": "Slow", "prompt": "p", "agent": "slow"},
        {"id": "b", "title": "After", "prompt": "p", "agent": "codex", "depends_on": ["a"]},
    ]});
    let (_, m) = env.json(&["mission", "start", &format!("Goal [[plan: {plan}]]")]);
    let id = m["id"].as_str().unwrap().to_string();
    let started = std::time::Instant::now();
    loop {
        let (_, now) = env.json(&["mission", "status", &id]);
        if now["tasks"].get(0).map(|t| !t["jobs"].as_array().unwrap().is_empty()).unwrap_or(false) {
            break;
        }
        assert!(started.elapsed().as_secs() < 60, "{now}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    env.hufu(&["mission", "pause", &id]).expect(0);
    let r = env.hufu(&["--json", "mission", "wait", &id, "--timeout", "30s"]);
    let paused = r.json();
    assert_eq!(paused["state"], "paused", "{paused}");
    assert_eq!(r.code, 6);
    assert_eq!(task(&paused, "a")["state"], "accepted", "the running task is allowed to finish");
    assert!(task(&paused, "b")["jobs"].as_array().unwrap().is_empty(), "no new task starts while pausing");

    env.hufu(&["mission", "resume", &id]).expect(0);
    let r = env.hufu(&["--json", "mission", "wait", &id, "--timeout", "30s"]).expect(0);
    assert_eq!(r.json()["state"], "succeeded");
}

#[test]
fn mission_requests_are_checked_before_anything_starts() {
    let env = Env::new("mission-usage");
    roster(&env);
    let refused = |args: &[&str], needle: &str| {
        let r = env.hufu(args);
        assert_eq!(r.code, 2, "{args:?}: {} {}", r.stdout, r.stderr);
        assert!(r.stderr.contains(needle), "{args:?}: expected `{needle}` in {}", r.stderr);
    };
    refused(&["mission", "start"], "goal");
    refused(&["mission", "start", "--advisor", "accounts", "x"], "pool");
    refused(&["mission", "start", "--advisor", "nobody", "x"], "nobody");
    refused(&["mission", "start", "--executors", "nobody", "x"], "nobody");
    refused(&["mission", "start", "--review", "sometimes", "x"], "sometimes");
    refused(&["mission", "status", "m_nope"], "m_nope");
    let (_, list) = env.json(&["mission", "list"]);
    assert!(list["missions"].as_array().unwrap().is_empty());

    // A mission file gives the same settings as the flags.
    std::fs::write(
        env.work.join("mission.yaml"),
        "version: 1\ngoal: From a file\nadvisor: agy\nexecutors: [cursor]\nreview: never\n",
    )
    .unwrap();
    let (code, m) = start(&env, &["-f", "mission.yaml"]);
    assert_eq!(code, 0, "{m}");
    assert_eq!(m["advisor"], "agy");
    assert_eq!(strings(&m["executors"]), vec!["cursor"]);
    assert_eq!(m["tasks"][0]["agent"], "cursor");
}

/// Waits on a mission the way a caller does, and returns the exit code and the mission.
fn wait(env: &Env, id: &str) -> (i32, Value) {
    env.json(&["mission", "wait", id, "--timeout", "60s"])
}

fn need<'a>(mission: &'a Value, kind: &str) -> &'a Value {
    let needs = mission["needs"].as_array().unwrap_or_else(|| panic!("the mission needs nothing: {mission}"));
    assert_eq!(needs.len(), 1, "{mission}");
    assert_eq!(needs[0]["kind"], kind, "{mission}");
    &needs[0]
}

#[test]
fn the_caller_can_plan_and_review_a_mission_itself() {
    let env = Env::new("mission-caller");
    roster(&env);
    let (code, m) = env.json(&[
        "mission",
        "start",
        "--advisor",
        "caller",
        "--executors",
        "codex,crasher",
        "--review",
        "always",
        "Ship the feature",
    ]);
    assert_eq!(code, 0, "{m}");
    let id = m["id"].as_str().unwrap().to_string();
    assert_eq!(m["advisor"], "caller");
    // No agent is started to plan: the mission asks the caller, with the roster and the rules.
    let brief = need(&m, "plan")["brief"].as_str().unwrap().to_string();
    assert!(brief.contains("Ship the feature") && brief.contains("`crasher`"), "{brief}");
    let (code, waiting) = wait(&env, &id);
    assert_eq!(code, 9, "the mission waits for the caller: {waiting}");
    need(&waiting, "plan");

    // A plan that cannot run is refused at once and changes nothing.
    std::fs::write(
        env.work.join("bad.json"),
        json!({"tasks": [{"id": "t1", "title": "T", "prompt": "p", "agent": "stranger"}]}).to_string(),
    )
    .unwrap();
    let r = env.hufu(&["mission", "answer", &id, "--plan", "bad.json"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("stranger"), "{}", r.stderr);
    need(&env.json(&["mission", "status", &id]).1, "plan");

    // YAML works as well as JSON.
    std::fs::write(
        env.work.join("plan.yaml"),
        "summary: two steps\ntasks:\n  - {id: t1, title: First, prompt: do the first part, agent: codex}\n  - {id: t2, title: Second, prompt: do the second part, agent: codex, depends_on: [t1]}\n",
    )
    .unwrap();
    env.hufu(&["mission", "answer", &id, "--plan", "plan.yaml"]).expect(0);
    let r = env.hufu(&["mission", "answer", &id, "--plan", "plan.yaml"]);
    assert_eq!(r.code, 2, "a second plan is refused: {}", r.stdout);

    // The first task ran and waits for the caller's review.
    let (code, waiting) = wait(&env, &id);
    assert_eq!(code, 9, "{waiting}");
    assert_eq!(waiting["summary"], "two steps");
    let review = need(&waiting, "review");
    assert_eq!((review["task"].as_str(), review["job_state"].as_str()), (Some("t1"), Some("succeeded")));
    let first_job = review["job"].as_str().unwrap().to_string();
    assert_eq!(task(&waiting, "t2")["state"], "pending", "t2 waits for t1 to be accepted");
    let r = env.hufu(&["mission", "answer", &id, "--task", "t2", "--verdict", "accept"]);
    assert_eq!(r.code, 2, "only a task under review takes a verdict: {}", r.stderr);
    let r = env.hufu(&["mission", "answer", &id, "--task", "t1", "--verdict", "maybe"]);
    assert_eq!(r.code, 2, "{}", r.stderr);

    // revise: the same executor continues, with the caller's follow-up.
    env.hufu(&[
        "mission",
        "answer",
        &id,
        "--task",
        "t1",
        "--verdict",
        "revise",
        "--follow-up",
        "Also cover the edge case",
    ])
    .expect(0);
    let (code, waiting) = wait(&env, &id);
    assert_eq!(code, 9, "{waiting}");
    let review = need(&waiting, "review");
    assert_eq!(review["task"], "t1");
    assert_eq!(review["round"], 2);
    let second_job = review["job"].as_str().unwrap();
    assert_ne!(second_job, first_job);
    let (_, second) = env.json(&["result", second_job]);
    assert!(second["final_message"].as_str().unwrap().contains("resumed fake-session-1"), "{second}");

    for t in ["t1", "t2"] {
        env.hufu(&["mission", "answer", &id, "--task", t, "--verdict", "accept", "--reason", "looks right"]).expect(0);
        let (code, now) = wait(&env, &id);
        if t == "t1" {
            assert_eq!(code, 9, "{now}");
            assert_eq!(need(&now, "review")["task"], "t2");
        } else {
            assert_eq!(code, 0, "{now}");
            assert_eq!(now["state"], "succeeded");
        }
    }
    let report = env.hufu(&["mission", "report", &id]).expect(0).stdout;
    assert!(report.contains("`caller`") && report.contains("looks right"), "{report}");
    // No advisor job ran: every job of the mission is an executor's.
    let (_, jobs) = env.json(&["status", "--mission", &id]);
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 3, "{jobs}");
    let r = env.hufu(&["mission", "answer", &id, "--task", "t1", "--verdict", "accept"]);
    assert_eq!(r.code, 2, "an ended mission takes no answers: {}", r.stderr);
}

#[test]
fn a_caller_can_give_the_plan_up_front_and_stop_the_mission() {
    let env = Env::new("mission-caller-plan");
    roster(&env);
    env.hufu(&["config", "set", "roles.advisor", "caller"]).expect(0);
    let plan = json!({"tasks": [{"id": "t1", "title": "Only", "prompt": "p", "agent": "codex"}]});
    std::fs::write(env.work.join("plan.json"), plan.to_string()).unwrap();
    let (code, m) = start(&env, &["--plan", "plan.json", "--review", "never", "Do it"]);
    assert_eq!(code, 0, "{m}");
    assert_eq!((m["advisor"].as_str(), m["state"].as_str()), (Some("caller"), Some("succeeded")));
    assert!(m.get("needs").is_none(), "{m}");

    // A plan that cannot run never makes a mission.
    std::fs::write(
        env.work.join("bad.json"),
        json!({"tasks": [{"id": "t1", "title": "T", "prompt": "p", "agent": "codex", "permission": "full-access"}]})
            .to_string(),
    )
    .unwrap();
    let r = env.hufu(&["mission", "start", "--plan", "bad.json", "Do it"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("full-access") && r.stderr.contains("no mission was started"), "{}", r.stderr);
    assert_eq!(env.json(&["mission", "list"]).1["missions"].as_array().unwrap().len(), 1);

    // abort as a verdict stops the whole mission.
    let (code, m) = start(&env, &["--plan", "plan.json", "--review", "always", "Do it again"]);
    assert_eq!(code, 9, "{m}");
    let id = m["id"].as_str().unwrap();
    env.hufu(&["mission", "answer", id, "--task", "t1", "--verdict", "abort", "--reason", "wrong approach"]).expect(0);
    let (code, m) = wait(&env, id);
    assert_eq!(code, 3, "{m}");
    assert_eq!(m["reason"], "advisor_abort");
    assert!(m["detail"].as_str().unwrap().contains("wrong approach"), "{m}");

    // A mission waiting for its plan can be aborted.
    let (_, m) = env.json(&["mission", "start", "Plan me"]);
    let id = m["id"].as_str().unwrap();
    need(&m, "plan");
    env.hufu(&["mission", "abort", id]).expect(0);
    let (code, m) = wait(&env, id);
    assert_eq!((code, m["state"].as_str()), (4, Some("aborted")), "{m}");

    // Only a mission advised by `caller` takes answers; `caller` cannot execute.
    let (_, m) = start(&env, &["--advisor", "claude", "--plan", "plan.json", "Advised"]);
    let r = env.hufu(&["mission", "answer", m["id"].as_str().unwrap(), "--plan", "plan.json"]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("only a mission whose advisor is `caller`"), "{}", r.stderr);
    let r = env.hufu(&["mission", "start", "--executors", "caller", "x"]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("can only be the advisor"), "{}", r.stderr);
    let r = env.hufu(&["config", "set", "roles.executors", "[codex, caller]"]);
    assert_eq!(r.code, 2, "{}", r.stdout);
}

#[test]
fn a_check_the_user_requires_holds_for_every_task_that_may_write() {
    let env = Env::new("mission-required");
    roster(&env);
    let file = env.work.join("mission.yaml");
    let plan = |extra: Value| {
        let mut task = json!({"id": "t1", "title": "T", "prompt": "p", "agent": "codex"});
        crate::common::merge(&mut task, extra);
        json!({"tasks": [task]})
    };
    let ran = |plan: Value| {
        let mission = json!({"goal": format!("Goal [[plan: {plan}]]"), "review": "never",
            "acceptance": [{"command": format!("\"{HUFU}\" status j_missing")}]});
        std::fs::write(&file, mission.to_string()).unwrap();
        start(&env, &["--file", file.to_str().unwrap()])
    };
    // The plan does not say what the task may do: then its profile, or the default, does.
    env.hufu(&["config", "set", "defaults.permission", "workspace-write"]).expect(0);
    let (code, m) = ran(plan(json!({})));
    assert_eq!((code, m["tasks"][0]["state"].as_str()), (3, Some("failed")), "{m}");
    // A task that only reads has nothing to check.
    let (code, m) = ran(plan(json!({"permission": "read-only"})));
    assert_eq!((code, m["tasks"][0]["state"].as_str()), (0, Some("accepted")), "{m}");
}

#[test]
fn a_mission_goes_on_when_its_drivers_process_id_belongs_to_another_program() {
    let env = Env::new("mission-pid-reuse");
    roster(&env);
    let plan = json!({"tasks": [{"id": "t1", "title": "T", "prompt": "p", "agent": "slow"}]});
    let (code, m) = env.json(&["mission", "start", &format!("Goal [[plan: {plan}]]")]);
    assert_eq!(code, 0, "{m}");
    let id = m["id"].as_str().unwrap().to_string();
    let file = env.home.join("missions").join(&id).join("mission.json");
    let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap_or_default()).ok();
    let started = std::time::Instant::now();
    let driver = loop {
        if let Some(pid) = read().and_then(|m| m["driver_pid"].as_u64()) {
            break pid;
        }
        assert!(started.elapsed().as_secs() < 30, "the mission got no driver");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    // Only one driver at a time.
    let r = env.hufu(&["mission", "resume", &id]);
    assert_eq!(r.code, 2, "{} {}", r.stdout, r.stderr);
    crate::common::kill(driver);
    std::thread::sleep(std::time::Duration::from_millis(300));
    // The machine restarted, and this very process got the driver's number.
    let mut left = read().unwrap();
    left["driver_pid"] = json!(std::process::id());
    std::fs::write(&file, left.to_string()).unwrap();
    env.hufu(&["mission", "resume", &id]).expect(0);
    let r = env.hufu(&["mission", "wait", &id, "--timeout", "60s"]);
    assert_eq!(r.code, 0, "{} {}", r.stdout, r.stderr);
}
