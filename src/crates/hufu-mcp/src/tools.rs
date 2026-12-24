//! The tools of Hufu's MCP server.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use hufu_contract::time::parse_duration;
use hufu_contract::{Delivery, Tier};
use hufu_core::config::{self, Grant, Home, Loaded, Route};
use hufu_core::error::{HufuError, Result};
use hufu_core::mission::{self, MissionSpec};
use hufu_core::prune::{self, PruneOptions};
use hufu_core::spec::{ComputerUseOverride, TaskSpec};
use hufu_core::store::{self, JobState};
use hufu_core::submit::{self, Context, Options};
use hufu_core::{approval, capability, doctor, ops, quota, runner, setup, talk};
use serde_json::{Value, json};

use crate::Server;

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    schema: fn() -> Value,
}

fn obj(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

const TIERS: &[&str] = &["read-only", "workspace-write", "full-access"];

fn submit_schema() -> Value {
    obj(
        json!({
            "prompt": {"type": "string", "description": "What the agent should do. Self-contained: the agent sees only this and the workspace."},
            "agent": {"type": "string", "description": "A profile or pool name from hufu_agents."},
            "title": {"type": "string"},
            "cwd": {"type": "string", "description": "The workspace. Default: the directory the MCP server runs in."},
            "add_dirs": {"type": "array", "items": {"type": "string"}, "description": "More directories the agent may use under its tier, beside cwd, for example a sibling repository it must read. Profiles whose capabilities in hufu_agents say `extra_dirs: true` only."},
            "images": {"type": "array", "items": {"type": "string"}, "description": "Image files that go with the prompt (png, jpg, gif, webp), for example a screenshot or a mock-up. Profiles whose capabilities say `images: true` only."},
            "own_mcp": {"type": "boolean", "description": "false: run without the MCP servers of the agent's own configuration, for a job that needs none of them. Profiles whose capabilities say `own_mcp_off: true` only."},
            "approvals": {"type": "string", "enum": ["deny", "ask"], "description": "What happens to an action the tier does not cover. deny (default): it is refused and the agent goes on. ask: the agent waits, hufu_wait returns with the question in `ask`, and you answer with hufu_approve. Only for a job you or the user will follow, and profiles whose capabilities say `asks: true`."},
            "permission": {"type": "string", "enum": TIERS, "description": "Default read-only. full-access must be asked for explicitly."},
            "effort": {"type": "string", "description": "Reasoning effort for this job: default, off, low, medium, high, xhigh, max, or native:<value>. Left out: the profile's effort, then defaults.effort. hufu_agents lists the levels each profile has; a level it lacks is an error unless the profile sets effort_fallback: nearest."},
            "model": {"type": "string", "description": "A model id for this job, passed to the agent as it is. Left out: the profile's model, then the agent's own default. hufu_models lists the ids a profile's agent offers."},
            "timeout": {"type": "string", "description": "For example 30m or 2h."},
            "inactivity_timeout": {"type": "string"},
            "isolation": {"type": "string", "enum": ["none", "worktree"], "description": "worktree gives the job its own copy of the repository on a branch hufu/<job>."},
            "acceptance": {"type": "array", "description": "Tally checks. Each item is one of {command}, {paths: {allow, deny}}, {schema}, {no_denied_actions: true}.", "items": {"type": "object"}},
            "output_schema": {"type": "object", "description": "A JSON Schema the final answer must match."},
            "strict_permissions": {"type": "boolean", "description": "Fail the job if the agent skipped any action for lack of permission."},
            "depends_on": {"type": "array", "items": {"type": "string"}, "description": "Job ids that must succeed first."},
            "labels": {"type": "object", "additionalProperties": {"type": "string"}},
            "computer_use_apps": {"type": "array", "items": {"type": "string"}, "description": "Grants desktop control of exactly these applications. Only when the user asked for it."},
            "computer_use_agent": {"type": "string", "description": "The profile that operates the desktop, if not the configured one."},
            "computer_use_route": {"type": "string", "enum": ["dedicated", "executor"]},
            "dry_run": {"type": "boolean", "description": "Validate and show the launch plan without starting anything."}
        }),
        &["prompt", "agent"],
    )
}

/// A mission plan as a caller writes it: only what each task needs is required.
fn plan_schema() -> Value {
    json!({
        "type": "object",
        "description": "The plan: tasks for the executors, each naming one of them. Checked before anything starts; a plan that cannot run is refused with every problem.",
        "properties": {
            "summary": {"type": "string", "description": "One or two sentences on the approach."},
            "tasks": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string", "description": "Letters, digits, - and _."},
                        "title": {"type": "string"},
                        "prompt": {"type": "string", "description": "Self-contained: the executor sees only this and the workspace."},
                        "agent": {"type": "string", "description": "One of the mission's executors."},
                        "permission": {"type": ["string", "null"], "enum": ["read-only", "workspace-write", "full-access", null], "description": "Never above the mission's max_tier. Null: the agent's default."},
                        "effort": {"type": ["string", "null"], "description": "low, medium, high, xhigh, max, or null."},
                        "depends_on": {"type": "array", "items": {"type": "string"}, "description": "Ids of tasks that must be accepted first."},
                        "acceptance": {"type": "array", "items": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"], "additionalProperties": false}, "description": "Commands that must exit 0; each must start with one of the mission's acceptance_commands."},
                        "grants": {"type": "array", "items": {"type": "object", "properties": {"capability": {"type": "string"}, "apps": {"type": "array", "items": {"type": "string"}}}, "required": ["capability", "apps"], "additionalProperties": false}}
                    },
                    "required": ["id", "title", "prompt", "agent"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["tasks"],
        "additionalProperties": false
    })
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "hufu_agents",
        title: "List agents",
        description: "Lists the configured profiles and pools with their capabilities (permission tiers, effort levels, resume, computer use), their accounts, and which ones are the default advisor, executors and computer-use agent. Set probe to also check installation and login.",
        schema: || obj(json!({"probe": {"type": "boolean"}}), &[]),
    },
    Tool {
        name: "hufu_models",
        title: "List an agent's models",
        description: "Asks the agent behind one profile which models it offers, with each model's effort levels where the agent says, and the effort values Hufu accepts for the profile. Runs only the agent's own listing command or an ACP handshake, never a prompt; Claude Code has no listing command, so its list is Hufu's copy of the documentation.",
        schema: || {
            obj(
                json!({"agent": {"type": "string", "description": "A profile name from hufu_agents."}, "cwd": {"type": "string"}}),
                &["agent"],
            )
        },
    },
    Tool {
        name: "hufu_usage",
        title: "Usage limits left",
        description: "How much of each account's usage limits is used, and when they reset, asked from the agents themselves without a prompt. Look before you hand out a lot of work, or after a job ended with `rate_limited`. Without `agents`: every configured profile whose agent can say. `used_up_until` marks an account that serves nothing until then; a pool tries it last on its own. `source: last` is the last report from a job.",
        schema: || {
            obj(
                json!({"agents": {"type": "array", "items": {"type": "string"}, "description": "Profile or pool names from hufu_agents."}}),
                &[],
            )
        },
    },
    Tool {
        name: "hufu_submit",
        title: "Submit a job",
        description: "Hands one task to another agent as a background job and returns its id at once. Validation happens before anything starts: an unsupported tier, effort or capability is an error, never a silent downgrade.",
        schema: submit_schema,
    },
    Tool {
        name: "hufu_status",
        title: "Job status",
        description: "With `job`: the state of one job, including its last activity. Without: the jobs that are queued or running, plus the most recent finished ones.",
        schema: || {
            obj(
                json!({"job": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 200}, "mission": {"type": "string"}}),
                &[],
            )
        },
    },
    Tool {
        name: "hufu_wait",
        title: "Wait for jobs",
        description: "Blocks until one of the jobs has ended (`until: all` waits for every one), a job waits for your answer (`ask`: answer with hufu_approve), or until the timeout, then gives each job's state; a job that ended also brings the end of its final message. `pending` lists the jobs still running: wait for those next. `wait_timed_out: true` means the time ran out first, not that anything failed: call again. A host that takes background tasks (Claude Code does) gets the wait as a task instead, which ends when the jobs do, whatever the timeout, and brings this same answer. Read a finished job's whole outcome with hufu_result.",
        schema: || {
            obj(
                json!({"job": {"type": "string"}, "jobs": {"type": "array", "items": {"type": "string"}}, "until": {"type": "string", "enum": ["any", "all"], "description": "any (the default): return as soon as one of the jobs has ended, so none waits unseen behind a longer one. all: once every job has ended."}, "timeout_s": {"type": "integer", "minimum": 1, "maximum": 600, "description": "Default 50. Some hosts end a tool call themselves: Codex after 60 to 300 s, Antigravity after 180 s."}}),
                &[],
            )
        },
    },
    Tool {
        name: "hufu_result",
        title: "Job result",
        description: "The result of a finished job: state, verdict, final message, structured output, changed files, denied actions, tally outcomes, usage. A long final message keeps its start and its end (where agents put their conclusion) unless `full` is set.",
        schema: || obj(json!({"job": {"type": "string"}, "full": {"type": "boolean"}}), &["job"]),
    },
    Tool {
        name: "hufu_logs",
        title: "Job events",
        description: "The normalized events of a job (messages, tool calls, permission decisions), oldest first. Pass `after` to read only what is new.",
        schema: || {
            obj(
                json!({"job": {"type": "string"}, "after": {"type": "integer", "minimum": 0}, "limit": {"type": "integer", "minimum": 1, "maximum": 500}}),
                &["job"],
            )
        },
    },
    Tool {
        name: "hufu_cancel",
        title: "Cancel a job",
        description: "Asks a job to stop. The agent's whole process tree is ended. `force` kills it without waiting for the grace period.",
        schema: || obj(json!({"job": {"type": "string"}, "force": {"type": "boolean"}}), &["job"]),
    },
    Tool {
        name: "hufu_send",
        title: "Talk to a running job",
        description: "Sends a message to a job, as you would type into Claude Code while it works: to correct or add to a task you already handed off, instead of starting another job. `steer` (default): the agent gets it as soon as its current tool calls finish, in the same turn and session; if the turn ends first, it is the next turn. `interrupt` (Esc): the agent stops now, keeps its session and work, and gets the message. `queue`: it waits until the agent finishes its current turn. A job that has not started takes the message into its prompt. A job that has ended, or is ending, answers with `continued_as`: a new job that goes on in its session and workspace with the message; wait on that one. The model, effort, permission and directory stay as they are. An agent whose capabilities in hufu_agents say `live_input: false` is started again in its session for each message (stopped first, or after its turn), so put everything into one message instead of several in a row. Returns `how`: when the message reaches the agent.",
        schema: || {
            obj(
                json!({
                    "job": {"type": "string"},
                    "message": {"type": "string"},
                    "mode": {"type": "string", "enum": ["steer", "interrupt", "queue"], "description": "Default steer."}
                }),
                &["job", "message"],
            )
        },
    },
    Tool {
        name: "hufu_resume",
        title: "Follow up on a job",
        description: "Sends a follow-up prompt to the session of a finished job, as a new job. Only for agents that can resume a session. hufu_send does the same for a finished job, and for a running one delivers into the same job.",
        schema: || {
            obj(
                json!({
                    "job": {"type": "string"},
                    "prompt": {"type": "string"},
                    "fork": {"type": "boolean", "description": "Go on in a copy of the session and leave the session itself as it is, for example to try two ways from one point. The workspace is the same one. Profiles whose capabilities say `fork: true` only."}
                }),
                &["job", "prompt"],
            )
        },
    },
    Tool {
        name: "hufu_approve",
        title: "Answer a job's question",
        description: "Answers the question a job started with `approvals: ask` waits with: hufu_wait and hufu_status show it as `ask`, with the tool, the whole command or path, and why the tier refuses it. `allow: true` lets this one action through; false refuses it and the agent goes on without it, with your `reason`. Allow only what the user's request covers; when in doubt, ask the user first. Without an answer until `expires_at` the action is refused.",
        schema: || {
            obj(
                json!({"job": {"type": "string"}, "allow": {"type": "boolean"}, "reason": {"type": "string", "description": "For a refusal: what the agent should know or do instead."}}),
                &["job", "allow"],
            )
        },
    },
    Tool {
        name: "hufu_mission_start",
        title: "Start a mission",
        description: "Starts a managed loop: the advisor plans, executors do the work, the advisor reviews, within budgets. Advisor and executors default to `roles` in the configuration. The advisor is a profile, or `caller`: then you plan and review yourself. Give the plan here with `plan`, or answer the planning question in `needs` with hufu_mission_answer; follow the mission with hufu_mission_wait, which also returns when the mission needs you.",
        schema: || {
            obj(
                json!({
                    "goal": {"type": "string"},
                    "advisor": {"type": "string", "description": "A profile that plans and reviews, or `caller`: you do, through hufu_mission_answer. Default: roles.advisor."},
                    "plan": plan_schema(),
                    "executors": {"type": "array", "items": {"type": "string"}},
                    "cwd": {"type": "string"},
                    "isolation": {"type": "string", "enum": ["none", "worktree"]},
                    "review": {"type": "string", "enum": ["always", "on_failure", "never"]},
                    "max_tier": {"type": "string", "enum": TIERS},
                    "title": {"type": "string"},
                    "budgets": {"type": "object", "description": "max_tasks, max_rounds_per_task, max_wall_clock (for example 2h), max_tokens, max_cost."},
                    "acceptance_commands": {"type": "array", "items": {"type": "string"}, "description": "Command prefixes the advisor may use in acceptance checks, for example `cargo test`."},
                    "max_parallel": {"type": "integer", "minimum": 1}
                }),
                &["goal"],
            )
        },
    },
    Tool {
        name: "hufu_mission_status",
        title: "Mission status",
        description: "With `mission`: its state, tasks, what it needs from you when its advisor is `caller` (`needs`), and, once it ended, its report. Without: all missions.",
        schema: || obj(json!({"mission": {"type": "string"}}), &[]),
    },
    Tool {
        name: "hufu_mission_wait",
        title: "Wait for a mission",
        description: "Blocks until the mission ended, paused, or needs you (its advisor is `caller` and `needs` is not empty), or until the timeout. `wait_timed_out: true` means still running: call again. A host that takes background tasks gets the wait as a task, which ends when the mission does one of these, whatever the timeout.",
        schema: || {
            obj(
                json!({"mission": {"type": "string"}, "timeout_s": {"type": "integer", "minimum": 1, "maximum": 600, "description": "Default 50. Some hosts end a tool call themselves: Codex after 60 to 300 s, Antigravity after 180 s."}}),
                &["mission"],
            )
        },
    },
    Tool {
        name: "hufu_mission_answer",
        title: "Answer a mission",
        description: "For a mission whose advisor is `caller`: answers one entry of its `needs`. Either `plan` (the plan, checked at once: a plan that cannot run is refused with every problem), or `task` with `verdict` (accept: the task is done; revise: the same executor gets `follow_up`; abort: the whole mission stops) and `reason`. Read the task's job with hufu_result before you judge it. Failed acceptance checks outrank an accept.",
        schema: || {
            obj(
                json!({
                    "mission": {"type": "string"},
                    "plan": plan_schema(),
                    "task": {"type": "string", "description": "The task being reviewed."},
                    "verdict": {"type": "string", "enum": ["accept", "revise", "abort"]},
                    "reason": {"type": "string"},
                    "follow_up": {"type": "string", "description": "For revise: what the executor must change. It goes to the executor as it is."}
                }),
                &["mission"],
            )
        },
    },
    Tool {
        name: "hufu_mission_abort",
        title: "Abort a mission",
        description: "Stops a mission and cancels its running jobs. Finished work is kept.",
        schema: || obj(json!({"mission": {"type": "string"}}), &["mission"]),
    },
    Tool {
        name: "hufu_mission_pause",
        title: "Pause a mission",
        description: "Lets the running jobs of a mission finish and starts no new ones. Continue with hufu_mission_resume.",
        schema: || obj(json!({"mission": {"type": "string"}}), &["mission"]),
    },
    Tool {
        name: "hufu_mission_resume",
        title: "Resume a mission",
        description: "Continues a paused mission, or one whose driver stopped (for example after a restart). Finished tasks are not repeated.",
        schema: || obj(json!({"mission": {"type": "string"}}), &["mission"]),
    },
    Tool {
        name: "hufu_doctor",
        title: "Check the installation",
        description: "Reports which agents are installed and logged in, configuration problems, the default roles, the computer-use setup and what to do next. `self_test` also runs real jobs against built-in fake agents.",
        schema: || obj(json!({"self_test": {"type": "boolean"}}), &[]),
    },
    Tool {
        name: "hufu_prune",
        title: "Free disk space",
        description: "Removes what Hufu keeps on disk for finished work: git worktrees of isolated jobs and missions that no job has used for `worktrees_older_than` (default retention.worktree_max_age, 30d), records of finished jobs and missions older than `older_than` (default retention.max_age, 30d), the untouched agent output inside younger records older than `raw_older_than` (default retention.raw_max_age, 7d; events and results stay), and leftovers whose record is gone. Jobs and missions that have not ended are never touched. Branches hufu/<id> are kept, and uncommitted changes in a worktree are committed to its branch before it goes, so no work is lost. Returns what was removed, `freed_bytes` and `disk`, what Hufu uses now. Call it with `dry_run` first and tell the user what would go and how much space that frees. The same cleanup also runs on its own once an hour.",
        schema: || {
            obj(
                json!({
                    "worktrees_older_than": {"type": "string", "description": "Remove worktrees unused this long, for example 7d or 0s for all of them; `off` keeps every worktree."},
                    "raw_older_than": {"type": "string", "description": "Remove the untouched agent output of jobs that finished longer ago, for example 1d or 0s for all of it; their events and results stay. `off` keeps it."},
                    "older_than": {"type": "string", "description": "Remove records of finished jobs and missions older than this, for example 30d."},
                    "keep": {"type": "integer", "minimum": 0, "description": "Keep at most this many finished jobs."},
                    "worktrees": {"type": "boolean", "description": "Also remove the worktree of every record this run removes, however recently it was used."},
                    "dry_run": {"type": "boolean", "description": "Report what would be removed and what Hufu uses on disk; remove nothing."}
                }),
                &[],
            )
        },
    },
    Tool {
        name: "hufu_config_get",
        title: "Read configuration",
        description: "The merged configuration, or one key of it such as `roles.advisor` or `limits.max_concurrent_jobs`.",
        schema: || obj(json!({"key": {"type": "string"}}), &[]),
    },
    Tool {
        name: "hufu_config_set",
        title: "Change configuration",
        description: "Sets one key, for example roles.advisor (a profile, or `caller` to plan and review missions yourself), roles.executors, defaults.timeout, capabilities.computer_use.agent. A null value removes the key. The change is validated; an invalid one is refused and nothing is written.",
        schema: || {
            obj(
                json!({"key": {"type": "string"}, "value": {}, "project": {"type": "boolean", "description": "Write to .hufu/config.yaml of the current project instead of the user-wide file."}}),
                &["key", "value"],
            )
        },
    },
    Tool {
        name: "hufu_profile_set",
        title: "Add or change a profile",
        description: "Creates or updates an agent profile. Fields: adapter (codex-cli, agy-cli, grok-cli, cursor-cli, claude-cli, kimi-cli, pi, acp, external), model, provider, effort (the profile's default level), effort_fallback (nearest: use the closest level the agent has instead of refusing), permission, own_mcp (false: jobs run without the MCP servers of the agent's own configuration), approvals (deny, or ask: an action the tier does not cover waits for hufu_approve), account (a label), home (the agent's own login directory, which is how two accounts of one agent are kept apart), env (names of variables to pass through), env_from ({AGENT_VAR: SHELL_VAR}), vars, command, description, provides ({computer_use: {via: native|lcu}}). Never put a secret value here.",
        schema: || {
            obj(
                json!({"name": {"type": "string"}, "profile": {"type": "object"}, "merge": {"type": "boolean", "description": "Keep fields that are not named. Default true."}, "project": {"type": "boolean"}}),
                &["name", "profile"],
            )
        },
    },
    Tool {
        name: "hufu_profile_remove",
        title: "Remove a profile",
        description: "Removes a profile from the configuration file. Refused while a pool or a role still names it.",
        schema: || obj(json!({"name": {"type": "string"}, "project": {"type": "boolean"}}), &["name"]),
    },
    Tool {
        name: "hufu_pool_set",
        title: "Add or change a pool",
        description: "A pool is a set of profiles that can stand in for each other, typically several accounts of one agent. A task may name a pool as its agent; Hufu picks a member (failover, round-robin or least-busy) and moves on when one is not logged in or is rate limited.",
        schema: || {
            obj(
                json!({"name": {"type": "string"}, "members": {"type": "array", "items": {"type": "string"}, "minItems": 1}, "strategy": {"type": "string", "enum": ["failover", "round-robin", "least-busy"]}, "description": {"type": "string"}, "project": {"type": "boolean"}}),
                &["name", "members"],
            )
        },
    },
    Tool {
        name: "hufu_pool_remove",
        title: "Remove a pool",
        description: "Removes a pool from the configuration file.",
        schema: || obj(json!({"name": {"type": "string"}, "project": {"type": "boolean"}}), &["name"]),
    },
    Tool {
        name: "hufu_init",
        title: "Write a first configuration",
        description: "Detects the agents installed on this machine and writes a first config.yaml naming them, with a default advisor and executors. An existing file is kept unless `force` is set. When no agent is installed nothing is written (`action` is `skipped`) unless `force` is set. `hints` says what the user should do next, for example when no agent or only one agent was found.",
        schema: || obj(json!({"force": {"type": "boolean"}}), &[]),
    },
    Tool {
        name: "hufu_setup",
        title: "Register Hufu with agents",
        description: "Registers this MCP server with other agents (claude, codex, grok, cursor, kimi, agy) so that they can dispatch through Hufu too, and installs the Hufu skill for all of them but cursor. Run it again after an update to bring the skill up to date. Without `agents`, every agent found on this machine. `print` shows what would be written.",
        schema: || {
            obj(
                json!({"agents": {"type": "array", "items": {"type": "string"}}, "remove": {"type": "boolean"}, "print": {"type": "boolean"}}),
                &[],
            )
        },
    },
];

const CHILD_TOOLS: &[Tool] = &[Tool {
    name: "computer_use",
    title: "Operate desktop applications",
    description: "Hands one desktop step to the agent configured for computer use and returns what it did and saw. Give a self-contained instruction that names the application. Only the applications granted to this task may be used.",
    schema: || obj(json!({"instruction": {"type": "string"}}), &["instruction"]),
}];

fn table(child: bool) -> &'static [Tool] {
    if child { CHILD_TOOLS } else { TOOLS }
}

