//! The optional Hufu daemon. Without it every job's runner waits for its own turn; with it, queued
//! jobs are started in order, lost jobs are restarted when their retry policy allows, and old
//! records and worktrees are cleaned up once an hour.
//!
//! The daemon keeps no state of its own: everything it knows is in the job store, so it can be
//! stopped and started at any time. What it does goes to its standard error, one dated line each,
//! which `hufu daemon start` sends to `run/daemon.log`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use hufu_contract::time::{now_rfc3339, parse_rfc3339};
use hufu_contract::{proc, reason};
use hufu_core::config::{self, Config, Home};
use hufu_core::error::{HufuError, Result};
use hufu_core::prune;
use hufu_core::slots;
use hufu_core::store::{self, JobState, OpenJobs, State};
use hufu_core::submit::{self, DaemonInfo};

/// One line of the daemon's log: what it did, with when.
fn log(line: impl std::fmt::Display) {
    eprintln!("{} {line}", now_rfc3339());
}

fn stop_marker(home: &Home) -> std::path::PathBuf {
    home.run().join("daemon.stop")
}

/// The running daemon, if any.
pub fn status(home: &Home) -> Option<DaemonInfo> {
    submit::daemon_info(home)
}

/// Starts queued jobs while there is room, oldest first. Returns how many were started.
/// `jobs` are the jobs that have not ended.
pub fn start_queued(
    home: &Home,
    config: &Config,
    jobs: &[JobState],
    launched: &mut BTreeMap<String, Instant>,
) -> usize {
    launched.retain(|id, at| {
        jobs.iter().any(|j| &j.id == id && j.state == State::Queued && j.runner_pid.is_none())
            && at.elapsed() < Duration::from_secs(30)
    });
    let waits =
        |j: &&JobState| j.state == State::Queued && j.runner_pid.is_none() && j.queue.as_deref() == Some("daemon");
    if !jobs.iter().any(|j| waits(&j)) {
        return 0;
    }
    let mut busy = slots::live(home).iter().filter(|s| s.counted).count() + launched.len();
    let mut started = 0;
    for job in jobs.iter().filter(waits) {
        if launched.contains_key(&job.id) {
            continue;
        }
        if store::cancel_requested(home, &job.id) {
            let _ = hufu_core::runner::cancel(home, &job.id);
            continue;
        }
        // A computer-use step belongs to a job that already holds a slot.
        let counted = !job.labels.contains_key(hufu_core::runner::OPERATOR_LABEL);
        if counted && busy >= config.limits.max_concurrent_jobs.max(1) {
            continue;
        }
        match submit::launch(home, &job.id) {
            Ok(_) => {
                let queued = parse_rfc3339(&job.created_at)
                    .map(|at| hufu_contract::time::now_ms().saturating_sub(at) / 1000)
                    .unwrap_or(0);
                log(format_args!("started {} after {queued}s in the queue ({busy} running before it)", job.id));
                launched.insert(job.id.clone(), Instant::now());
                busy += usize::from(counted);
                started += 1;
            }
            Err(e) => log(format_args!("could not start {}: {}", job.id, e.message)),
        }
    }
    started
}

/// The jobs that have not ended. One whose runner died goes back in the queue first, when its retry
/// policy has attempts left; every other finished one is not read again.
pub fn open_jobs(home: &Home, open: &mut OpenJobs, since_ms: u64) -> Vec<JobState> {
    let mut jobs = open.load(home);
    jobs.retain_mut(|job| {
        let goes_on = !job.state.is_terminal() || requeue_lost(home, job, since_ms);
        if !goes_on {
            open.settle(&job.id);
        }
        goes_on
    });
    jobs
}

/// Puts a job whose runner died back in the queue, when its retry policy has attempts left.
fn requeue_lost(home: &Home, job: &mut JobState, since_ms: u64) -> bool {
    if job.state != State::Lost
        || job.reason.as_deref() != Some(reason::RUNNER_DIED)
        || job.finished_at.as_deref().and_then(parse_rfc3339).unwrap_or(0) < since_ms
    {
        return false;
    }
    let Ok(spec) = store::load_spec(home, &job.id) else {
        return false;
    };
    if job.attempt >= spec.retry.max_attempts || store::cancel_requested(home, &job.id) {
        return false;
    }
    job.state = State::Queued;
    job.reason = None;
    job.detail = None;
    job.finished_at = None;
    job.runner_pid = None;
    job.agent_pid = None;
    job.heartbeat_at = None;
    job.queue = Some("daemon".into());
    if store::save_state(home, job).is_err() {
        return false;
    }
    // The job takes messages again: its restart carries every one it got.
    store::reopen_inbox(home, &job.id);
    log(format_args!(
        "queued {} again: its runner died (attempt {} of {})",
        job.id, job.attempt, spec.retry.max_attempts
    ));
    true
}

