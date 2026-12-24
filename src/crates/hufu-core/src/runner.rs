//! The runner: one process per job. It waits for its turn, starts the agent through an adapter,
//! watches time limits and cancellation, and writes down what happened.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hufu_contract::mailbox::note_status;
use hufu_contract::time::{now_ms, now_rfc3339, parse_duration, parse_rfc3339};
use hufu_contract::{
    Adapter, AdapterRegistry, Approver, CancelReason, CancelToken, Delivery, Event, EventBody, EventSink,
    FORMAT_VERSION, Mailbox, Note, Profile, Quota, RawStream, RunOutcome, RunStatus, SessionRef, Tier, ToolFailure,
    Unfinished, Usage, headless, proc, reason,
};

use crate::config::{self, Config, Home, Isolation, Route};
use crate::error::{HufuError, Result};
use crate::spec::JobSpec;
use crate::store::{self, AgentInfo, Changes, HEARTBEAT_EVERY, JobResult, JobState, State, Timing, Verdict};
use crate::tally::{self, CheckOutcome, Evidence};
use crate::{approval, quota, schema, slots, submit, talk, workspace};

/// The label that marks a job as a computer-use step carried out for another job.
pub const OPERATOR_LABEL: &str = "hufu.operator_for";

/// How many times one job continues a turn the agent ended without its answer
/// (`RunOutcome::unfinished`): at a refused action, or while subagents it started still worked.
pub const MAX_CONTINUES: u32 = 3;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Shared<'a> {
    home: &'a Home,
    id: &'a str,
    state: Mutex<JobState>,
    dirty: AtomicBool,
    token: Mutex<CancelToken>,
    user_cancelled: AtomicBool,
    attempt_started: Mutex<Option<Instant>>,
    /// When the first turn started, once there is a second: the time limit spans every turn.
    job_clock: Mutex<Option<Instant>>,
    last_activity: Mutex<Instant>,
    done: AtomicBool,
    timeout: Duration,
    inactivity: Duration,
    talk: Mutex<Talk>,
    /// The agent's questions to the requester.
    desk: Arc<approval::Desk>,
    /// What the agent said about its account's limits during the current turn.
    quota: Mutex<Option<Quota>>,
}

/// The requester's messages during one job (`hufu send`). See `talk.rs` for the lifecycle.
#[derive(Default)]
struct Talk {
    /// A turn is running now. Between turns the runner itself takes the messages.
    running: bool,
    /// The adapter of the current turn takes messages itself.
    mailbox: Option<Mailbox>,
    /// The runner may stop the turn at a tool-call boundary for a message: the agent's session
    /// survives a stop.
    stop_for_steer: bool,
    /// The runner may stop the turn at once for an interrupt.
    stop_for_interrupt: bool,
    /// The current turn was stopped for an interrupt.
    interrupted: bool,
    /// Taken from the inbox, not yet with the agent.
    held: Vec<Note>,
    /// Messages the agent has.
    delivered: BTreeSet<String>,
    /// Tool calls of this turn that started and have not finished.
    open_tools: BTreeSet<String>,
}

impl Shared<'_> {
    fn save(&self) {
        let mut state = lock(&self.state);
        state.heartbeat_at = Some(now_rfc3339());
        // How a job ended must be on the disk; that it still runs need not be.
        let _ = if state.state.is_terminal() {
            store::save_state(self.home, &state)
        } else {
            store::save_heartbeat(self.home, &state)
        };
    }

    fn update(&self, change: impl FnOnce(&mut JobState)) {
        {
            let mut state = lock(&self.state);
            change(&mut state);
        }
        self.save();
    }

    fn token(&self) -> CancelToken {
        lock(&self.token).clone()
    }

    fn cancelled(&self) -> bool {
        self.user_cancelled.load(Ordering::SeqCst)
    }

    /// Sleeps unless the job is cancelled first. Returns false when it was.
    fn sleep(&self, total: Duration) -> bool {
        let until = Instant::now() + total;
        while Instant::now() < until {
            if self.cancelled() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100).min(until.saturating_duration_since(Instant::now())));
        }
        !self.cancelled()
    }

    /// The time limit, counted from the start of the first turn, has passed.
    fn over_time(&self) -> bool {
        lock(&self.job_clock).is_some_and(|t| t.elapsed() > self.timeout)
    }

    fn has_running_children(&self) -> bool {
        store::children_of(self.home, self.id)
            .iter()
            .any(|c| store::load_state(self.home, c).map(|s| !s.state.is_terminal()).unwrap_or(false))
    }
}

fn watchdog(shared: &Shared, sink: &JobSink) {
    let mut last_save = Instant::now();
    while !shared.done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(150));
        // A job whose directory was removed can take no cancel and give no result any more.
        if !shared.cancelled()
            && (store::cancel_requested(shared.home, shared.id) || store::is_gone(shared.home, shared.id))
        {
            shared.user_cancelled.store(true, Ordering::SeqCst);
            shared.token().cancel(CancelReason::User);
            for child in store::children_of(shared.home, shared.id) {
                let _ = store::request_cancel(shared.home, &child);
            }
        }
        if shared.over_time() {
            shared.token().cancel(CancelReason::Timeout);
        }
        watch_inbox(shared, sink);
        // The agent waits for the requester, which is not silence. The time limit goes on.
        let ask = shared.desk.open();
        if ask.is_some() {
            *lock(&shared.last_activity) = Instant::now();
        }
        if lock(&shared.state).ask.as_ref().map(|a| &a.id) != ask.as_ref().map(|a| &a.id) {
            shared.update(|s| s.ask = ask);
        }
        let started = *lock(&shared.attempt_started);
        if let Some(started) = started {
            if started.elapsed() > shared.timeout {
                shared.token().cancel(CancelReason::Timeout);
            } else if lock(&shared.last_activity).elapsed() > shared.inactivity {
                if shared.has_running_children() {
                    *lock(&shared.last_activity) = Instant::now();
                } else {
                    shared.token().cancel(CancelReason::Inactivity);
                }
            }
        }
        let dirty = shared.dirty.load(Ordering::SeqCst);
        if last_save.elapsed() >= HEARTBEAT_EVERY || (dirty && last_save.elapsed() >= Duration::from_secs(1)) {
            shared.dirty.store(false, Ordering::SeqCst);
            shared.save();
            last_save = Instant::now();
        }
    }
}

/// Hands the requester's messages to a running turn: into the adapter's mailbox when it takes
/// them live, or, for an interrupt, by stopping the turn so that the next one carries it. Steer
/// messages for the other adapters wait for a tool-call boundary (see `JobSink::emit`).
fn watch_inbox(shared: &Shared, sink: &JobSink) {
    let received = {
        let mut talk = lock(&shared.talk);
        if !talk.running {
            return;
        }
        match talk.mailbox.clone() {
            Some(mailbox) if !mailbox.is_closed() => {
                // Taken and handed over under the lock, so the runner, which takes what is left
                // under the same lock when the turn ends, never misses one.
                let notes = store::claim_notes(shared.home, shared.id);
                for note in &notes {
                    if let Err(back) = mailbox.push(note.clone()) {
                        talk.held.push(back);
                    }
                }
                notes
            }
            Some(_) => Vec::new(),
            None => {
                if talk.stop_for_interrupt
                    && !talk.interrupted
                    && store::waiting_notes(shared.home, shared.id).iter().any(|n| n.mode == Delivery::Interrupt)
                {
                    talk.interrupted = true;
                    shared.token().cancel(CancelReason::Redirect);
                }
                Vec::new()
            }
        }
    };
    for note in &received {
        sink.emit(note_event(note, note_status::RECEIVED, None));
    }
}

fn note_event(note: &Note, status: &str, via: Option<&str>) -> EventBody {
    EventBody::RequesterMessage {
        id: note.id.clone(),
        mode: note.mode,
        status: status.to_string(),
        via: via.map(str::to_string),
    }
}

/// The most of an agent's untouched output kept per stream and job. The normalized events are
/// kept whole; this only bounds the raw copy of an agent that prints without end.
const RAW_LOG_LIMIT: u64 = 64 * 1024 * 1024;

