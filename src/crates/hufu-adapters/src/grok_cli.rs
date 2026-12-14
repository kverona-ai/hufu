//! Grok Build CLI (`grok -p --output-format json`).
//!
//! On 2026-11-30 Cursor's CLI and the Grok CLI were merged into Grok Build's unified CLI (version
//! 2.x). The installer points `grok`, `cursor-agent` and `agent` at the same program, so this
//! adapter runs `grok` by name. Grok's own ACP entry point, `grok agent stdio`, is the `grok-acp`
//! preset of the generic ACP adapter.
//!
//! Hufu never relies on Grok's default permission mode. The lower tiers run in `dontAsk` mode,
//! which silently denies every tool call that no allow rule names, with explicit allow rules for
//! what the tier permits, and on macOS and Linux inside Grok's own sandbox profile as well. The
//! sandbox (Seatbelt, Landlock) does not exist on Windows, so there `workspace-write` is not
//! offered: an `Edit` allow rule alone cannot keep writes inside the workspace.
//!
//! Hufu names each new session itself (`--session-id <uuid>`), so a job can be resumed with
//! `--resume <id>` even if the final JSON object leaves the id out.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Effort, EventSink, LaunchPlan, ModelList, ProbeResult, Profile,
    RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, Usage, json::instruct_json,
};
use serde_json::Value;

use crate::common::{self, Collected};

const DEFAULT: &[&str] = &["grok"];
const INSTALL: &str = "install Grok Build: `curl -fsSL https://x.ai/cli/unified/install.sh | bash` (Windows: `irm https://x.ai/cli/unified/install.ps1 | iex`), then run `grok login` (`grok login --device-auth` on a machine without a browser)";
const LOGIN: &str =
    "run `grok login` (`grok login --device-auth` without a browser), or pass XAI_API_KEY through the profile's `env`";
/// Flags that would change what a tier allows. `--deny` and `--disallowed-tools` only narrow it.
const FORBIDDEN: &[&str] = &[
    "--always-approve",
    "--yolo",
    "--dangerously-skip-permissions",
    "--permission-mode",
    "--sandbox",
    "--allow",
    "--allowedTools",
    "--allowed-tools",
];
/// What each lower tier allows in `dontAsk` mode. `Read` and `Grep` are the read tools.
const READ_RULES: &[&str] = &["Read", "Grep"];

/// Whether Grok's sandbox exists on this platform (Seatbelt on macOS, Landlock on Linux).
fn has_sandbox() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

pub struct GrokCli;

