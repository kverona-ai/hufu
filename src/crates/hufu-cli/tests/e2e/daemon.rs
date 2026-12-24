//! Queueing with and without the daemon.

use serde_json::{Value, json};

use crate::common::{Env, kill, kill_job};

/// Stops the daemon when the test ends, however it ends.
struct Daemon<'a>(&'a Env);

impl Drop for Daemon<'_> {
    fn drop(&mut self) {
        let _ = self.0.hufu(&["daemon", "stop"]);
    }
}

fn state_file(env: &Env, job: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(env.job_file(job, "state.json")).unwrap_or_default())
        .unwrap_or(Value::Null)
}

#[test]
fn the_limit_on_concurrent_jobs_holds_without_a_daemon() {
    let env = Env::new("slots");
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    let first = env.start(&["-a", "codex", "[[fake:slow=1500]]"]);
    env.until(&first, "running", |s| s["state"] == "running");
    let second = env.start(&["-a", "agy", "second"]);
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(env.state(&second)["state"], "queued", "the second job must wait for a free slot");
    env.hufu(&["wait", &first, &second, "--timeout", "60s"]).expect(0);
    let (a, b) = (env.state(&first), env.state(&second));
    assert!(b["started_at"].as_str().unwrap() >= a["finished_at"].as_str().unwrap(), "{a} {b}");

    // A per-profile limit: two accounts may run side by side, one profile may not run twice.
    env.config(json!({"limits": {"max_concurrent_jobs": 4, "per_profile": {"codex": 1}}}));
    let one = env.start(&["-a", "codex", "[[fake:slow=4000]]"]);
    env.until(&one, "running", |s| s["state"] == "running");
    let two = env.start(&["-a", "codex", "again"]);
    let other = env.start(&["-a", "agy", "elsewhere"]);
    env.hufu(&["wait", &one, &two, &other, "--timeout", "60s"]).expect(0);
    // Compared by their own times, not by when this test gets to look.
    let (a, b, c) = (env.state(&one), env.state(&two), env.state(&other));
    let time = |s: &Value, key: &str| s[key].as_str().unwrap().to_string();
    assert!(time(&c, "started_at") < time(&a, "finished_at"), "another profile is not held back: {a} {c}");
    assert!(time(&b, "started_at") >= time(&a, "finished_at"), "one profile does not run twice: {a} {b}");

    // A queued job can be cancelled before it ever starts.
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    let busy = env.start(&["-a", "codex", "[[fake:hang]]"]);
    env.until(&busy, "running", |s| s["state"] == "running");
    let waiting = env.start(&["-a", "codex", "never starts"]);
    env.hufu(&["cancel", &waiting]).expect(0);
    env.hufu(&["wait", &waiting, "--timeout", "30s"]).expect(4);
    assert!(env.state(&waiting)["started_at"].is_null());
    env.hufu(&["cancel", &busy]).expect(0);
    env.hufu(&["wait", &busy, "--timeout", "30s"]).expect(4);
}

