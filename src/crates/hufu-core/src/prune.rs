//! Cleaning up what Hufu keeps on disk: the git worktrees of isolated jobs and missions, the
//! records of finished jobs and missions, the untouched agent output inside them, and leftovers.
//!
//! It runs on demand (`hufu prune`, the `hufu_prune` tool) and on its own: the daemon runs it once
//! an hour, and without a daemon a job's runner runs it when its job ends, at most once an hour.
//! Work that has not ended is never touched. Uncommitted changes in a worktree are committed to
//! its branch before the worktree goes, and the branch stays unless no commit is on it alone.
//! Work that cannot end by itself and that nobody touched for longer than records are kept (a job
//! that never got a runner, a paused or driverless mission) is ended as `abandoned` first, and
//! then goes the way of any finished record. `doc/technical/storage.md` lists every file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use hufu_contract::time::{now_ms, now_rfc3339, parse_duration, parse_rfc3339};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Home};
use crate::error::Result;
use crate::mission::{self, Mission};
use crate::store::{self, JobState};
use crate::{slots, submit, workspace};

/// How often the automatic cleanup runs.
pub const AUTO_EVERY: Duration = Duration::from_secs(3600);

/// A record directory younger than this may still be being written, so what it names is kept.
const GRACE: Duration = Duration::from_secs(3600);

#[derive(Clone, Debug, Default)]
pub struct PruneOptions {
    /// Remove records of finished jobs and missions older than this. Default: `retention.max_age`.
    pub older_than: Option<Duration>,
    /// Keep at most this many finished jobs. Default: `retention.max_jobs`.
    pub keep: Option<usize>,
    /// Remove worktrees that no job has used for this long; `Some(None)` keeps every worktree.
    /// Default: `retention.worktree_max_age`.
    pub worktrees_older_than: Option<Option<Duration>>,
    /// Remove the untouched agent output of jobs that finished longer ago than this; `Some(None)`
    /// keeps it. Default: `retention.raw_max_age`.
    pub raw_older_than: Option<Option<Duration>>,
    /// Also remove the worktree of every record this run removes, however recently it was used.
    pub worktrees: bool,
    /// Measure what Hufu keeps on disk. This walks every directory under the home.
    pub measure: bool,
    pub dry_run: bool,
}

/// What Hufu keeps on disk, by kind.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskUsage {
    pub home: String,
    pub total_bytes: u64,
    pub worktrees_bytes: u64,
    pub jobs_bytes: u64,
    /// The untouched agent output (`raw/`) within `jobs_bytes`.
    #[serde(default)]
    pub raw_bytes: u64,
    pub missions_bytes: u64,
    /// The configuration, the daemon's files and log, slots.
    pub other_bytes: u64,
}

/// The limits a run applied, as configuration spells them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PruneLimits {
    /// Records of finished jobs and missions older than this go.
    pub records: String,
    pub keep_jobs: usize,
    /// Worktrees unused this long go; `off` keeps them.
    pub worktrees: String,
    /// Untouched agent output of jobs that finished longer ago goes; `off` keeps it.
    #[serde(default)]
    pub raw: String,
}

/// When the automatic cleanup last ran, and what it did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LastRun {
    pub at: String,
    /// How long it took, in milliseconds. Absent in records of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
    pub removed_jobs: usize,
    pub removed_missions: usize,
    pub removed_worktrees: usize,
    /// Jobs whose untouched agent output went. Absent in records of older versions.
    #[serde(default)]
    pub removed_raw: usize,
    pub freed_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PruneReport {
    /// Jobs and missions ended as `abandoned`: they could not go on by themselves and nobody
    /// touched them for longer than records are kept. Their records go in a later run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub abandoned: Vec<String>,
    pub removed_jobs: Vec<String>,
    pub removed_missions: Vec<String>,
    /// The removed worktrees. Their branches `hufu/<id>` are kept, except those in
    /// `removed_branches`.
    pub removed_worktrees: Vec<String>,
    /// Branches `hufu/<id>` removed with their worktree because no commit was on them alone:
    /// the job changed nothing, or its work is already on another branch.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_branches: Vec<String>,
    /// Jobs that keep their record but whose untouched agent output (`raw/`) was removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_raw: Vec<String>,
    /// Files and directories left by interrupted runs: a self-test or update in the temporary
    /// directory, the rotation counter of a pool that no longer exists, a half-written file, and
    /// what a daemon or runner that died without ending left in `run/`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_leftovers: Vec<String>,
    /// Worktrees whose uncommitted changes were committed to their branch before they went.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub saved_worktrees: Vec<String>,
    /// Finished jobs and missions that are due but keep their record while their worktree stays.
    pub kept_for_worktree: Vec<String>,
    pub remaining_jobs: usize,
    /// Bytes this run removed; in a dry run, the bytes it would remove.
    pub freed_bytes: u64,
    /// What Hufu keeps on disk after this run (in a dry run: now), when it was measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk: Option<DiskUsage>,
    pub limits: PruneLimits,
    /// The last automatic cleanup, when it was measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_automatic: Option<LastRun>,
    /// What could not be removed, and why. The rest of the run went on.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    pub dry_run: bool,
}