/// Runs the daemon in the foreground until it is asked to stop.
pub fn run(home: &Home, version: &str) -> Result<()> {
    home.ensure()?;
    if let Some(other) = status(home)
        && other.pid != std::process::id()
    {
        return Err(HufuError::usage(format!("a daemon is already running (pid {})", other.pid)));
    }
    let _ = std::fs::remove_file(stop_marker(home));
    let mut info = DaemonInfo {
        pid: std::process::id(),
        started_at: now_rfc3339(),
        version: version.to_string(),
        heartbeat_at: Some(now_rfc3339()),
    };
    store::write_json(&submit::daemon_file(home), &info)?;
    log(format_args!("daemon {version} started, pid {}", info.pid));
    let mut beat = Instant::now();
    let started_ms = hufu_contract::time::now_ms();
    let mut launched = BTreeMap::new();
    let mut open = OpenJobs::default();
    let first = config::load(home, &home.root).map(|l| l.config);
    // Nothing is cleaned up on the strength of a configuration that could not be read: the
    // defaults might remove what the user's own file keeps.
    if let Err(e) = &first {
        log(format_args!("the configuration could not be read, so nothing is cleaned up until it can: {}", e.message));
    }
    let mut config_ok = first.is_ok();
    let mut config = first.unwrap_or_default();
    let mut config_read = Instant::now();
    let mut pruned: Option<Instant> = None;
    loop {
        if stop_marker(home).exists() {
            break;
        }
        // Someone else took over the pid file: step aside.
        if store::read_json::<DaemonInfo>(&submit::daemon_file(home)).map(|d| d.pid != info.pid).unwrap_or(false) {
            log("another daemon took over; this one stops");
            return Ok(());
        }
        if beat.elapsed() > Duration::from_secs(3) {
            info.heartbeat_at = Some(now_rfc3339());
            let _ = store::write_json(&submit::daemon_file(home), &info);
            beat = Instant::now();
        }
        if config_read.elapsed() > Duration::from_secs(5) {
            if let Ok(loaded) = config::load(home, &home.root) {
                config = loaded.config;
                config_ok = true;
            }
            config_read = Instant::now();
        }
        let jobs = open_jobs(home, &mut open, started_ms);
        start_queued(home, &config, &jobs, &mut launched);
        if config_ok && pruned.map(|t| t.elapsed() > prune::AUTO_EVERY).unwrap_or(true) {
            let began = Instant::now();
            match prune::auto(home, &config) {
                Ok(r) => log(format_args!(
                    "cleaned up in {:.1}s: {} worktree(s), {} job(s), {} mission(s), raw output of {} job(s), {} byte(s) freed{}",
                    began.elapsed().as_secs_f64(),
                    r.removed_worktrees.len(),
                    r.removed_jobs.len(),
                    r.removed_missions.len(),
                    r.removed_raw.len(),
                    r.freed_bytes,
                    if r.errors.is_empty() { String::new() } else { format!("; not removed: {}", r.errors.join("; ")) }
                )),
                Err(e) => {
                    log(format_args!("the cleanup failed after {:.1}s: {}", began.elapsed().as_secs_f64(), e.message))
                }
            }
            pruned = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    let _ = std::fs::remove_file(submit::daemon_file(home));
    let _ = std::fs::remove_file(stop_marker(home));
    log("daemon stopped");
    Ok(())
}

/// The daemon log is moved aside to `daemon.log.1` at start once it is this large, so that a
/// daemon that runs for months does not fill the disk. One old log is kept.
pub const LOG_LIMIT: u64 = 5 * 1024 * 1024;

pub fn rotate_log(log: &std::path::Path, limit: u64) -> bool {
    if std::fs::metadata(log).map(|m| m.len() <= limit).unwrap_or(true) {
        return false;
    }
    let old = log.with_extension("log.1");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(log, &old).is_ok()
}

/// Starts the daemon in the background. Returns once it has written its pid file.
pub fn start(home: &Home) -> Result<DaemonInfo> {
    if let Some(info) = status(home) {
        return Ok(info);
    }
    home.ensure()?;
    let _ = std::fs::remove_file(stop_marker(home));
    let log = home.run().join("daemon.log");
    rotate_log(&log, LOG_LIMIT);
    submit::spawn_detached(home, &["daemon", "run"], &log)?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if let Some(info) = status(home) {
            return Ok(info);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(HufuError::internal(format!("the daemon did not start; see {}", home.run().join("daemon.log").display())))
}

/// Stops the daemon. Returns whether one was running. Jobs keep running: each has its own runner.
pub fn stop(home: &Home) -> Result<bool> {
    let Some(info) = status(home) else {
        let _ = std::fs::remove_file(submit::daemon_file(home));
        return Ok(false);
    };
    std::fs::write(stop_marker(home), now_rfc3339()).map_err(|e| HufuError::internal(e.to_string()))?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) && proc::pid_alive(info.pid) {
        std::thread::sleep(Duration::from_millis(50));
    }
    if proc::pid_alive(info.pid) {
        proc::kill_tree(info.pid);
    }
    let _ = std::fs::remove_file(submit::daemon_file(home));
    let _ = std::fs::remove_file(stop_marker(home));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_log_is_moved_aside_once() {
        let dir = std::env::temp_dir().join(hufu_contract::time::new_id("hufu-daemon-log"));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("daemon.log");
        std::fs::write(&log, "x".repeat(10)).unwrap();
        assert!(!rotate_log(&log, 100), "a small log stays");
        std::fs::write(&log, "y".repeat(200)).unwrap();
        assert!(rotate_log(&log, 100));
        assert!(!log.exists() && dir.join("daemon.log.1").exists());
        std::fs::write(&log, "z".repeat(200)).unwrap();
        assert!(rotate_log(&log, 100));
        assert_eq!(std::fs::read_to_string(dir.join("daemon.log.1")).unwrap(), "z".repeat(200), "one old log is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
