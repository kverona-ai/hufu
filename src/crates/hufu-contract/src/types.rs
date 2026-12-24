//! Types shared between the core and every adapter.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::approval::{Answer, Approvals, Approver, Question};
use crate::event::EventBody;
use crate::quota::Quota;

/// Version of the task spec, the JSON outputs and the job store layout.
pub const FORMAT_VERSION: u32 = 1;

// ---------------------------------------------------------------------------------------------
// Permission tiers
// ---------------------------------------------------------------------------------------------

/// What an agent is allowed to do. Ordered from least to most privilege.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

impl Tier {
    pub const ALL: [Tier; 3] = [Tier::ReadOnly, Tier::WorkspaceWrite, Tier::FullAccess];

    pub fn as_str(self) -> &'static str {
        match self {
            Tier::ReadOnly => "read-only",
            Tier::WorkspaceWrite => "workspace-write",
            Tier::FullAccess => "full-access",
        }
    }

    pub fn parse(s: &str) -> Result<Tier, String> {
        match s.trim() {
            "read-only" | "readonly" | "ro" => Ok(Tier::ReadOnly),
            "workspace-write" | "write" | "ww" => Ok(Tier::WorkspaceWrite),
            "full-access" | "full" => Ok(Tier::FullAccess),
            other => {
                Err(format!("unknown permission tier `{other}`; accepted: read-only, workspace-write, full-access"))
            }
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Formats a list of tiers for messages.
pub fn tier_list(tiers: &[Tier]) -> String {
    tiers.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(", ")
}

// ---------------------------------------------------------------------------------------------
// Reasoning effort
// ---------------------------------------------------------------------------------------------

/// Hufu's uniform effort scale. `Default` passes nothing and lets the agent decide.
/// `XHigh` sits between `High` and `Max`: Codex, Claude Code, Antigravity, Kimi Code and pi all
/// have a level of that name. `Native` carries an agent-specific value that is passed through
/// verbatim.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Effort {
    #[default]
    Default,
    Off,
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Native(String),
}

impl Effort {
    pub const SCALE: [Effort; 6] = [Effort::Off, Effort::Low, Effort::Medium, Effort::High, Effort::XHigh, Effort::Max];

    /// Every level from `low` to `max`, the range most agents have.
    pub const LOW_TO_MAX: [Effort; 5] = [Effort::Low, Effort::Medium, Effort::High, Effort::XHigh, Effort::Max];

    pub fn parse(s: &str) -> Result<Effort, String> {
        let s = s.trim();
        Ok(match s {
            "default" | "" => Effort::Default,
            "off" | "none" => Effort::Off,
            "low" => Effort::Low,
            "medium" => Effort::Medium,
            "high" => Effort::High,
            "xhigh" | "extra-high" | "extra_high" => Effort::XHigh,
            "max" => Effort::Max,
            _ => match s.strip_prefix("native:") {
                Some(v) if !v.is_empty() => Effort::Native(v.to_string()),
                _ => {
                    return Err(format!(
                        "unknown effort `{s}`; accepted: default, off, low, medium, high, xhigh, max, or native:<value>"
                    ));
                }
            },
        })
    }

    /// Position on the uniform scale, used to find the nearest supported level.
    pub fn rank(&self) -> Option<i32> {
        match self {
            Effort::Off => Some(0),
            Effort::Low => Some(1),
            Effort::Medium => Some(2),
            Effort::High => Some(3),
            Effort::XHigh => Some(4),
            Effort::Max => Some(5),
            Effort::Default | Effort::Native(_) => None,
        }
    }

    /// The closest level in `supported`. Ties go to the lower level, which never raises cost.
    pub fn nearest(&self, supported: &[Effort]) -> Option<Effort> {
        let want = self.rank()?;
        supported
            .iter()
            .filter_map(|e| e.rank().map(|r| (r, e)))
            .min_by_key(|(r, _)| ((r - want).abs(), *r))
            .map(|(_, e)| e.clone())
    }
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Effort::Default => f.write_str("default"),
            Effort::Off => f.write_str("off"),
            Effort::Low => f.write_str("low"),
            Effort::Medium => f.write_str("medium"),
            Effort::High => f.write_str("high"),
            Effort::XHigh => f.write_str("xhigh"),
            Effort::Max => f.write_str("max"),
            Effort::Native(v) => write!(f, "native:{v}"),
        }
    }
}