/// A worktree under `$HUFU_HOME/worktrees`, and who uses it.
struct Tree {
    id: String,
    path: PathBuf,
    repo: Option<PathBuf>,
    /// A job or mission that has not ended works in it, or its record is being written.
    in_use: bool,
    /// When a job or mission last finished in it (or, without any, when it last changed).
    last_used: u64,
    /// A record of that id exists.
    owned: bool,
}

/// Removes old records and worktrees. Work that has not ended is never touched.
pub fn prune(home: &Home, config: &Config, opts: &PruneOptions) -> Result<PruneReport> {
    let record_limit = opts.older_than.unwrap_or_else(|| parse_duration(&config.retention.max_age).unwrap_or(days(30)));
    let keep = opts.keep.unwrap_or(config.retention.max_jobs);
    let tree_limit = opts.worktrees_older_than.unwrap_or_else(|| config.retention.worktree_limit());
    let raw_limit = opts.raw_older_than.unwrap_or_else(|| config.retention.raw_limit());
    let now = now_ms();
    let older = |at: u64, limit: Duration| now.saturating_sub(at) > limit.as_millis() as u64;
    let ended = |at: Option<&str>| at.and_then(parse_rfc3339).unwrap_or(now);
    let mut report = PruneReport {
        dry_run: opts.dry_run,
        limits: PruneLimits {
            records: spell(record_limit),
            keep_jobs: keep,
            worktrees: tree_limit.map(spell).unwrap_or_else(|| "off".into()),
            raw: raw_limit.map(spell).unwrap_or_else(|| "off".into()),
        },
        last_automatic: if opts.measure { last_auto(home) } else { None },
        ..PruneReport::default()
    };

    // 0. Work that cannot end by itself and that nobody touched for longer than records are kept.
    let mut jobs = store::list_jobs(home);
    report.abandoned = abandon(home, &mut jobs, record_limit, opts.dry_run);

    let missions = mission::list(home);
    let live: BTreeSet<&str> = missions.iter().filter(|m| !m.state.is_terminal()).map(|m| m.id.as_str()).collect();
    // A job of a mission that has not ended is still part of live work.
    let done = |j: &JobState| j.state.is_terminal() && !j.mission.as_deref().is_some_and(|m| live.contains(m));

    // 1. Which records are due: too old, or beyond the number to keep.
    let finished: Vec<&JobState> = jobs.iter().filter(|j| done(j)).collect();
    let excess = finished.len().saturating_sub(keep);
    let due_jobs: Vec<&JobState> = finished
        .iter()
        .enumerate()
        .filter(|(i, j)| *i < excess || older(ended(j.finished_at.as_deref()), record_limit))
        .map(|(_, j)| *j)
        .collect();
    let due_missions: Vec<&Mission> = missions
        .iter()
        .filter(|m| m.state.is_terminal() && older(ended(m.finished_at.as_deref()), record_limit))
        .collect();
    let due: BTreeSet<&str> =
        due_jobs.iter().map(|j| j.id.as_str()).chain(due_missions.iter().map(|m| m.id.as_str())).collect();

    // 2. Worktrees nobody has used for long enough, or whose record goes now and `worktrees` asks
    //    for them to go along.
    let mut gone: BTreeSet<String> = BTreeSet::new();
    for tree in trees(home, &jobs, &missions, &done, now) {
        if tree.in_use {
            continue;
        }
        let stale = tree_limit.is_some_and(|limit| older(tree.last_used, limit));
        let along = opts.worktrees && due.contains(tree.id.as_str());
        if !(stale || along) {
            continue;
        }
        let shown = tree.path.display().to_string();
        let bytes = dir_size(&tree.path);
        if !opts.dry_run {
            match workspace::save_uncommitted(&tree.path, &format!("hufu: saved before cleanup ({})", tree.id)) {
                Ok(true) => report.saved_worktrees.push(shown.clone()),
                Ok(false) => {}
                Err(why) => {
                    report.errors.push(format!("{shown}: kept, because {why}"));
                    continue;
                }
            }
            let repo = tree.repo.clone().filter(|r| r.is_dir()).or_else(|| workspace::main_repo_of(&tree.path));
            let removed = match &repo {
                Some(repo) => workspace::remove_worktree(repo, &tree.path),
                None => remove_dir(&tree.path),
            };
            if !removed {
                report.errors.push(format!("{shown}: could not be removed"));
                continue;
            }
            // The branch holds the work. It goes only when every commit on it is also elsewhere.
            let branch = format!("hufu/{}", tree.id);
            if let Some(repo) = &repo
                && workspace::delete_branch_if_redundant(repo, &branch)
            {
                report.removed_branches.push(branch);
            }
        }
        report.freed_bytes += bytes;
        report.removed_worktrees.push(shown);
        gone.insert(tree.id);
    }

    // 3. Records. One keeps its record while its worktree stays, so that the worktree can be
    //    traced to the job that made it.
    let keeps_tree = |id: &str| !gone.contains(id) && home.worktrees().join(id).exists();
    let mut removed_jobs = 0;
    for job in due_jobs {
        if keeps_tree(&job.id) {
            report.kept_for_worktree.push(job.id.clone());
            continue;
        }
        let bytes = dir_size(&home.job(&job.id));
        if !opts.dry_run
            && let Err(e) = store::remove_job(home, &job.id)
        {
            report.errors.push(format!("job {}: {}", job.id, e.message));
            continue;
        }
        report.freed_bytes += bytes;
        report.removed_jobs.push(job.id.clone());
        removed_jobs += 1;
    }
    for m in due_missions {
        if keeps_tree(&m.id) {
            report.kept_for_worktree.push(m.id.clone());
            continue;
        }
        let dir = home.mission(&m.id);
        let bytes = dir_size(&dir);
        if !opts.dry_run && !remove_dir(&dir) {
            report.errors.push(format!("mission {}: could not be removed", m.id));
            continue;
        }
        report.freed_bytes += bytes;
        report.removed_missions.push(m.id.clone());
    }

    // 4. The untouched output of agents, in the records that stay. It is most of a record's size,
    //    and only of use while someone still looks into how the run went.
    let removed: BTreeSet<&str> = report.removed_jobs.iter().map(String::as_str).collect();
    if let Some(limit) = raw_limit {
        for job in finished.iter().filter(|j| older(ended(j.finished_at.as_deref()), limit)) {
            let raw = home.job(&job.id).join("raw");
            if !raw.is_dir() || removed.contains(job.id.as_str()) {
                continue;
            }
            let bytes = dir_size(&raw);
            if !opts.dry_run && !remove_dir(&raw) {
                report.errors.push(format!("{}: could not be removed", raw.display()));
                continue;
            }
            report.freed_bytes += bytes;
            report.removed_raw.push(job.id.clone());
        }
    }

    // 5. Directories without a readable record, left by a crash or by a mission that could not
    //    start. They go once they are as old as a record would be.
    for (root, file, removed) in [
        (home.jobs(), "state.json", &mut report.removed_jobs),
        (home.missions(), "mission.json", &mut report.removed_missions),
    ] {
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let dir = entry.path();
            let id = entry.file_name().to_string_lossy().into_owned();
            if !dir.is_dir() || dir.join(file).exists() || keeps_tree(&id) {
                continue;
            }
            let changed = modified(&dir).unwrap_or(now);
            if !older(changed, record_limit.max(GRACE)) {
                continue;
            }
            let bytes = dir_size(&dir);
            if !opts.dry_run && !remove_dir(&dir) {
                report.errors.push(format!("{}: could not be removed", dir.display()));
                continue;
            }
            report.freed_bytes += bytes;
            removed.push(id);
        }
    }

    // 6. Leftovers of interrupted runs.
    report.removed_leftovers = leftovers(home, config, &jobs, opts.dry_run, now);

    report.remaining_jobs = jobs.len().saturating_sub(removed_jobs);
    if opts.measure {
        report.disk = Some(usage(home));
    }
    Ok(report)
}

