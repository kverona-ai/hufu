//! Messages the requester sends to a job while it runs, as Claude Code takes input while it works.
//!
//! The runner reads them from the job's inbox on disk. An adapter that can hand a message to its
//! agent in the middle of a turn (`Capabilities::live_input`) gets them through a [`Mailbox`];
//! for the others the runner stops the turn at a safe point and continues the session with them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::event::EventBody;
use crate::types::EventSink;

/// How a message reaches the agent. The default works like pressing Enter while Claude Code works.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Delivered as soon as the agent's current tool calls finish, within its turn. When the turn
    /// ends first, the message starts the next turn.
    #[default]
    Steer,
    /// Stops the agent now (Esc in Claude Code), keeps its session and work, and sends the message.
    Interrupt,
    /// Waits until the agent finishes its current turn, then starts the next one.
    Queue,
}

impl Delivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Delivery::Steer => "steer",
            Delivery::Interrupt => "interrupt",
            Delivery::Queue => "queue",
        }
    }

    pub fn parse(s: &str) -> Option<Delivery> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "steer" => Some(Delivery::Steer),
            "interrupt" => Some(Delivery::Interrupt),
            "queue" => Some(Delivery::Queue),
            _ => None,
        }
    }
}

/// One message from the requester.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub mode: Delivery,
    /// When it was sent (RFC 3339).
    #[serde(default)]
    pub at: String,
}

/// What happened to a message, as `requester.message` events report it.
pub mod note_status {
    /// The runner took it from the inbox.
    pub const RECEIVED: &str = "received";
    /// The agent has it.
    pub const DELIVERED: &str = "delivered";
    /// The job ended before the agent got it.
    pub const UNDELIVERED: &str = "undelivered";
}

#[derive(Debug, Default)]
struct Inner {
    notes: VecDeque<Note>,
    closed: bool,
}

/// The hand-over point between the runner and an adapter that takes messages mid-run.
///
/// The runner pushes messages in; the adapter takes them. When the agent finishes a turn the
/// adapter calls [`Mailbox::take_or_close`]: it gets the messages still waiting, or, when there
/// are none, the mailbox closes in the same step, so a message can never slip in after the
/// adapter decided to stop. A message pushed into a closed mailbox is handed back to the runner.
#[derive(Clone, Default)]
pub struct Mailbox(Arc<Mutex<Inner>>);

impl std::fmt::Debug for Mailbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        f.debug_struct("Mailbox").field("waiting", &inner.notes.len()).field("closed", &inner.closed).finish()
    }
}

