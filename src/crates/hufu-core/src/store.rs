//! The job store: one directory per job, written atomically, readable by any later process.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hufu_contract::time::{now_ms, now_rfc3339, parse_rfc3339};
use hufu_contract::{DeniedAction, Effort, Event, SessionRef, Tier, ToolFailure, Usage, proc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::Home;
use crate::error::{HufuError, IoContext, Result};
use crate::spec::JobSpec;
use crate::tally::CheckOutcome;

/// A heartbeat older than this, with no live runner, means the job is lost.
pub const STALE_AFTER: Duration = Duration::from_secs(30);
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);

/// `STALE_AFTER`, unless `HUFU_STALE_AFTER_MS` shortens it (tests do, so they need not wait).
pub fn stale_after() -> Duration {
    std::env::var("HUFU_STALE_AFTER_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(STALE_AFTER)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Starting,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Lost,
}

impl State {
    pub fn is_terminal(self) -> bool {
        matches!(self, State::Succeeded | State::Failed | State::Cancelled | State::TimedOut | State::Lost)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Starting => "starting",
            State::Running => "running",
            State::Succeeded => "succeeded",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
            State::TimedOut => "timed_out",
            State::Lost => "lost",
        }
    }
}

/// Whether the work was accepted. Separate from the state: a job can succeed and be rejected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    #[default]
    Unchecked,
    Accepted,
    Rejected,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Unchecked => "unchecked",
            Verdict::Accepted => "accepted",
            Verdict::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// Where the agent actually ran.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub worktree: bool,
}

/// `state.json`: the current state of a job, rewritten atomically as it changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobState {
    pub v: u32,
    pub id: String,
    pub state: State,
    #[serde(default)]
    pub verdict: Verdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub title: String,
    /// The name the task asked for: a profile or a pool.
    pub agent: String,
    /// The profile actually in use.
    pub profile: String,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    pub permission: Tier,
    pub cwd: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pid: Option<u32>,
    #[serde(default)]
    pub attempt: u32,
    /// `daemon` while the job waits for the daemon to start its runner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// The turn the agent is on. A job takes another turn for each batch of messages the
    /// requester sends while it runs (`hufu send`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turn: u32,
    /// A question to the requester the agent waits with (`approvals: ask`). See
    /// [`crate::approval::open`] for whether it still needs an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<crate::approval::OpenAsk>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl JobState {
    /// Seconds from start (or creation) to finish (or now).
    pub fn elapsed_s(&self) -> u64 {
        let start = self.started_at.as_deref().or(Some(self.created_at.as_str())).and_then(parse_rfc3339).unwrap_or(0);
        let end = self.finished_at.as_deref().and_then(parse_rfc3339).unwrap_or_else(now_ms);
        end.saturating_sub(start) / 1000
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub profile: String,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub effort: Effort,
    pub permission: Option<Tier>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Timing {
    pub queued_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub finished_at: String,
    pub duration_s: u64,
}

/// `result.json`: the result envelope, written once at the terminal state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobResult {
    pub v: u32,
    pub job: String,
    pub state: State,
    pub verdict: Verdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub title: String,
    pub agent: AgentInfo,
    #[serde(default)]
    pub final_message: Option<String>,
    #[serde(default)]
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub changes: Changes,
    #[serde(default)]
    pub denied_actions: Vec<DeniedAction>,
    /// Tools of MCP servers that failed for the agent, and what they said.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_failures: Vec<ToolFailure>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionRef>,
    /// What the agent had counted for that session when the job ended, if it keeps running totals:
    /// a follow-up takes it off its own figures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_usage: Option<Usage>,
    pub timing: Timing,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tally: Vec<CheckOutcome>,
    #[serde(default)]
    pub attempts: u32,
    /// Turns the agent took: one, plus one for each batch of messages sent while it ran.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turns: u32,
    /// Child jobs, for example computer-use steps handed to a dedicated agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// File primitives
// ---------------------------------------------------------------------------------------------

pub(crate) fn retry<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    // On Windows a rename or read can briefly collide with another process holding the file.
    let mut last = None;
    for attempt in 0..8 {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(5 * (attempt + 1)));
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("retry failed")))
}