/// Ends what cannot end by itself and that nobody touched for longer than `limit`: a job still
/// queued without a runner (held, or left for a daemon that is gone), and a mission that is
/// paused or whose driver is gone. Returns their ids.
fn abandon(home: &Home, jobs: &mut [JobState], limit: Duration, dry_run: bool) -> Vec<String> {
    let now = now_ms();
    let idle = |at: Option<&str>, created: &str| {
        let last = at.or(Some(created)).and_then(parse_rfc3339).unwrap_or(now);
        now.saturating_sub(last) > limit.as_millis() as u64
    };
    let spelled = spell(limit);
    let mut out = Vec::new();
    for job in jobs {
        if job.state != store::State::Queued
            || job.runner_pid.is_some()
            || !idle(job.heartbeat_at.as_deref(), &job.created_at)
        {
            continue;
        }
        if !dry_run {
            let mut state = job.clone();
            state.state = store::State::Cancelled;
            state.reason = Some(hufu_contract::reason::ABANDONED.into());
            state.detail =
                Some(format!("it waited to start for over {spelled} without a runner; the cleanup ended it"));
            state.finished_at = Some(now_rfc3339());
            state.queue = None;
            if store::save_state(home, &state).is_err() {
                continue;
            }
            store::close_inbox(home, &job.id);
            *job = state;
        }
        out.push(job.id.clone());
    }
    for m in mission::list(home) {
        if m.state.is_terminal() {
            continue;
        }
        if mission::driven(home, &m) || !idle(m.heartbeat_at.as_deref(), &m.created_at) {
            continue;
        }
        if !dry_run {
            let why = format!(
                "it was {} for over {spelled}; the cleanup ended it",
                if m.state == mission::MissionState::Paused { "paused" } else { "left without a driver" }
            );
            if mission::abandon(home, &m.id, why).is_err() {
                continue;
            }
        }
        out.push(m.id);
    }
    out
}

