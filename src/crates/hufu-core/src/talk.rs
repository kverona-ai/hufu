//! Talking to a job while it runs, the way Claude Code takes input while it works (`hufu send`).
//!
//! A message goes into the job's inbox. The runner hands it to the agent: within the turn when the
//! adapter takes input live, else at the agent's next tool-call boundary (by stopping it there and
//! continuing its session), else as the next turn. A job that has ended, or is ending, gets the
//! message in a new job that continues its session and workspace (`continued_as`).
//!
//! Lifecycle. A job never waits for messages: when a turn ends and none is waiting, the runner
//! closes the inbox and looks once more. A sender that finds the inbox closed after posting takes
//! its message back and continues the session in a new job instead. Both sides move the same file,
//! so exactly one of them has each message: it is delivered by the job or carried into the
//! continuation, never dropped and never delivered twice.

use std::path::{Path, PathBuf};

use hufu_contract::time::{new_id, now_rfc3339};
use hufu_contract::{Delivery, Note};
use serde::Serialize;

use crate::config::{Home, Isolation};
use crate::error::{HufuError, Result};
use crate::spec::title_from_prompt;
use crate::store::{self, JobState, State};
use crate::submit::{self, Context};
use crate::workspace;

pub use hufu_contract::mailbox::{fresh_prompt, turn_prompt};

/// What `hufu send` did with a message.
#[derive(Clone, Debug, Serialize)]
pub struct Sent {
    /// The job that has the message: the one it was sent to, or the job that continues it.
    pub job: String,
    pub message: String,
    pub mode: Delivery,
    /// `sent`: the job has it. `continued`: the job had ended or was ending, and `continued_as`
    /// goes on in its session with the message.
    pub status: &'static str,
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continued_as: Option<String>,
    /// When the message reaches the agent.
    pub how: String,
}

/// Sends a message to a job. See the module documentation for what happens to it.
pub fn send(ctx: &Context, job: &str, text: &str, mode: Delivery) -> Result<Sent> {
    let id = store::resolve_job(ctx.home, job)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(HufuError::usage("the message is empty"));
    }
    if text.len() > store::MAX_NOTE_BYTES {
        return Err(HufuError::usage(format!(
            "the message has {} bytes; the limit is {}. Put long material in a file and name the file",
            text.len(),
            store::MAX_NOTE_BYTES
        )));
    }
    let note = Note { id: new_id("m"), text: text.to_string(), mode, at: now_rfc3339() };
    // A few rounds at most: each one either hands the message over or finds the job ending.
    for _ in 0..4 {
        let state = store::load_state(ctx.home, &id)?;
        if state.state.is_terminal() || store::inbox_closed(ctx.home, &id) {
            return continue_job(ctx, &id, note);
        }
        if store::note_count(ctx.home, &id) >= store::MAX_NOTES {
            return Err(HufuError::usage(format!(
                "job `{id}` has taken the most messages one job takes ({}); wait for it to end and send to it again, which continues its session in a new job",
                store::MAX_NOTES
            )));
        }
        let posted = store::post_note(ctx.home, &id, &note)?;
        if !store::inbox_closed(ctx.home, &id) || !store::withdraw_note(&posted) {
            // Posted while the inbox was open, or the runner took it as the inbox closed.
            let how = how(ctx, &state, mode);
            return Ok(Sent {
                job: id,
                message: note.id,
                mode,
                status: "sent",
                state: state.state,
                continued_as: None,
                how,
            });
        }
        // The job closed its inbox meanwhile and the message is back with us.
    }
    continue_job(ctx, &id, note)
}