/// Writes a file by writing a temporary sibling and renaming it over the target. The bytes are on
/// the disk itself when this returns.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    replace(path, bytes, |f| f.sync_all())
}

fn replace(path: &Path, bytes: &[u8], sync: impl Fn(&std::fs::File) -> std::io::Result<()>) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // The counter keeps two threads of one process apart within the same millisecond.
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{}.{seq}.tmp", std::process::id(), now_ms()));
    {
        let mut f = std::fs::File::create(&tmp).at(&tmp)?;
        f.write_all(bytes).at(&tmp)?;
        sync(&f).ok();
    }
    retry(|| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        HufuError::internal(format!("{}: {e}", path.display()))
    })
}

/// Like [`write_atomic`], for a file that belongs to the user, such as an agent's settings: a
/// symbolic link (dotfiles kept in a repository) stays one and its target gets the new text, and
/// the file keeps its permissions, as it may hold keys.
pub fn write_user_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mode = std::fs::metadata(&real).ok().map(|m| m.permissions());
    replace(&real, bytes, |f| {
        if let Some(mode) = mode.clone().filter(|m| !m.readonly()) {
            let _ = f.set_permissions(mode);
        }
        f.sync_all()
    })
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| HufuError::internal(e.to_string()))?;
    write_atomic(path, &bytes)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = retry(|| std::fs::read(path)).at(path)?;
    serde_json::from_slice(&bytes).map_err(|e| HufuError::internal(format!("{}: {e}", path.display())))
}

// ---------------------------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------------------------

/// Creates the job directory with its spec and a `queued` state.
pub fn create_job(home: &Home, spec: &JobSpec) -> Result<JobState> {
    home.ensure()?;
    let dir = home.job(&spec.id);
    std::fs::create_dir_all(dir.join("raw")).at(&dir)?;
    write_json(&dir.join("spec.json"), spec)?;
    let state = JobState {
        v: hufu_contract::FORMAT_VERSION,
        id: spec.id.clone(),
        state: State::Queued,
        verdict: Verdict::Unchecked,
        reason: None,
        detail: None,
        title: spec.title.clone(),
        agent: spec.agent.clone(),
        profile: spec.profile.name.clone(),
        adapter: spec.profile.adapter.clone(),
        agent_version: None,
        permission: spec.permission,
        cwd: spec.cwd.display().to_string(),
        created_at: now_rfc3339(),
        started_at: None,
        finished_at: None,
        heartbeat_at: None,
        runner_pid: None,
        agent_pid: None,
        attempt: 0,
        queue: None,
        last_activity: None,
        last_activity_at: None,
        workspace: None,
        mission: spec.mission.clone(),
        parent: spec.parent.clone(),
        labels: spec.labels.clone(),
        turn: 0,
        ask: None,
    };
    save_state(home, &state)?;
    Ok(state)
}

pub fn save_state(home: &Home, state: &JobState) -> Result<()> {
    write_json(&home.job(&state.id).join("state.json"), state)
}

/// Saves the state of a job that runs, for its heartbeat and its last activity: once a second at
/// most, and the next one replaces it, so it does not wait for the disk.
pub fn save_heartbeat(home: &Home, state: &JobState) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| HufuError::internal(e.to_string()))?;
    replace(&home.job(&state.id).join("state.json"), &bytes, proc::sync_in_order)
}

pub fn load_spec(home: &Home, id: &str) -> Result<JobSpec> {
    read_json(&home.job(id).join("spec.json"))
}

/// Loads a job's state. A job whose runner died is rewritten as `lost` on the way.
pub fn load_state(home: &Home, id: &str) -> Result<JobState> {
    let path = home.job(id).join("state.json");
    if !path.exists() {
        return Err(HufuError::usage(format!("no such job `{id}`; list jobs with `hufu status --all`")));
    }
    let mut state: JobState = read_json(&path)?;
    if is_lost(home, &state) {
        state.state = State::Lost;
        state.reason = Some(hufu_contract::reason::RUNNER_DIED.into());
        state.detail = Some("the runner process is gone and its heartbeat stopped".into());
        state.finished_at = Some(now_rfc3339());
        state.agent_pid = None;
        save_state(home, &state)?;
        release_slots_of(home, id);
        close_inbox(home, id);
    }
    Ok(state)
}