#[test]
fn jobs_start_in_the_order_they_were_submitted_without_a_daemon() {
    let env = Env::new("fifo");
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    let first = env.start(&["-a", "codex", "[[fake:slow=2500]]"]);
    env.until(&first, "running", |s| s["state"] == "running");
    let queued: Vec<String> = (0..4)
        .map(|i| {
            let job = env.start(&["-a", "codex", &format!("[[fake:slow=100]] {i}")]);
            // In the queue before the next one is submitted, and it says what it waits for.
            let ahead = if i == 0 { ")".to_string() } else { format!(", {i} job(s) ahead)") };
            let wanted = format!("waiting for a free slot (limits.max_concurrent_jobs is 1{ahead}");
            env.until(&job, &wanted, |s| s["last_activity"].as_str() == Some(wanted.as_str()));
            job
        })
        .collect();
    let mut wait = vec!["wait", "--timeout", "60s"];
    wait.extend(queued.iter().map(String::as_str));
    env.hufu(&wait).expect(0);
    let starts: Vec<String> =
        queued.iter().map(|id| env.state(id)["started_at"].as_str().unwrap().to_string()).collect();
    assert!(starts.is_sorted(), "{starts:?}");
    let left: Vec<_> =
        std::fs::read_dir(env.home.join("run").join("slots")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(left.iter().all(|n| !n.to_string_lossy().ends_with(".wait")), "{left:?}");
}

#[test]
fn the_daemon_starts_queued_jobs_in_order() {
    let env = Env::new("daemon");
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    assert_eq!(env.json(&["daemon", "status"]).1["running"], false);
    let _guard = Daemon(&env);
    let (code, started) = env.json(&["daemon", "start"]);
    assert_eq!(code, 0, "{started}");
    let pid = started["daemon"]["pid"].as_u64().expect("a pid");
    assert_eq!(env.json(&["daemon", "start"]).1["daemon"]["pid"], pid, "starting twice keeps the one daemon");
    assert_eq!(env.json(&["daemon", "status"]).1["running"], true);
    let r = env.hufu(&["daemon", "run"]);
    assert_eq!(r.code, 2, "a second daemon must refuse to run: {}", r.stderr);

    let submitted = env.hufu(&["--json", "run", "-a", "codex", "[[fake:slow=1200]]"]).expect(0).json();
    assert_eq!(submitted["queue"], "daemon", "{submitted}");
    let ids: Vec<String> = std::iter::once(submitted["job"].as_str().unwrap().to_string())
        .chain((0..3).map(|i| env.start(&["-a", "codex", &format!("job {i}")])))
        .collect();
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut wait = vec!["wait", "--timeout", "60s"];
    wait.extend(&refs);
    env.hufu(&wait).expect(0);
    let starts: Vec<String> = ids.iter().map(|id| env.state(id)["started_at"].as_str().unwrap().to_string()).collect();
    let mut sorted = starts.clone();
    sorted.sort();
    assert_eq!(starts, sorted, "jobs must start in the order they were submitted");

    // Stopping the daemon leaves running jobs alone, and later jobs start themselves again.
    let long = env.start(&["-a", "codex", "[[fake:slow=1500]]"]);
    env.until(&long, "running", |s| s["state"] == "running");
    let (_, stopped) = env.json(&["daemon", "stop"]);
    assert_eq!(stopped["stopped"], true);
    assert_eq!(env.json(&["daemon", "status"]).1["running"], false);
    assert_eq!(env.json(&["daemon", "stop"]).1["stopped"], false);
    env.hufu(&["wait", &long, "--timeout", "60s"]).expect(0);
    let (code, r) = env.run(&["-a", "codex", "after the daemon"]);
    assert_eq!((code, r["state"].as_str()), (0, Some("succeeded")));
}

#[test]
fn a_job_left_for_a_daemon_that_is_gone_still_runs() {
    let env = Env::new("daemon-gone");
    let _guard = Daemon(&env);
    let (_, started) = env.json(&["daemon", "start"]);
    let pid = started["daemon"]["pid"].as_u64().unwrap();
    // The daemon dies without cleaning up, between the submission and the start.
    kill(pid);
    let job = env.start(&["-a", "codex", "orphaned in the queue"]);
    env.hufu(&["wait", &job, "--timeout", "60s"]).expect(0);
    assert_eq!(env.state(&job)["state"], "succeeded");
}

#[test]
fn following_a_job_starts_it_when_the_daemon_goes_away_meanwhile() {
    let env = Env::new("daemon-gone-follow");
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    let _guard = Daemon(&env);
    let (_, started) = env.json(&["daemon", "start"]);
    let busy = env.start(&["-a", "codex", "[[fake:slow=4000]]"]);
    env.until(&busy, "running", |s| s["state"] == "running");
    std::thread::scope(|scope| {
        let follower =
            scope.spawn(|| env.hufu(&["run", "-a", "codex", "--wait", "--follow", "--wait-timeout", "60s", "next"]));
        // Followed, and still in the daemon's queue, when the daemon dies.
        env.until(&busy, "a second job", |_| std::fs::read_dir(env.home.join("jobs")).unwrap().count() == 2);
        std::thread::sleep(std::time::Duration::from_millis(500));
        kill(started["daemon"]["pid"].as_u64().unwrap());
        follower.join().unwrap().expect(0);
    });
}

#[test]
fn the_daemon_restarts_a_lost_job_that_may_be_retried() {
    let env = Env::new("daemon-lost");
    let _guard = Daemon(&env);
    env.hufu(&["daemon", "start"]).expect(0);
    let job = env.start(&["-a", "codex", "--retry", "2", "[[fake:hang]]"]);
    let before = env.until_agent_runs(&job);
    let (runner, agent) = (before["runner_pid"].as_u64().unwrap(), before["agent_pid"].as_u64().unwrap());
    kill_job(runner, agent);
    let started = std::time::Instant::now();
    loop {
        let _ = env.state(&job); // reading the state is what notices the dead runner
        let now = state_file(&env, &job);
        if now["state"] == "running"
            && now["runner_pid"].as_u64().map(|p| p != runner).unwrap_or(false)
            && now["agent_pid"].is_u64()
        {
            break;
        }
        assert!(started.elapsed().as_secs() < 60, "the job was not restarted: {now}");
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    env.hufu(&["cancel", &job]).expect(0);
    env.hufu(&["wait", &job, "--timeout", "30s"]).expect(4);

    // Without attempts left a lost job stays lost.
    let once = env.start(&["-a", "codex", "[[fake:hang]]"]);
    let s = env.until_agent_runs(&once);
    kill_job(s["runner_pid"].as_u64().unwrap(), s["agent_pid"].as_u64().unwrap());
    env.hufu(&["wait", &once, "--timeout", "30s"]).expect(7);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert_eq!(env.state(&once)["state"], "lost");
}

/// Changes some fields of a job's state file, as if its runner had written them.
fn rewrite(env: &Env, job: &str, fields: Value) {
    let mut state = state_file(env, job);
    crate::common::merge(&mut state, fields);
    std::fs::write(env.job_file(job, "state.json"), state.to_string()).unwrap();
}

#[test]
fn whoever_waits_for_a_job_starts_it_when_the_daemon_goes_away() {
    let env = Env::new("daemon-dies");
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    let _guard = Daemon(&env);
    let pid = env.json(&["daemon", "start"]).1["daemon"]["pid"].as_u64().unwrap();
    let busy = env.start(&["-a", "codex", "[[fake:slow=3000]]"]);
    env.until(&busy, "running", |s| s["state"] == "running");
    let left = env.start(&["-a", "codex", "left in the queue"]);
    let next = env.start(&["-a", "codex", "--depends-on", &left, "waits for the other"]);
    let mut waiting = env
        .command(&env.work)
        .args(["wait", &next, "--timeout", "60s"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    kill(pid);
    assert_eq!(waiting.wait().unwrap().code(), Some(0), "{} {}", env.state(&left), env.state(&next));
    assert_eq!(env.state(&left)["state"], "succeeded");
}

#[test]
fn a_lost_job_goes_on_in_its_worktree_and_counts_its_attempts() {
    let env = Env::new("daemon-worktree");
    env.git_init();
    let _guard = Daemon(&env);
    env.hufu(&["daemon", "start"]).expect(0);
    let args = ["-a", "codex", "-p", "workspace-write", "--isolation", "worktree", "--retry", "2", "[[fake:hang]]"];
    let job = env.start(&args);
    env.until(&job, "its agent runs", |_| state_file(&env, &job)["agent_pid"].is_u64());
    let first = state_file(&env, &job);
    let runner = first["runner_pid"].as_u64().unwrap();
    let worktree = std::path::PathBuf::from(first["workspace"]["path"].as_str().unwrap());
    std::fs::write(worktree.join("half-done.txt"), "half").unwrap();
    kill_job(runner, first["agent_pid"].as_u64().unwrap());

    let started = std::time::Instant::now();
    let second = loop {
        let _ = env.state(&job); // reading the state is what notices the dead runner
        let now = state_file(&env, &job);
        if now["state"] == "running" && now["runner_pid"] != runner && now["agent_pid"].is_u64() {
            break now;
        }
        assert!(started.elapsed().as_secs() < 60, "the job was not restarted: {now}");
        std::thread::sleep(std::time::Duration::from_millis(150));
    };
    assert_eq!(second["attempt"], 2, "{second}");
    assert_eq!(second["workspace"]["path"], first["workspace"]["path"]);
    assert!(worktree.join("half-done.txt").exists(), "what the job did before is still there");

    // That was its last attempt: when this runner dies too, the job stays lost.
    kill_job(second["runner_pid"].as_u64().unwrap(), second["agent_pid"].as_u64().unwrap());
    env.hufu(&["wait", &job, "--timeout", "30s"]).expect(7);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert_eq!(env.state(&job)["state"], "lost");
}

#[test]
fn a_job_is_lost_even_when_its_process_id_belongs_to_another_program_by_now() {
    let env = Env::new("pid-reuse");
    env.config(json!({"limits": {"max_concurrent_jobs": 1}}));
    let job = env.start(&["-a", "codex", "[[fake:hang]]"]);
    let s = env.until_agent_runs(&job);
    kill_job(s["runner_pid"].as_u64().unwrap(), s["agent_pid"].as_u64().unwrap());
    // The machine restarted, and this very process got the runner's number.
    rewrite(&env, &job, json!({"runner_pid": std::process::id(), "heartbeat_at": "2026-01-01T00:00:00Z"}));
    env.hufu(&["wait", &job, "--timeout", "30s"]).expect(7);
    // Its slot is free again.
    let (code, r) = env.run(&["-a", "codex", "next"]);
    assert_eq!((code, r["state"].as_str()), (0, Some("succeeded")), "{r}");
}