pub fn names(child: bool) -> Vec<&'static str> {
    table(child).iter().map(|t| t.name).collect()
}

/// The tools that only look. Hosts run a tool marked `readOnlyHint` without asking, and beside
/// others; the rest say nothing and leave it to the host whether to ask.
const READ_ONLY: &[&str] = &[
    "hufu_agents",
    "hufu_models",
    "hufu_usage",
    "hufu_status",
    "hufu_wait",
    "hufu_result",
    "hufu_logs",
    "hufu_mission_status",
    "hufu_mission_wait",
    "hufu_doctor",
    "hufu_config_get",
];

pub fn list(child: bool) -> Vec<Value> {
    let entry = |t: &Tool| {
        let mut tool =
            json!({"name": t.name, "title": t.title, "description": t.description, "inputSchema": (t.schema)()});
        if READ_ONLY.contains(&t.name) {
            tool["annotations"] = json!({"readOnlyHint": true});
        }
        tool
    };
    table(child).iter().map(entry).collect()
}

// ---------------------------------------------------------------------------------------------

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

fn need<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    text(args, key).ok_or_else(|| HufuError::usage(format!("missing argument `{key}`")))
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A compact view of a job for an agent's context.
pub fn job_view(state: &JobState) -> Value {
    let mut v = json!({
        "job": state.id, "state": state.state.as_str(), "verdict": state.verdict.as_str(), "title": state.title,
        "agent": state.agent, "profile": state.profile, "permission": state.permission, "elapsed_s": state.elapsed_s(),
    });
    for (key, value) in [
        ("reason", &state.reason),
        ("detail", &state.detail),
        ("last_activity", &state.last_activity),
        ("queue", &state.queue),
        ("mission", &state.mission),
    ] {
        if let Some(value) = value {
            v[key] = json!(value);
        }
    }
    if state.turn > 1 {
        v["turn"] = json!(state.turn);
    }
    v
}