/// Takes the lock at `path` for as long as the returned file is open. The system lets go of it when
/// the process ends, however it ends. `Ok(None)`: another process holds it. An error: this file
/// system has no locks.
pub fn hold(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    // Whoever looks whether the lock is held takes it for a moment (see [`held`]).
    for _ in 0..20 {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(25)),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(None)
}

/// Whether a process holds the lock at `path`. `None` when that cannot be told: nothing ever took
/// it (a process from before Hufu had these locks), or the file system has none.
fn held(path: &Path) -> Option<bool> {
    let file = std::fs::OpenOptions::new().write(true).open(path).ok()?;
    match file.try_lock() {
        Ok(()) => Some(false),
        Err(std::fs::TryLockError::WouldBlock) => Some(true),
        Err(std::fs::TryLockError::Error(_)) => None,
    }
}

/// Whether the process `pid`, which took the lock at `path`, still runs. The process id alone does
/// not say: after a restart of the machine another program can have it.
pub fn holder_alive(path: &Path, pid: u32) -> bool {
    proc::pid_alive(pid) && held(path) != Some(false)
}

/// The lock a job's runner holds while it runs.
pub fn runner_lock(home: &Home, id: &str) -> PathBuf {
    home.job(id).join("runner.lock")
}

fn is_lost(home: &Home, state: &JobState) -> bool {
    if state.state.is_terminal() {
        return false;
    }
    let Some(pid) = state.runner_pid else {
        // No runner yet: either the daemon will start one, or `hufu run` is about to.
        return false;
    };
    let beat = state.heartbeat_at.as_deref().and_then(parse_rfc3339).unwrap_or(0);
    let stale = now_ms().saturating_sub(beat) > stale_after().as_millis() as u64;
    stale && !holder_alive(&runner_lock(home, &state.id), pid)
}

fn release_slots_of(home: &Home, id: &str) {
    if let Ok(entries) = std::fs::read_dir(home.slots()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(id) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// All job ids, oldest first. Ids sort by creation time.
pub fn job_ids(home: &Home) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(home.jobs())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("state.json").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    ids
}

/// All jobs, oldest first. Unreadable records are skipped rather than failing the listing.
pub fn list_jobs(home: &Home) -> Vec<JobState> {
    let mut jobs: Vec<JobState> = job_ids(home).iter().filter_map(|id| load_state(home, id).ok()).collect();
    // Ids only sort to the second; the creation time breaks ties.
    jobs.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    jobs
}

/// Reads the jobs that have not ended again and again without reading every finished one each time:
/// a store holds a few live jobs among thousands of finished ones. A job never leaves its final
/// state, except that the daemon starts a lost one again, which it does before it settles it here.
#[derive(Default)]
pub struct OpenJobs {
    settled: std::collections::HashSet<String>,
}

impl OpenJobs {
    /// Every job that is not settled yet, oldest first.
    pub fn load(&mut self, home: &Home) -> Vec<JobState> {
        let mut present = std::collections::HashSet::new();
        let mut jobs = Vec::new();
        for entry in std::fs::read_dir(home.jobs()).into_iter().flatten().flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if !self.settled.contains(&id)
                && let Ok(state) = load_state(home, &id)
            {
                jobs.push(state);
            }
            present.insert(id);
        }
        self.settled.retain(|id| present.contains(id));
        jobs.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
        jobs
    }

    /// Leaves a finished job out from now on.
    pub fn settle(&mut self, id: &str) {
        self.settled.insert(id.to_string());
    }
}