impl Adapter for GrokCli {
    fn kind(&self) -> &'static str {
        "grok-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("GROK_HOME")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, program) = common::probe_cli(profile, DEFAULT, INSTALL);
        if program.is_some() {
            if common::env_set("XAI_API_KEY") {
                probe.authenticated = Some(true);
                probe.detail = Some("XAI_API_KEY is set".into());
            } else {
                probe.detail = Some("the login state is reported by Grok when a job runs".into());
            }
            if let Some(version) = &probe.version
                && !common::grok_unified(version)
            {
                probe.hint = Some(
                    "this is the Grok CLI from before the merge with Cursor's CLI; Hufu drives Grok Build 2.x, installed with `curl -fsSL https://x.ai/cli/unified/install.sh | bash` (Windows: `irm https://x.ai/cli/unified/install.ps1 | iex`)"
                        .into(),
                );
            }
        }
        probe
    }

    fn capabilities(&self, _profile: &Profile) -> Capabilities {
        let mut notes = vec![
            "read-only and workspace-write run in `dontAsk` mode with explicit allow rules (Read, Grep; plus Edit for workspace-write): a shell command or any other tool is denied without a prompt".into(),
            "effort: `off` is Grok's `none`; a model accepts only the levels it advertises (Grok 4.7: low to xhigh); `native:minimal` passes Grok's own value".into(),
            "models: an id from `grok models`, for example grok-4.7 or a third-party model the plan includes".into(),
        ];
        if has_sandbox() {
            notes.push("on macOS and Linux the lower tiers also run inside Grok's sandbox profile (`read-only`, `workspace`); child network is blocked on Linux only".into());
        } else {
            notes.push("workspace-write is not offered on Windows: Grok's sandbox does not exist there, and an Edit allow rule alone does not keep writes inside the workspace".into());
        }
        Capabilities {
            permission_tiers: if has_sandbox() { Tier::ALL.to_vec() } else { vec![Tier::ReadOnly, Tier::FullAccess] },
            efforts: Effort::SCALE.to_vec(),
            native_effort: true,
            checked_at_runtime: false,
            models: Vec::new(),
            resume: true,
            structured_output: StructuredOutput::Instructed,
            reports_usage: true,
            reports_denials: false,
            accepts_mcp_servers: false,
            live_input: false,
            resume_after_stop: true,
            extra_dirs: false,
            command_rules: false,
            stops_at_approval: false,
            provides: Vec::new(),
            notes,
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        if req.permission == Tier::WorkspaceWrite && !has_sandbox() {
            return Err(AdapterError(
                "Grok cannot hold `workspace-write` on Windows: its sandbox exists on macOS and Linux only. Accepted here: read-only, full-access"
                    .into(),
            ));
        }
        if !req.mcp_servers.is_empty() {
            return Err(AdapterError(
                "Grok Build has no per-run MCP option; add the server with `grok mcp add`, or use the `grok-acp` profile".into(),
            ));
        }
        let effort = match &req.effort {
            Effort::Default => None,
            Effort::Off => Some("none".to_string()),
            Effort::Native(v) => Some(v.clone()),
            other => Some(other.to_string()),
        };
        let mut plan = common::plan_start(profile, DEFAULT);
        let prompt = match &req.output_schema {
            Some(schema) => instruct_json(&req.prompt, schema),
            None => req.prompt.clone(),
        };
        let a = &mut plan.args;
        a.extend(["-p".into(), prompt, "--output-format".into(), "json".into(), "--no-auto-update".into()]);
        a.extend(["--cwd".into(), req.cwd.display().to_string()]);
        let sandbox = |a: &mut Vec<String>, name: &str| {
            if has_sandbox() {
                a.extend(["--sandbox".into(), name.into()]);
            }
        };
        let allow = |a: &mut Vec<String>, rules: &[&str]| {
            a.extend(["--permission-mode".into(), "dontAsk".into()]);
            for rule in rules {
                a.extend(["--allow".into(), rule.to_string()]);
            }
        };
        match req.permission {
            Tier::ReadOnly => {
                allow(a, READ_RULES);
                sandbox(a, "read-only");
            }
            Tier::WorkspaceWrite => {
                allow(a, &[READ_RULES, &["Edit"]].concat());
                sandbox(a, "workspace");
            }
            Tier::FullAccess => {
                a.push("--always-approve".into());
                sandbox(a, "off");
            }
        }
        if let Some(model) = &req.model {
            a.extend(["--model".into(), model.clone()]);
        }
        if let Some(level) = effort {
            a.extend(["--effort".into(), level]);
        }
        match &req.resume_session {
            Some(session) => a.extend(["--resume".into(), session.clone()]),
            None => a.extend(["--session-id".into(), hufu_contract::time::new_uuid()]),
        }
        a.extend(profile.args.iter().cloned());
        if req.permission != Tier::FullAccess {
            plan.notes.push("dontAsk mode: tool calls the tier does not allow are denied silently, so Hufu checks the workspace afterwards".into());
        }
        Ok(plan)
    }

    /// `grok models` lists the models of the logged-in account.
    fn models(&self, profile: &Profile, env: &BTreeMap<String, String>, cwd: &Path) -> Result<ModelList, AdapterError> {
        let (out, from) = common::run_listing(profile, DEFAULT, env, cwd, &["models"], Duration::from_secs(60))?;
        let models = common::parse_model_lines(&out);
        if models.is_empty() {
            return Err(AdapterError(format!("{from} listed no models; {LOGIN}")));
        }
        Ok(ModelList {
            source: "agent".into(),
            from,
            models,
            efforts: ["none", "minimal", "low", "medium", "high", "xhigh", "max"].map(String::from).to_vec(),
            notes: vec![
                "each model accepts only the effort levels it advertises; Grok 4.7 has low, medium, high (its default) and xhigh".into(),
                "third-party models (Claude, GPT, Gemini) need a plan that includes them".into(),
            ],
        })
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        let named = plan.args.windows(2).find(|w| w[0] == "--session-id" || w[0] == "--resume").map(|w| w[1].clone());
        let mut stdout = String::new();
        let ended = common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |stream, line| {
            if stream == RawStream::Stdout {
                stdout.push_str(line);
                stdout.push('\n');
            }
        });
        let mut c = Collected::default();
        c.session = named;
        parse_output(&mut c, sink, &stdout);
        c.outcome(sink, ended, req, true, LOGIN)
    }
}