/// One sentence on when a message reaches the agent of this job.
fn how(ctx: &Context, state: &JobState, mode: Delivery) -> String {
    if matches!(state.state, State::Queued | State::Starting) || state.turn == 0 && state.attempt == 0 {
        return "the job has not started yet; the message becomes part of its prompt".into();
    }
    let caps = ctx
        .config
        .profile(&state.profile)
        .and_then(|p| ctx.adapters.get(&p.adapter).map(|a| a.capabilities(p)))
        .unwrap_or_else(empty_caps);
    let next_turn = "it is sent as the agent's next turn, in the same session, when the agent finishes this one";
    match (mode, caps.live_input, caps.resume && caps.resume_after_stop) {
        (Delivery::Queue, _, _) => next_turn.into(),
        (Delivery::Steer, true, _) => {
            "the agent gets it within its current turn, as soon as its current tool calls finish".into()
        }
        (Delivery::Interrupt, true, _) => "the agent stops now and gets the message, keeping its session and work".into(),
        (Delivery::Steer, false, true) => "Hufu pauses the agent when its current tool calls finish and continues its session with the message; if the turn ends first, the message is the next turn".into(),
        (Delivery::Interrupt, false, true) => {
            "Hufu stops the agent now and continues its session with the message; its work so far stays".into()
        }
        (Delivery::Steer, false, false) => next_turn.into(),
        (Delivery::Interrupt, false, false) => "this agent cannot continue a stopped session, so Hufu stops it now and starts it again with the task and every message; its work in the files stays".into(),
    }
}

fn empty_caps() -> hufu_contract::Capabilities {
    hufu_contract::Capabilities {
        permission_tiers: Vec::new(),
        efforts: Vec::new(),
        native_effort: false,
        checked_at_runtime: false,
        models: Vec::new(),
        resume: false,
        structured_output: hufu_contract::StructuredOutput::Instructed,
        reports_usage: false,
        reports_denials: false,
        accepts_mcp_servers: false,
        provides: Vec::new(),
        notes: Vec::new(),
        live_input: false,
        resume_after_stop: false,
        extra_dirs: false,
        command_rules: false,
        stops_at_approval: false,
        sandboxed_commands: false,
    }
}

/// Starts a job that continues `previous` with a message: once `previous` has ended, it goes on
/// in its session (or, without one, starts again with the task and every message) and in its
/// workspace.
fn continue_job(ctx: &Context, previous: &str, note: Note) -> Result<Sent> {
    let old = store::load_spec(ctx.home, previous)?;
    let state = store::load_state(ctx.home, previous)?;
    let profile = ctx.config.profile(&state.profile).cloned().unwrap_or_else(|| old.profile.clone());
    let (profile, moved) = submit::current(ctx.adapters, &profile);
    let goes_on = if state.adapter.is_empty() || state.adapter == profile.adapter {
        "continues its session and workspace with the message"
    } else {
        "runs another agent, so it starts a new session in the same workspace, with the task and every message"
    };
    let mut spec = old.clone();
    spec.id = new_id("j");
    spec.title = title_from_prompt(&note.text);
    spec.prompt = note.text.clone();
    spec.agent = profile.name.clone();
    spec.profile = profile;
    spec.alternates = Vec::new();
    spec.resume_session = None;
    spec.parent = Some(previous.to_string());
    spec.continues = Some(previous.to_string());
    spec.depends_on = Vec::new();
    spec.warnings = moved.into_iter().collect();
    // A capability grant does not carry over to a follow-up.
    spec.grants = Vec::new();
    spec.computer_use = None;
    let created = submit::start_created(ctx.home, &spec)?;
    Ok(Sent {
        job: spec.id.clone(),
        message: note.id,
        mode: note.mode,
        status: "continued",
        state: created.state,
        continued_as: Some(spec.id),
        how: if state.state.is_terminal() {
            format!("job `{previous}` had ended ({}); the new job {goes_on}", state.state.as_str())
        } else {
            format!("job `{previous}` was finishing; once it has ended, the new job {goes_on}")
        },
    })
}

