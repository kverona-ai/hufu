//! Freeing disk space: by hand, from an agent over MCP, and on its own after jobs and in the daemon.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::{Env, strings};
use crate::mcp::Host;

/// Runs a job in its own worktree that leaves a file behind. Returns the job and its worktree.
fn worktree_job(env: &Env, name: &str) -> (String, PathBuf) {
    let (job, worktree) = worktree_job_unchecked(env, name);
    assert!(worktree.join(format!("{name}.txt")).exists());
    (job, worktree)
}

/// Like [`worktree_job`], for a job whose own runner may already have cleaned up its worktree.
fn worktree_job_unchecked(env: &Env, name: &str) -> (String, PathBuf) {
    let (code, r) = env.run(&[
        "-a",
        "codex",
        "-p",
        "workspace-write",
        "--isolation",
        "worktree",
        &format!("[[fake:write={name}.txt]]"),
    ]);
    assert_eq!(code, 0, "{r}");
    let worktree = PathBuf::from(r["changes"]["worktree"].as_str().expect("a worktree"));
    (r["job"].as_str().unwrap().to_string(), worktree)
}

/// Whether the branch exists in the workspace and holds the file.
fn branch_has(env: &Env, job: &str, file: &str) -> bool {
    Command::new("git")
        .args(["cat-file", "-e", &format!("hufu/{job}:{file}")])
        .current_dir(&env.work)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Marks the automatic cleanup as just run, so that runners leave the home alone.
fn quiet_automatic_cleanup(env: &Env) {
    std::fs::create_dir_all(env.home.join("run")).unwrap();
    let marker = json!({"at": hufu_contract::time::now_rfc3339(), "removed_jobs": 0, "removed_missions": 0, "removed_worktrees": 0, "freed_bytes": 0});
    std::fs::write(env.home.join("run").join("prune.json"), marker.to_string()).unwrap();
}

fn until_gone(path: &Path, what: &str) {
    let started = Instant::now();
    while path.exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}: {} is still there", path.display());
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn worktrees_can_be_cleaned_up_by_hand_and_branches_stay() {
    let env = Env::new("prune-worktrees");
    env.git_init();
    let (job, worktree) = worktree_job(&env, "kept-on-branch");
    // Someone edits the worktree by hand after the job ended.
    std::fs::write(worktree.join("by-hand.txt"), "late\n").unwrap();
    let active = env.start(&["-a", "codex", "-p", "workspace-write", "--isolation", "worktree", "[[fake:hang]]"]);
    env.until(&active, "running", |s| s["state"] == "running");
    let active_tree = env.home.join("worktrees").join(&active);
    assert!(active_tree.exists());

    // With the defaults, a worktree used today stays.
    let (_, defaults) = env.json(&["prune", "--dry-run"]);
    assert!(strings(&defaults["removed_worktrees"]).is_empty(), "{defaults}");
    assert_eq!(defaults["limits"]["worktrees"], "30d");
    assert!(defaults["disk"]["worktrees_bytes"].as_u64().unwrap() > 0, "{defaults}");

    let (_, dry) = env.json(&["prune", "--worktrees-older-than", "0s", "--dry-run"]);
    let listed = strings(&dry["removed_worktrees"]);
    assert_eq!(listed.len(), 1, "{dry}");
    assert!(Path::new(&listed[0]).ends_with(&job), "{dry}");
    assert!(dry["freed_bytes"].as_u64().unwrap() > 0 && dry["dry_run"] == true, "{dry}");
    assert!(worktree.exists(), "a dry run removed the worktree");

    let human = env.hufu(&["prune", "--worktrees-older-than", "0s"]).expect(0).stdout;
    assert!(human.contains("removed 1 worktree(s)") && human.contains("freed"), "{human}");
    assert!(human.contains("Hufu now uses"), "{human}");
    assert!(!worktree.exists(), "the worktree is still there");
    assert!(active_tree.exists(), "the worktree of a running job was removed");
    assert!(branch_has(&env, &job, "kept-on-branch.txt"), "the branch lost the job's work");
    assert!(branch_has(&env, &job, "by-hand.txt"), "an uncommitted change was lost");
    assert!(env.job_file(&job, "state.json").exists(), "a young record goes with its worktree only on request");

    env.hufu(&["cancel", &active, "--force"]).expect(0);
    env.hufu(&["wait", &active]).expect(4);

    // `--worktrees` takes the worktree along with its record, however recent. On Windows the
    // killed agent can hold its directory for a moment, so the first try may leave it.
    let started = Instant::now();
    loop {
        let (_, both) = env.json(&["prune", "--older-than", "0s", "--worktrees"]);
        if strings(&both["removed_jobs"]).contains(&active) {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{both}");
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(!active_tree.exists());

    // The configured limit: `off` keeps worktrees, a value that is not a duration is refused.
    env.hufu(&["config", "set", "retention.worktree_max_age", "off"]).expect(0);
    let (_, off) = env.json(&["prune", "--dry-run"]);
    assert_eq!(off["limits"]["worktrees"], "off");
    let bad = env.hufu(&["config", "set", "retention.worktree_max_age", "soon"]);
    assert_eq!(bad.code, 2, "{}", bad.stderr);
    assert!(bad.stderr.contains("retention.worktree_max_age"), "{}", bad.stderr);
    let bad = env.hufu(&["prune", "--worktrees-older-than", "soon"]);
    assert_eq!(bad.code, 2, "{}", bad.stderr);
}

#[test]
fn raw_output_goes_before_the_record_and_leftovers_go_too() {
    let env = Env::new("prune-raw");
    quiet_automatic_cleanup(&env);
    let (_, r) = env.run(&["-a", "codex", "hello"]);
    let job = r["job"].as_str().unwrap();
    let raw = env.job_file(job, "raw");
    let active = env.start(&["-a", "codex", "[[fake:hang]]"]);
    env.until_agent_runs(&active);
    let (_, defaults) = env.json(&["prune", "--dry-run"]);
    assert_eq!(
        (defaults["limits"]["raw"].as_str(), &defaults["removed_raw"]),
        (Some("7d"), &Value::Null),
        "{defaults}"
    );
    assert!(defaults["disk"]["raw_bytes"].as_u64().unwrap() > 0, "{defaults}");
    let (_, off) = env.json(&["prune", "--raw-older-than", "off", "--dry-run"]);
    assert_eq!(off["limits"]["raw"], "off");

    // A runner that died in the queue, and a daemon killed long ago.
    let old = std::time::SystemTime::now() - Duration::from_secs(3 * 86400);
    let age = |path: &Path| std::fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
    std::fs::create_dir_all(env.home.join("run").join("slots")).unwrap();
    let ticket = env.home.join("run").join("slots").join("j_gone.slot");
    std::fs::write(&ticket, json!({"job": "j_gone", "pid": 0, "profile": "codex"}).to_string()).unwrap();
    let daemon = env.home.join("run").join("daemon.json");
    std::fs::write(
        &daemon,
        json!({"pid": 1, "started_at": "2026-01-01T00:00:00.000Z", "version": "1.0.0"}).to_string(),
    )
    .unwrap();
    let half = env.home.join("run").join(".prune.json.1.2.3.tmp");
    std::fs::write(&half, "{").unwrap();
    let fresh = env.home.join("run").join(".prune.json.1.2.4.tmp");
    std::fs::write(&fresh, "{").unwrap();
    age(&daemon);
    age(&half);

    std::thread::sleep(Duration::from_millis(20));
    let (_, dry) = env.json(&["prune", "--raw-older-than", "0s", "--dry-run"]);
    assert_eq!(strings(&dry["removed_raw"]), [job], "{dry}");
    assert!(raw.is_dir() && daemon.exists() && half.exists() && ticket.exists(), "a dry run removed something");
    let (_, done) = env.json(&["prune", "--raw-older-than", "0s"]);
    assert_eq!(strings(&done["removed_raw"]), [job], "a running job keeps its output: {done}");
    assert!(!raw.exists() && !daemon.exists() && !half.exists() && !ticket.exists(), "{done}");
    assert!(fresh.exists() && env.job_file(&active, "raw").is_dir());

    // The record, its events and its result stay; the raw log says where it went.
    assert!(env.hufu(&["logs", job]).expect(0).stdout.contains("answer"));
    env.hufu(&["result", job]).expect(0);
    let gone = env.hufu(&["logs", job, "--raw"]);
    assert!(gone.code == 2 && gone.stderr.contains("retention.raw_max_age"), "{}", gone.stderr);
    assert_eq!(env.hufu(&["config", "set", "retention.raw_max_age", "soon"]).code, 2);
    env.hufu(&["cancel", &active]).expect(0);
    env.hufu(&["wait", &active, "--timeout", "30s"]).expect(4);
}

#[test]
fn a_finished_job_cleans_up_old_worktrees_without_a_daemon() {
    let env = Env::new("prune-runner");
    env.git_init();
    env.config(json!({"retention": {"worktree_max_age": "0s"}}));
    quiet_automatic_cleanup(&env);
    let (first, first_tree) = worktree_job(&env, "first");
    std::thread::sleep(Duration::from_millis(300));
    assert!(first_tree.exists(), "the cleanup ran before it was due");

    // Once it is due, the next job's runner cleans up when its job has ended.
    std::fs::remove_file(env.home.join("run").join("prune.json")).unwrap();
    let (second, second_tree) = worktree_job_unchecked(&env, "second");
    until_gone(&first_tree, "the runner's cleanup");
    until_gone(&second_tree, "the runner's cleanup");
    assert!(branch_has(&env, &first, "first.txt") && branch_has(&env, &second, "second.txt"));
    let started = Instant::now();
    let last = loop {
        let doc: Value =
            serde_json::from_str(&std::fs::read_to_string(env.home.join("run").join("prune.json")).unwrap_or_default())
                .unwrap_or(Value::Null);
        if doc["removed_worktrees"] == 2 || started.elapsed() > Duration::from_secs(30) {
            break doc;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(last["removed_worktrees"], 2, "{last}");
    let (_, report) = env.json(&["prune", "--dry-run"]);
    assert_eq!(report["last_automatic"]["removed_worktrees"], 2, "{report}");
}

#[test]
fn the_daemon_cleans_up_old_worktrees() {
    let env = Env::new("prune-daemon");
    env.git_init();
    env.config(json!({"retention": {"worktree_max_age": "0s"}}));
    quiet_automatic_cleanup(&env);
    let (job, worktree) = worktree_job(&env, "daemon");
    assert!(worktree.exists());
    env.hufu(&["daemon", "start"]).expect(0);
    let stopped = std::panic::catch_unwind(|| until_gone(&worktree, "the daemon's cleanup"));
    env.hufu(&["daemon", "stop"]).expect(0);
    stopped.unwrap();
    assert!(branch_has(&env, &job, "daemon.txt"));
}

#[test]
fn an_agent_can_free_disk_space() {
    let env = Env::new("prune-mcp");
    env.git_init();
    let (job, worktree) = worktree_job(&env, "from-agent");
    let mut host = Host::start(&env, &[]);
    host.handshake();
    let tools = host.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    assert!(tools.iter().any(|t| t["name"] == "hufu_prune"));

    let dry = host.call("hufu_prune", json!({"worktrees_older_than": "0s", "dry_run": true}));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(strings(&dry["removed_worktrees"]).len(), 1, "{dry}");
    assert!(dry["freed_bytes"].as_u64().unwrap() > 0, "{dry}");
    for key in ["total_bytes", "worktrees_bytes", "jobs_bytes", "missions_bytes", "other_bytes"] {
        assert!(dry["disk"][key].is_u64(), "{key}: {dry}");
    }
    assert!(worktree.exists());

    let done = host.call("hufu_prune", json!({"worktrees_older_than": "0s"}));
    assert_eq!(done["removed_worktrees"], dry["removed_worktrees"]);
    assert!(!worktree.exists());
    assert!(branch_has(&env, &job, "from-agent.txt"));
    assert!(
        done["disk"]["worktrees_bytes"].as_u64().unwrap() < dry["disk"]["worktrees_bytes"].as_u64().unwrap(),
        "{done}"
    );

    assert!(host.call_err("hufu_prune", json!({"older_than": "soon"})).contains("older_than"));
    assert!(host.call_err("hufu_prune", json!({"worktrees_older_than": "soon"})).contains("off"));
}

#[test]
fn an_agents_raw_output_is_capped_per_job() {
    let mut env = Env::new("raw-cap");
    env.set("HUFU_RAW_LOG_LIMIT", "400");
    let (code, r) = env.run(&["-a", "codex", "[[fake:work=30x5]] chatty"]);
    assert_eq!(code, 0, "{r}");
    let job = r["job"].as_str().unwrap();
    let raw = std::fs::read_to_string(env.job_file(job, "raw/stdout.log")).unwrap();
    assert!(raw.len() < 400 + 200, "{} bytes kept", raw.len());
    assert!(raw.contains("is not kept here"), "{raw}");
    // The events still have the whole job.
    let events = std::fs::read_to_string(env.job_file(job, "events.ndjson")).unwrap();
    assert!(events.contains("step 30"), "the events lost the end of the job");
}