/// Reads what `--output-format json` printed: one JSON object at the end of the run, with the
/// answer in `text` and the session in `sessionId`. The object may span several lines, and some
/// versions print one object per line, so both shapes are accepted. Anything else is not an
/// answer: a run that printed no object is reported as one without a final message.
pub(crate) fn parse_output(c: &mut Collected, sink: &dyn EventSink, stdout: &str) {
    let objects: Vec<Value> = match serde_json::from_str::<Value>(stdout.trim()) {
        Ok(v) if v.is_object() => vec![v],
        _ => stdout
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .filter(Value::is_object)
            .collect(),
    };
    for v in objects {
        if let Some(id) =
            ["sessionId", "session_id"].iter().find_map(|k| v.get(*k).and_then(Value::as_str)).filter(|x| !x.is_empty())
        {
            c.session = Some(id.to_string());
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            let pick = |keys: &[&str]| keys.iter().find_map(|k| common::num(u, k));
            c.usage = Usage {
                input_tokens: pick(&["inputTokens", "input_tokens", "prompt_tokens"]),
                output_tokens: pick(&["outputTokens", "output_tokens", "completion_tokens"]),
                cached_input_tokens: pick(&[
                    "cachedInputTokens",
                    "cacheReadTokens",
                    "cached_input_tokens",
                    "cache_read_tokens",
                ]),
                reasoning_tokens: pick(&["reasoningTokens", "reasoning_tokens"]),
                total_tokens: pick(&["totalTokens", "total_tokens"]),
                cost_usd: ["costUsd", "cost_usd", "total_cost_usd"]
                    .iter()
                    .find_map(|k| u.get(*k).and_then(Value::as_f64)),
            };
        }
        let error = v
            .get("error")
            .and_then(|e| {
                e.as_str().map(str::to_string).or_else(|| e.get("message").and_then(Value::as_str).map(str::to_string))
            })
            .filter(|e| !e.is_empty());
        let failed = v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
            || matches!(
                v.get("stopReason").or_else(|| v.get("stop_reason")).and_then(Value::as_str),
                Some("refusal" | "error")
            );
        let text =
            ["text", "result", "response"].iter().find_map(|k| v.get(*k).map(common::text_of)).unwrap_or_default();
        match error {
            Some(e) => c.fail(sink, &e),
            None if failed => c.fail(sink, if text.trim().is_empty() { "Grok reported an error" } else { &text }),
            None => c.set_final(sink, &text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    fn pairs(args: &[String]) -> Vec<(String, String)> {
        args.windows(2).map(|w| (w[0].clone(), w[1].clone())).collect()
    }

    #[test]
    fn every_tier_names_its_mode_and_rules() {
        let p = profile("grok-cli");
        let ro = GrokCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        let ro_pairs = pairs(&ro.args);
        assert!(ro_pairs.contains(&("--permission-mode".into(), "dontAsk".into())));
        assert!(ro_pairs.contains(&("--allow".into(), "Read".into())));
        assert!(!ro_pairs.contains(&("--allow".into(), "Edit".into())));
        assert!(!ro.args.contains(&"--always-approve".to_string()));
        assert!(ro_pairs.contains(&("--output-format".into(), "json".into())));
        assert!(ro_pairs.contains(&("-p".into(), "do the thing".into())));
        let full = GrokCli.plan(&p, &request(Tier::FullAccess)).unwrap();
        assert!(full.args.contains(&"--always-approve".to_string()));
        assert!(!full.args.contains(&"--permission-mode".to_string()));
        let ww = GrokCli.plan(&p, &request(Tier::WorkspaceWrite));
        if has_sandbox() {
            let ww = pairs(&ww.unwrap().args);
            assert!(ww.contains(&("--allow".into(), "Edit".into())));
            assert!(ww.contains(&("--sandbox".into(), "workspace".into())));
            assert!(ro_pairs.contains(&("--sandbox".into(), "read-only".into())));
        } else {
            assert!(ww.unwrap_err().0.contains("Windows"));
            assert!(!ro.args.contains(&"--sandbox".to_string()));
        }
    }

    #[test]
    fn sessions_are_named_by_hufu_and_resumed_by_id() {
        let p = profile("grok-cli");
        let fresh = GrokCli.plan(&p, &request(Tier::ReadOnly)).unwrap();
        let id = pairs(&fresh.args).into_iter().find(|(k, _)| k == "--session-id").map(|(_, v)| v).unwrap();
        assert_eq!(id.len(), 36);
        let mut req = request(Tier::ReadOnly);
        req.resume_session = Some("s-1".into());
        let resumed = GrokCli.plan(&p, &req).unwrap();
        assert!(pairs(&resumed.args).contains(&("--resume".into(), "s-1".into())));
        assert!(!resumed.args.contains(&"--session-id".to_string()));
    }

    #[test]
    fn effort_maps_to_grok_values_and_permission_flags_are_refused() {
        let p = profile("grok-cli");
        let mut req = request(Tier::ReadOnly);
        req.effort = Effort::Off;
        assert!(pairs(&GrokCli.plan(&p, &req).unwrap().args).contains(&("--effort".into(), "none".into())));
        req.effort = Effort::XHigh;
        assert!(pairs(&GrokCli.plan(&p, &req).unwrap().args).contains(&("--effort".into(), "xhigh".into())));
        req.effort = Effort::Native("minimal".into());
        assert!(pairs(&GrokCli.plan(&p, &req).unwrap().args).contains(&("--effort".into(), "minimal".into())));
        for flag in ["--yolo", "--allow", "--sandbox=off"] {
            let mut bad = profile("grok-cli");
            bad.args = vec![flag.into()];
            assert!(GrokCli.plan(&bad, &request(Tier::ReadOnly)).is_err(), "{flag}");
        }
    }

    #[test]
    fn reads_the_final_object_in_either_shape() {
        let sink = Memory::default();
        let mut c = Collected::default();
        parse_output(
            &mut c,
            &sink,
            "{\n  \"text\": \"Done.\",\n  \"sessionId\": \"0b6e\",\n  \"stopReason\": \"end_turn\",\n  \"usage\": {\"inputTokens\": 9, \"outputTokens\": 4}\n}\n",
        );
        assert_eq!(c.session.as_deref(), Some("0b6e"));
        let out = c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.final_message.as_deref(), Some("Done."));
        assert_eq!(out.usage.unwrap().input_tokens, Some(9));

        let mut c = Collected::default();
        parse_output(&mut c, &sink, "{\"type\":\"progress\"}\n{\"result\":\"Also done\",\"session_id\":\"x\"}\n");
        assert_eq!((c.final_message.as_deref(), c.session.as_deref()), (Some("Also done"), Some("x")));

        let mut c = Collected::default();
        parse_output(&mut c, &sink, "this is not json\n{\"unterminated\": \n");
        let out = c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::EMPTY_OUTPUT));

        let mut c = Collected::default();
        parse_output(&mut c, &sink, "{\"text\":\"\",\"error\":{\"message\":\"Not authenticated. Run grok login\"}}");
        let out = c.outcome(&sink, ended(1), &request(Tier::ReadOnly), true, "login");
        assert_eq!(out.reason.as_deref(), Some(hufu_contract::reason::AUTH_REQUIRED));
    }
}