impl Serialize for Effort {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Effort {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Effort::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Formats a list of effort levels for messages.
pub fn effort_list(levels: &[Effort]) -> String {
    if levels.is_empty() {
        return "default only".to_string();
    }
    let mut out = vec!["default".to_string()];
    out.extend(levels.iter().map(|e| e.to_string()));
    out.join(", ")
}

// ---------------------------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------------------------

/// What to do when a requested effort level has no mapping for the agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffortFallback {
    #[default]
    Error,
    Nearest,
}

/// Whether someone has checked that an ACP agent asks before it acts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionRequests {
    #[default]
    Unverified,
    Verified,
}

/// A capability a profile provides beyond code tools, for example computer use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provided {
    /// `native`, `lcu`, or the name of another runtime.
    #[serde(default = "default_via")]
    pub via: String,
    /// A command that prints the applications the runtime already allows, one per line. For
    /// `via: lcu` this defaults to `lcu apps`. Hufu only reads its output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check: Vec<String>,
}

fn default_via() -> String {
    "native".to_string()
}

/// An agent profile: one agent, configured one way. This is the shape used in `config.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Filled in from the map key of `profiles`; a `name` written in the body is overwritten.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub effort_fallback: EffortFallback,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Tier>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub allow_full_access: bool,
    /// A label for the account this profile uses, shown in listings. Several profiles may drive
    /// the same agent with different accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The agent's own configuration and login directory for this profile. The adapter turns it
    /// into the agent's variable (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`, ...), which is how two
    /// accounts of one agent are kept apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Names of environment variables the agent process may inherit. Never values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// Variables the agent sees under one name but Hufu reads from another, for example
    /// `OPENROUTER_API_KEY: OPENROUTER_KEY_TEAM_B`. Names only, never values.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_from: BTreeMap<String, String>,
    /// Literal, non-secret variables set for the agent process.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub permission_requests: PermissionRequests,
    /// Command prefixes an agent may run at `workspace-write` without approval, for adapters with
    /// `Capabilities::command_rules` (ACP agents also take `fetch`, for web fetches).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_execute: Vec<String>,
    /// ACP only: the `authenticate` method to call when the agent offers a non-interactive one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provides: BTreeMap<String, Provided>,
    /// For agents that take input while they work (Claude Code, pi, Codex's app server, ACP):
    /// `false` runs them one prompt at a time instead. A message sent to a job then reaches the
    /// agent by stopping it after a tool call and continuing its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_input: Option<bool>,
    /// `false` leaves the MCP servers of the agent's own configuration out of this profile's jobs,
    /// for adapters with `Capabilities::own_mcp_off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_mcp: Option<bool>,
    /// `ask` hands actions the tier does not cover to the requester instead of refusing them, for
    /// adapters with `Capabilities::asks`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<Approvals>,
}

impl Profile {
    /// Whether an agent that can take input while it works should be run that way.
    pub fn wants_live_input(&self) -> bool {
        self.live_input != Some(false)
    }
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

// ---------------------------------------------------------------------------------------------
// Capabilities and probing
// ---------------------------------------------------------------------------------------------

/// How a profile produces output that matches a JSON Schema.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StructuredOutput {
    /// The agent has its own schema flag.
    Native,
    /// Hufu instructs the agent to answer with one JSON block and validates it.
    #[default]
    Instructed,
}