/// The same, with the question the job waits with.
fn asking_view(home: &Home, state: &JobState) -> Value {
    let mut v = job_view(state);
    if let Some(ask) = approval::open(home, state) {
        v["ask"] = json!(ask);
    }
    v
}

/// A list of names; anything that is no text is left out.
fn strings(args: &Value, key: &str) -> Vec<String> {
    let items = args.get(key).and_then(Value::as_array).into_iter().flatten();
    items.filter_map(|m| m.as_str().map(str::to_string)).collect()
}

impl Server<'_> {
    fn load(&self, cwd: Option<&str>) -> Result<(Loaded, PathBuf)> {
        let dir = match cwd {
            Some(c) => {
                let p = hufu_contract::proc::expand_tilde(c);
                if p.is_absolute() { p } else { self.cwd.join(p) }
            }
            None => self.cwd.clone(),
        };
        Ok((config::load(&self.home, &dir)?, dir))
    }

    fn target(&self, args: &Value) -> ops::Target {
        ops::config_target(&self.home, flag(args, "project").then_some(self.cwd.as_path()))
    }
}

/// How much of a finished job's final message hufu_wait shows: its end, where the conclusion is.
const WAIT_MESSAGE_CHARS: usize = 1500;

/// A job as hufu_wait shows it: the compact view, and for a job that ended the end of its final
/// message, so the outcome arrives with the news that the job ended.
fn wait_view(server: &Server, state: &JobState) -> Value {
    let mut v = asking_view(&server.home, state);
    if !state.state.is_terminal() {
        return v;
    }
    let message = runner::result_of(&server.home, &state.id).ok().flatten().and_then(|r| r.final_message);
    match message {
        Some(message) => {
            v["final_message_chars"] = json!(message.chars().count());
            match runner::clip_start(&message, WAIT_MESSAGE_CHARS) {
                Some(end) => {
                    v["final_message"] = json!(end);
                    v["final_message_clipped"] = json!(true);
                }
                None => v["final_message"] = json!(message),
            }
        }
        None => v["final_message"] = Value::Null,
    }
    v
}