fn raw_limit() -> u64 {
    std::env::var("HUFU_RAW_LOG_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(RAW_LOG_LIMIT)
}

struct JobSink<'a, 'b> {
    shared: &'a Shared<'b>,
    events: Mutex<(Option<File>, u64)>,
    /// The file and the bytes written to it so far.
    stdout: Mutex<(Option<File>, u64)>,
    stderr: Mutex<(Option<File>, u64)>,
    raw_limit: u64,
}

fn append(path: &Path) -> Option<File> {
    std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
}

fn sized(path: &Path) -> (Option<File>, u64) {
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    (append(path), len)
}

impl<'a, 'b> JobSink<'a, 'b> {
    fn open(shared: &'a Shared<'b>) -> JobSink<'a, 'b> {
        let dir = shared.home.job(shared.id);
        let _ = std::fs::create_dir_all(dir.join("raw"));
        let seq = store::read_events(shared.home, shared.id, 0).last().map(|e| e.seq).unwrap_or(0);
        JobSink {
            shared,
            events: Mutex::new((append(&dir.join("events.ndjson")), seq)),
            stdout: Mutex::new(sized(&dir.join("raw").join("stdout.log"))),
            stderr: Mutex::new(sized(&dir.join("raw").join("stderr.log"))),
            raw_limit: raw_limit(),
        }
    }
}

impl JobSink<'_, '_> {
    /// Follows tool calls, so that a steer message can be delivered at the next boundary, and the
    /// messages the agent got.
    fn after(&self, body: &Option<EventBody>) {
        match body {
            Some(EventBody::ToolCall { id, status, .. }) => {
                let boundary = {
                    let mut talk = lock(&self.shared.talk);
                    if matches!(status.as_str(), "pending" | "in_progress") {
                        talk.open_tools.insert(id.clone());
                        false
                    } else {
                        talk.open_tools.remove(id);
                        talk.running && talk.stop_for_steer && talk.mailbox.is_none() && talk.open_tools.is_empty()
                    }
                };
                // The agent's tool calls have finished: the point where Claude Code hands over a
                // message typed while it works. Stop here and continue the session with it.
                if boundary {
                    let waiting = store::waiting_notes(self.shared.home, self.shared.id);
                    if waiting.iter().any(|n| n.mode != Delivery::Queue) {
                        // An interrupt the watchdog has not seen yet stops the turn here: it is
                        // still an interrupt, and the next turn says so.
                        if waiting.iter().any(|n| n.mode == Delivery::Interrupt) {
                            let mut talk = lock(&self.shared.talk);
                            if talk.stop_for_interrupt {
                                talk.interrupted = true;
                            }
                        }
                        self.shared.token().cancel(CancelReason::Redirect);
                    }
                }
            }
            Some(EventBody::RequesterMessage { id, status, .. }) if status == note_status::DELIVERED => {
                lock(&self.shared.talk).delivered.insert(id.clone());
            }
            _ => {}
        }
    }
}

impl EventSink for JobSink<'_, '_> {
    fn emit(&self, mut body: EventBody) {
        *lock(&self.shared.last_activity) = Instant::now();
        // The runner stopped this turn: to hand the agent a message, because the requester cancelled
        // the job, or at a time limit. How the agent reports that stop (agy prints status `ERROR`,
        // error `interrupted`) is the expected end of the turn, not a failure of its own; the job's
        // state says why it ended. The raw log keeps the report.
        if matches!(body, EventBody::Error { .. }) && self.shared.token().is_cancelled() {
            return;
        }
        // An adapter that takes messages live starts its own turns; the job numbers them.
        if let EventBody::Turn { n, .. } = &mut body {
            let mut state = lock(&self.shared.state);
            if *n == 0 {
                *n = state.turn + 1;
            }
            state.turn = state.turn.max(*n);
            self.shared.dirty.store(true, Ordering::SeqCst);
        }
        if let EventBody::Quota { quota } = &body {
            lock(&self.shared.quota).get_or_insert_default().merge(quota);
        }
        let summary = match &body {
            EventBody::JobState { .. } | EventBody::Usage { .. } | EventBody::Quota { .. } => None,
            other => Some(other.summary()),
        };
        let kept = match &body {
            EventBody::ToolCall { .. } | EventBody::RequesterMessage { .. } => Some(body.clone()),
            _ => None,
        };
        {
            let mut guard = lock(&self.events);
            guard.1 += 1;
            let event = Event { v: FORMAT_VERSION, seq: guard.1, ts: now_rfc3339(), body };
            if let (Some(file), Ok(line)) = (guard.0.as_mut(), serde_json::to_string(&event)) {
                let _ = writeln!(file, "{line}");
            }
        }
        if let Some(text) = summary {
            let mut state = lock(&self.shared.state);
            state.last_activity = Some(text);
            state.last_activity_at = Some(now_rfc3339());
            self.shared.dirty.store(true, Ordering::SeqCst);
        }
        self.after(&kept);
    }

    fn raw(&self, stream: RawStream, line: &str) {
        *lock(&self.shared.last_activity) = Instant::now();
        let mut guard = match stream {
            RawStream::Stdout => lock(&self.stdout),
            RawStream::Stderr => lock(&self.stderr),
        };
        let (file, written) = &mut *guard;
        let Some(f) = file.as_mut() else {
            return;
        };
        let size = line.len() as u64 + 1;
        if *written + size <= self.raw_limit {
            let _ = writeln!(f, "{line}");
            *written += size;
        } else {
            let _ = writeln!(
                f,
                "[hufu] the agent's output beyond {} bytes is not kept here; events.ndjson has the whole job",
                self.raw_limit
            );
            *file = None;
        }
    }

    fn child_started(&self, pid: u32) {
        lock(&self.shared.state).agent_pid = Some(pid);
        self.shared.dirty.store(true, Ordering::SeqCst);
    }
}

/// What a job ended with, before it is written down.
struct End {
    state: State,
    reason: Option<String>,
    detail: Option<String>,
    outcome: Option<RunOutcome>,
    profile: Profile,
    primary: bool,
    version: Option<String>,
    usage: Usage,
    /// The running totals of the sessions this job worked in, by session id.
    totals: BTreeMap<String, Usage>,
    attempts: u32,
    changes: Changes,
    tally: Vec<CheckOutcome>,
    verdict: Verdict,
    warnings: Vec<String>,
    turns: u32,
}

impl End {
    fn new(spec: &JobSpec) -> End {
        End {
            state: State::Failed,
            reason: None,
            detail: None,
            outcome: None,
            profile: spec.profile.clone(),
            primary: true,
            version: None,
            usage: Usage::default(),
            totals: BTreeMap::new(),
            attempts: 0,
            changes: Changes::default(),
            tally: Vec::new(),
            verdict: Verdict::Unchecked,
            warnings: spec.warnings.clone(),
            turns: 0,
        }
    }

    fn fail(mut self, why: &str, detail: impl Into<String>) -> End {
        self.state = State::Failed;
        self.reason = Some(why.to_string());
        self.detail = Some(detail.into());
        self
    }

    /// Adds what one agent run used. Figures the agent counts for its whole session hold what
    /// earlier runs already reported: earlier ones of this job, or of the job it follows.
    fn account(&mut self, sink: &JobSink, home: &Home, spec: &JobSpec, outcome: &RunOutcome) {
        let mut own = outcome.usage.clone().unwrap_or_default();
        if let Some(session) = &outcome.session {
            if !self.totals.contains_key(&session.id)
                && let Some(parent) = &spec.parent
                && let Ok(Some(previous)) = store::load_result(home, parent)
                // A copy of a session starts with the running total of the original, and every attempt
                // makes a copy of its own.
                && previous.session.is_some_and(|s| s.id == session.id || spec.fork)
                && let Some(total) = previous.session_usage
            {
                self.totals.insert(session.id.clone(), total);
            }
            if let Some(total) = &outcome.session_usage {
                let before = self.totals.insert(session.id.clone(), total.clone()).unwrap_or_default();
                own.add(&total.since(&before));
                sink.emit(EventBody::Usage { usage: own.clone() });
            }
        }
        self.usage.add(&own);
    }

    fn cancelled(mut self) -> End {
        self.state = State::Cancelled;
        self.reason = Some(reason::CANCELLED.to_string());
        self.detail = None;
        self
    }
}

fn wants<'a>(config: &Config, spec: &'a JobSpec, profile: &'a Profile, since: u64) -> slots::Want<'a> {
    let operator = spec.labels.contains_key(OPERATOR_LABEL);
    let own_display = spec.computer_use.as_ref().map(|p| p.route == Route::Executor).unwrap_or(false);
    slots::Want {
        job: &spec.id,
        since,
        profile: &profile.name,
        // A computer-use step runs while its parent holds a slot; counting it would deadlock a full queue.
        counted: !operator,
        display: operator || own_display,
        max_jobs: config.limits.max_concurrent_jobs.max(1),
        max_for_profile: config.limits.per_profile.get(&profile.name).copied(),
        max_display: config.capabilities.computer_use.max_concurrent,
    }
}

/// Waits for a slot, in the order jobs were submitted. `None`: the job was cancelled first.
fn acquire(shared: &Shared, config: &Config, spec: &JobSpec, profile: &Profile) -> Option<slots::Slot> {
    let since = parse_rfc3339(&lock(&shared.state).created_at).unwrap_or(0);
    let want = wants(config, spec, profile, since);
    let mut told = String::new();
    loop {
        if shared.cancelled() {
            slots::leave(shared.home, &spec.id);
            return None;
        }
        let (waits, ahead) = match slots::ask(shared.home, &want) {
            slots::Turn::Go(slot) => return Some(slot),
            slots::Turn::Wait { limit, ahead } => (waiting_for(limit, ahead, &profile.name), ahead),
        };
        if waits != told {
            shared.update(|s| {
                s.last_activity = Some(waits.clone());
                s.last_activity_at = Some(now_rfc3339());
            });
            told = waits;
        }
        shared.sleep(look_again(ahead));
    }
}

/// How long a waiting job lets pass before it looks at the slots again. A freed slot stays empty until
/// the first in line looks, so those look often. Every look reads the whole queue, so the others
/// look less often the more jobs are ahead.
fn look_again(ahead: usize) -> Duration {
    match ahead {
        0..=3 => Duration::from_millis(100),
        _ => Duration::from_millis((100 + 25 * ahead as u64).min(1500)),
    }
}

/// What a queued job says it waits for: the limit to change, and its place in the queue.
fn waiting_for(limit: Option<slots::Limit>, ahead: usize, profile: &str) -> String {
    let mut why = match limit {
        Some(slots::Limit::Jobs(n)) => vec![format!("limits.max_concurrent_jobs is {n}")],
        Some(slots::Limit::Profile(n)) => vec![format!("limits.per_profile.{profile} is {n}")],
        Some(slots::Limit::Display) => vec!["another job uses the desktop".to_string()],
        None => Vec::new(),
    };
    if ahead > 0 {
        why.push(format!("{ahead} job(s) ahead"));
    }
    match why.is_empty() {
        true => "waiting for a free slot".to_string(),
        false => format!("waiting for a free slot ({})", why.join(", ")),
    }
}

/// Failures that mean "this account or installation cannot serve right now", so another member of
/// a pool should be tried.
fn fails_over(why: &str) -> bool {
    matches!(why, reason::AUTH_REQUIRED | reason::AGENT_UNAVAILABLE | reason::RATE_LIMITED)
}

fn drive(shared: &Shared, sink: &JobSink, spec: &JobSpec, config: &Config, adapters: &dyn AdapterRegistry) -> End {
    let home = shared.home;
    let mut end = End::new(spec);
    // A job the daemon started again after its runner died goes on counting its attempts, so that
    // `retry.max_attempts` holds for it as well.
    let earlier = lock(&shared.state).clone();
    end.attempts = earlier.attempt;
    let restarted = earlier.attempt > 0;

    // 0. A continuation waits for the job it continues to end, then goes on where it left off.
    let resolved;
    let spec = match &spec.continues {
        None => spec,
        Some(previous) => {
            let mut kicks = submit::Kicks::default();
            loop {
                if shared.cancelled() {
                    return end.cancelled();
                }
                match store::load_state(home, previous) {
                    Ok(p) if !p.state.is_terminal() => {
                        kicks.due(home, &p);
                        std::thread::sleep(Duration::from_millis(300));
                    }
                    // Ended, or its record is gone: go on with what is known.
                    _ => break,
                }
            }
            resolved = continuation(home, adapters, spec, previous);
            &resolved
        }
    };

    // 1. Dependencies.
    for dep in &spec.depends_on {
        let mut kicks = submit::Kicks::default();
        loop {
            if shared.cancelled() {
                return end.cancelled();
            }
            match store::load_state(home, dep) {
                Ok(d) if d.state.is_terminal() => {
                    if d.state != State::Succeeded || d.verdict == Verdict::Rejected {
                        let how = if d.state == State::Succeeded {
                            "was rejected by its tally check".to_string()
                        } else {
                            format!("ended as {}", d.state.as_str())
                        };
                        return end.fail(reason::DEPENDENCY_FAILED, format!("dependency `{dep}` {how}"));
                    }
                    break;
                }
                Ok(d) => {
                    kicks.due(home, &d);
                    std::thread::sleep(Duration::from_millis(400));
                }
                Err(_) => {
                    return end.fail(reason::DEPENDENCY_FAILED, format!("dependency `{dep}` no longer exists"));
                }
            }
        }
    }

    // 2. A slot.
    let mut members: Vec<&Profile> = vec![&spec.profile];
    members.extend(spec.alternates.iter());
    let mut member = 0usize;
    let Some(mut slot) = acquire(shared, config, spec, members[member]) else {
        return end.cancelled();
    };
    shared.update(|s| {
        s.state = State::Starting;
        s.started_at = Some(now_rfc3339());
    });
    sink.emit(EventBody::JobState { state: State::Starting.as_str().into(), reason: None });

    // 3. The workspace.
    let mut worktree = None;
    let mut before = None;
    let run_dir: PathBuf = if spec.isolation == Isolation::Worktree {
        // A restarted job goes on in the worktree it already has, with what it did there.
        let base = earlier.workspace.as_ref().filter(|w| w.worktree).and_then(|w| w.base.clone());
        let opened = match base.and_then(|base| workspace::reopen_worktree(home, &spec.cwd, &spec.id, &base)) {
            Some(wt) => Ok(wt),
            None => workspace::create_worktree(home, &spec.cwd, &spec.id),
        };
        match opened {
            Ok(wt) => {
                let dir = wt.run_dir.clone();
                shared.update(|s| {
                    s.workspace = Some(store::WorkspaceInfo {
                        path: dir.display().to_string(),
                        repo: Some(wt.repo.display().to_string()),
                        branch: Some(wt.branch.clone()),
                        base: Some(wt.base.clone()),
                        worktree: true,
                    });
                });
                worktree = Some(wt);
                dir
            }
            Err(e) => return end.fail(reason::WORKSPACE_ERROR, e.message),
        }
    } else {
        if restarted && spec.permission >= Tier::WorkspaceWrite {
            end.warnings.push(
                "the job was started again after its runner died; the change list holds only what changed since then"
                    .into(),
            );
        }
        before = workspace::snapshot(&spec.cwd);
        shared.update(|s| {
            s.workspace = Some(store::WorkspaceInfo {
                path: spec.cwd.display().to_string(),
                repo: workspace::repo_root(&spec.cwd).map(|r| r.display().to_string()),
                branch: None,
                base: None,
                worktree: false,
            });
        });
        spec.cwd.clone()
    };

    // 4. Attempts.
    let backoff = parse_duration(&spec.retry.backoff).unwrap_or(Duration::from_secs(15));
    let mut tries_on_member = earlier.attempt;
    let mut first_started = Instant::now();
    let outcome = loop {
        let profile = members[member];
        end.attempts += 1;
        tries_on_member += 1;
        end.profile = profile.clone();
        end.primary = member == 0;
        let Some(adapter) = adapters.get(&profile.adapter) else {
            break RunOutcome::failed(reason::UNSUPPORTED, format!("unknown adapter `{}`", profile.adapter));
        };
        let probe = adapter.probe(profile);
        end.version = probe.version.clone();
        let token = CancelToken::new();
        *lock(&shared.token) = token.clone();
        if shared.cancelled() {
            token.cancel(CancelReason::User);
        }
        shared.update(|s| {
            s.state = State::Running;
            s.attempt = end.attempts;
            s.profile = profile.name.clone();
            s.adapter = profile.adapter.clone();
            s.agent_version = probe.version.clone();
            s.agent_pid = None;
        });
        sink.emit(EventBody::JobState { state: State::Running.as_str().into(), reason: None });

        let missing = submit::missing_env(profile);
        let outcome = if !missing.is_empty() {
            RunOutcome::failed(
                reason::AUTH_REQUIRED,
                format!(
                    "profile `{}` reads {} from the environment, but it is not set",
                    profile.name,
                    missing.join(", ")
                ),
            )
        } else if !probe.installed {
            // Not there, or another program under its name: starting that one could do anything.
            let said = [probe.detail.clone(), probe.hint.clone()].into_iter().flatten().collect::<Vec<_>>().join("; ");
            RunOutcome::failed(reason::AGENT_UNAVAILABLE, said)
        } else {
            // A fresh start carries every message the requester has sent so far.
            let task = with_messages(shared, sink, spec);
            first_started = Instant::now();
            end.turns = 1;
            shared.update(|s| s.turn = 1);
            run_once(shared, sink, adapters, adapter, &task, profile, member == 0, &run_dir, &token)
        };
        end.account(sink, home, spec, &outcome);
        if token.is_cancelled() || outcome.status != RunStatus::Failed {
            break outcome;
        }
        let why = outcome.reason.clone().unwrap_or_default();
        let detail = outcome.detail.clone().unwrap_or_default();
        if fails_over(&why) && member + 1 < members.len() {
            member += 1;
            tries_on_member = 0;
            let next = members[member];
            sink.emit(EventBody::warning(format!(
                "profile `{}` cannot serve ({why}: {}); switching to `{}`",
                profile.name,
                proc::tail(&detail, 200),
                next.name
            )));
            end.warnings
                .push(format!("profile `{}` could not serve ({why}); the job ran on `{}`", profile.name, next.name));
            drop(slot);
            match acquire(shared, config, spec, next) {
                Some(s) => slot = s,
                None => return end.cancelled(),
            }
            continue;
        }
        if tries_on_member < spec.retry.max_attempts && spec.retry.on.iter().any(|r| r == &why) {
            sink.emit(EventBody::warning(format!(
                "attempt {} failed ({why}); retrying in {}s",
                end.attempts,
                backoff.as_secs()
            )));
            if !shared.sleep(backoff) {
                break outcome;
            }
            continue;
        }
        break outcome;
    };

    // 4b. Messages the requester sent while the agent worked: more turns in the same session,
    //     until none is waiting. The time limit now spans every turn.
    *lock(&shared.job_clock) = Some(first_started);
    let (mut outcome, token) =
        converse(shared, sink, spec, adapters, &mut end, &run_dir, members[member], member == 0, outcome);

    // 5. What changed.
    let mut files: Vec<String> = match (&worktree, &before) {
        (Some(wt), _) => workspace::changed_since(&wt.path, &wt.base),
        (None, Some(b)) => {
            workspace::snapshot(&spec.cwd).map(|after| workspace::changed(b, &after)).unwrap_or_default()
        }
        // Without a snapshot, what the agent reported is all there is. Agents name paths either way.
        (None, None) => outcome.touched_paths.iter().map(|p| workspace::relative_to(&run_dir, p)).collect(),
    };
    files.sort();
    files.dedup();
    end.changes = Changes { files: files.clone(), branch: None, base: None, worktree: None };
    if let Some(wt) = &worktree {
        if files.is_empty() {
            // Nothing to keep: remove the copy and its branch.
            workspace::remove_worktree(&wt.repo, &wt.path);
            let _ = workspace::git(&wt.repo, &["branch", "-D", &wt.branch]);
        } else {
            workspace::commit_all(&wt.path, &format!("hufu: {} ({})", spec.title, spec.id));
            end.changes.branch = Some(wt.branch.clone());
            end.changes.base = Some(wt.base.clone());
            end.changes.worktree = Some(wt.path.display().to_string());
        }
    }

    // 6. The verdict on the run itself. A redirect only ever ends a turn, never the job.
    end.state = match (token.reason(), outcome.status) {
        (Some(CancelReason::User), _) => {
            end.reason = Some(reason::CANCELLED.into());
            State::Cancelled
        }
        (Some(CancelReason::Timeout), _) => {
            end.reason = Some(reason::TIMEOUT.into());
            end.detail = Some(format!("the job ran longer than its time limit of {}s", shared.timeout.as_secs()));
            State::TimedOut
        }
        (Some(CancelReason::Inactivity), _) => {
            end.reason = Some(reason::INACTIVITY.into());
            end.detail = Some(format!("the agent produced no output for {}s", shared.inactivity.as_secs()));
            State::TimedOut
        }
        (None | Some(CancelReason::Redirect), RunStatus::Succeeded) => State::Succeeded,
        (None | Some(CancelReason::Redirect), RunStatus::Cancelled) => {
            end.reason = Some(reason::CANCELLED.into());
            end.detail = outcome.detail.clone();
            State::Cancelled
        }
        (None | Some(CancelReason::Redirect), RunStatus::Failed) => {
            end.reason = outcome.reason.clone().or_else(|| Some(reason::AGENT_ERROR.into()));
            end.detail = outcome.detail.clone();
            State::Failed
        }
    };
    if !outcome.denied_actions.is_empty() && end.state == State::Succeeded {
        let list: Vec<String> = outcome.denied_actions.iter().map(|d| format!("{} {}", d.kind, d.tool)).collect();
        if spec.strict_permissions {
            end.state = State::Failed;
            end.reason = Some(reason::PERMISSION_DENIED.into());
            end.detail = Some(format!("the agent skipped actions for lack of permission: {}", list.join(", ")));
        } else {
            end.warnings.push(format!(
                "the agent skipped {} action(s) for lack of permission; see `denied_actions`",
                list.len()
            ));
        }
    }
    if !outcome.tool_failures.is_empty() {
        let calls: u32 = outcome.tool_failures.iter().map(|f| f.count).sum();
        end.warnings.push(format!("{calls} call(s) to MCP tools failed for the agent; see `tool_failures`"));
    }
    // Only a snapshot can hold another job's changes. Without one (a very large directory outside
    // git) the list is what this agent itself reported.
    let other_writers =
        if !files.is_empty() && before.is_some() { overlapping_writers(shared, spec) } else { Vec::new() };
    if spec.permission >= Tier::WorkspaceWrite && !other_writers.is_empty() {
        // Their changes and this job's land in one directory, and so in one change list.
        end.warnings.push(format!(
            "{} wrote to the same workspace while this job ran, so the change list can hold its changes too; `isolation: worktree` gives each job a copy of its own",
            other_writers.join(", ")
        ));
    }
    if spec.permission == Tier::ReadOnly && !files.is_empty() && !other_writers.is_empty() {
        // Another job was writing here at the same time, so the changes cannot be pinned on this one.
        end.warnings.push(format!("{} file(s) changed during this read-only job, while {} was writing to the same workspace; the read-only check could not be applied", files.len(), other_writers.join(", ")));
        end.changes.files.clear();
        files.clear();
    } else if spec.permission == Tier::ReadOnly && !files.is_empty() {
        let shown: Vec<&str> = files.iter().take(10).map(String::as_str).collect();
        end.state = State::Failed;
        end.reason = Some(reason::TIER_VIOLATED.into());
        end.detail = Some(format!(
            "the job ran at `read-only`, but {} file(s) in the workspace changed during it: {}{}",
            files.len(),
            shown.join(", "),
            if files.len() > shown.len() { ", …" } else { "" }
        ));
    }
    if end.state == State::Succeeded
        && let Some(wanted) = &spec.output_schema
    {
        match outcome.structured_output.as_mut() {
            None => {
                end.state = State::Failed;
                end.reason = Some(reason::INVALID_OUTPUT.into());
                end.detail = Some("the task asked for structured output, but the final answer contains no JSON".into());
            }
            Some(value) => {
                schema::fill_nullable(wanted, value);
                let errors = schema::validate(wanted, value);
                if !errors.is_empty() {
                    end.state = State::Failed;
                    end.reason = Some(reason::INVALID_OUTPUT.into());
                    end.detail =
                        Some(format!("the structured output does not match the schema: {}", errors.join("; ")));
                }
            }
        }
    }

    // 7. The tally check.
    if end.state == State::Succeeded && !spec.acceptance.is_empty() {
        shared.update(|s| {
            s.last_activity = Some("running acceptance checks".into());
            s.last_activity_at = Some(now_rfc3339());
        });
        let evidence = Evidence {
            workspace: &run_dir,
            changed_files: &files,
            structured_output: outcome.structured_output.as_ref(),
            denied_actions: &outcome.denied_actions,
        };
        end.tally = tally::run(&spec.acceptance, &evidence, &|| shared.cancelled());
        if shared.cancelled() {
            end.outcome = Some(outcome);
            return end.cancelled();
        }
        end.verdict = if tally::all_passed(&end.tally) { Verdict::Accepted } else { Verdict::Rejected };
        let _ = store::write_json(&home.job(&spec.id).join("tally.json"), &end.tally);
    }
    end.outcome = Some(outcome);
    drop(slot);
    end
}

/// What a continuation runs once the job it continues has ended: that job's session when it left
/// one this profile can continue, else a fresh start with the task, every message since and this
/// one; and in the place that job worked. A session is the agent's that made it, so a profile that
/// runs another agent by now starts afresh.
fn continuation(home: &Home, adapters: &dyn AdapterRegistry, spec: &JobSpec, previous: &str) -> JobSpec {
    let mut next = spec.clone();
    let session = store::load_result(home, previous).ok().flatten().and_then(|r| r.session).filter(|s| s.resumable);
    let same = store::load_state(home, previous).is_ok_and(|s| s.adapter == spec.profile.adapter);
    let can = adapters.get(&spec.profile.adapter).map(|a| a.capabilities(&spec.profile).resume).unwrap_or(false);
    match session.filter(|_| can && same) {
        Some(s) => next.resume_session = Some(s.id),
        None => {
            let (task, images, mut notes) = talk::history(home, previous);
            notes.push(Note {
                id: spec.id.clone(),
                text: spec.prompt.clone(),
                mode: Delivery::Queue,
                at: String::new(),
            });
            next.prompt = talk::fresh_prompt(&task, &notes);
            next.images = images;
            next.resume_session = None;
        }
    }
    if let Some((cwd, isolation)) = talk::follow_up_place(home, previous) {
        next.cwd = cwd;
        next.isolation = isolation;
    }
    next
}

/// Takes the waiting messages out of the inbox.
fn claim(shared: &Shared, sink: &JobSink) -> Vec<Note> {
    let notes = store::claim_notes(shared.home, shared.id);
    for note in &notes {
        sink.emit(note_event(note, note_status::RECEIVED, None));
    }
    notes
}

/// Records that the agent got these messages, once each.
fn deliver(shared: &Shared, sink: &JobSink, notes: &[Note], via: &str) {
    let fresh: Vec<&Note> = {
        let talk = lock(&shared.talk);
        notes.iter().filter(|n| !talk.delivered.contains(&n.id)).collect()
    };
    for note in fresh {
        sink.emit(note_event(note, note_status::DELIVERED, Some(via)));
    }
}

/// The task for a fresh start of this job, with every message the requester has sent so far.
fn with_messages(shared: &Shared, sink: &JobSink, spec: &JobSpec) -> JobSpec {
    claim(shared, sink);
    lock(&shared.talk).held.clear();
    let notes = store::claimed_notes(shared.home, shared.id);
    let mut task = spec.clone();
    if !notes.is_empty() {
        task.prompt = talk::fresh_prompt(&spec.prompt, &notes);
        deliver(shared, sink, &notes, "prompt");
    }
    task
}

fn fresh_token(shared: &Shared) -> CancelToken {
    let token = CancelToken::new();
    *lock(&shared.token) = token.clone();
    // The watchdog sets the flag before it cancels the token, so a cancel is never missed here.
    if shared.cancelled() {
        token.cancel(CancelReason::User);
    }
    token
}

/// Runs the agent once: one attempt of one turn.
#[allow(clippy::too_many_arguments)]
fn run_once(
    shared: &Shared,
    sink: &JobSink,
    adapters: &dyn AdapterRegistry,
    adapter: &dyn Adapter,
    spec: &JobSpec,
    profile: &Profile,
    primary: bool,
    run_dir: &Path,
    token: &CancelToken,
) -> RunOutcome {
    let mut req = match submit::run_request(shared.home, adapters, spec, profile, primary, run_dir) {
        Ok(req) => req,
        Err(e) => return RunOutcome::failed(reason::INTERNAL, e.message),
    };
    let caps = adapter.capabilities(profile);
    let mailbox = caps.live_input.then(Mailbox::new);
    req.mailbox = mailbox.clone();
    req.agent_version = lock(&shared.state).agent_version.clone();
    if caps.asks && spec.asks(profile) {
        let (desk, token, mailbox) = (shared.desk.clone(), token.clone(), mailbox.clone());
        req.approver = Some(Approver::new(move |q| desk.ask(q, &token, mailbox.as_ref())));
    }
    {
        let mut talk = lock(&shared.talk);
        talk.running = true;
        talk.mailbox = mailbox.clone();
        talk.stop_for_steer = !caps.live_input && caps.resume && caps.resume_after_stop;
        talk.stop_for_interrupt = !caps.live_input;
        talk.interrupted = false;
        talk.open_tools.clear();
    }
    *lock(&shared.last_activity) = Instant::now();
    *lock(&shared.attempt_started) = Some(Instant::now());
    let began = now_ms();
    let out = adapter.run(profile, &req, sink, token);
    *lock(&shared.attempt_started) = None;
    if let Some(news) = lock(&shared.quota).take() {
        quota::update(shared.home, profile, &news);
    }
    if out.status == RunStatus::Succeeded {
        quota::served(shared.home, profile, began);
    } else if out.reason.as_deref() == Some(reason::RATE_LIMITED) && !token.is_cancelled() {
        quota::limited(shared.home, adapters, profile, &req.env, run_dir, &|| shared.cancelled());
    }
    let mut talk = lock(&shared.talk);
    talk.running = false;
    if let Some(mailbox) = mailbox {
        // What the adapter never handed over waits for the next turn.
        let left = mailbox.close();
        talk.held.extend(left);
    }
    talk.mailbox = None;
    out
}

/// What the turns of a job reported, so that the result covers all of them.
#[derive(Default)]
struct Seen {
    denied: Vec<hufu_contract::DeniedAction>,
    failures: Vec<ToolFailure>,
    touched: Vec<String>,
    message: Option<String>,
    session: Option<SessionRef>,
}

impl Seen {
    fn absorb(&mut self, o: &RunOutcome) {
        self.denied.extend(o.denied_actions.iter().cloned());
        for failure in &o.tool_failures {
            ToolFailure::add(&mut self.failures, failure.clone());
        }
        for p in &o.touched_paths {
            if !self.touched.contains(p) {
                self.touched.push(p.clone());
            }
        }
        if o.final_message.is_some() {
            self.message = o.final_message.clone();
        }
        if o.session.is_some() {
            self.session = o.session.clone();
        }
    }
}

/// The turns after the first. While messages from the requester wait, the agent takes another
/// turn: in the same session when it has one, else from the start with the task and every
/// message, always in the same workspace. The job never waits for a message: once a turn ends
/// with none waiting, the inbox closes. Returns the last turn's outcome, carrying what every turn
/// reported, and the last turn's token.
#[allow(clippy::too_many_arguments)]
fn converse(
    shared: &Shared,
    sink: &JobSink,
    spec: &JobSpec,
    adapters: &dyn AdapterRegistry,
    end: &mut End,
    run_dir: &Path,
    profile: &Profile,
    primary: bool,
    first: RunOutcome,
) -> (RunOutcome, CancelToken) {
    let home = shared.home;
    let mut outcome = first;
    let mut token = shared.token();
    let mut seen = Seen::default();
    let Some(adapter) = adapters.get(&profile.adapter) else {
        return (outcome, token);
    };
    let caps = adapter.capabilities(profile);
    let mut turn = end.turns.max(1);
    let mut continues = 0u32;
    loop {
        let redirected = token.reason() == Some(CancelReason::Redirect);
        if shared.cancelled() || (token.is_cancelled() && !redirected) {
            break;
        }
        // A turn the agent ended without its answer goes on in its session, a few times per job.
        // A short note with structured output asked for fails its schema check instead.
        let resumable = outcome.session.as_ref().or(seen.session.as_ref()).is_some_and(|s| s.resumable) && caps.resume;
        let unfinished = outcome.unfinished.clone().filter(|u| {
            resumable
                && continues < MAX_CONTINUES
                && !(matches!(u, Unfinished::Delegated { .. }) && spec.output_schema.is_some())
        });
        if outcome.status == RunStatus::Failed && !redirected && unfinished.is_none() {
            break;
        }
        if shared.over_time() {
            token.cancel(CancelReason::Timeout);
            break;
        }
        let mut notes = std::mem::take(&mut lock(&shared.talk).held);
        notes.extend(claim(shared, sink));
        if notes.is_empty() && !redirected && unfinished.is_none() {
            // Done, and nothing waits. Close the inbox, then look once more: a message sent at
            // this very moment is either taken here or handed back to its sender, who continues
            // the session in a new job.
            store::close_inbox(home, shared.id);
            notes.extend(claim(shared, sink));
            if notes.is_empty() {
                break;
            }
        }
        // Messages are capped per job, so this only guards against a bug.
        if turn as usize > store::MAX_NOTES + 1 {
            lock(&shared.talk).held.extend(notes);
            end.warnings.push(format!("the job stopped after {turn} turns"));
            break;
        }
        seen.absorb(&outcome);
        turn = lock(&shared.state).turn.max(turn) + 1;
        // An adapter that takes messages itself hands back an interrupt it could not deliver.
        let interrupted = std::mem::take(&mut lock(&shared.talk).interrupted)
            || (caps.live_input && notes.iter().any(|n| n.mode == Delivery::Interrupt));
        let session = seen.session.clone().filter(|s| s.resumable && caps.resume);
        let resumed = session.is_some();
        let mut next = spec.clone();
        if resumed {
            // The session has the images, and is this job's own by now.
            next.images = Vec::new();
            next.fork = false;
        }
        // Nothing from the requester, only a turn to finish: tell the agent how to go on.
        let finishing = unfinished.filter(|_| notes.is_empty() && !redirected);
        let carried: Vec<Note> = match session {
            Some(s) if finishing.is_some() => {
                let u = finishing.as_ref().expect("checked");
                continues += 1;
                let refused: Vec<String> = outcome.denied_actions.iter().map(|d| d.tool.clone()).collect();
                let why = match u {
                    Unfinished::Refused => format!("at an action it was refused ({})", refused.join("; ")),
                    Unfinished::Delegated { roles } => {
                        format!("with a progress note while its subagents ({}) were still working", roles.join(", "))
                    }
                };
                let note = format!(
                    "the agent ended its turn without its answer, {why}; Hufu continues its session and tells it to finish ({continues}/{MAX_CONTINUES})"
                );
                sink.emit(EventBody::warning(note.clone()));
                end.warnings.push(note);
                next.resume_session = Some(s.id);
                // The request adds the note on what the run may do, as it does for every turn.
                next.prompt = headless::continue_prompt(u, &refused);
                Vec::new()
            }
            Some(s) => {
                next.resume_session = Some(s.id);
                next.prompt = talk::turn_prompt(&notes, redirected, interrupted);
                notes.clone()
            }
            None => {
                let all = store::claimed_notes(home, shared.id);
                next.prompt = talk::fresh_prompt(&spec.prompt, &all);
                all
            }
        };
        sink.emit(EventBody::Turn { n: turn, resumed, messages: notes.iter().map(|n| n.id.clone()).collect() });
        deliver(
            shared,
            sink,
            &carried,
            if interrupted {
                "interrupt"
            } else if redirected {
                "steer"
            } else {
                "turn"
            },
        );
        token = fresh_token(shared);
        outcome = run_once(shared, sink, adapters, adapter, &next, profile, primary, run_dir, &token);
        end.account(sink, home, spec, &outcome);
        // A turn that ended unfinished did continue the session; only a session that could not be
        // continued starts again.
        if resumed && outcome.status == RunStatus::Failed && outcome.unfinished.is_none() && !token.is_cancelled() {
            // The session could not be continued: start again with the task and every message,
            // in the same workspace, where the work so far still is.
            let why = outcome.reason.clone().unwrap_or_default();
            let note = format!(
                "turn {turn} could not continue the agent's session ({why}); it started again with the task and every message"
            );
            sink.emit(EventBody::warning(note.clone()));
            end.warnings.push(note);
            seen.absorb(&outcome);
            next.resume_session = spec.resume_session.clone();
            next.fork = spec.fork;
            next.images = spec.images.clone();
            next.prompt = talk::fresh_prompt(&spec.prompt, &store::claimed_notes(home, shared.id));
            token = fresh_token(shared);
            outcome = run_once(shared, sink, adapters, adapter, &next, profile, primary, run_dir, &token);
            end.account(sink, home, spec, &outcome);
        }
    }
    seen.absorb(&outcome);
    outcome.denied_actions = seen.denied;
    outcome.tool_failures = seen.failures;
    outcome.touched_paths = seen.touched;
    // A turn still unfinished when the job ends: say why, and what would have let it through.
    match outcome.unfinished.clone() {
        Some(Unfinished::Refused) => {
            let mut hints: Vec<&str> = Vec::new();
            for hint in outcome.denied_actions.iter().filter_map(|d| d.allow.as_deref()) {
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
            }
            let mut detail = outcome
                .detail
                .clone()
                .unwrap_or_else(|| "the agent ended its turn at an action it was refused".to_string());
            if continues > 0 {
                detail.push_str(&format!(", also after {continues} continuation(s)"));
            }
            if !hints.is_empty() {
                detail.push_str(&format!(". What would allow it: {}", hints.join("; ")));
            }
            outcome.detail = Some(detail);
        }
        Some(Unfinished::Delegated { roles }) if outcome.status == RunStatus::Succeeded => {
            let note = format!(
                "the answer may be incomplete: the agent ended its turn with a short note while its subagents ({}) were still working",
                roles.join(", ")
            );
            sink.emit(EventBody::warning(note.clone()));
            end.warnings.push(note);
        }
        _ => {}
    }
    if outcome.final_message.is_none() {
        outcome.final_message = seen.message;
    }
    if outcome.session.is_none() {
        outcome.session = seen.session;
    }
    end.turns = lock(&shared.state).turn.max(turn);
    (outcome, token)
}

/// Jobs that could write to this job's workspace while it ran.
fn overlapping_writers(shared: &Shared, spec: &JobSpec) -> Vec<String> {
    let started = lock(&shared.state).started_at.as_deref().and_then(parse_rfc3339).unwrap_or(0);
    let here = workspace::repo_root(&spec.cwd).unwrap_or_else(|| spec.cwd.clone());
    store::list_jobs(shared.home)
        .into_iter()
        .filter(|j| j.id != spec.id && j.permission >= Tier::WorkspaceWrite)
        .filter(|j| {
            j.finished_at.as_deref().and_then(parse_rfc3339).map(|end| end >= started).unwrap_or(j.started_at.is_some())
        })
        .filter(|j| {
            let path = j.workspace.as_ref().map(|w| PathBuf::from(&w.path)).unwrap_or_else(|| PathBuf::from(&j.cwd));
            path.starts_with(&here) || here.starts_with(&path)
        })
        .map(|j| j.id)
        .collect()
}

fn write_end(shared: &Shared, sink: &JobSink, spec: &JobSpec, mut end: End) -> JobState {
    let home = shared.home;
    // The inbox closes with the job. Whatever waits in it now arrived too late for this job; a
    // sender that finds it closed continues the session in a new job instead.
    store::close_inbox(home, &spec.id);
    let mut late = std::mem::take(&mut lock(&shared.talk).held);
    late.extend(store::waiting_notes(home, &spec.id));
    for note in &late {
        sink.emit(note_event(note, note_status::UNDELIVERED, None));
        // A message can wait here since long before the end: queued behind a turn that failed.
        let sent = if note.at.is_empty() { String::new() } else { format!(", sent {},", note.at) };
        end.warnings.push(format!(
            "message {}{sent} was not delivered: the job ended ({}) before the agent took it; send it again to continue the session in a new job",
            note.id,
            end.state.as_str()
        ));
    }
    // Computer use is scoped to the job: no step outlives it.
    for child in store::children_of(home, &spec.id) {
        if store::load_state(home, &child).map(|s| !s.state.is_terminal()).unwrap_or(false) {
            let _ = store::request_cancel(home, &child);
        }
    }
    let finished = now_rfc3339();
    let (effort, model) = if end.primary {
        (spec.effort.clone(), spec.model.clone())
    } else {
        (end.profile.effort.clone().unwrap_or_default(), end.profile.model.clone())
    };
    let outcome = end.outcome;
    // The state turns terminal only once the result is on disk: the watchdog saves the state on
    // its own, and a waiter that saw a terminal state would otherwise read no result.
    let terminal = |state: &mut JobState| {
        state.state = end.state;
        state.verdict = end.verdict;
        state.reason = end.reason.clone();
        state.detail = end.detail.clone();
        state.finished_at = Some(finished.clone());
        state.agent_pid = None;
        state.ask = None;
    };
    let mut state = lock(&shared.state).clone();
    terminal(&mut state);
    let started_ms = state.started_at.as_deref().and_then(parse_rfc3339);
    let finished_ms = parse_rfc3339(&finished).unwrap_or(0);
    let session = outcome.as_ref().and_then(|o| o.session.clone());
    let result = JobResult {
        v: FORMAT_VERSION,
        job: spec.id.clone(),
        state: end.state,
        verdict: end.verdict,
        reason: end.reason.clone(),
        detail: end.detail.clone(),
        title: spec.title.clone(),
        agent: AgentInfo {
            profile: end.profile.name.clone(),
            adapter: end.profile.adapter.clone(),
            account: end.profile.account.clone(),
            version: end.version.clone(),
            model,
            effort,
            permission: Some(spec.permission),
        },
        final_message: outcome.as_ref().and_then(|o| o.final_message.clone()),
        structured_output: outcome.as_ref().and_then(|o| o.structured_output.clone()),
        changes: end.changes,
        denied_actions: outcome.as_ref().map(|o| o.denied_actions.clone()).unwrap_or_default(),
        tool_failures: outcome.as_ref().map(|o| o.tool_failures.clone()).unwrap_or_default(),
        warnings: end.warnings,
        usage: (!end.usage.is_empty()).then_some(end.usage),
        session_usage: session.as_ref().and_then(|s| end.totals.get(&s.id).cloned()),
        session,
        timing: Timing {
            queued_at: state.created_at.clone(),
            started_at: state.started_at.clone(),
            finished_at: finished.clone(),
            duration_s: started_ms.map(|s| finished_ms.saturating_sub(s) / 1000).unwrap_or(0),
        },
        tally: end.tally,
        attempts: end.attempts,
        turns: end.turns,
        children: store::children_of(home, &spec.id),
        mission: spec.mission.clone(),
    };
    let _ = store::write_result(home, &result);
    let state = {
        let mut shared_state = lock(&shared.state);
        terminal(&mut shared_state);
        shared_state.clone()
    };
    sink.emit(EventBody::JobState { state: end.state.as_str().into(), reason: end.reason.clone() });
    shared.save();
    state
}

/// Runs one job to its end. This is the body of `hufu __runner <job>`.
pub fn run_job(home: &Home, adapters: &dyn AdapterRegistry, id: &str) -> Result<JobState> {
    let spec = store::load_spec(home, id)?;
    let lock_file = store::runner_lock(home, id);
    // Held to the end of the job. Where the file system has no locks, the process id has to do.
    let only = match store::hold(&lock_file) {
        Ok(Some(held)) => Some(held),
        Ok(None) => return Err(HufuError::usage(format!("job `{id}` already has a runner"))),
        Err(_) => None,
    };
    let mut state = store::load_state(home, id)?;
    if state.state.is_terminal() {
        return Ok(state);
    }
    let me = std::process::id();
    if let Some(pid) = state.runner_pid
        && only.is_none()
        && pid != me
        && proc::pid_alive(pid)
    {
        return Err(HufuError::usage(format!("job `{id}` already has a runner (pid {pid})")));
    }
    state.runner_pid = Some(me);
    state.queue = None;
    state.ask = None;
    state.heartbeat_at = Some(now_rfc3339());
    store::save_state(home, &state)?;
    let config = config::load(home, &spec.cwd).map(|l| l.config).unwrap_or_default();

    let approval_limit = parse_duration(&config.defaults.approval_timeout)
        .ok()
        .filter(|d| !d.is_zero())
        .unwrap_or(Duration::from_secs(600));
    let shared = Shared {
        home,
        id,
        state: Mutex::new(state),
        dirty: AtomicBool::new(false),
        token: Mutex::new(CancelToken::new()),
        user_cancelled: AtomicBool::new(store::cancel_requested(home, id)),
        attempt_started: Mutex::new(None),
        job_clock: Mutex::new(None),
        last_activity: Mutex::new(Instant::now()),
        done: AtomicBool::new(false),
        timeout: Duration::from_secs(spec.timeout_s),
        inactivity: Duration::from_secs(spec.inactivity_timeout_s),
        talk: Mutex::new(Talk::default()),
        desk: Arc::new(approval::Desk::new(home, id, approval_limit)),
        quota: Mutex::new(None),
    };
    let sink = JobSink::open(&shared);
    for warning in &spec.warnings {
        sink.emit(EventBody::warning(warning.clone()));
    }
    let end = std::thread::scope(|scope| {
        scope.spawn(|| watchdog(&shared, &sink));
        // A bug in the runner must still end the job with a reason instead of leaving it to be found lost.
        let driven =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drive(&shared, &sink, &spec, &config, adapters)));
        let end = driven.unwrap_or_else(|panic| {
            let what = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown".into());
            End::new(&spec).fail(reason::INTERNAL, format!("the runner hit a bug: {what}"))
        });
        let state = write_end(&shared, &sink, &spec, end);
        shared.done.store(true, Ordering::SeqCst);
        state
    });
    Ok(end)
}

