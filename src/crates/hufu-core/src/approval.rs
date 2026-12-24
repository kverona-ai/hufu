//! Questions from a running job to its requester: an action the tier does not cover, when the task
//! or the profile sets `approvals: ask`.
//!
//! The runner shows the question in the job's state (`JobState::ask`) and waits for
//! `asks/<id>.json` in the job directory, which `hufu approve` and `hufu_approve` write. Without an
//! answer in time, when the job is stopped, and when the requester interrupts it, the action is
//! refused, as it is without `approvals: ask`. An answer holds for that one action.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hufu_contract::time::{new_id, now_ms, now_rfc3339, parse_rfc3339, rfc3339};
use hufu_contract::{Answer, CancelToken, Delivery, Mailbox, Question};
use serde::{Deserialize, Serialize};

use crate::config::Home;
use crate::error::{HufuError, IoContext, Result};
use crate::store::{self, JobState};

/// A question that waits for the requester.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenAsk {
    pub id: String,
    #[serde(flatten)]
    pub question: Question,
    pub at: String,
    /// Without an answer by then the action is refused.
    pub expires_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Reply {
    allow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    at: String,
}

fn reply_file(home: &Home, job: &str, ask: &str) -> PathBuf {
    home.job(job).join("asks").join(format!("{ask}.json"))
}

/// The question this job waits with, unless it was answered already or its time is up.
pub fn open(home: &Home, state: &JobState) -> Option<OpenAsk> {
    let ask = state.ask.as_ref().filter(|_| !state.state.is_terminal())?;
    let late = parse_rfc3339(&ask.expires_at).is_some_and(|t| t <= now_ms());
    (!late && !reply_file(home, &state.id, &ask.id).exists()).then(|| ask.clone())
}

/// Answers the question a job waits with. Returns the question.
pub fn answer(home: &Home, job: &str, allow: bool, reason: Option<&str>) -> Result<OpenAsk> {
    let state = store::load_state(home, job)?;
    let ask = open(home, &state).ok_or_else(|| {
        HufuError::usage(format!("job `{job}` ({}) waits for no answer right now", state.state.as_str()))
    })?;
    let path = reply_file(home, job, &ask.id);
    let dir = home.job(job).join("asks");
    std::fs::create_dir_all(&dir).at(&dir)?;
    let reason = reason.map(str::trim).filter(|r| !r.is_empty()).map(str::to_string);
    store::write_json(&path, &Reply { allow, reason, at: now_rfc3339() })?;
    Ok(ask)
}

/// Where a job's questions wait: written by the thread that runs the agent, read by the watchdog,
/// which puts the open one into the job's state.
pub(crate) struct Desk {
    home: Home,
    job: String,
    limit: Duration,
    open: Mutex<Option<OpenAsk>>,
    /// One question at a time.
    turn: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Desk {
    pub fn new(home: &Home, job: &str, limit: Duration) -> Desk {
        Desk { home: home.clone(), job: job.into(), limit, open: Mutex::new(None), turn: Mutex::new(()) }
    }

    pub fn open(&self) -> Option<OpenAsk> {
        lock(&self.open).clone()
    }

    /// Puts a question to the requester and waits for what comes of it.
    pub fn ask(&self, question: &Question, cancel: &CancelToken, mailbox: Option<&Mailbox>) -> Answer {
        let _turn = lock(&self.turn);
        let ask = OpenAsk {
            id: new_id("a"),
            question: question.clone(),
            at: now_rfc3339(),
            expires_at: rfc3339(now_ms() + self.limit.as_millis() as u64),
        };
        let reply = reply_file(&self.home, &self.job, &ask.id);
        *lock(&self.open) = Some(ask);
        let started = Instant::now();
        let answer = loop {
            if let Ok(r) = store::read_json::<Reply>(&reply) {
                break match (r.allow, r.reason) {
                    (true, _) => Answer::Allow,
                    (false, Some(why)) => Answer::Deny(format!("the requester refused it: {why}")),
                    (false, None) => Answer::Deny("the requester refused it".into()),
                };
            }
            if cancel.is_cancelled() {
                break Answer::Deny("the job is being stopped".into());
            }
            // The agent is told to do something else: it has to get out of the question first.
            if mailbox.is_some_and(|m| m.most_urgent() == Some(Delivery::Interrupt)) {
                break Answer::Deny("the requester interrupted the agent instead of answering".into());
            }
            if started.elapsed() >= self.limit {
                break Answer::Deny(format!("the requester did not answer within {}s", self.limit.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        *lock(&self.open) = None;
        answer
    }
}