/// What a profile can do. Hufu validates every task against this before launch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub permission_tiers: Vec<Tier>,
    /// Levels of the uniform scale that map to this agent. `default` is always accepted.
    pub efforts: Vec<Effort>,
    /// Whether `native:<value>` is passed through.
    pub native_effort: bool,
    /// Effort and model can only be checked once a session is open (ACP).
    pub checked_at_runtime: bool,
    /// Known model ids. Empty means "not known ahead of time".
    pub models: Vec<String>,
    pub resume: bool,
    pub structured_output: StructuredOutput,
    pub reports_usage: bool,
    pub reports_denials: bool,
    pub accepts_mcp_servers: bool,
    /// Capabilities beyond code tools, such as `computer_use`.
    pub provides: Vec<String>,
    /// Caveats a caller should know about.
    pub notes: Vec<String>,
    /// The adapter takes the requester's messages while the agent works (`RunRequest::mailbox`)
    /// and hands them over within the turn. Without it the runner stops the turn at a safe point
    /// and continues the session with them.
    #[serde(default)]
    pub live_input: bool,
    /// A turn stopped part-way leaves a session that can be continued: the agent reports its
    /// session as it starts, not only at the end. Lets the runner deliver a message at a tool-call
    /// boundary by stopping the agent there and continuing its session.
    #[serde(default)]
    pub resume_after_stop: bool,
    /// The agent can be given more directories beside its workspace (`RunRequest::add_dirs`).
    #[serde(default)]
    pub extra_dirs: bool,
    /// The adapter can let single shell commands run without approval for one run: it turns
    /// `RunRequest::allowed_commands` into its agent's own rules. See [`crate::headless`].
    #[serde(default)]
    pub command_rules: bool,
    /// The agent ends its turn, without an answer, at an action that needs approval, instead of
    /// going on without it. Below `full-access` the runner then starts the prompt with a note on what
    /// the run may do, and continues a turn the adapter reports `RunOutcome::unfinished`.
    #[serde(default)]
    pub stops_at_approval: bool,
    /// At `workspace-write` shell commands run without approval inside the agent's own sandbox,
    /// which keeps their writes in the workspace.
    #[serde(default)]
    pub sandboxed_commands: bool,
    /// The agent takes images with its prompt (`RunRequest::images`).
    #[serde(default)]
    pub images: bool,
    /// A follow-up can start from a copy of a session and leave the original as it is
    /// (`RunRequest::fork`).
    #[serde(default)]
    pub fork: bool,
    /// The agent can run without the MCP servers of its own configuration (`RunRequest::own_mcp`).
    #[serde(default)]
    pub own_mcp_off: bool,
    /// The agent asks before an action its tier does not cover, and waits for the answer, so that
    /// the question can go to the requester (`RunRequest::approver`).
    #[serde(default)]
    pub asks: bool,
    /// The agent can say how much of its account's usage limits is left ([`Adapter::quota`]).
    #[serde(default)]
    pub reports_quota: bool,
}

impl Capabilities {
    pub fn supports_tier(&self, tier: Tier) -> bool {
        self.permission_tiers.contains(&tier)
    }
}

/// Result of checking whether an agent is installed and usable.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `None` when login state cannot be detected without running the agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authenticated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What the user should do next, for example an install or login command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// What in the agent's own setup weakens Hufu's tiers and cannot be narrowed by Hufu, for
    /// example grants that apply to every run at every tier. `hufu doctor` shows them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// Run request and outcome
// ---------------------------------------------------------------------------------------------

/// An MCP server to attach to the agent's session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Everything an adapter needs to run one prompt.
#[derive(Clone, Debug)]
pub struct RunRequest {
    pub job_id: String,
    pub prompt: String,
    pub cwd: PathBuf,
    pub permission: Tier,
    pub effort: Effort,
    pub model: Option<String>,
    pub output_schema: Option<Value>,
    pub resume_session: Option<String>,
    /// The complete environment of the agent process. Nothing else is inherited.
    pub env: BTreeMap<String, String>,
    pub mcp_servers: Vec<McpServerSpec>,
    /// More directories the agent may use under its tier, beside `cwd`. Only for adapters with
    /// `Capabilities::extra_dirs`.
    pub add_dirs: Vec<PathBuf>,
    /// Shell commands (prefixes) the agent may run without approval in this run, from
    /// [`crate::headless::allowed_commands`]. Only for adapters with `Capabilities::command_rules`,
    /// and empty at `full-access`.
    pub allowed_commands: Vec<String>,
    /// A directory the adapter may write helper files into (the job directory).
    pub scratch_dir: PathBuf,
    /// How long the agent may print nothing before Hufu stops the run. For agents with a wait of
    /// their own that must end before that.
    pub inactivity: std::time::Duration,
    /// Messages from the requester while the job runs. Only for adapters with
    /// `Capabilities::live_input`; the others get `None`.
    pub mailbox: Option<crate::mailbox::Mailbox>,
    /// Images that go with the prompt: absolute paths of existing files whose extension is one of
    /// [`crate::image::TYPES`]. Only for adapters with `Capabilities::images`.
    pub images: Vec<PathBuf>,
    /// Continue a copy of `resume_session` and leave the session itself as it is. Only for adapters
    /// with `Capabilities::fork`.
    pub fork: bool,
    /// `false`: leave out the MCP servers of the agent's own configuration. Only for adapters with
    /// `Capabilities::own_mcp_off`.
    pub own_mcp: bool,
    /// The agent's version as its probe reported it, for options that need a certain one. `None`
    /// when it is not known.
    pub agent_version: Option<String>,
    /// Whom to ask about actions the tier does not cover. `None`: they are refused.
    pub approver: Option<Approver>,
}