/// How a call runs.
pub struct Ctl<'a> {
    /// Answers true once the host stopped the call. Tools that block check it.
    pub stop: &'a dyn Fn() -> bool,
    /// The call runs as a background task: a wait lasts until what it waits for happens, whatever
    /// its timeout says, since it holds nothing up.
    pub background: bool,
}

/// How long a wait may block: `timeout_s` (default 50, at most 600), or as a background task
/// until it is over.
fn wait_limit(args: &Value, ctl: &Ctl) -> Option<Duration> {
    (!ctl.background)
        .then(|| Duration::from_secs(args.get("timeout_s").and_then(Value::as_u64).unwrap_or(50).clamp(1, 600)))
}

/// What a background task is waiting for, as a host shows it while the task runs.
pub fn describe(server: &Server, name: &str, args: &Value) -> Option<String> {
    let home = &server.home;
    let text = match name {
        "hufu_wait" => {
            let refs = args
                .get("job")
                .and_then(Value::as_str)
                .into_iter()
                .chain(args.get("jobs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str));
            let jobs: Vec<String> = refs
                .filter_map(|r| store::load_state(home, &store::resolve_job(home, r).ok()?).ok())
                .map(|s| {
                    let mut line = format!("{} {} {}m", s.id, s.state.as_str(), s.elapsed_s() / 60);
                    if let Some(activity) = &s.last_activity {
                        line.push_str(&format!(": {}", activity.chars().take(120).collect::<String>()));
                    }
                    line
                })
                .collect();
            (!jobs.is_empty()).then(|| jobs.join("; "))?
        }
        "hufu_mission_wait" => {
            let m = mission::load(home, &mission::resolve(home, text(args, "mission")?).ok()?).ok()?;
            format!("mission {} {}", m.id, m.state.as_str())
        }
        "hufu_doctor" => "checking the configuration and the agents".to_string(),
        "hufu_models" => format!("asking `{}` for its models", text(args, "agent").unwrap_or("the agent")),
        "hufu_prune" => "freeing disk space".to_string(),
        _ => return None,
    };
    Some(text.chars().take(600).collect())
}

/// Runs a tool.
pub fn call(server: &Server, name: &str, args: &Value, ctl: &Ctl) -> Result<Value> {
    let stop = ctl.stop;
    let home = &server.home;
    let adapters = server.adapters;
    match name {
        "computer_use" => computer_use(server, args),
        "hufu_agents" => {
            let (loaded, _) = server.load(None)?;
            let agents = ops::agents(home, &loaded, adapters, flag(args, "probe"));
            Ok(
                json!({"agents": agents, "roles": loaded.config.roles, "computer_use": loaded.config.capabilities.computer_use}),
            )
        }
        "hufu_models" => {
            let (loaded, dir) = server.load(text(args, "cwd"))?;
            let view = ops::models(&loaded, adapters, need(args, "agent")?, &dir)?;
            serde_json::to_value(view).map_err(|e| HufuError::internal(e.to_string()))
        }
        "hufu_usage" => {
            let (loaded, dir) = server.load(None)?;
            let names: Vec<String> = strings(args, "agents");
            Ok(json!({"usage": quota::usage(home, &loaded, adapters, &names, &dir)?}))
        }
        "hufu_submit" => {
            let (loaded, _) = server.load(text(args, "cwd"))?;
            let mut body = args.clone();
            let map = body.as_object_mut().ok_or_else(|| HufuError::usage("arguments must be an object"))?;
            let dry_run = map.remove("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(schema) = map.remove("output_schema") {
                map.insert("output".into(), json!({"schema": schema}));
            }
            let apps = map.remove("computer_use_apps");
            let cu_agent = map.remove("computer_use_agent").and_then(|v| v.as_str().map(str::to_string));
            let cu_route = map.remove("computer_use_route").and_then(|v| v.as_str().map(str::to_string));
            let mut task = TaskSpec::from_value(body)?;
            if let Some(apps) = apps.and_then(|a| a.as_array().cloned()) {
                task.grants.push(Grant {
                    capability: capability::COMPUTER_USE.into(),
                    apps: apps.iter().filter_map(|a| a.as_str().map(str::to_string)).collect(),
                });
            }
            if cu_agent.is_some() || cu_route.is_some() {
                let route = match cu_route.as_deref() {
                    Some("dedicated") => Some(Route::Dedicated),
                    Some("executor") => Some(Route::Executor),
                    Some(other) => {
                        return Err(HufuError::usage(format!(
                            "unknown computer_use_route `{other}`; accepted: dedicated, executor"
                        )));
                    }
                    None => None,
                };
                task.computer_use = Some(ComputerUseOverride { route, agent: cu_agent });
            }
            let ctx = Context { home, config: &loaded.config, adapters };
            let opts = Options { base_dir: server.cwd.clone(), check_only: dry_run, ..Options::default() };
            if dry_run {
                let spec = submit::prepare(&ctx, &task, &opts)?;
                let plan = submit::launch_plan(&ctx, &spec)?;
                return Ok(
                    json!({"dry_run": true, "profile": spec.profile.name, "permission": spec.permission, "effort": spec.effort, "warnings": spec.warnings, "launch": plan}),
                );
            }
            let spec = submit::prepare(&ctx, &task, &opts)?;
            let state = submit::submit_spec(home, &spec, false)?;
            let mut view = job_view(&state);
            view["warnings"] = json!(spec.warnings);
            view["next"] = json!("call hufu_wait or hufu_status with this job id, then hufu_result");
            Ok(view)
        }
        "hufu_status" => {
            if let Some(job) = text(args, "job") {
                let id = store::resolve_job(home, job)?;
                submit::kick(home, &id);
                return Ok(asking_view(home, &store::load_state(home, &id)?));
            }
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
            let mission = text(args, "mission");
            let jobs: Vec<JobState> = store::list_jobs(home)
                .into_iter()
                .filter(|j| {
                    mission.is_none_or(|m| {
                        j.mission.as_deref().is_some_and(|x| x.starts_with(m) || x.starts_with(&format!("m_{m}")))
                    })
                })
                .collect();
            let active: Vec<Value> =
                jobs.iter().filter(|j| !j.state.is_terminal()).map(|j| asking_view(home, j)).collect();
            let recent: Vec<Value> =
                jobs.iter().rev().filter(|j| j.state.is_terminal()).take(limit).map(job_view).collect();
            Ok(json!({"active": active, "recent": recent}))
        }
        "hufu_wait" => {
            let mut ids: Vec<String> = Vec::new();
            if let Some(job) = text(args, "job") {
                ids.push(store::resolve_job(home, job)?);
            }
            for job in args.get("jobs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                ids.push(store::resolve_job(home, job)?);
            }
            if ids.is_empty() {
                return Err(HufuError::usage("give `job` or `jobs`"));
            }
            let mut seen = std::collections::BTreeSet::new();
            ids.retain(|id| seen.insert(id.clone()));
            let any = match text(args, "until") {
                None | Some("any") => true,
                Some("all") => false,
                Some(other) => return Err(HufuError::usage(format!("`until` is any or all, not `{other}`"))),
            };
            let (states, end) = runner::wait_jobs(home, &ids, any, wait_limit(args, ctl), stop)?;
            let pending: Vec<&str> = states.iter().filter(|s| !s.state.is_terminal()).map(|s| s.id.as_str()).collect();
            let ended = states.len() - pending.len();
            let mut next = Vec::new();
            let asking: Vec<&str> =
                states.iter().filter(|s| approval::open(home, s).is_some()).map(|s| s.id.as_str()).collect();
            if !asking.is_empty() {
                next.push(format!(
                    "{} waits for your answer to `ask`: call hufu_approve, then wait again",
                    asking.join(", ")
                ));
            }
            if ended > 0 {
                next.push(
                    "hufu_result gives a finished job's whole outcome: final message, changed files, checks"
                        .to_string(),
                );
            }
            if !pending.is_empty() {
                next.push(format!(
                    "{} still running, not failed: call hufu_wait with {}",
                    if pending.len() == 1 { "1 job is" } else { "these jobs are" },
                    json!({"jobs": pending})
                ));
            }
            let mut v = json!({
                "wait_timed_out": matches!(end, runner::WaitEnd::TimedOut | runner::WaitEnd::Stopped),
                "jobs": states.iter().map(|s| wait_view(server, s)).collect::<Vec<_>>(),
            });
            if !pending.is_empty() {
                v["pending"] = json!(pending);
            }
            v["next"] = json!(next.join("; "));
            Ok(v)
        }
        "hufu_result" => {
            let id = store::resolve_job(home, need(args, "job")?)?;
            let Some(mut result) = runner::result_of(home, &id)? else {
                let state = store::load_state(home, &id)?;
                return Ok(
                    json!({"job": id, "state": state.state.as_str(), "finished": false, "last_activity": state.last_activity, "note": "the job is still going; call hufu_wait"}),
                );
            };
            let (loaded, _) = server.load(None)?;
            let max = loaded.config.defaults.result_chars;
            let mut clipped = None;
            if !flag(args, "full")
                && let Some(message) = &result.final_message
                && let Some(short) = runner::clip_middle(message, max)
            {
                clipped = Some(message.chars().count());
                result.final_message = Some(short);
            }
            let mut value = serde_json::to_value(&result).map_err(|e| HufuError::internal(e.to_string()))?;
            if let Some(chars) = clipped {
                value["final_message_clipped"] = json!(true);
                value["final_message_chars"] = json!(chars);
                value["note"] = json!(
                    "the final message was clipped to its start and its end; the middle is left out: pass full: true for all of it"
                );
            }
            Ok(value)
        }
        "hufu_logs" => {
            let id = store::resolve_job(home, need(args, "job")?)?;
            let after = args.get("after").and_then(Value::as_u64).unwrap_or(0);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let events = store::read_events(home, &id, after);
            let total = events.len();
            let shown: Vec<Value> = events
                .iter()
                .take(limit)
                .map(|e| json!({"seq": e.seq, "ts": e.ts, "summary": e.body.summary()}))
                .collect();
            Ok(
                json!({"job": id, "events": shown, "more": total > limit, "last_seq": events.iter().take(limit).next_back().map(|e| e.seq).unwrap_or(after)}),
            )
        }
        "hufu_cancel" => {
            let id = store::resolve_job(home, need(args, "job")?)?;
            let state = if flag(args, "force") { runner::force_cancel(home, &id)? } else { runner::cancel(home, &id)? };
            Ok(job_view(&state))
        }
        "hufu_send" => {
            let id = store::resolve_job(home, need(args, "job")?)?;
            let spec = store::load_spec(home, &id)?;
            let loaded = config::load(home, &spec.cwd)?;
            let ctx = Context { home, config: &loaded.config, adapters };
            let mode = match text(args, "mode") {
                None => Delivery::Steer,
                Some(m) => Delivery::parse(m)
                    .ok_or_else(|| HufuError::usage(format!("mode `{m}`: use steer, interrupt or queue")))?,
            };
            let sent = talk::send(&ctx, &id, need(args, "message")?, mode)?;
            let mut v = serde_json::to_value(&sent).map_err(|e| HufuError::internal(e.to_string()))?;
            v["state"] = json!(sent.state.as_str());
            v["next"] = json!(match &sent.continued_as {
                Some(new) => format!("call hufu_wait with job {new}"),
                None => format!("call hufu_wait with job {}; hufu_send again to add more", sent.job),
            });
            Ok(v)
        }
        "hufu_resume" => {
            let id = store::resolve_job(home, need(args, "job")?)?;
            let spec = store::load_spec(home, &id)?;
            let loaded = config::load(home, &spec.cwd)?;
            let ctx = Context { home, config: &loaded.config, adapters };
            let fork = flag(args, "fork");
            let state = submit::resume(&ctx, &id, need(args, "prompt")?, false, |s| s.fork = fork)?;
            Ok(job_view(&state))
        }
        "hufu_approve" => {
            let id = store::resolve_job(home, need(args, "job")?)?;
            let allow = args
                .get("allow")
                .and_then(Value::as_bool)
                .ok_or_else(|| HufuError::usage("`allow` must be true or false"))?;
            let ask = approval::answer(home, &id, allow, text(args, "reason"))?;
            Ok(
                json!({"job": id, "allowed": allow, "ask": ask, "next": "the job goes on: call hufu_wait with this job"}),
            )
        }
        "hufu_mission_start" => {
            let (loaded, dir) = server.load(text(args, "cwd"))?;
            let mut body = args.clone();
            if let Some(map) = body.as_object_mut() {
                map.remove("cwd");
            }
            let mut spec: MissionSpec =
                serde_json::from_value(body).map_err(|e| HufuError::usage(format!("invalid mission: {e}")))?;
            spec.cwd = Some(dir.display().to_string());
            let ctx = Context { home, config: &loaded.config, adapters };
            let created = mission::create(&ctx, &spec, &server.cwd)?;
            mission::launch(home, &created.id)?;
            let needs = mission::needs(&ctx, &created);
            let next = if needs.is_empty() {
                "call hufu_mission_wait with this id; read the outcome with hufu_mission_status"
            } else {
                "the mission waits for your plan: write it from needs[0].brief and call hufu_mission_answer"
            };
            let mut v = json!({"mission": created.id, "state": created.state.as_str(), "advisor": created.advisor, "executors": created.executors, "next": next});
            if !needs.is_empty() {
                v["needs"] = json!(needs);
            }
            Ok(v)
        }
        "hufu_mission_status" => match text(args, "mission") {
            None => Ok(
                json!({"missions": mission::list(home).iter().map(|m| json!({"mission": m.id, "title": m.title, "state": m.state.as_str(), "advisor": m.advisor, "tasks": m.tasks.len(), "waiting_for_you": !mission::questions(home, m).is_empty(), "created_at": m.created_at})).collect::<Vec<_>>()}),
            ),
            Some(partial) => {
                let id = mission::resolve(home, partial)?;
                mission_view(server, &mission::load(home, &id)?)
            }
        },
        "hufu_mission_wait" => {
            let id = mission::resolve(home, need(args, "mission")?)?;
            let limit = wait_limit(args, ctl);
            let started = Instant::now();
            loop {
                let m = mission::load(home, &id)?;
                let settled = mission::settled(home, &m);
                if settled || limit.is_some_and(|l| started.elapsed() >= l) || stop() {
                    let mut v = mission_view(server, &m)?;
                    v["wait_timed_out"] = json!(!settled);
                    return Ok(v);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        "hufu_mission_answer" => {
            let id = mission::resolve(home, need(args, "mission")?)?;
            let m = if let Some(plan) = args.get("plan").filter(|p| !p.is_null()) {
                if text(args, "task").is_some() {
                    return Err(HufuError::usage("give either `plan` or `task` with `verdict`, not both"));
                }
                let plan: mission::Plan =
                    serde_json::from_value(plan.clone()).map_err(|e| HufuError::usage(format!("invalid plan: {e}")))?;
                let cwd = mission::load(home, &id)?.cwd;
                let loaded = config::load(home, std::path::Path::new(&cwd))?;
                let ctx = Context { home, config: &loaded.config, adapters };
                mission::answer_plan(&ctx, &id, &plan)?
            } else {
                let task = text(args, "task").ok_or_else(|| {
                    HufuError::usage(
                        "give `plan`, or `task` with `verdict`: the answer to one entry of the mission's `needs`",
                    )
                })?;
                mission::answer_review(
                    home,
                    &id,
                    task,
                    need(args, "verdict")?,
                    text(args, "reason").unwrap_or(""),
                    text(args, "follow_up"),
                )?
            };
            let mut v = json!({"mission": id, "answered": true, "next": "call hufu_mission_wait with this id"});
            if let Some(note) = mission::answer_note(home, &m) {
                v["note"] = json!(note);
            }
            Ok(v)
        }
        "hufu_mission_abort" => {
            let id = mission::resolve(home, need(args, "mission")?)?;
            let m = mission::abort(home, &id)?;
            Ok(json!({"mission": m.id, "state": m.state.as_str(), "note": "running jobs are being cancelled"}))
        }
        "hufu_mission_pause" => {
            let id = mission::resolve(home, need(args, "mission")?)?;
            mission::pause(home, &id)?;
            Ok(
                json!({"mission": id, "pausing": true, "note": "running jobs finish first; continue with hufu_mission_resume"}),
            )
        }
        "hufu_mission_resume" => {
            let id = mission::resolve(home, need(args, "mission")?)?;
            mission::resume(home, &id)?;
            Ok(json!({"mission": id, "resumed": true}))
        }
        "hufu_doctor" => {
            let (loaded, _) = server.load(None)?;
            let mut v = serde_json::to_value(doctor::doctor(home, &loaded, adapters, server.version))
                .map_err(|e| HufuError::internal(e.to_string()))?;
            if flag(args, "self_test") {
                v["self_test"] = json!(doctor::self_test(adapters));
            }
            Ok(v)
        }
        "hufu_prune" => {
            let (loaded, _) = server.load(None)?;
            let limit = |key: &str| {
                text(args, key)
                    .map(|t| parse_duration(t).map_err(|e| HufuError::usage(format!("{key}: {e}"))))
                    .transpose()
            };
            let limit_or_off = |key: &str| {
                text(args, key)
                    .map(|t| config::parse_limit(t).map_err(|e| HufuError::usage(format!("{key}: {e}"))))
                    .transpose()
            };
            let keep = match args.get("keep") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    Some(v.as_u64().ok_or_else(|| HufuError::usage("keep: expected a whole number of jobs"))? as usize)
                }
            };
            let opts = PruneOptions {
                older_than: limit("older_than")?,
                keep,
                worktrees_older_than: limit_or_off("worktrees_older_than")?,
                raw_older_than: limit_or_off("raw_older_than")?,
                worktrees: flag(args, "worktrees"),
                measure: true,
                dry_run: flag(args, "dry_run"),
            };
            let report = prune::prune(home, &loaded.config, &opts)?;
            serde_json::to_value(report).map_err(|e| HufuError::internal(e.to_string()))
        }
        "hufu_config_get" => {
            let (loaded, _) = server.load(None)?;
            let value = ops::config_get(&loaded.config, text(args, "key"))?;
            Ok(
                json!({"key": text(args, "key"), "value": value, "files": [loaded.global_path.display().to_string(), loaded.project_path.map(|p| p.display().to_string())]}),
            )
        }
        "hufu_config_set" => {
            let key = need(args, "key")?;
            let path = server.target(args);
            match args.get("value") {
                None | Some(Value::Null) => ops::config_unset(&path, adapters, key)?,
                Some(value) => ops::config_set(&path, adapters, key, value.clone())?,
            }
            Ok(json!({"written": path.display().to_string(), "key": key}))
        }
        "hufu_profile_set" => {
            let name = need(args, "name")?;
            let body = args
                .get("profile")
                .cloned()
                .filter(Value::is_object)
                .ok_or_else(|| HufuError::usage("`profile` must be an object"))?;
            let path = server.target(args);
            let merge = args.get("merge").and_then(Value::as_bool).unwrap_or(true);
            ops::profile_set(&path, adapters, name, body, merge)?;
            Ok(
                json!({"written": path.display().to_string(), "profile": name, "next": "hufu_doctor shows whether the agent is installed and logged in"}),
            )
        }
        "hufu_profile_remove" => {
            let path = server.target(args);
            ops::profile_remove(&path, adapters, need(args, "name")?)?;
            Ok(json!({"written": path.display().to_string()}))
        }
        "hufu_pool_set" => {
            let members: Vec<String> = strings(args, "members");
            let path = server.target(args);
            ops::pool_set(
                &path,
                adapters,
                need(args, "name")?,
                &members,
                text(args, "strategy"),
                text(args, "description"),
            )?;
            Ok(json!({"written": path.display().to_string(), "pool": need(args, "name")?}))
        }
        "hufu_pool_remove" => {
            let path = server.target(args);
            ops::pool_remove(&path, adapters, need(args, "name")?)?;
            Ok(json!({"written": path.display().to_string()}))
        }
        "hufu_init" => Ok(serde_json::to_value(setup::init(home, adapters, flag(args, "force"))?)
            .map_err(|e| HufuError::internal(e.to_string()))?),
        "hufu_setup" => {
            let mut hosts: Vec<String> = strings(args, "agents");
            if hosts.is_empty() {
                hosts = setup::detect_hosts();
            }
            let opts = setup::SetupOptions {
                remove: flag(args, "remove"),
                print: flag(args, "print"),
                project: None,
                exe: submit::hufu_exe()?,
            };
            Ok(json!({"actions": setup::setup(&hosts, &opts)}))
        }
        other => Err(HufuError::usage(format!("unknown tool `{other}`"))),
    }
}

/// One mission for an agent's context: its state, its tasks, what it needs from the caller, and
/// its report once it ended.
fn mission_view(server: &Server, m: &mission::Mission) -> Result<Value> {
    let home = &server.home;
    let mut v = json!({
        "mission": m.id, "title": m.title, "state": m.state.as_str(), "reason": m.reason, "detail": m.detail, "advisor": m.advisor,
        "summary": m.summary, "tasks": m.tasks, "tokens": m.usage.tokens(), "branch": m.branch, "workdir": m.workdir,
    });
    if !mission::questions(home, m).is_empty() {
        let loaded = config::load(home, std::path::Path::new(&m.cwd))?;
        let ctx = Context { home, config: &loaded.config, adapters: server.adapters };
        v["needs"] = json!(mission::needs(&ctx, m));
    }
    if m.state.is_terminal() {
        v["report"] = json!(mission::report(home, m));
    }
    Ok(v)
}

/// The hand-over: one desktop step, carried out by the configured agent as a child job.
fn computer_use(server: &Server, args: &Value) -> Result<Value> {
    let home = &server.home;
    let parent =
        server.child_of.as_deref().ok_or_else(|| HufuError::usage("this tool is only available inside a job"))?;
    let instruction = need(args, "instruction")?;
    let spec = store::load_spec(home, parent)?;
    let plan = spec
        .computer_use
        .clone()
        .filter(|p| p.route == Route::Dedicated)
        .ok_or_else(|| HufuError::usage("this job has no computer-use grant that is served by another agent"))?;
    if store::load_state(home, parent)?.state.is_terminal() {
        return Err(HufuError::usage("the job this tool belongs to has ended"));
    }
    let loaded = config::load(home, &spec.cwd)?;
    let operator = loaded
        .config
        .profile(&plan.agent)
        .cloned()
        .ok_or_else(|| HufuError::usage(format!("computer-use agent `{}` is no longer a profile", plan.agent)))?;
    let caps = server.adapters.get(&operator.adapter).map(|a| a.capabilities(&operator));
    let tier = operator
        .permission
        .or_else(|| caps.and_then(|c| c.permission_tiers.iter().copied().min()))
        .unwrap_or(Tier::ReadOnly);
    let mut labels = std::collections::BTreeMap::new();
    labels.insert(runner::OPERATOR_LABEL.to_string(), parent.to_string());
    let task = TaskSpec {
        prompt: capability::operator_prompt(&plan.apps, instruction),
        agent: plan.agent.clone(),
        title: Some(format!("Computer use for {parent}")),
        cwd: Some(spec.cwd.display().to_string()),
        permission: Some(tier),
        labels,
        grants: vec![Grant { capability: capability::COMPUTER_USE.into(), apps: plan.apps.clone() }],
        computer_use: Some(ComputerUseOverride { route: Some(Route::Executor), agent: None }),
        ..TaskSpec::default()
    };
    let ctx = Context { home, config: &loaded.config, adapters: server.adapters };
    let opts = Options {
        base_dir: spec.cwd.clone(),
        parent: Some(parent.to_string()),
        mission: spec.mission.clone(),
        ..Options::default()
    };
    let child = submit::submit(&ctx, &task, &opts)?;
    // Wait for the step, but not beyond the life of the job it belongs to.
    loop {
        let state = runner::wait(home, &child.id, Some(Duration::from_secs(2)))?;
        if state.state.is_terminal() {
            break;
        }
        if store::load_state(home, parent).map(|p| p.state.is_terminal()).unwrap_or(true)
            || store::cancel_requested(home, parent)
        {
            let _ = runner::cancel(home, &child.id);
            return Err(HufuError::usage("the job was stopped while the desktop step was running"));
        }
    }
    let result = runner::result_of(home, &child.id)?;
    let state = store::load_state(home, &child.id)?;
    match result {
        Some(r) if r.state == store::State::Succeeded => Ok(Value::String(r.final_message.unwrap_or_default())),
        _ => Err(HufuError::usage(format!(
            "the desktop step did not succeed (job {}, {}): {}",
            child.id,
            state.state.as_str(),
            state.detail.or(state.reason).unwrap_or_default()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_valid_object_schema() {
        for child in [false, true] {
            for tool in list(child) {
                let schema = &tool["inputSchema"];
                assert_eq!(schema["type"], "object", "{}", tool["name"]);
                for required in schema["required"].as_array().unwrap() {
                    assert!(
                        schema["properties"].get(required.as_str().unwrap()).is_some(),
                        "{}: required `{required}` is not a property",
                        tool["name"]
                    );
                }
                assert!(tool["description"].as_str().unwrap().len() > 20);
            }
        }
        assert_eq!(names(true), ["computer_use"]);
        assert!(names(false).contains(&"hufu_submit") && !names(false).contains(&"computer_use"));
    }

    /// The skill tells agents what to call, so it may name nothing that is not there.
    #[test]
    fn the_skill_names_only_tools_and_arguments_that_exist() {
        let skill = setup::SKILL;
        let known = names(false);
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let named: Vec<&str> = skill.split(|c| !word(c)).filter(|w| w.starts_with("hufu_") && *w != "hufu_").collect();
        assert!(named.len() > 20, "the skill should lead with the MCP tools");
        for tool in named {
            assert!(known.contains(&tool), "the skill names `{tool}`, which is no tool");
        }
        let submit = submit_schema();
        for argument in [
            "agent",
            "cwd",
            "prompt",
            "permission",
            "isolation",
            "acceptance",
            "model",
            "effort",
            "images",
            "add_dirs",
            "approvals",
            "own_mcp",
            "output_schema",
            "timeout",
            "dry_run",
            "depends_on",
            "computer_use_apps",
        ] {
            assert!(skill.contains(argument), "the skill does not explain `{argument}`");
            assert!(submit["properties"].get(argument).is_some(), "hufu_submit has no `{argument}`");
        }
    }
}