/// A result for a job that ended without its runner writing one (lost, or cancelled before start).
fn synthesize(spec: &JobSpec, state: &JobState) -> JobResult {
    let finished = state.finished_at.clone().unwrap_or_else(now_rfc3339);
    JobResult {
        v: FORMAT_VERSION,
        job: state.id.clone(),
        state: state.state,
        verdict: state.verdict,
        reason: state.reason.clone(),
        detail: state.detail.clone(),
        title: state.title.clone(),
        agent: AgentInfo {
            profile: state.profile.clone(),
            adapter: state.adapter.clone(),
            account: spec.profile.account.clone(),
            version: state.agent_version.clone(),
            model: spec.model.clone(),
            effort: spec.effort.clone(),
            permission: Some(spec.permission),
        },
        final_message: None,
        structured_output: None,
        changes: Changes::default(),
        denied_actions: Vec::new(),
        tool_failures: Vec::new(),
        warnings: spec.warnings.clone(),
        usage: None,
        session_usage: None,
        session: None,
        timing: Timing {
            queued_at: state.created_at.clone(),
            started_at: state.started_at.clone(),
            finished_at: finished,
            duration_s: state.elapsed_s(),
        },
        tally: Vec::new(),
        attempts: state.attempt,
        turns: state.turn,
        children: Vec::new(),
        mission: state.mission.clone(),
    }
}