/// Removes what interrupted runs left: a self-test or update scratch directory in the temporary
/// directory older than a day, the rotation counter of a pool and the usage report of a profile that
/// is no longer configured, usage reports nobody renewed for 30 days, the
/// file of a daemon that is gone, slots and queue tickets of dead runners, and half-written files.
fn leftovers(home: &Home, config: &Config, jobs: &[JobState], dry_run: bool, now: u64) -> Vec<String> {
    let mut out = Vec::new();
    let day = Duration::from_secs(24 * 3600).as_millis() as u64;
    for entry in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name.starts_with("hufu-selftest-") || name.starts_with("hufu-update_");
        if !ours || !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        if modified(&entry.path()).is_some_and(|at| now.saturating_sub(at) > day)
            && (dry_run || remove_dir(&entry.path()))
        {
            out.push(entry.path().display().to_string());
        }
    }
    for entry in std::fs::read_dir(home.run()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(pool) = name.strip_prefix("rr-")
            && !config.pools.contains_key(pool)
            && (dry_run || std::fs::remove_file(entry.path()).is_ok())
        {
            out.push(entry.path().display().to_string());
        }
    }
    for path in crate::quota::stale(home, config, now) {
        if dry_run || std::fs::remove_file(&path).is_ok() {
            out.push(path.display().to_string());
        }
    }
    // A daemon that was killed leaves its file, and with it a process id somebody else may get.
    let daemon = submit::daemon_file(home);
    if daemon.exists()
        && submit::daemon_info(home).is_none()
        && modified(&daemon).is_some_and(|at| now.saturating_sub(at) > day)
        && (dry_run || std::fs::remove_file(&daemon).is_ok())
    {
        out.push(daemon.display().to_string());
    }
    out.extend(slots::sweep(home, dry_run).iter().map(|p| p.display().to_string()));
    // Written beside the file it was to replace, by a process that died before the rename.
    let dirs = [home.root.clone(), home.run(), crate::quota::dir(home)].into_iter();
    let dirs = dirs.chain(jobs.iter().map(|j| home.job(&j.id)));
    for entry in dirs.flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.')
            && name.ends_with(".tmp")
            && modified(&entry.path()).is_some_and(|at| now.saturating_sub(at) > day)
            && (dry_run || std::fs::remove_file(entry.path()).is_ok())
        {
            out.push(entry.path().display().to_string());
        }
    }
    out
}