impl RunRequest {
    /// Asks the requester about an action the tier refuses. `None`: there is nobody to ask, or it is
    /// not worth a question.
    pub fn ask(&self, sink: &dyn EventSink, question: &Question) -> Option<Answer> {
        let approver = self.approver.as_ref().filter(|_| question.worth_asking(self.permission))?;
        sink.emit(EventBody::PermissionRequest {
            tool: question.tool.clone(),
            kind: question.kind.clone(),
            decision: "ask".into(),
            why: Some(question.why.clone()),
        });
        Some(approver.ask(question))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Succeeded,
    Failed,
    Cancelled,
}

/// Machine-readable reasons for a job that did not succeed.
pub mod reason {
    pub const AUTH_REQUIRED: &str = "auth_required";
    pub const AGENT_UNAVAILABLE: &str = "agent_unavailable";
    pub const EMPTY_OUTPUT: &str = "empty_output";
    pub const AGENT_ERROR: &str = "agent_error";
    pub const PROTOCOL_ERROR: &str = "protocol_error";
    pub const PERMISSION_DENIED: &str = "permission_denied";
    pub const TIER_VIOLATED: &str = "tier_violated";
    pub const REFUSAL: &str = "refusal";
    pub const MAX_TOKENS: &str = "max_tokens";
    pub const MAX_TURNS: &str = "max_turn_requests";
    pub const UNSUPPORTED: &str = "unsupported";
    pub const INVALID_OUTPUT: &str = "invalid_output";
    pub const TIMEOUT: &str = "timeout";
    pub const INACTIVITY: &str = "inactivity_timeout";
    pub const CANCELLED: &str = "cancelled";
    /// Ended by the cleanup: it could not go on by itself and nobody touched it for longer than
    /// finished records are kept (a job that never got a runner, a paused or driverless mission).
    pub const ABANDONED: &str = "abandoned";
    pub const DEPENDENCY_FAILED: &str = "dependency_failed";
    pub const WORKSPACE_ERROR: &str = "workspace_error";
    pub const RUNNER_DIED: &str = "runner_died";
    pub const RATE_LIMITED: &str = "rate_limited";
    pub const INTERNAL: &str = "internal_error";
}

/// An action the agent skipped, or was refused, for lack of permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeniedAction {
    pub tool: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// What would let it through next time, in Hufu's terms ([`crate::headless::allow_hint`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
}

/// Why a turn ended without the agent's final answer, though the agent could still give it in
/// another turn of the same session. The runner continues such a turn, a few times per job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Unfinished {
    /// The agent ended its turn at actions it was refused (`RunOutcome::denied_actions`).
    Refused,
    /// The agent ended its turn with a progress note while subagents it started still worked.
    Delegated { roles: Vec<String> },
}

