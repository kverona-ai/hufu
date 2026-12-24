//! Concurrency slots: one small file per running job. They enforce the global limit, the
//! per-profile limits and "one computer-use job per display", with or without the daemon.
//!
//! A job that has to wait keeps a ticket beside the slots (`<job>.wait`). Tickets make the wait
//! fair: a freed slot goes to the job submitted first among those it lets start.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hufu_contract::proc;
use serde::{Deserialize, Serialize};

use crate::config::Home;
use crate::store;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotInfo {
    pub job: String,
    pub pid: u32,
    pub profile: String,
    /// Counts against the global job limit. Child jobs do not: they are part of their parent.
    #[serde(default = "yes")]
    pub counted: bool,
    /// Holds the display for computer use.
    #[serde(default)]
    pub display: bool,
}

fn yes() -> bool {
    true
}

/// What a job needs before it may start.
#[derive(Clone, Debug)]
pub struct Want<'a> {
    pub job: &'a str,
    /// When the job was submitted, in milliseconds: its place in the queue.
    pub since: u64,
    pub profile: &'a str,
    pub counted: bool,
    pub display: bool,
    pub max_jobs: usize,
    pub max_for_profile: Option<usize>,
    pub max_display: usize,
}

/// One waiting job, as its ticket says.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ticket {
    pid: u32,
    job: String,
    since: u64,
    profile: String,
    counted: bool,
    display: bool,
    max_jobs: usize,
    max_for_profile: Option<usize>,
    max_display: usize,
}

impl Ticket {
    fn of(want: &Want, pid: u32) -> Ticket {
        Ticket {
            pid,
            job: want.job.to_string(),
            since: want.since,
            profile: want.profile.to_string(),
            counted: want.counted,
            display: want.display,
            max_jobs: want.max_jobs,
            max_for_profile: want.max_for_profile,
            max_display: want.max_display,
        }
    }

    fn want(&self) -> Want<'_> {
        Want {
            job: &self.job,
            since: self.since,
            profile: &self.profile,
            counted: self.counted,
            display: self.display,
            max_jobs: self.max_jobs,
            max_for_profile: self.max_for_profile,
            max_display: self.max_display,
        }
    }
}

/// A waiting runner looks at the slots several times a second and renews its ticket this often. A
/// ticket that was not renewed for [`TICKET_STALE`] (its runner is stopped) holds nobody up.
const TICKET_RENEW: Duration = Duration::from_secs(3);
const TICKET_STALE: Duration = Duration::from_secs(15);

/// Why a job has to wait.
#[derive(Clone, Debug, PartialEq)]
pub enum Limit {
    Jobs(usize),
    Profile(usize),
    Display,
}

/// The outcome of asking for a slot.
#[derive(Debug)]
pub enum Turn {
    Go(Slot),
    /// The limit in the way, when it is known, and how many jobs are ahead in the queue.
    Wait {
        limit: Option<Limit>,
        ahead: usize,
    },
}

/// A held slot. Dropping it frees the slot.
#[derive(Debug)]
pub struct Slot {
    path: PathBuf,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct DirLock(PathBuf);

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock(dir: &Path) -> Option<DirLock> {
    let path = dir.join(".lock");
    for _ in 0..200 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Some(DirLock(path)),
            Err(_) => {
                // A lock is held for microseconds. One that is seconds old belongs to a dead process.
                let stale = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .map(|age| age > Duration::from_secs(5))
                    .unwrap_or(false);
                if stale {
                    let _ = std::fs::remove_file(&path);
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    None
}

/// Whether the job that took a slot may still use it. A process id alone does not say: after a
/// restart of the machine another program can have it.
fn in_use(home: &Home, slot: &SlotInfo) -> bool {
    // No record of the job: the process is all there is to go by.
    proc::pid_alive(slot.pid) && store::load_state(home, &slot.job).map(|s| !s.state.is_terminal()).unwrap_or(true)
}

/// The slots of live runners. Files left behind by dead processes are removed on the way.
pub fn live(home: &Home) -> Vec<SlotInfo> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(home.slots()).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().map(|e| e != "slot").unwrap_or(true) {
            continue;
        }
        match std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<SlotInfo>(&b).ok()) {
            Some(info) if in_use(home, &info) => out.push(info),
            Some(_) => {
                let _ = std::fs::remove_file(&path);
            }
            None => {}
        }
    }
    out
}

/// The limit that keeps this job from starting right now, if any.
fn in_the_way(slots: &[SlotInfo], want: &Want) -> Option<Limit> {
    if want.counted && slots.iter().filter(|s| s.counted).count() >= want.max_jobs {
        return Some(Limit::Jobs(want.max_jobs));
    }
    if let Some(max) = want.max_for_profile
        && slots.iter().filter(|s| s.profile == want.profile).count() >= max
    {
        return Some(Limit::Profile(max));
    }
    if want.display && slots.iter().filter(|s| s.display).count() >= want.max_display {
        return Some(Limit::Display);
    }
    None
}