/// Every worktree under the home, with who uses it and when it was last used.
fn trees(
    home: &Home,
    jobs: &[JobState],
    missions: &[Mission],
    done: &dyn Fn(&JobState) -> bool,
    now: u64,
) -> Vec<Tree> {
    let mut trees: BTreeMap<String, Tree> = BTreeMap::new();
    for entry in std::fs::read_dir(home.worktrees()).into_iter().flatten().flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        trees
            .insert(id.clone(), Tree { id, path: entry.path(), repo: None, in_use: false, last_used: 0, owned: false });
    }
    if trees.is_empty() {
        return Vec::new();
    }
    // A path names a worktree when it lies inside it: a job's own, a follow-up that went on in
    // it, or the tasks of a mission that works in its own worktree.
    let roots: Vec<PathBuf> =
        [Some(home.worktrees()), home.worktrees().canonicalize().ok()].into_iter().flatten().collect();
    let tree_of = |path: &str| -> Option<String> {
        let first = |p: &Path| {
            roots
                .iter()
                .find_map(|r| p.strip_prefix(r).ok())
                .and_then(|rest| rest.components().next())
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
        };
        let path = Path::new(path);
        first(path).or_else(|| path.canonicalize().ok().and_then(|c| first(&c)))
    };
    let mut touch = |id: &str, finished: Option<u64>| {
        if let Some(tree) = trees.get_mut(id) {
            match finished {
                Some(at) => tree.last_used = tree.last_used.max(at),
                None => tree.in_use = true,
            }
        }
    };
    for job in jobs {
        let finished = done(job).then(|| job.finished_at.as_deref().and_then(parse_rfc3339).unwrap_or(now));
        let mut ids: BTreeSet<String> = BTreeSet::from([job.id.clone()]);
        ids.extend(tree_of(&job.cwd));
        ids.extend(job.workspace.as_ref().and_then(|w| tree_of(&w.path)));
        for id in &ids {
            touch(id, finished);
        }
    }
    for m in missions {
        let finished = m.state.is_terminal().then(|| m.finished_at.as_deref().and_then(parse_rfc3339).unwrap_or(now));
        let mut ids: BTreeSet<String> = BTreeSet::from([m.id.clone()]);
        ids.extend(tree_of(&m.workdir));
        for id in &ids {
            touch(id, finished);
        }
    }
    for job in jobs {
        if let Some(tree) = trees.get_mut(&job.id) {
            tree.owned = true;
            tree.repo = job.workspace.as_ref().and_then(|w| w.repo.clone()).map(PathBuf::from);
        }
    }
    for m in missions {
        if let Some(tree) = trees.get_mut(&m.id) {
            tree.owned = true;
        }
    }
    for tree in trees.values_mut().filter(|t| !t.owned) {
        // No record names it: a leftover, or one whose record is being written right now.
        let fresh = |dir: PathBuf| modified(&dir).is_some_and(|at| now.saturating_sub(at) <= GRACE.as_millis() as u64);
        if fresh(home.job(&tree.id)) || fresh(home.mission(&tree.id)) {
            tree.in_use = true;
        }
        tree.last_used = tree.last_used.max(modified(&tree.path).unwrap_or(now));
    }
    trees.into_values().collect()
}

// ---------------------------------------------------------------------------------------------
// The automatic cleanup
// ---------------------------------------------------------------------------------------------

fn marker(home: &Home) -> PathBuf {
    home.run().join("prune.json")
}

/// When the automatic cleanup last ran.
pub fn last_auto(home: &Home) -> Option<LastRun> {
    store::read_json(&marker(home)).ok()
}

/// Whether the automatic cleanup has not run for [`AUTO_EVERY`].
pub fn auto_due(home: &Home) -> bool {
    // Not where the whole directory was removed meanwhile: writing the marker would bring it back.
    home.root.is_dir()
        && last_auto(home)
            .and_then(|l| parse_rfc3339(&l.at))
            .is_none_or(|at| now_ms().saturating_sub(at) >= AUTO_EVERY.as_millis() as u64)
}

/// The automatic cleanup: what `retention` says, nothing more. Records when it ran, first, so
/// that other processes do not start the same work.
pub fn auto(home: &Home, config: &Config) -> Result<PruneReport> {
    let _ = std::fs::create_dir_all(home.run());
    let _ = store::write_json(&marker(home), &LastRun { at: now_rfc3339(), ..LastRun::default() });
    let began = std::time::Instant::now();
    let report = prune(home, config, &PruneOptions::default())?;
    let _ = store::write_json(
        &marker(home),
        &LastRun {
            at: now_rfc3339(),
            took_ms: Some(began.elapsed().as_millis() as u64),
            removed_jobs: report.removed_jobs.len(),
            removed_missions: report.removed_missions.len(),
            removed_worktrees: report.removed_worktrees.len(),
            removed_raw: report.removed_raw.len(),
            freed_bytes: report.freed_bytes,
            errors: report.errors.clone(),
        },
    );
    Ok(report)
}