/// The result envelope of a finished job. `None` while the job is still going.
pub fn result_of(home: &Home, id: &str) -> Result<Option<JobResult>> {
    let state = store::load_state(home, id)?;
    if !state.state.is_terminal() {
        return Ok(None);
    }
    if let Some(result) = store::load_result(home, id)? {
        // A job that was lost after its result was written keeps the result but reports the state.
        return Ok(Some(result));
    }
    let spec = store::load_spec(home, id)?;
    Ok(Some(synthesize(&spec, &state)))
}

/// Asks a job to stop. A job that has no runner yet is ended on the spot.
pub fn cancel(home: &Home, id: &str) -> Result<JobState> {
    let mut state = store::load_state(home, id)?;
    if state.state.is_terminal() {
        return Ok(state);
    }
    store::request_cancel(home, id)?;
    for child in store::children_of(home, id) {
        let _ = store::request_cancel(home, &child);
    }
    if state.runner_pid.is_none() {
        state.state = State::Cancelled;
        state.reason = Some(reason::CANCELLED.into());
        state.finished_at = Some(now_rfc3339());
        store::save_state(home, &state)?;
        store::close_inbox(home, id);
    }
    Ok(state)
}

/// Stops a job whose runner does not react: kills the agent's process tree and the runner.
pub fn force_cancel(home: &Home, id: &str) -> Result<JobState> {
    let mut state = store::load_state(home, id)?;
    if state.state.is_terminal() {
        return Ok(state);
    }
    let _ = store::request_cancel(home, id);
    if let Some(pid) = state.agent_pid {
        proc::kill_tree(pid);
    }
    if let Some(pid) = state.runner_pid.filter(|p| *p != std::process::id()) {
        proc::kill_tree(pid);
    }
    state.state = State::Cancelled;
    state.reason = Some(reason::CANCELLED.into());
    state.detail = Some("stopped by force; the agent's processes were killed".into());
    state.finished_at = Some(now_rfc3339());
    state.agent_pid = None;
    store::save_state(home, &state)?;
    store::close_inbox(home, id);
    if let Ok(entries) = std::fs::read_dir(home.slots()) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(id) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(state)
}