impl Want<'_> {
    fn slot(&self, pid: u32) -> SlotInfo {
        SlotInfo {
            job: self.job.to_string(),
            pid,
            profile: self.profile.to_string(),
            counted: self.counted,
            display: self.display,
        }
    }
}

fn ticket_path(home: &Home, job: &str) -> PathBuf {
    home.slots().join(format!("{job}.wait"))
}

/// Gives up a job's place in the queue.
pub fn leave(home: &Home, job: &str) {
    let _ = std::fs::remove_file(ticket_path(home, job));
}

fn age(path: &Path) -> Option<Duration> {
    // A clock that was set back makes a file look new, not old.
    Some(SystemTime::now().duration_since(std::fs::metadata(path).ok()?.modified().ok()?).unwrap_or_default())
}

/// The tickets of the live jobs submitted before `want`, oldest first. Tickets of dead processes
/// are removed on the way.
fn ahead_of(home: &Home, want: &Want) -> Vec<Ticket> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(home.slots()).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().map(|e| e != "wait").unwrap_or(true) {
            continue;
        }
        let Some(ticket) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Ticket>(&b).ok()) else {
            continue;
        };
        if !proc::pid_alive(ticket.pid) {
            let _ = std::fs::remove_file(&path);
        } else if (ticket.since, ticket.job.as_str()) < (want.since, want.job)
            && age(&path).is_some_and(|a| a < TICKET_STALE)
        {
            out.push(ticket);
        }
    }
    out.sort_by(|a, b| (a.since, &a.job).cmp(&(b.since, &b.job)));
    out
}

/// Takes a slot if the limits allow it and no job that was submitted earlier could take it.
/// Otherwise the job keeps its place in the queue until it asks again or calls [`leave`].
pub fn ask(home: &Home, want: &Want) -> Turn {
    let unknown = Turn::Wait { limit: None, ahead: 0 };
    let dir = home.slots();
    if std::fs::create_dir_all(&dir).is_err() {
        return unknown;
    }
    let Some(_guard) = lock(&dir) else {
        return unknown;
    };
    let mut slots: Vec<SlotInfo> = live(home).into_iter().filter(|s| s.job != want.job).collect();
    let waiting = ahead_of(home, want);
    // Give every earlier job its slot in mind first. One that a limit of its own holds back
    // (its profile's, the display's) takes none and so holds up nobody else.
    for earlier in &waiting {
        if in_the_way(&slots, &earlier.want()).is_none() {
            slots.push(earlier.want().slot(earlier.pid));
        }
    }
    let ticket = ticket_path(home, want.job);
    if let Some(limit) = in_the_way(&slots, want) {
        if age(&ticket).is_none_or(|a| a >= TICKET_RENEW)
            && let Ok(bytes) = serde_json::to_vec(&Ticket::of(want, std::process::id()))
        {
            let _ = std::fs::write(&ticket, bytes);
        }
        return Turn::Wait { limit: Some(limit), ahead: waiting.len() };
    }
    let path = dir.join(format!("{}.slot", want.job));
    let held = serde_json::to_vec(&want.slot(std::process::id())).ok().and_then(|b| std::fs::write(&path, b).ok());
    if held.is_none() {
        return unknown;
    }
    let _ = std::fs::remove_file(&ticket);
    Turn::Go(Slot { path })
}

/// Removes the slots and tickets of processes that are gone. Returns what it removed.
pub fn sweep(home: &Home, dry_run: bool) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    struct Owner {
        pid: u32,
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(home.slots()).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|e| e == "slot" || e == "wait") {
            continue;
        }
        let owner = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Owner>(&b).ok());
        if owner.is_some_and(|o| !proc::pid_alive(o.pid)) && (dry_run || std::fs::remove_file(&path).is_ok()) {
            out.push(path);
        }
    }
    out
}