impl Mailbox {
    pub fn new() -> Mailbox {
        Mailbox::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runner: hands a message to the adapter. Gives it back when the mailbox is closed.
    pub fn push(&self, note: Note) -> Result<(), Note> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(note);
        }
        inner.notes.push_back(note);
        Ok(())
    }

    /// Messages waiting.
    pub fn waiting(&self) -> usize {
        self.lock().notes.len()
    }

    /// The most urgent delivery among the waiting messages: interrupt, then steer, then queue.
    pub fn most_urgent(&self) -> Option<Delivery> {
        let inner = self.lock();
        if inner.notes.iter().any(|n| n.mode == Delivery::Interrupt) {
            Some(Delivery::Interrupt)
        } else if inner.notes.iter().any(|n| n.mode == Delivery::Steer) {
            Some(Delivery::Steer)
        } else {
            inner.notes.front().map(|n| n.mode)
        }
    }

    /// Adapter: takes every waiting message, oldest first.
    pub fn take(&self) -> Vec<Note> {
        self.lock().notes.drain(..).collect()
    }

    /// Adapter: takes the waiting messages that should reach the agent within its turn (steer and
    /// interrupt), leaving queued ones for the next turn.
    pub fn take_urgent(&self) -> Vec<Note> {
        let mut inner = self.lock();
        let (urgent, rest): (Vec<Note>, Vec<Note>) = inner.notes.drain(..).partition(|n| n.mode != Delivery::Queue);
        inner.notes = rest.into();
        urgent
    }

    /// Adapter, when the agent finished a turn: the waiting messages, or `None` once the mailbox
    /// is closed because there were none. Nothing is pushed after `None`.
    pub fn take_or_close(&self) -> Option<Vec<Note>> {
        let mut inner = self.lock();
        if inner.notes.is_empty() {
            inner.closed = true;
            return None;
        }
        Some(inner.notes.drain(..).collect())
    }

    /// Runner, once the adapter returned: closes the mailbox and takes what the adapter left.
    pub fn close(&self) -> Vec<Note> {
        let mut inner = self.lock();
        inner.closed = true;
        inner.notes.drain(..).collect()
    }

    /// Adapter: returns messages it took and could not hand over, ahead of the others, so that
    /// the runner gets them back. Taken even when the mailbox is closed.
    pub fn give_back(&self, notes: Vec<Note>) {
        let mut inner = self.lock();
        for note in notes.into_iter().rev() {
            inner.notes.push_front(note);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Runner, before the next turn: accepts messages again.
    pub fn reopen(&self) {
        self.lock().closed = false;
    }
}

/// Records that the agent got a message. `via` says how: `steer`, `interrupt` or `turn`.
pub fn delivered(sink: &dyn EventSink, note: &Note, via: &str) {
    sink.emit(EventBody::RequesterMessage {
        id: note.id.clone(),
        mode: note.mode,
        status: note_status::DELIVERED.into(),
        via: Some(via.into()),
    });
}

/// The text an agent gets for one or more messages, in order.
pub fn prompt_of(notes: &[Note]) -> String {
    match notes {
        [one] => one.text.clone(),
        many => many.iter().map(|n| n.text.trim()).collect::<Vec<_>>().join("\n\n"),
    }
}

/// The prompt of a fresh start: the task, then every message sent since, in order.
pub fn fresh_prompt(task: &str, notes: &[Note]) -> String {
    if notes.is_empty() {
        return task.to_string();
    }
    let list: Vec<String> = notes.iter().map(|n| format!("- {}", n.text.trim().replace('\n', "\n  "))).collect();
    format!(
        "{task}\n\n---\nMessages the requester sent after giving this task, oldest first. Where they disagree with the task or with each other, the later one wins:\n\n{}",
        list.join("\n")
    )
}

/// The prompt of a turn that continues the session.
pub fn turn_prompt(notes: &[Note], stopped: bool, interrupted: bool) -> String {
    let body =
        if notes.is_empty() { "Continue the task from where you stopped.".to_string() } else { prompt_of(notes) };
    if interrupted {
        format!("[The requester interrupted you to send this message. Your work so far is kept.]\n\n{body}")
    } else if stopped {
        format!(
            "[You were paused after your last tool call so that you get this message from the requester. Take it into account and continue.]\n\n{body}"
        )
    } else {
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, mode: Delivery) -> Note {
        Note { id: id.into(), text: format!("text {id}"), mode, at: String::new() }
    }

    #[test]
    fn a_closed_mailbox_hands_messages_back() {
        let mb = Mailbox::new();
        mb.push(note("a", Delivery::Queue)).unwrap();
        mb.push(note("b", Delivery::Steer)).unwrap();
        assert_eq!(mb.most_urgent(), Some(Delivery::Steer));
        assert_eq!(mb.take_urgent().len(), 1);
        assert_eq!(mb.waiting(), 1);
        assert_eq!(mb.take_or_close().map(|v| v.len()), Some(1));
        // Empty: closes in the same step, and later pushes come back.
        assert!(mb.take_or_close().is_none());
        assert!(mb.is_closed());
        assert_eq!(mb.push(note("c", Delivery::Interrupt)).unwrap_err().id, "c");
        mb.give_back(vec![note("x", Delivery::Steer), note("y", Delivery::Steer)]);
        assert_eq!(mb.close().iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["x", "y"]);
        mb.reopen();
        mb.push(note("d", Delivery::Interrupt)).unwrap();
        assert_eq!(mb.most_urgent(), Some(Delivery::Interrupt));
        assert_eq!(mb.close().len(), 1);
    }

    #[test]
    fn deliveries_parse_and_default_to_steer() {
        assert_eq!(Delivery::parse(""), Some(Delivery::Steer));
        assert_eq!(Delivery::parse("Interrupt"), Some(Delivery::Interrupt));
        assert_eq!(Delivery::parse("queue"), Some(Delivery::Queue));
        assert_eq!(Delivery::parse("later"), None);
        let n: Note = serde_json::from_str(r#"{"id":"m1","text":"x"}"#).unwrap();
        assert_eq!(n.mode, Delivery::Steer);
        assert_eq!(prompt_of(&[note("a", Delivery::Steer), note("b", Delivery::Queue)]), "text a\n\ntext b");
    }
}