/// Runs the automatic cleanup when it is due.
pub fn auto_if_due(home: &Home, config: &Config) -> Option<PruneReport> {
    if auto_due(home) { auto(home, config).ok() } else { None }
}

// ---------------------------------------------------------------------------------------------
// Disk
// ---------------------------------------------------------------------------------------------

/// The bytes of every file under `path`. Links are counted, not followed.
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let mut pending = vec![path.to_path_buf()];
    while let Some(p) = pending.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            pending.extend(std::fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()));
        } else {
            total += meta.len();
        }
    }
    total
}

/// What Hufu keeps on disk.
pub fn usage(home: &Home) -> DiskUsage {
    let mut out = DiskUsage { home: home.root.display().to_string(), ..DiskUsage::default() };
    for entry in std::fs::read_dir(&home.root).into_iter().flatten().flatten() {
        let bytes = dir_size(&entry.path());
        out.total_bytes += bytes;
        match entry.file_name().to_str() {
            Some("worktrees") => out.worktrees_bytes += bytes,
            Some("jobs") => out.jobs_bytes += bytes,
            Some("missions") => out.missions_bytes += bytes,
            _ => out.other_bytes += bytes,
        }
    }
    out.raw_bytes = store::job_ids(home).iter().map(|id| dir_size(&home.job(id).join("raw"))).sum();
    out
}

/// A size for people: `512 B`, `3.4 kB`, `1.2 GB`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = "B";
    for u in UNITS {
        if value < 1000.0 {
            break;
        }
        value /= 1000.0;
        unit = u;
    }
    format!("{value:.1} {unit}")
}

fn days(n: u64) -> Duration {
    Duration::from_secs(n * 86400)
}

/// A limit as configuration spells it: `30d`, `12h`, `90m`, `45s`.
fn spell(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 => "0s".into(),
        _ if s.is_multiple_of(86400) => format!("{}d", s / 86400),
        _ if s.is_multiple_of(3600) => format!("{}h", s / 3600),
        _ if s.is_multiple_of(60) => format!("{}m", s / 60),
        _ => format!("{s}s"),
    }
}