/// Accepts a full job id or an unambiguous prefix.
pub fn resolve_job(home: &Home, partial: &str) -> Result<String> {
    if home.job(partial).join("state.json").exists() {
        return Ok(partial.to_string());
    }
    let with_prefix = if partial.starts_with("j_") { partial.to_string() } else { format!("j_{partial}") };
    let hits: Vec<String> =
        job_ids(home).into_iter().filter(|id| id.starts_with(&with_prefix) || id.starts_with(partial)).collect();
    match hits.len() {
        1 => Ok(hits.into_iter().next().unwrap_or_default()),
        0 => Err(HufuError::usage(format!("no such job `{partial}`; list jobs with `hufu status --all`"))),
        n => Err(HufuError::usage(format!("`{partial}` matches {n} jobs; give more of the id"))),
    }
}

/// Reads the events with a sequence number greater than `after`.
pub fn read_events(home: &Home, id: &str, after: u64) -> Vec<Event> {
    let Ok(text) = std::fs::read_to_string(home.job(id).join("events.ndjson")) else {
        return Vec::new();
    };
    text.lines().filter_map(|l| serde_json::from_str::<Event>(l).ok()).filter(|e| e.seq > after).collect()
}

/// The bytes a file gained since `offset`, up to its last line break, and the offset after them:
/// a line still being written is left for the next read. For following a file that only grows.
pub fn read_lines_from(path: &Path, offset: u64) -> (Vec<u8>, u64) {
    use std::io::{Read, Seek, SeekFrom};
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|mut f| f.seek(SeekFrom::Start(offset)).and_then(|_| f.read_to_end(&mut bytes)));
    if read.is_err() {
        return (Vec::new(), offset);
    }
    let whole = bytes.iter().rposition(|&b| b == b'\n').map(|i| i + 1).unwrap_or(0);
    bytes.truncate(whole);
    (bytes, offset + whole as u64)
}

/// The events a job wrote since byte `offset` of its event file, and where the next read starts,
/// so that following a job reads each event once instead of the whole file again.
pub fn read_events_from(home: &Home, id: &str, offset: u64) -> (Vec<Event>, u64) {
    let (bytes, next) = read_lines_from(&home.job(id).join("events.ndjson"), offset);
    let events =
        String::from_utf8_lossy(&bytes).lines().filter_map(|l| serde_json::from_str::<Event>(l).ok()).collect();
    (events, next)
}

pub fn write_result(home: &Home, result: &JobResult) -> Result<()> {
    write_json(&home.job(&result.job).join("result.json"), result)
}

pub fn load_result(home: &Home, id: &str) -> Result<Option<JobResult>> {
    let path = home.job(id).join("result.json");
    if !path.exists() {
        return Ok(None);
    }
    read_json(&path).map(Some)
}

// ---------------------------------------------------------------------------------------------
// Messages from the requester while a job runs (`hufu send`)
// ---------------------------------------------------------------------------------------------

/// The most messages one job takes. Each one can cost a turn, so this also bounds the turns.
pub const MAX_NOTES: usize = 50;
/// The longest message, in bytes.
pub const MAX_NOTE_BYTES: usize = 64 * 1024;

fn inbox(home: &Home, id: &str) -> PathBuf {
    home.job(id).join("inbox")
}

fn taken(home: &Home, id: &str) -> PathBuf {
    home.job(id).join("messages")
}

fn closed_marker(home: &Home, id: &str) -> PathBuf {
    home.job(id).join("inbox.closed")
}

/// Notes in a directory, oldest first. File names start with the send time, so they sort.
fn notes_in(dir: &Path) -> Vec<(PathBuf, hufu_contract::Note)> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            name.ends_with(".json") && !name.starts_with('.')
        })
        .collect();
    names.sort();
    names.into_iter().filter_map(|p| read_json(&p).ok().map(|n| (p, n))).collect()
}

/// Puts a message in a job's inbox. Returns the file, which the sender may withdraw while the
/// runner has not taken it.
pub fn post_note(home: &Home, id: &str, note: &hufu_contract::Note) -> Result<PathBuf> {
    let dir = inbox(home, id);
    std::fs::create_dir_all(&dir).at(&dir)?;
    let path = dir.join(format!("{:013}-{}.json", now_ms(), note.id));
    write_json(&path, note)?;
    Ok(path)
}