/// How many live jobs each profile is running, for least-busy pool selection.
pub fn load_of(home: &Home, profile: &str) -> usize {
    live(home).iter().filter(|s| s.profile == profile).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn try_acquire(home: &Home, want: &Want) -> Option<Slot> {
        match ask(home, want) {
            Turn::Go(slot) => Some(slot),
            Turn::Wait { .. } => None,
        }
    }

    fn want<'a>(job: &'a str, profile: &'a str) -> Want<'a> {
        Want {
            job,
            since: 0,
            profile,
            counted: true,
            display: false,
            max_jobs: 2,
            max_for_profile: None,
            max_display: 1,
        }
    }

    #[test]
    fn limits_are_enforced_and_released_on_drop() {
        let home = Home::at(std::env::temp_dir().join(format!("hufu-slots-{}", hufu_contract::time::new_id("t"))));
        let a = try_acquire(&home, &want("j_a", "p")).expect("first slot");
        let _b = try_acquire(&home, &want("j_b", "p")).expect("second slot");
        assert!(try_acquire(&home, &want("j_c", "p")).is_none(), "global limit of 2");
        let child = Want { counted: false, ..want("j_child", "p") };
        let _c = try_acquire(&home, &child).expect("child jobs do not count against the global limit");
        leave(&home, "j_c");
        drop(a);
        let _d = try_acquire(&home, &want("j_d", "p")).expect("a freed slot can be taken");
        assert_eq!(load_of(&home, "p"), 3);
        let _ = std::fs::remove_dir_all(&home.root);
    }

    #[test]
    fn per_profile_and_display_limits() {
        let home = Home::at(std::env::temp_dir().join(format!("hufu-slots-{}", hufu_contract::time::new_id("t"))));
        let limited = |job| Want { max_jobs: 10, max_for_profile: Some(1), ..want(job, "codex") };
        let _a = try_acquire(&home, &limited("j_a")).unwrap();
        assert!(try_acquire(&home, &limited("j_b")).is_none());
        let screen = |job| Want { max_jobs: 10, display: true, ..want(job, "operator") };
        let _s = try_acquire(&home, &screen("j_s")).unwrap();
        assert!(try_acquire(&home, &screen("j_t")).is_none(), "one computer-use job per display");
        let _ = std::fs::remove_dir_all(&home.root);
    }

    #[test]
    fn a_freed_slot_goes_to_the_job_submitted_first_that_it_lets_start() {
        let home = Home::at(std::env::temp_dir().join(format!("hufu-slots-{}", hufu_contract::time::new_id("t"))));
        let at = |job, profile, since| Want { since, max_for_profile: Some(1), ..want(job, profile) };
        let ahead = |w: &Want| match ask(&home, w) {
            Turn::Wait { limit, ahead } => (limit.unwrap(), ahead),
            Turn::Go(_) => panic!("{} started", w.job),
        };
        let a = try_acquire(&home, &at("j_a", "codex", 1)).unwrap();
        let b = try_acquire(&home, &at("j_b", "agy", 2)).unwrap();
        // Submitted in this order; the later ones ask first.
        let (c, d, e) = (at("j_c", "codex", 3), at("j_d", "kimi", 4), at("j_e", "pi", 5));
        assert_eq!(ahead(&e), (Limit::Jobs(2), 0));
        assert_eq!(ahead(&d), (Limit::Jobs(2), 0));
        assert_eq!(ahead(&c), (Limit::Jobs(2), 0));
        assert_eq!(ahead(&e), (Limit::Jobs(2), 2));
        // `codex` is still busy, so the free slot is not for j_c but for the next in line.
        drop(b);
        assert_eq!(ahead(&e), (Limit::Jobs(2), 2), "j_d goes first");
        assert_eq!(ahead(&c), (Limit::Profile(1), 0));
        let _d = try_acquire(&home, &d).expect("the first that can start");
        drop(a);
        assert_eq!(ahead(&e), (Limit::Jobs(2), 1), "now the slot is j_c's");
        // A job that gives up, or whose process died, holds nobody up.
        leave(&home, "j_c");
        let dead = Ticket::of(&at("j_0", "claude", 0), 0);
        std::fs::write(home.slots().join("j_0.wait"), serde_json::to_vec(&dead).unwrap()).unwrap();
        assert_eq!(sweep(&home, true), [home.slots().join("j_0.wait")]);
        let _e = try_acquire(&home, &e).expect("nobody is ahead any more");
        assert!(!home.slots().join("j_0.wait").exists() && !home.slots().join("j_e.wait").exists());
        let _ = std::fs::remove_dir_all(&home.root);
    }

    #[test]
    fn slots_of_dead_processes_are_reclaimed() {
        let home = Home::at(std::env::temp_dir().join(format!("hufu-slots-{}", hufu_contract::time::new_id("t"))));
        std::fs::create_dir_all(home.slots()).unwrap();
        let dead = SlotInfo { job: "j_dead".into(), pid: 0, profile: "p".into(), counted: true, display: false };
        std::fs::write(home.slots().join("j_dead.slot"), serde_json::to_vec(&dead).unwrap()).unwrap();
        assert!(live(&home).is_empty());
        assert!(!home.slots().join("j_dead.slot").exists());
        let _ = std::fs::remove_dir_all(&home.root);
    }
}