/// Why [`wait_jobs`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitEnd {
    /// What was waited for happened: every job ended, or one did when waiting for any.
    Settled,
    /// The agent of a job waits for an answer from the requester ([`approval::open`]).
    Asking,
    /// The time ran out first.
    TimedOut,
    /// The caller stopped the wait.
    Stopped,
}

/// Blocks until the jobs reach a terminal state: every one of them, or with `any` the first one
/// (a job that had already ended counts, so nothing finished stays unseen behind one still
/// running). Returns early when a job waits for an answer from its requester, when the time runs out
/// or `stop` answers true, and gives the last state seen of each job, in the order of `ids`.
pub fn wait_jobs(
    home: &Home,
    ids: &[String],
    any: bool,
    limit: Option<Duration>,
    stop: &dyn Fn() -> bool,
) -> Result<(Vec<JobState>, WaitEnd)> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(50);
    let mut kicks: Vec<submit::Kicks> = ids.iter().map(|_| submit::Kicks::default()).collect();
    loop {
        let states: Vec<JobState> = ids.iter().map(|id| store::load_state(home, id)).collect::<Result<_>>()?;
        for (state, kicks) in states.iter().zip(&mut kicks) {
            kicks.due(home, state);
        }
        let ended = states.iter().filter(|s| s.state.is_terminal()).count();
        if ended == states.len() || (any && ended > 0) {
            return Ok((states, WaitEnd::Settled));
        }
        if states.iter().any(|s| approval::open(home, s).is_some()) {
            return Ok((states, WaitEnd::Asking));
        }
        if stop() {
            return Ok((states, WaitEnd::Stopped));
        }
        if let Some(limit) = limit {
            if started.elapsed() >= limit {
                return Ok((states, WaitEnd::TimedOut));
            }
            pause = pause.min(limit.saturating_sub(started.elapsed()).max(Duration::from_millis(10)));
        }
        std::thread::sleep(pause);
        // A few small files per look: a short pause costs little and the news arrives at once.
        pause = (pause * 2).min(Duration::from_millis(150));
    }
}