/// Takes a message back out of the inbox. `false` when the runner took it first: then it counts
/// as sent. Exactly one of the two wins: both move the same file, under the inbox's lock.
pub fn withdraw_note(path: &Path) -> bool {
    let _turn = path.parent().and_then(lock_inbox);
    retry(|| std::fs::remove_file(path)).is_ok()
}

/// Holds the inbox while a message is withdrawn or taken, across processes. A rename out of the
/// inbox and a removal of the same file can both report success on macOS (APFS) when they meet,
/// so the two take turns. The system lets go of the lock when the file is closed or the process
/// ends. `None` when the inbox does not exist or cannot be locked; the move alone then decides.
fn lock_inbox(dir: &Path) -> Option<std::fs::File> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".lock")).ok()?;
    file.lock().ok()?;
    Some(file)
}

/// Messages waiting in the inbox, left where they are.
pub fn waiting_notes(home: &Home, id: &str) -> Vec<hufu_contract::Note> {
    notes_in(&inbox(home, id)).into_iter().map(|(_, n)| n).collect()
}

/// Takes the waiting messages out of the inbox for delivery, oldest first. A message the sender
/// withdrew at the same moment is not among them.
pub fn claim_notes(home: &Home, id: &str) -> Vec<hufu_contract::Note> {
    let _turn = lock_inbox(&inbox(home, id));
    let waiting = notes_in(&inbox(home, id));
    if waiting.is_empty() {
        return Vec::new();
    }
    let dir = taken(home, id);
    if std::fs::create_dir_all(&dir).is_err() {
        return Vec::new();
    }
    waiting
        .into_iter()
        .filter(|(path, _)| {
            let to = dir.join(path.file_name().unwrap_or_default());
            retry(|| std::fs::rename(path, &to)).is_ok()
        })
        .map(|(_, n)| n)
        .collect()
}

/// Every message the runner has taken, oldest first.
pub fn claimed_notes(home: &Home, id: &str) -> Vec<hufu_contract::Note> {
    notes_in(&taken(home, id)).into_iter().map(|(_, n)| n).collect()
}

/// Messages a job has received or holds, taken or not.
pub fn note_count(home: &Home, id: &str) -> usize {
    let count = |dir: PathBuf| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.ends_with(".json") && !name.starts_with('.')
            })
            .count()
    };
    count(inbox(home, id)) + count(taken(home, id))
}

/// Marks the inbox closed: the job is ending and takes no more messages. A sender that finds
/// the mark after posting withdraws its message and continues the session in a new job instead.
pub fn close_inbox(home: &Home, id: &str) {
    let path = closed_marker(home, id);
    if !path.exists() {
        let _ = std::fs::write(&path, now_rfc3339());
    }
}

pub fn inbox_closed(home: &Home, id: &str) -> bool {
    closed_marker(home, id).exists()
}

/// Opens the inbox again, for a job that is put back in the queue.
pub fn reopen_inbox(home: &Home, id: &str) {
    let _ = std::fs::remove_file(closed_marker(home, id));
}

fn cancel_marker(home: &Home, id: &str) -> PathBuf {
    home.job(id).join("cancel.request")
}

/// Leaves the marker a runner watches for.
pub fn request_cancel(home: &Home, id: &str) -> Result<()> {
    let path = cancel_marker(home, id);
    std::fs::write(&path, now_rfc3339()).at(&path)
}

pub fn cancel_requested(home: &Home, id: &str) -> bool {
    cancel_marker(home, id).exists()
}

