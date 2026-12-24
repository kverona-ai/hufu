//! Handing an agent's approval question to whoever started the job.
//!
//! Hufu answers permission requests itself, from the tier. With `approvals: ask` a request the tier
//! would refuse goes to the requester instead, who has a limited time to allow that one action.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::types::Tier;

/// What happens to an action the tier does not cover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approvals {
    /// It is refused, and the agent goes on without it.
    #[default]
    Deny,
    /// The requester is asked (`hufu approve`, `hufu_approve`); without an answer it is refused.
    Ask,
}

impl Approvals {
    pub fn parse(s: &str) -> Result<Approvals, String> {
        match s.trim() {
            "deny" => Ok(Approvals::Deny),
            "ask" => Ok(Approvals::Ask),
            other => Err(format!("unknown approvals value `{other}`; accepted: deny, ask")),
        }
    }
}

/// One action an agent wants to take that its tier does not cover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub tool: String,
    /// ACP's vocabulary: `execute`, `edit`, `fetch`, ...
    pub kind: String,
    /// The whole command, path or address.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Why the tier refuses it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

impl Question {
    /// Whether a person can be asked about it at this tier. A read-only job that changes files fails
    /// whoever allowed it, so edits are not worth a question there; at full access nothing is refused.
    pub fn worth_asking(&self, tier: Tier) -> bool {
        // Leaving a planning mode is a change of tier, not an action.
        if self.kind == "switch_mode" {
            return false;
        }
        match tier {
            Tier::ReadOnly => !matches!(self.kind.as_str(), "edit" | "delete" | "move"),
            Tier::WorkspaceWrite => true,
            Tier::FullAccess => false,
        }
    }
}

/// The requester's answer. It holds for this one action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    /// With what to tell the agent.
    Deny(String),
}

type Ask = dyn Fn(&Question) -> Answer + Send + Sync;

/// Asks the requester and blocks until there is an answer, the time for one is up, or the job is
/// being stopped.
#[derive(Clone)]
pub struct Approver(Arc<Ask>);

impl Approver {
    pub fn new(ask: impl Fn(&Question) -> Answer + Send + Sync + 'static) -> Approver {
        Approver(Arc::new(ask))
    }

    pub fn ask(&self, question: &Question) -> Answer {
        (self.0)(question)
    }
}

impl std::fmt::Debug for Approver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Approver")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_not_asked_about_at_read_only() {
        let q =
            |kind: &str| Question { tool: "x".into(), kind: kind.into(), detail: String::new(), why: String::new() };
        assert!(!q("edit").worth_asking(Tier::ReadOnly) && q("execute").worth_asking(Tier::ReadOnly));
        assert!(q("edit").worth_asking(Tier::WorkspaceWrite) && !q("execute").worth_asking(Tier::FullAccess));
        assert_eq!(Approvals::parse("ask"), Ok(Approvals::Ask));
        assert!(Approvals::parse("always").is_err());
    }
}