/// Token and cost figures, as far as the agent reports them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        *self == Usage::default()
    }

    /// Total tokens, computed from the parts when the agent gives no total.
    pub fn tokens(&self) -> u64 {
        self.total_tokens.unwrap_or_else(|| self.input_tokens.unwrap_or(0) + self.output_tokens.unwrap_or(0))
    }

    /// What these running totals add to `before`. A total that went down means the agent started
    /// counting again, so all of it is new.
    pub fn since(&self, before: &Usage) -> Usage {
        let pairs = [
            (self.input_tokens, before.input_tokens),
            (self.output_tokens, before.output_tokens),
            (self.cached_input_tokens, before.cached_input_tokens),
            (self.reasoning_tokens, before.reasoning_tokens),
            (self.total_tokens, before.total_tokens),
        ];
        let cost_fell = matches!((self.cost_usd, before.cost_usd), (Some(now), Some(then)) if now < then);
        if cost_fell || pairs.iter().any(|(now, then)| matches!((now, then), (Some(n), Some(t)) if n < t)) {
            return self.clone();
        }
        let new = |i: usize| pairs[i].0.map(|now| now - pairs[i].1.unwrap_or(0));
        Usage {
            input_tokens: new(0),
            output_tokens: new(1),
            cached_input_tokens: new(2),
            reasoning_tokens: new(3),
            total_tokens: new(4),
            cost_usd: self.cost_usd.map(|now| now - before.cost_usd.unwrap_or(0.0)),
        }
    }

    /// Adds another usage record to this one.
    pub fn add(&mut self, other: &Usage) {
        fn sum(a: &mut Option<u64>, b: Option<u64>) {
            if let Some(b) = b {
                *a = Some(a.unwrap_or(0) + b);
            }
        }
        let combined = self.tokens() + other.tokens();
        sum(&mut self.input_tokens, other.input_tokens);
        sum(&mut self.output_tokens, other.output_tokens);
        sum(&mut self.cached_input_tokens, other.cached_input_tokens);
        sum(&mut self.reasoning_tokens, other.reasoning_tokens);
        if combined > 0 {
            self.total_tokens = Some(combined);
        }
        if let Some(c) = other.cost_usd {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + c);
        }
    }
}

/// A session that a follow-up prompt may be sent to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRef {
    pub id: String,
    pub resumable: bool,
}

/// What an adapter reports when the agent has stopped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunOutcome {
    pub status: RunStatus,
    /// One of the codes in [`reason`], when the run did not succeed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A human-readable explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub denied_actions: Vec<DeniedAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionRef>,
    /// What this run used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Figures the agent counts for its whole session, earlier runs included. The runner takes
    /// what earlier runs already reported off them and adds the rest to `usage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The failure is transient (rate limit, server error) and may be retried.
    #[serde(default)]
    pub retryable: bool,
    /// Paths the agent reported editing, for workspaces that are not git repositories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched_paths: Vec<String>,
    /// Tools from MCP servers that failed for the agent, with what each one said.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_failures: Vec<ToolFailure>,
    /// The turn ended without the agent's answer, for a reason another turn can get past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<Unfinished>,
}

/// A tool of an MCP server that failed for the agent: the server did not start, does not offer the
/// tool, or answered with an error. The agent often works around it, so the run can still succeed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolFailure {
    /// `server/tool`.
    pub tool: String,
    pub error: String,
    /// How often it failed with this error.
    pub count: u32,
}

impl ToolFailure {
    /// The most different failures one result lists.
    pub const MAX: usize = 20;

    /// Adds `other` to `list`, counting one that is already there.
    pub fn add(list: &mut Vec<ToolFailure>, other: ToolFailure) {
        if let Some(known) = list.iter_mut().find(|f| f.tool == other.tool && f.error == other.error) {
            known.count += other.count;
        } else if list.len() < Self::MAX {
            list.push(other);
        }
    }
}

impl RunOutcome {
    pub fn failed(reason: &str, detail: impl Into<String>) -> RunOutcome {
        RunOutcome {
            status: RunStatus::Failed,
            reason: Some(reason.to_string()),
            detail: Some(detail.into()),
            final_message: None,
            structured_output: None,
            denied_actions: Vec::new(),
            session: None,
            usage: None,
            session_usage: None,
            exit_code: None,
            retryable: false,
            touched_paths: Vec::new(),
            tool_failures: Vec::new(),
            unfinished: None,
        }
    }
}

/// The exact invocation an adapter would use. Shown by `hufu run --dry-run` and checked in tests.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub program: String,
    pub args: Vec<String>,
    /// Text written to the agent's stdin before it is closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    /// Extra environment variables the adapter sets itself (names and values are not secrets).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// An error raised by an adapter before or while building an invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterError(pub String);

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AdapterError {}

// ---------------------------------------------------------------------------------------------
// Cancellation and the event sink
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    User,
    Timeout,
    Inactivity,
    /// The runner stopped the turn to deliver a message from the requester. The job goes on.
    /// The weakest reason: any of the others replaces it.
    Redirect,
}