/// The task a chain of follow-ups started from, and every message since, oldest first: each
/// continuation's own message followed by the messages it received.
pub fn history(home: &Home, job: &str) -> (String, Vec<Note>) {
    let mut chain = vec![job.to_string()];
    while chain.len() < 64 {
        let last = chain.last().cloned().unwrap_or_default();
        match store::load_spec(home, &last).ok().and_then(|s| s.continues) {
            Some(previous) => chain.push(previous),
            None => break,
        }
    }
    chain.reverse();
    let mut task = String::new();
    let mut notes = Vec::new();
    for (i, id) in chain.iter().enumerate() {
        let Ok(spec) = store::load_spec(home, id) else {
            continue;
        };
        if i == 0 {
            task = spec.prompt.clone();
        } else {
            notes.push(Note { id: id.clone(), text: spec.prompt.clone(), mode: Delivery::Queue, at: String::new() });
        }
        notes.extend(store::claimed_notes(home, id));
    }
    (task, notes)
}

/// Where a follow-up of `previous` works, decided once `previous` has ended: the place it worked
/// in, if that is still there; its worktree brought back from its branch, if the worktree was
/// cleaned up; a new worktree when nothing was kept; or the directory it was given.
pub fn follow_up_place(home: &Home, previous: &str) -> Option<(PathBuf, Isolation)> {
    let spec = store::load_spec(home, previous).ok()?;
    let state = store::load_state(home, previous).ok()?;
    let Some(ws) = &state.workspace else {
        // It never got as far as a workspace: start where it would have.
        return Some((spec.cwd.clone(), spec.isolation));
    };
    let path = PathBuf::from(&ws.path);
    if path.is_dir() {
        return Some((path, Isolation::None));
    }
    // The job that made the worktree this chain works in.
    let mut root = (spec, state);
    for _ in 0..64 {
        if root.1.workspace.as_ref().is_some_and(|w| w.worktree) {
            break;
        }
        let Some(parent) =
            root.0.continues.clone().or_else(|| root.0.resume_session.as_ref().and(root.0.parent.clone()))
        else {
            break;
        };
        match (store::load_spec(home, &parent), store::load_state(home, &parent)) {
            (Ok(s), Ok(st)) => root = (s, st),
            _ => break,
        }
    }
    let (root_spec, root_state) = root;
    let made = root_state.workspace.as_ref().filter(|w| w.worktree);
    if let Some(made) = made {
        let tree = home.worktrees().join(&root_state.id);
        let branch = made.branch.clone().unwrap_or_else(|| format!("hufu/{}", root_state.id));
        if let Some(repo) = made.repo.as_deref().map(Path::new).filter(|r| r.is_dir())
            && workspace::reattach_worktree(repo, &tree, &branch)
        {
            let place = if path.starts_with(&tree) { path } else { PathBuf::from(&made.path) };
            return Some((if place.is_dir() { place } else { tree }, Isolation::None));
        }
        // Nothing was kept (the job changed nothing, so its branch went with its worktree).
        return Some((root_spec.cwd.clone(), Isolation::Worktree));
    }
    Some((root_spec.cwd.clone(), root_spec.isolation))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(text: &str) -> Note {
        Note { id: "m".into(), text: text.into(), mode: Delivery::Steer, at: String::new() }
    }

    #[test]
    fn prompts_carry_every_message_in_order() {
        assert_eq!(fresh_prompt("Do X.", &[]), "Do X.");
        let p = fresh_prompt("Do X.", &[note("Use Y."), note("Also\nZ.")]);
        assert!(p.starts_with("Do X.\n\n---\n"));
        assert!(p.contains("- Use Y.\n- Also\n  Z."));
        assert_eq!(turn_prompt(&[note("Use Y.")], false, false), "Use Y.");
        assert!(turn_prompt(&[note("Use Y.")], true, false).starts_with("[You were paused"));
        assert!(turn_prompt(&[note("Use Y.")], true, true).starts_with("[The requester interrupted"));
        assert_eq!(turn_prompt(&[], false, false), "Continue the task from where you stopped.");
    }
}