fn modified(path: &Path) -> Option<u64> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(at.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

fn remove_dir(path: &Path) -> bool {
    let _ = store::retry(|| std::fs::remove_dir_all(path));
    !path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hufu_contract::time::rfc3339;
    use serde_json::json;

    fn ago(days: u64) -> String {
        rfc3339(now_ms() - days * 86_400_000)
    }

    /// Writes a job record. `finished` is how many days ago it ended; `None` means it is running.
    fn job(home: &Home, id: &str, finished: Option<u64>, cwd: &Path, tree: Option<&workspace::Worktree>) {
        let mut doc = json!({
            "v": 1, "id": id, "state": if finished.is_some() { "succeeded" } else { "running" },
            "title": id, "agent": "codex", "profile": "codex", "adapter": "codex-cli",
            "permission": "workspace-write", "cwd": cwd.display().to_string(), "created_at": ago(60),
        });
        if let Some(days) = finished {
            doc["finished_at"] = json!(ago(days));
        } else {
            // A live runner: this test process.
            doc["runner_pid"] = json!(std::process::id());
            doc["heartbeat_at"] = json!(now_rfc3339());
        }
        if let Some(t) = tree {
            doc["workspace"] = json!({"path": t.run_dir.display().to_string(), "repo": t.repo.display().to_string(), "worktree": true});
        }
        std::fs::create_dir_all(home.job(id)).unwrap();
        store::write_json(&home.job(id).join("state.json"), &doc).unwrap();
    }

    fn repo(dir: &Path) -> Option<()> {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        ] {
            workspace::git(dir, args).filter(|c| c.ok())?;
        }
        Some(())
    }

    #[test]
    fn worktrees_go_when_unused_and_nothing_is_lost() {
        let root = std::env::temp_dir().join(format!("hufu-prune-{}", hufu_contract::time::new_id("t")));
        let work = root.join("work");
        if repo(&work).is_none() {
            return;
        }
        let home = Home::at(root.join("home"));
        home.ensure().unwrap();
        let tree = |id: &str| workspace::create_worktree(&home, &work, id).unwrap();
        // Ended 40 days ago, with a change nobody committed.
        let old = tree("j_old");
        std::fs::write(old.path.join("late.txt"), "edited by hand\n").unwrap();
        job(&home, "j_old", Some(40), &work, Some(&old));
        // Ended yesterday.
        let recent = tree("j_recent");
        job(&home, "j_recent", Some(1), &work, Some(&recent));
        // Still running, though it started long ago.
        let running = tree("j_running");
        job(&home, "j_running", None, &work, Some(&running));
        // Ended 40 days ago, but a follow-up went on in it yesterday.
        let reused = tree("j_reused");
        job(&home, "j_reused", Some(40), &work, Some(&reused));
        job(&home, "j_follow", Some(1), &reused.path, None);
        // Left behind with no record at all.
        std::fs::create_dir_all(home.worktrees().join("j_orphan")).unwrap();
        std::fs::write(home.worktrees().join("j_orphan").join("x"), "x").unwrap();
        // A record directory still being written.
        std::fs::create_dir_all(home.job("j_partial")).unwrap();

        let config = Config::default();
        let dry =
            prune(&home, &config, &PruneOptions { dry_run: true, measure: true, ..PruneOptions::default() }).unwrap();
        assert_eq!(dry.removed_worktrees, [old.path.display().to_string()], "{dry:?}");
        assert_eq!(dry.removed_jobs, ["j_old"]);
        assert_eq!(dry.kept_for_worktree, ["j_reused"]);
        assert!(dry.freed_bytes > 0 && dry.disk.as_ref().unwrap().worktrees_bytes > 0, "{dry:?}");
        assert_eq!(dry.limits.worktrees, "30d");
        assert!(old.path.exists() && home.job("j_old").exists(), "a dry run removed something");

        let done = prune(&home, &config, &PruneOptions::default()).unwrap();
        assert_eq!(done.removed_worktrees, dry.removed_worktrees);
        assert_eq!(done.saved_worktrees.len(), 1, "{done:?}");
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert!(!old.path.exists() && !home.job("j_old").exists());
        let kept = workspace::git(&work, &["show", "hufu/j_old:late.txt"]).unwrap();
        assert!(kept.ok() && kept.stdout.contains("edited by hand"), "the branch keeps the uncommitted change");
        for t in [&recent, &running, &reused] {
            assert!(t.path.exists(), "{} was removed", t.path.display());
        }

        // Everything that is not in use, now. The running job's worktree stays.
        let all = PruneOptions { worktrees_older_than: Some(Some(Duration::ZERO)), ..PruneOptions::default() };
        let done = prune(&home, &config, &all).unwrap();
        assert_eq!(done.removed_worktrees.len(), 3, "{done:?}");
        assert!(running.path.exists() && !recent.path.exists() && !reused.path.exists());
        assert!(!home.worktrees().join("j_orphan").exists());
        assert_eq!(done.removed_jobs, ["j_reused"], "a record goes once its worktree has gone");
        assert!(home.job("j_recent").exists(), "a young record stays");
        assert!(home.job("j_partial").exists(), "a record being written stays");
        // A branch with work of its own stays; one whose commits are all elsewhere goes along.
        assert_eq!(done.removed_branches, ["hufu/j_recent", "hufu/j_reused"], "{done:?}");
        let branches = workspace::git(&work, &["branch", "--list", "hufu/*"]).unwrap().stdout;
        let left: Vec<&str> = branches.lines().map(|l| l.trim_start_matches(['*', '+', ' '])).collect();
        assert_eq!(left, ["hufu/j_old", "hufu/j_running"], "{branches}");

        // `off` keeps worktrees even when their records go along.
        let off = PruneOptions {
            worktrees_older_than: Some(None),
            older_than: Some(Duration::ZERO),
            ..PruneOptions::default()
        };
        let done = prune(&home, &config, &off).unwrap();
        assert!(done.removed_worktrees.is_empty() && running.path.exists());
        assert_eq!(done.limits.worktrees, "off");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn work_nobody_can_finish_is_ended_and_then_reclaimed() {
        let root = std::env::temp_dir().join(format!("hufu-abandon-{}", hufu_contract::time::new_id("t")));
        let home = Home::at(root.join("home"));
        home.ensure().unwrap();
        let queued = |id: &str, days: u64| {
            let doc = json!({
                "v": 1, "id": id, "state": "queued", "title": id, "agent": "codex", "profile": "codex",
                "adapter": "codex-cli", "permission": "read-only", "cwd": root.display().to_string(),
                "created_at": ago(days),
            });
            std::fs::create_dir_all(home.job(id)).unwrap();
            store::write_json(&home.job(id).join("state.json"), &doc).unwrap();
        };
        // Held 40 days ago and never started; held yesterday.
        queued("j_stuck", 40);
        queued("j_fresh", 1);
        // A mission paused 40 days ago, one paused yesterday.
        let mission = |id: &str, days: u64| {
            let doc = json!({
                "v": 1, "id": id, "title": id, "goal": "g", "advisor": "caller", "executors": ["codex"],
                "cwd": root.display().to_string(), "workdir": root.display().to_string(), "state": "paused",
                "policy": {"review": "never", "max_tier": "read-only", "acceptance_commands": [], "allowed_grants": [],
                           "budgets": serde_json::to_value(crate::config::Budgets::default()).unwrap(), "max_parallel": 1},
                "created_at": ago(days + 1), "heartbeat_at": ago(days),
            });
            std::fs::create_dir_all(home.mission(id)).unwrap();
            store::write_json(&home.mission(id).join("mission.json"), &doc).unwrap();
        };
        mission("m_stuck", 40);
        mission("m_fresh", 1);
        // Leftovers: a rotation counter of a pool that is gone.
        std::fs::write(home.run().join("rr-gone"), "3").unwrap();

        let config = Config::default();
        let dry = prune(&home, &config, &PruneOptions { dry_run: true, ..PruneOptions::default() }).unwrap();
        assert_eq!(dry.abandoned, ["j_stuck", "m_stuck"], "{dry:?}");
        assert_eq!(store::load_state(&home, "j_stuck").unwrap().state, store::State::Queued, "a dry run changed it");

        let done = prune(&home, &config, &PruneOptions::default()).unwrap();
        assert_eq!(done.abandoned, ["j_stuck", "m_stuck"], "{done:?}");
        let job = store::load_state(&home, "j_stuck").unwrap();
        assert_eq!((job.state, job.reason.as_deref()), (store::State::Cancelled, Some("abandoned")));
        assert!(store::inbox_closed(&home, "j_stuck"), "a message to it now continues it in a new job");
        assert_eq!(store::load_state(&home, "j_fresh").unwrap().state, store::State::Queued);
        let m = mission::load(&home, "m_stuck").unwrap();
        assert!(m.state.is_terminal() && m.reason.as_deref() == Some("abandoned"), "{m:?}");
        assert!(!mission::load(&home, "m_fresh").unwrap().state.is_terminal());
        assert!(done.removed_leftovers.iter().any(|p| p.ends_with("rr-gone")), "{done:?}");
        assert!(!home.run().join("rr-gone").exists());

        // Ended, they are finished records: the next cleanup past the limit takes them.
        let now = PruneOptions { older_than: Some(Duration::ZERO), ..PruneOptions::default() };
        let later = prune(&home, &config, &now).unwrap();
        assert!(later.removed_jobs.contains(&"j_stuck".to_string()), "{later:?}");
        assert!(later.removed_missions.contains(&"m_stuck".to_string()), "{later:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_automatic_cleanup_runs_once_an_hour() {
        let root = std::env::temp_dir().join(format!("hufu-auto-{}", hufu_contract::time::new_id("t")));
        let home = Home::at(&root);
        home.ensure().unwrap();
        assert!(auto_due(&home));
        let first = auto_if_due(&home, &Config::default());
        assert!(first.is_some());
        assert!(!auto_due(&home), "{:?}", last_auto(&home));
        assert!(auto_if_due(&home, &Config::default()).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sizes_and_limits_are_spelled_for_people() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1500), "1.5 kB");
        assert_eq!(human_bytes(2_340_000_000), "2.3 GB");
        assert_eq!(spell(days(30)), "30d");
        assert_eq!(spell(Duration::from_secs(7200)), "2h");
        assert_eq!(spell(Duration::from_secs(90)), "90s");
        assert_eq!(spell(Duration::ZERO), "0s");
        assert_eq!(crate::config::parse_limit("off"), Ok(None));
        assert_eq!(crate::config::parse_limit("7d"), Ok(Some(days(7))));
        assert!(crate::config::parse_limit("soon").is_err());
        let mut config = Config::default();
        assert_eq!(config.retention.worktree_limit(), Some(days(30)));
        config.retention.worktree_max_age = "soon".into();
        assert_eq!(config.retention.worktree_limit(), None, "a value that cannot be read removes nothing");
    }
}