/// Whether the job's directory is no longer there.
pub fn is_gone(home: &Home, id: &str) -> bool {
    std::fs::metadata(home.job(id)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Jobs that name `id` as their parent.
pub fn children_of(home: &Home, id: &str) -> Vec<String> {
    let path = home.job(id).join("children.ndjson");
    std::fs::read_to_string(path)
        .map(|t| t.lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

/// Records a child job under its parent, so that cancelling the parent reaches it.
pub fn add_child(home: &Home, parent: &str, child: &str) -> Result<()> {
    let path = home.job(parent).join("children.ndjson");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).at(&path)?;
    writeln!(f, "{child}").at(&path)
}

pub fn remove_job(home: &Home, id: &str) -> Result<()> {
    let dir = home.job(id);
    retry(|| std::fs::remove_dir_all(&dir)).at(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_growing_file_is_read_a_whole_line_at_a_time() {
        let dir = std::env::temp_dir().join(hufu_contract::time::new_id("hufu-follow"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log");
        assert_eq!(read_lines_from(&path, 0), (Vec::new(), 0), "a file not there yet is read later");
        std::fs::write(&path, "one\ntw").unwrap();
        let (bytes, at) = read_lines_from(&path, 0);
        assert_eq!((bytes.as_slice(), at), (&b"one\n"[..], 4), "half a line waits");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let (bytes, at) = read_lines_from(&path, at);
        assert_eq!((bytes.as_slice(), at), (&b"two\nthree\n"[..], 14));
        assert_eq!(read_lines_from(&path, at), (Vec::new(), 14));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_writes_replace_and_leave_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("hufu-store-{}", hufu_contract::time::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        write_json(&path, &serde_json::json!({"a": 1})).unwrap();
        write_json(&path, &serde_json::json!({"a": 2})).unwrap();
        let back: Value = read_json(&path).unwrap();
        assert_eq!(back["a"], 2);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_message_is_either_taken_or_withdrawn_never_both() {
        use hufu_contract::{Delivery, Note};
        let home = Home::at(std::env::temp_dir().join(format!("hufu-inbox-{}", hufu_contract::time::new_id("t"))));
        std::fs::create_dir_all(home.job("j_a")).unwrap();
        let note =
            |id: &str| Note { id: id.into(), text: format!("text {id}"), mode: Delivery::Steer, at: String::new() };
        let first = post_note(&home, "j_a", &note("m1")).unwrap();
        let second = post_note(&home, "j_a", &note("m2")).unwrap();
        assert_eq!(waiting_notes(&home, "j_a").len(), 2);
        assert_eq!(note_count(&home, "j_a"), 2);
        // The sender takes the second back before the runner looks.
        assert!(withdraw_note(&second));
        let taken = claim_notes(&home, "j_a");
        assert_eq!(taken.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["m1"]);
        // Too late to take the first back: the runner has it.
        assert!(!withdraw_note(&first));
        assert!(claim_notes(&home, "j_a").is_empty(), "nothing is taken twice");
        assert_eq!(claimed_notes(&home, "j_a").len(), 1);
        assert_eq!(note_count(&home, "j_a"), 1);
        // Closing and opening again, as a requeued job does.
        assert!(!inbox_closed(&home, "j_a"));
        close_inbox(&home, "j_a");
        assert!(inbox_closed(&home, "j_a"));
        reopen_inbox(&home, "j_a");
        assert!(!inbox_closed(&home, "j_a"));
        // Many senders and one runner at once: every message ends up in exactly one place.
        let posted: Vec<PathBuf> = (0..40).map(|i| post_note(&home, "j_a", &note(&format!("n{i}"))).unwrap()).collect();
        let runner = {
            let home = home.clone();
            std::thread::spawn(move || claim_notes(&home, "j_a").len())
        };
        let withdrawn = posted.iter().filter(|p| withdraw_note(p)).count();
        let claimed = runner.join().unwrap() + claim_notes(&home, "j_a").len();
        assert_eq!(withdrawn + claimed, 40, "withdrawn {withdrawn}, claimed {claimed}");
        let _ = std::fs::remove_dir_all(&home.root);
    }

    #[test]
    fn states_know_when_they_are_terminal() {
        assert!(!State::Queued.is_terminal() && !State::Running.is_terminal());
        assert!(State::Lost.is_terminal() && State::TimedOut.is_terminal());
        assert_eq!(serde_json::to_string(&State::TimedOut).unwrap(), "\"timed_out\"");
    }
}