/// A flag shared between the runner and an adapter. Once set it stays set.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicU8>);

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken::default()
    }

    /// Sets the reason. The first one stays, except that a redirect gives way to any other
    /// reason: a cancel or timeout that comes while a turn is being redirected must win.
    pub fn cancel(&self, why: CancelReason) {
        let v = match why {
            CancelReason::User => 1,
            CancelReason::Timeout => 2,
            CancelReason::Inactivity => 3,
            CancelReason::Redirect => 4,
        };
        if self.0.compare_exchange(0, v, Ordering::SeqCst, Ordering::SeqCst).is_err() && v != 4 {
            let _ = self.0.compare_exchange(4, v, Ordering::SeqCst, Ordering::SeqCst);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) != 0
    }

    pub fn reason(&self) -> Option<CancelReason> {
        match self.0.load(Ordering::SeqCst) {
            1 => Some(CancelReason::User),
            2 => Some(CancelReason::Timeout),
            3 => Some(CancelReason::Inactivity),
            4 => Some(CancelReason::Redirect),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawStream {
    Stdout,
    Stderr,
}

/// Where an adapter sends what it observes. The runner implements this on top of the job store.
pub trait EventSink: Send + Sync {
    /// Records one normalized event.
    fn emit(&self, event: EventBody);
    /// Records one line of the agent's untouched output.
    fn raw(&self, stream: RawStream, line: &str);
    /// Tells the runner which process to terminate if the adapter cannot stop the agent itself.
    fn child_started(&self, pid: u32);
}

/// One agent surface. Implementations are stateless; everything arrives through the arguments.
pub trait Adapter: Send + Sync {
    /// The adapter kind used in configuration, for example `codex-cli`.
    fn kind(&self) -> &'static str;

    /// The command used when the profile gives none.
    fn default_command(&self) -> Vec<String>;

    /// The environment variable that points the agent at its configuration and login directory,
    /// if it has one. A profile's `home` is passed through it.
    fn home_var(&self) -> Option<&'static str> {
        None
    }

    /// Checks whether the agent is installed, and whether the program of that name is this agent.
    /// Every run starts with it, so it must be quick. Must not prompt.
    fn probe(&self, profile: &Profile) -> ProbeResult;

    /// The same for `hufu doctor`, which also wants to know whether the agent is logged in and what
    /// the user's own settings let it do. May take a few seconds. Must not prompt.
    fn examine(&self, profile: &Profile) -> ProbeResult {
        self.probe(profile)
    }

    /// The profile to use instead when this profile's agent has become another one, as Cursor's
    /// CLI became Grok Build, and what to tell the user about it. Asked when a job is submitted
    /// and when the agent is looked at, never for a plain listing. May start the program to ask
    /// for its version. Must not prompt.
    fn successor(&self, _profile: &Profile) -> Option<(Profile, String)> {
        None
    }

    /// What this profile can do. Static: must not start the agent.
    fn capabilities(&self, profile: &Profile) -> Capabilities;

    /// Builds the invocation without running it.
    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError>;

    /// Runs one prompt to completion, emitting events as it goes.
    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome;

    /// The models this profile's agent offers, asked from the agent itself where it has a way to
    /// say (a command, its configuration, or an ACP session), so that the list is as current as
    /// the installed agent. `env` is the environment a job of this profile would get, and `cwd`
    /// the directory it would run in. Never sends a prompt.
    fn models(
        &self,
        profile: &Profile,
        env: &BTreeMap<String, String>,
        cwd: &std::path::Path,
    ) -> Result<ModelList, AdapterError> {
        let _ = (env, cwd);
        Err(AdapterError(format!("adapter `{}` (profile `{}`) has no way to list models", self.kind(), profile.name)))
    }

    /// How much of the usage limits of this profile's account is left, asked from the agent itself.
    /// `env` and `cwd` as for [`Adapter::models`]. Never sends a prompt and never reads a stored
    /// login. Gives up as soon as `stop` answers true. Only for adapters with
    /// `Capabilities::reports_quota`.
    fn quota(
        &self,
        profile: &Profile,
        env: &BTreeMap<String, String>,
        cwd: &std::path::Path,
        stop: &dyn Fn() -> bool,
    ) -> Result<Quota, AdapterError> {
        let _ = (env, cwd, stop);
        Err(AdapterError(format!(
            "adapter `{}` (profile `{}`) has no way to ask for the account's usage limits",
            self.kind(),
            profile.name
        )))
    }
}

/// One model an agent offers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// What to pass as `model`.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The agent's own effort values for this model, when the agent says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// The model the agent uses when none is named.
    #[serde(default, skip_serializing_if = "is_default")]
    pub default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The models a profile can run, and where the list came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelList {
    /// `agent` (the agent's own command or session said so), `config` (read from the agent's
    /// configuration file) or `documentation` (Hufu's copy of the vendor's documentation).
    pub source: String,
    /// The command that was run, the file that was read, or the page that was copied.
    pub from: String,
    pub models: Vec<ModelInfo>,
    /// Effort values the agent offers for every model, when it states them once for all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Looks up adapters by kind. The binary wires the real registry in; tests can supply their own.
pub trait AdapterRegistry: Send + Sync {
    fn get(&self, kind: &str) -> Option<&dyn Adapter>;
    fn kinds(&self) -> Vec<&'static str>;
}

#[cfg(test)]
mod tests {
    #[test]
    fn running_totals_give_what_is_new() {
        use super::Usage;
        let total = |input, cost| Usage { input_tokens: Some(input), cost_usd: Some(cost), ..Usage::default() };
        let new = total(150, 0.75).since(&total(100, 0.5));
        assert_eq!((new.input_tokens, new.cost_usd, new.output_tokens), (Some(50), Some(0.25), None));
        assert_eq!(total(150, 0.75).since(&Usage::default()), total(150, 0.75));
        // The agent started counting again.
        assert_eq!(total(20, 0.1).since(&total(100, 0.5)), total(20, 0.1));
    }

    use super::*;

    #[test]
    fn tiers_are_ordered_and_parse() {
        assert!(Tier::ReadOnly < Tier::WorkspaceWrite && Tier::WorkspaceWrite < Tier::FullAccess);
        assert_eq!(Tier::parse("workspace-write").unwrap(), Tier::WorkspaceWrite);
        assert!(Tier::parse("root").unwrap_err().contains("accepted"));
        assert_eq!(serde_json::to_string(&Tier::FullAccess).unwrap(), "\"full-access\"");
    }

    #[test]
    fn effort_parses_and_finds_nearest() {
        assert_eq!(Effort::parse("native:ultra").unwrap(), Effort::Native("ultra".into()));
        assert_eq!(Effort::parse("xhigh").unwrap(), Effort::XHigh);
        assert_eq!(Effort::XHigh.to_string(), "xhigh");
        assert_eq!(Effort::XHigh.nearest(&[Effort::Low, Effort::Medium, Effort::High]), Some(Effort::High));
        // Equally far from `high` and `max`: the lower level wins, which never raises cost.
        assert_eq!(Effort::XHigh.nearest(&[Effort::High, Effort::Max]), Some(Effort::High));
        assert_eq!(Effort::Max.nearest(&Effort::LOW_TO_MAX), Some(Effort::Max));
        assert!(Effort::parse("extreme").is_err());
        let supported = [Effort::Low, Effort::Medium, Effort::High];
        assert_eq!(Effort::Max.nearest(&supported), Some(Effort::High));
        assert_eq!(Effort::Off.nearest(&supported), Some(Effort::Low));
        assert_eq!(Effort::Medium.nearest(&[Effort::Off, Effort::High]), Some(Effort::High));
        assert_eq!(Effort::Default.nearest(&supported), None);
        let e: Effort = serde_json::from_str("\"high\"").unwrap();
        assert_eq!(e, Effort::High);
    }

    #[test]
    fn cancel_token_keeps_the_first_reason() {
        let t = CancelToken::new();
        assert!(!t.is_cancelled());
        t.cancel(CancelReason::Timeout);
        t.cancel(CancelReason::User);
        assert_eq!(t.reason(), Some(CancelReason::Timeout));
        // A redirect gives way to a real stop, never the other way round.
        let r = CancelToken::new();
        r.cancel(CancelReason::Redirect);
        assert_eq!(r.reason(), Some(CancelReason::Redirect));
        r.cancel(CancelReason::User);
        r.cancel(CancelReason::Redirect);
        assert_eq!(r.reason(), Some(CancelReason::User));
    }

    #[test]
    fn usage_adds_up() {
        let mut a = Usage { input_tokens: Some(10), output_tokens: Some(5), ..Usage::default() };
        a.add(&Usage { input_tokens: Some(1), cost_usd: Some(0.5), ..Usage::default() });
        assert_eq!(a.input_tokens, Some(11));
        assert_eq!(a.tokens(), 16);
        assert_eq!(a.cost_usd, Some(0.5));
    }
}