/// `text` cut to at most `max` characters around a marker that says how much was left out, or
/// `None` when it fits. Agents put their conclusion last, so the end keeps three quarters.
pub fn clip_middle(text: &str, max: usize) -> Option<String> {
    let total = text.chars().count();
    if total <= max {
        return None;
    }
    let head = max / 4;
    let tail = max - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(total - tail).collect();
    Some(format!("{}\n\n[… {} characters left out …]\n\n{}", start.trim_end(), total - head - tail, end.trim_start()))
}

/// The last `max` characters of `text` behind a marker, or `None` when it fits.
pub fn clip_start(text: &str, max: usize) -> Option<String> {
    let total = text.chars().count();
    if total <= max {
        return None;
    }
    let end: String = text.chars().skip(total - max).collect();
    Some(format!("[… {} characters before this …]\n\n{}", total - max, end.trim_start()))
}

/// Blocks until a job reaches a terminal state or the time runs out. Returns the last state seen.
pub fn wait(home: &Home, id: &str, limit: Option<Duration>) -> Result<JobState> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(50);
    let mut kicks = submit::Kicks::default();
    loop {
        let state = store::load_state(home, id)?;
        if state.state.is_terminal() {
            return Ok(state);
        }
        kicks.due(home, &state);
        if let Some(limit) = limit {
            if started.elapsed() >= limit {
                return Ok(state);
            }
            pause = pause.min(limit.saturating_sub(started.elapsed()).max(Duration::from_millis(10)));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{check_raw, parse_yaml};
    use crate::spec::TaskSpec;
    use crate::submit::{Context, Options};
    use hufu_contract::{
        Adapter, AdapterError, Capabilities, DeniedAction, LaunchPlan, ProbeResult, RunRequest, SessionRef,
        StructuredOutput,
    };
    use serde_json::json;

    /// An in-process agent whose behaviour is chosen by the profile's `model`.
    struct Scripted;
    impl Adapter for Scripted {
        fn kind(&self) -> &'static str {
            "scripted"
        }
        fn default_command(&self) -> Vec<String> {
            Vec::new()
        }
        fn probe(&self, _: &Profile) -> ProbeResult {
            ProbeResult { installed: true, version: Some("scripted 1.0".into()), ..ProbeResult::default() }
        }
        fn capabilities(&self, profile: &Profile) -> Capabilities {
            // `refuse` stands for an agent that ends its turn at an action nobody approved.
            let stops = profile.model.as_deref().is_some_and(|m| m.starts_with("refuse"));
            Capabilities {
                permission_tiers: Tier::ALL.to_vec(),
                efforts: vec![hufu_contract::Effort::Low, hufu_contract::Effort::High],
                native_effort: false,
                checked_at_runtime: false,
                models: Vec::new(),
                resume: true,
                structured_output: StructuredOutput::Instructed,
                reports_usage: true,
                reports_denials: true,
                accepts_mcp_servers: true,
                command_rules: stops,
                fork: true,
                stops_at_approval: stops,
                ..Capabilities::default()
            }
        }
        fn plan(&self, _: &Profile, _: &RunRequest) -> std::result::Result<LaunchPlan, AdapterError> {
            Ok(LaunchPlan::default())
        }
        fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
            sink.emit(EventBody::tool("t1", "read", "README.md", "completed"));
            let mut out = RunOutcome { status: RunStatus::Succeeded, reason: None, ..RunOutcome::failed("", "") };
            out.detail = None;
            out.usage = Some(Usage { input_tokens: Some(10), output_tokens: Some(5), ..Usage::default() });
            out.session = Some(SessionRef { id: "s-1".into(), resumable: true });
            match profile.model.as_deref().unwrap_or("ok") {
                "auth" => return RunOutcome::failed(reason::AUTH_REQUIRED, "not logged in"),
                "hang" => {
                    while !cancel.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    // As agy does when it is stopped.
                    sink.emit(EventBody::error("agy ended with status ERROR: interrupted"));
                    out.status = RunStatus::Cancelled;
                }
                "write" => {
                    std::fs::write(req.cwd.join("made-by-agent.txt"), "hello\n").unwrap();
                    out.touched_paths = vec!["made-by-agent.txt".into()];
                    out.final_message = Some("wrote a file".into());
                }
                "deny" => {
                    out.final_message = Some("could not run the tests".into());
                    out.denied_actions = vec![DeniedAction {
                        tool: "npm test".into(),
                        kind: "execute".into(),
                        detail: String::new(),
                        allow: None,
                    }];
                }
                // Counts its whole session, and copies one that is forked. The first copy's turn fails.
                "copies" => {
                    let tried = req.scratch_dir.join("tried");
                    let id = if req.fork { hufu_contract::time::new_id("copy") } else { "s-1".into() };
                    let total = if req.fork { 110 } else { 100 };
                    out.usage = None;
                    out.session = Some(SessionRef { id, resumable: true });
                    out.session_usage = Some(Usage { input_tokens: Some(total), ..Usage::default() });
                    if req.fork && !tried.exists() {
                        std::fs::write(tried, "").unwrap();
                        out.status = RunStatus::Failed;
                        out.reason = Some(reason::RATE_LIMITED.into());
                    }
                }
                "json" => {
                    out.final_message = Some("{\"ok\": true}".into());
                    out.structured_output = Some(json!({"ok": true}));
                }
                // Ends its first turn at a refused command (`refuse-always`: every turn).
                "refuse" | "refuse-always"
                    if req.resume_session.is_none() || profile.model.as_deref() == Some("refuse-always") =>
                {
                    out.status = RunStatus::Failed;
                    out.reason = Some(reason::PERMISSION_DENIED.into());
                    out.detail = Some("the agent ended its turn at a refused action".into());
                    out.final_message = None;
                    out.denied_actions = vec![DeniedAction {
                        tool: "git log -5".into(),
                        kind: "execute".into(),
                        detail: String::new(),
                        allow: Some(format!(
                            "`git log` in the profile's `allow_execute` ({})",
                            req.allowed_commands.len()
                        )),
                    }];
                    out.unfinished = Some(Unfinished::Refused);
                }
                // Ends its first turn with a note while its subagents work.
                "delegate" if req.resume_session.is_none() => {
                    out.final_message = Some("waiting for the researcher".into());
                    out.unfinished = Some(Unfinished::Delegated { roles: vec!["Researcher".into()] });
                }
                "refuse" | "delegate" => out.final_message = Some(format!("finished: {}", req.prompt)),
                _ => out.final_message = Some(format!("done: {}", req.prompt)),
            }
            out
        }
    }
    struct Reg;
    impl AdapterRegistry for Reg {
        fn get(&self, kind: &str) -> Option<&dyn Adapter> {
            (kind == "scripted").then_some(&Scripted as &dyn Adapter)
        }
        fn kinds(&self) -> Vec<&'static str> {
            vec!["scripted"]
        }
    }

    struct Bench {
        home: Home,
        dir: PathBuf,
        config: Config,
    }

    fn bench() -> Bench {
        let dir = std::env::temp_dir().join(format!("hufu-runner-{}", hufu_contract::time::new_id("t")));
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let home = Home::at(dir.join("home"));
        home.ensure().unwrap();
        let yaml = "profiles:\n  ok: {adapter: scripted}\n  auth: {adapter: scripted, model: auth, account: a}\n  hang: {adapter: scripted, model: hang}\n  write: {adapter: scripted, model: write}\n  deny: {adapter: scripted, model: deny}\n  json: {adapter: scripted, model: json}\n  refuse: {adapter: scripted, model: refuse}\n  refuse-always: {adapter: scripted, model: refuse-always}\n  delegate: {adapter: scripted, model: delegate}\n  copies: {adapter: scripted, model: copies}\npools:\n  team: {members: [auth, ok]}\n";
        std::fs::write(home.config_file(), yaml).unwrap();
        let mut config: Config = serde_json::from_value(parse_yaml(yaml).unwrap()).unwrap();
        for (name, p) in config.profiles.iter_mut() {
            p.name = name.clone();
        }
        assert!(check_raw(&parse_yaml(yaml).unwrap(), &Reg).is_err(), "presets use adapters this registry lacks");
        Bench { home, dir: work, config }
    }

    fn run(b: &Bench, yaml: &str) -> (JobState, JobResult) {
        let task = TaskSpec::from_text(yaml).unwrap();
        let ctx = Context { home: &b.home, config: &b.config, adapters: &Reg };
        let opts = Options { base_dir: b.dir.clone(), hold: true, ..Options::default() };
        let queued = submit::submit(&ctx, &task, &opts).unwrap();
        let state = run_job(&b.home, &Reg, &queued.id).unwrap();
        let result = result_of(&b.home, &queued.id).unwrap().unwrap();
        (state, result)
    }

    #[test]
    fn a_job_succeeds_and_leaves_a_complete_record() {
        let b = bench();
        let (state, result) = run(&b, "prompt: say hi\nagent: ok\n");
        assert_eq!(state.state, State::Succeeded);
        assert_eq!(result.final_message.as_deref(), Some("done: say hi"));
        assert_eq!(result.agent.version.as_deref(), Some("scripted 1.0"));
        assert_eq!(result.usage.unwrap().tokens(), 15);
        assert_eq!(result.verdict, Verdict::Unchecked);
        let events = store::read_events(&b.home, &state.id, 0);
        let kinds: Vec<String> = events.iter().map(|e| e.body.summary()).collect();
        assert!(
            kinds.first().unwrap().contains("starting") && kinds.last().unwrap().contains("succeeded"),
            "{kinds:?}"
        );
        assert!(events.windows(2).all(|w| w[0].seq + 1 == w[1].seq));
        assert!(slots::live(&b.home).is_empty(), "the slot is released");
    }

    #[test]
    fn a_turn_the_agent_ended_unfinished_goes_on_in_its_session() {
        let b = bench();
        // Refused, then continued: the follow-up starts with what the run may do, as every turn of
        // an agent that stops at approvals does.
        let (state, result) = run(&b, "prompt: look\nagent: refuse\npermission: workspace-write\n");
        assert_eq!(state.state, State::Succeeded, "{:?}", state.detail);
        let answer = result.final_message.unwrap();
        assert!(answer.starts_with("finished: [Hufu: nobody can approve"), "{answer}");
        assert!(answer.contains("git log -5") && answer.contains("Do not retry"), "{answer}");
        assert!(result.warnings.iter().any(|w| w.contains("continues its session") && w.contains("(1/3)")));
        assert_eq!(result.denied_actions.len(), 1);
        let n = headless::READ_ONLY_COMMANDS.len();
        assert_eq!(
            result.denied_actions[0].allow.as_deref(),
            Some(format!("`git log` in the profile's `allow_execute` ({n})").as_str())
        );
        let turns = store::read_events(&b.home, &state.id, 0)
            .iter()
            .filter(|e| matches!(e.body, EventBody::Turn { resumed: true, .. }))
            .count();
        assert_eq!(turns, 1);

        // Refused every time: the job fails once the continuations are used up, and says what
        // would have let the action through.
        let (state, _) = run(&b, "prompt: look\nagent: refuse-always\n");
        assert_eq!((state.state, state.reason.as_deref()), (State::Failed, Some("permission_denied")));
        let detail = state.detail.unwrap();
        assert!(detail.contains(&format!("also after {MAX_CONTINUES} continuation(s)")), "{detail}");
        assert!(detail.contains("What would allow it: `git log` in the profile's `allow_execute`"), "{detail}");

        // A note while subagents work: the agent is told to do their part itself.
        let (state, result) = run(&b, "prompt: look\nagent: delegate\n");
        assert_eq!(state.state, State::Succeeded);
        let answer = result.final_message.unwrap();
        assert!(
            answer.starts_with("finished: Your last turn ended while the subagents you started (Researcher)"),
            "{answer}"
        );
        assert!(!answer.contains("[Hufu:"), "only agents that stop at approvals get the note: {answer}");
    }

    #[test]
    fn a_fork_that_is_tried_again_pays_only_for_its_own_turns() {
        let b = bench();
        let (first, _) = run(&b, "prompt: start\nagent: copies\nretry: {max_attempts: 2, backoff: 1ms}\n");
        let ctx = Context { home: &b.home, config: &b.config, adapters: &Reg };
        let fork = submit::resume(&ctx, &first.id, "the other way", true, |s| s.fork = true).unwrap();
        run_job(&b.home, &Reg, &fork.id).unwrap();
        let result = result_of(&b.home, &fork.id).unwrap().unwrap();
        assert_eq!((result.state, result.attempts), (State::Succeeded, 2));
        // Each copy began with the 100 of the original and added 10.
        assert_eq!(result.usage.unwrap().input_tokens, Some(20));
    }

    #[test]
    fn those_in_front_of_the_queue_look_often() {
        assert!(look_again(0) < look_again(10) && look_again(10) < look_again(40));
        // A ticket has to stay fresh, and a freed slot must not wait long for a job far back.
        assert_eq!(look_again(10_000), Duration::from_millis(1500));
    }

    #[test]
    fn a_pool_fails_over_to_the_next_account() {
        let b = bench();
        let (state, result) = run(&b, "prompt: x\nagent: team\n");
        assert_eq!(state.state, State::Succeeded);
        assert_eq!(state.agent, "team");
        assert_eq!(result.agent.profile, "ok");
        assert_eq!(result.attempts, 2);
        assert!(result.warnings.iter().any(|w| w.contains("`auth` could not serve")));
        let (alone, _) = run(&b, "prompt: x\nagent: auth\n");
        assert_eq!((alone.state, alone.reason.as_deref()), (State::Failed, Some("auth_required")));
    }

    #[test]
    fn time_limits_and_cancellation_end_a_hanging_agent() {
        let b = bench();
        let (state, _) = run(&b, "prompt: x\nagent: hang\ntimeout: 1s\n");
        assert_eq!((state.state, state.reason.as_deref()), (State::TimedOut, Some("timeout")));

        let task = TaskSpec::from_text("prompt: x\nagent: hang\n").unwrap();
        let ctx = Context { home: &b.home, config: &b.config, adapters: &Reg };
        let queued =
            submit::submit(&ctx, &task, &Options { base_dir: b.dir.clone(), hold: true, ..Options::default() })
                .unwrap();
        let (home, id) = (b.home.clone(), queued.id.clone());
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            cancel(&home, &id).unwrap();
        });
        let state = run_job(&b.home, &Reg, &queued.id).unwrap();
        canceller.join().unwrap();
        assert_eq!(state.state, State::Cancelled);
        let events = store::read_events(&b.home, &queued.id, 0);
        assert!(!events.is_empty() && !events.iter().any(|e| matches!(e.body, EventBody::Error { .. })), "{events:?}");

        // A job nobody started is cancelled on the spot.
        let idle = submit::submit(&ctx, &task, &Options { base_dir: b.dir.clone(), hold: true, ..Options::default() })
            .unwrap();
        assert_eq!(cancel(&b.home, &idle.id).unwrap().state, State::Cancelled);
        assert_eq!(result_of(&b.home, &idle.id).unwrap().unwrap().state, State::Cancelled);
    }

    #[test]
    fn tally_checks_decide_the_verdict() {
        let b = bench();
        let (state, result) = run(
            &b,
            "prompt: x\nagent: write\npermission: workspace-write\nacceptance:\n  - command: exit 0\n  - command: exit 3\n",
        );
        assert_eq!(state.state, State::Succeeded);
        assert_eq!(state.verdict, Verdict::Rejected);
        assert_eq!(result.tally.iter().map(|t| t.passed).collect::<Vec<_>>(), [true, false]);
        assert_eq!(result.changes.files, ["made-by-agent.txt"], "outside git, the agent's own report is used");
        let (ok, _) = run(
            &b,
            "prompt: x\nagent: json\noutput:\n  schema: {type: object, required: [ok]}\nacceptance:\n  - schema: {type: object}\n  - no_denied_actions: true\n",
        );
        assert_eq!((ok.state, ok.verdict), (State::Succeeded, Verdict::Accepted));
        let (bad, _) = run(&b, "prompt: x\nagent: json\noutput:\n  schema: {type: object, required: [missing]}\n");
        assert_eq!((bad.state, bad.reason.as_deref()), (State::Failed, Some("invalid_output")));
    }

    #[test]
    fn permission_boundaries_are_checked_after_the_run() {
        let b = bench();
        let (lenient, result) = run(&b, "prompt: x\nagent: deny\n");
        assert_eq!(lenient.state, State::Succeeded);
        assert_eq!(result.denied_actions.len(), 1);
        let (strict, _) = run(&b, "prompt: x\nagent: deny\nstrict_permissions: true\n");
        assert_eq!((strict.state, strict.reason.as_deref()), (State::Failed, Some("permission_denied")));
        let (violated, _) = run(&b, "prompt: x\nagent: write\n");
        assert_eq!(
            (violated.state, violated.reason.as_deref()),
            (State::Failed, Some("tier_violated")),
            "a read-only job that changed files fails"
        );
    }

    #[test]
    fn dependencies_and_worktrees() {
        let b = bench();
        let (failed, _) = run(&b, "prompt: x\nagent: auth\n");
        let (blocked, _) = run(&b, &format!("prompt: x\nagent: ok\ndepends_on: [{}]\n", failed.id));
        assert_eq!((blocked.state, blocked.reason.as_deref()), (State::Failed, Some("dependency_failed")));

        let git = |args: &[&str]| workspace::git(&b.dir, args).map(|c| c.ok()).unwrap_or(false);
        if !(git(&["init", "-q"])
            && std::fs::write(b.dir.join("a.txt"), "a\n").is_ok()
            && git(&["add", "."])
            && git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "init"]))
        {
            return;
        }
        let (state, result) = run(&b, "prompt: x\nagent: write\npermission: workspace-write\nisolation: worktree\n");
        assert_eq!(state.state, State::Succeeded);
        assert_eq!(result.changes.files, ["made-by-agent.txt"]);
        assert_eq!(result.changes.branch.as_deref(), Some(format!("hufu/{}", state.id).as_str()));
        assert!(!b.dir.join("made-by-agent.txt").exists(), "the main tree is untouched");
        let (clean, result) = run(&b, "prompt: x\nagent: ok\nisolation: worktree\n");
        assert_eq!(clean.state, State::Succeeded);
        assert!(
            result.changes.branch.is_none() && !b.home.worktrees().join(&clean.id).exists(),
            "an unchanged copy is removed"
        );
    }
}
