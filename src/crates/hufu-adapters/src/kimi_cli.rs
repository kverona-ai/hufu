//! Kimi Code CLI (`kimi -p --output-format stream-json`).
//!
//! Print mode runs every tool call without asking, so `full-access` is its only tier. For lower
//! tiers use the ACP surface (`kimi acp`) through the generic ACP adapter.
//!
//! Checked against the documentation and the source of Kimi Code 2.10.0 on 2026-12-15:
//! - the stream ends with a `session.resume_hint` line that carries the session id, and
//!   `kimi -S <id> -p ...` continues that session;
//! - exit code 4 means the session is held by another process;
//! - `KIMI_MODEL_THINKING_EFFORT` sets the effort of one run for every model of a `kimi` provider,
//!   the logged-in ones included, unless thinking is off. Kimi does not check it against the levels
//!   the model has (`support_efforts` in `config.toml`), so Hufu does;
//! - print mode goes on after the answer until no background task is left, which a server started
//!   in the background never ends; `KIMI_CODE_BACKGROUND_PRINT_WAIT_CEILING_S` limits that wait.

use std::collections::BTreeMap;
use std::path::Path;

use hufu_contract::{
    Adapter, AdapterError, CancelToken, Capabilities, Effort, EffortFallback, EventSink, LaunchPlan, ModelInfo,
    ModelList, ProbeResult, Profile, RawStream, RunOutcome, RunRequest, StructuredOutput, Tier, json::instruct_json,
};
use serde_json::Value;

use crate::common::{self, Collected};
use crate::own_rules::{self, Settings};

const DEFAULT: &[&str] = &["kimi"];
const INSTALL: &str = "install Kimi Code CLI: `curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash` (Windows: `irm https://code.kimi.com/kimi-code/install.ps1 | iex`), then run `kimi login`";
const FORBIDDEN: &[&str] = &[
    "--yolo",
    "-y",
    "--auto",
    "--plan",
    "--yes",
    "--auto-approve",
    "--add-dir",
    // These move the work to a directory or a machine that Hufu does not watch.
    "--worktree",
    "-w",
    "--environment",
    "--environment-cwd",
];
/// How long print mode waits for background tasks after the answer, in seconds.
const WAIT_CEILING: &str = "KIMI_CODE_BACKGROUND_PRINT_WAIT_CEILING_S";
/// The variable that makes Kimi Code build its model from `KIMI_MODEL_*` variables.
const MODEL_FROM_ENV: &str = "KIMI_MODEL_NAME";

/// Whether the profile itself gives the agent the variable `name`.
fn passes(profile: &Profile, name: &str) -> bool {
    profile.env.iter().chain(profile.env_from.keys()).chain(profile.vars.keys()).any(|v| v.eq_ignore_ascii_case(name))
}

/// The models `config.toml` defines, and where they were read.
fn own_models(profile: &Profile, env: &BTreeMap<String, String>) -> Option<ModelList> {
    let home = env
        .get("KIMI_CODE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| common::agent_home(profile, "KIMI_CODE_HOME", ".kimi-code"))?;
    let path = home.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    Some(parse_models(&text, path.display().to_string()))
}

/// The levels a job of this profile can ask for: those of its model, where `config.toml` says
/// which it has, so that a missing one is found before the job starts.
fn levels(profile: &Profile) -> Vec<Effort> {
    let all = Effort::LOW_TO_MAX.to_vec();
    if passes(profile, MODEL_FROM_ENV) {
        return all;
    }
    let env = hufu_contract::proc::profile_env(profile, Some("KIMI_CODE_HOME"));
    let models = own_models(profile, &env).unwrap_or_default().models;
    match models.into_iter().find(|m| profile.model.as_ref().map_or(m.default, |id| m.id == *id)) {
        Some(m) if !m.efforts.is_empty() => {
            all.into_iter().filter(|e| m.efforts.iter().any(|has| has.eq_ignore_ascii_case(&e.to_string()))).collect()
        }
        _ => all,
    }
}

/// The level to ask `model` (or the default model) for: `wanted`, if the model has it or does not
/// say which it has, else the nearest one when the profile allows that.
fn effort_for(
    models: &ModelList,
    model: Option<&str>,
    wanted: &Effort,
    fallback: EffortFallback,
) -> Result<String, AdapterError> {
    let level = wanted.to_string();
    let Some(model) = models.models.iter().find(|m| model.map_or(m.default, |id| m.id == id)) else {
        return Ok(level);
    };
    if model.efforts.is_empty() || model.efforts.iter().any(|e| e.eq_ignore_ascii_case(&level)) {
        return Ok(level);
    }
    let nearest = wanted.rank().filter(|_| fallback == EffortFallback::Nearest).and_then(|rank| {
        let ranked =
            Effort::SCALE.iter().filter(|e| model.efforts.iter().any(|m| m.eq_ignore_ascii_case(&e.to_string())));
        ranked.min_by_key(|e| ((e.rank().unwrap_or(0) - rank).abs(), e.rank()))
    });
    nearest.map(|e| e.to_string()).ok_or_else(|| {
        AdapterError(format!(
            "the model `{}` has no effort `{level}`; it accepts: {}",
            model.id,
            model.efforts.join(", ")
        ))
    })
}

/// What the user's own Kimi Code settings let an ACP session below `full-access` do without asking
/// Hufu, for `hufu doctor`: `[[permission.rules]]` that allow, and a default mode that approves by
/// itself (`read-only` sessions switch to plan mode instead). Print mode has only `full-access`.
/// Checked in the source of Kimi Code 2.10.0.
pub(crate) fn own_warnings(settings: &Settings) -> Vec<String> {
    let config = own_rules::toml(&settings.read("config.toml"));
    let mut wide: Vec<String> = own_rules::rows(&config, &["permission", "rules"], ["decision", "pattern"])
        .into_iter()
        .filter(|[decision, _]| decision.as_deref() == Some("allow"))
        .filter_map(|[_, pattern]| pattern)
        .filter(|rule| own_rules::widens(rule))
        .collect();
    if let Some(mode) = own_rules::value(&config, &["default_permission_mode"]).filter(|m| m == "yolo" || m == "auto") {
        wide.push(format!("default_permission_mode {mode} (at workspace-write)"));
    }
    let scope = "Kimi Code's ACP sessions below full-access, which then do not ask Hufu";
    common::grants_warning(&wide, &settings.shown("config.toml"), scope).into_iter().collect()
}

pub struct KimiCli;

/// The model aliases of a Kimi Code `config.toml`: `[models."<alias>"]` tables with their
/// `support_efforts` and `default_effort`, and the top-level `default_model` marked.
fn parse_models(text: &str, from: String) -> ModelList {
    let default = common::toml_top_string(text, "default_model");
    let mut models: Vec<ModelInfo> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            current = None;
            let Some(key) = line.strip_prefix("[models.").and_then(|k| k.strip_suffix(']')) else { continue };
            let alias = common::toml_unquote(key).unwrap_or_else(|| key.trim().to_string());
            if alias.is_empty() || (!key.trim_start().starts_with(['"', '\'']) && alias.contains('.')) {
                continue;
            }
            current = Some(models.len());
            models.push(ModelInfo {
                default: default.as_deref() == Some(alias.as_str()),
                id: alias,
                ..ModelInfo::default()
            });
        } else if let Some(i) = current {
            if let Some(model) = common::toml_assignment(line, "model").and_then(common::toml_unquote) {
                models[i].description = Some(format!("model `{model}`"));
            } else if let Some(name) = common::toml_assignment(line, "display_name").and_then(common::toml_unquote) {
                models[i].name = Some(name);
            } else if let Some(efforts) = common::toml_assignment(line, "support_efforts") {
                models[i].efforts = common::toml_string_array(efforts);
            } else if let Some(effort) = common::toml_assignment(line, "default_effort").and_then(common::toml_unquote)
            {
                models[i].default_effort = Some(effort);
            }
        }
    }
    ModelList { source: "config".into(), from, models, ..ModelList::default() }
}

impl Adapter for KimiCli {
    fn kind(&self) -> &'static str {
        "kimi-cli"
    }

    fn default_command(&self) -> Vec<String> {
        DEFAULT.iter().map(|s| s.to_string()).collect()
    }

    fn home_var(&self) -> Option<&'static str> {
        Some("KIMI_CODE_HOME")
    }

    fn probe(&self, profile: &Profile) -> ProbeResult {
        common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL).0
    }

    fn examine(&self, profile: &Profile) -> ProbeResult {
        let (mut probe, _) = common::probe_cli(profile, DEFAULT, self.home_var(), INSTALL);
        if probe.installed {
            probe.detail = Some("login state cannot be read without running the agent".into());
            probe.hint = Some("run `kimi login` if jobs fail with auth_required".into());
        }
        probe
    }

    fn capabilities(&self, profile: &Profile) -> Capabilities {
        let notes = vec![
            "print mode approves every tool call except what `[[permission.rules]]` deny; run it with worktree isolation or in a container, or use an ACP profile (`command: [kimi, acp]`) for lower tiers".into(),
            "models: k3.1-pro, k3, kimi-for-coding and their variants, by the alias defined in config.toml (for example kimi-code/k3)".into(),
            "effort is passed as KIMI_MODEL_THINKING_EFFORT; the levels a model has are its `support_efforts` in config.toml (`hufu models` lists them), and a model with thinking off ignores it".into(),
            format!("print mode waits for background tasks after the answer; Hufu ends that wait shortly before the job's inactivity limit (`{WAIT_CEILING}` in the profile's `vars` changes it)"),
            "`add_dirs` apply to new sessions; a resumed one keeps the directories it was started with".into(),
        ];
        Capabilities {
            permission_tiers: vec![Tier::FullAccess],
            efforts: levels(profile),
            native_effort: true,
            checked_at_runtime: false,
            models: Vec::new(),
            resume: true,
            structured_output: StructuredOutput::Instructed,
            reports_usage: false,
            reports_denials: false,
            accepts_mcp_servers: false,
            live_input: false,
            resume_after_stop: false,
            extra_dirs: true,
            command_rules: false,
            stops_at_approval: false,
            sandboxed_commands: false,
            images: false,
            fork: false,
            own_mcp_off: false,
            asks: false,
            reports_quota: false,
            provides: Vec::new(),
            notes,
        }
    }

    fn plan(&self, profile: &Profile, req: &RunRequest) -> Result<LaunchPlan, AdapterError> {
        common::check_extra_args(profile, FORBIDDEN)?;
        if req.permission != Tier::FullAccess {
            return Err(AdapterError(format!(
                "Kimi print mode cannot run at `{}`: it approves every tool call. Accepted: full-access",
                req.permission
            )));
        }
        if !req.mcp_servers.is_empty() {
            return Err(AdapterError("Kimi print mode reads MCP servers from ~/.kimi-code/mcp.json only; use an ACP profile to attach one for a single run".into()));
        }
        let mut plan = common::plan_start(profile, DEFAULT);
        if from_file(req) {
            plan.args.extend(["--file".into(), req.scratch_dir.join(common::PROMPT_FILE).display().to_string()]);
        } else {
            let prompt = full_prompt(req);
            if common::too_long_for_argument(&prompt) {
                return Err(AdapterError(format!(
                    "the prompt has {} bytes, too long for the command line, which is how Kimi Code before 2.11.0 takes it; \
                     update Kimi Code, or put the material in a file and name the file in the prompt",
                    prompt.len()
                )));
            }
            plan.args.extend(["-p".into(), prompt]);
        }
        plan.args.extend(["--output-format".into(), "stream-json".into()]);
        if let Some(model) = &req.model {
            plan.args.extend(["-m".into(), model.clone()]);
        }
        match &req.resume_session {
            Some(session) => plan.args.extend(["-S".into(), session.clone()]),
            // Kimi adds directories only when it creates a session.
            None => {
                for dir in &req.add_dirs {
                    plan.args.extend(["--add-dir".into(), dir.display().to_string()]);
                }
            }
        }
        if !passes(profile, WAIT_CEILING) {
            let limit = req.inactivity.as_secs();
            plan.env.insert(WAIT_CEILING.into(), limit.saturating_sub(60).max(limit / 2).max(1).to_string());
        }
        let level = match &req.effort {
            Effort::Default => None,
            Effort::Off => {
                return Err(AdapterError(
                    "Kimi Code has no `off` effort level; accepted: default, low, medium, high, xhigh, max, native:<value>"
                        .into(),
                ));
            }
            Effort::Native(v) => Some(v.clone()),
            // A model from the environment says nothing of its levels.
            level if passes(profile, MODEL_FROM_ENV) => Some(level.to_string()),
            level => {
                let models = own_models(profile, &req.env).unwrap_or_default();
                Some(effort_for(&models, req.model.as_deref(), level, profile.effort_fallback)?)
            }
        };
        if let Some(level) = level {
            plan.env.insert("KIMI_MODEL_THINKING_EFFORT".into(), level);
        }
        plan.args.extend(profile.args.iter().cloned());
        Ok(plan)
    }

    /// The models are the aliases in Kimi Code's `config.toml` (`[models.<alias>]` and
    /// `default_model`), which `kimi login` writes; `--model` takes an alias.
    fn models(
        &self,
        profile: &Profile,
        env: &BTreeMap<String, String>,
        _cwd: &Path,
    ) -> Result<ModelList, AdapterError> {
        let mut list =
            own_models(profile, env).ok_or_else(|| AdapterError("cannot find Kimi Code's home directory".into()))?;
        if let Some(name) = env.get(MODEL_FROM_ENV).or_else(|| profile.vars.get(MODEL_FROM_ENV)) {
            list.models.iter_mut().for_each(|m| m.default = false);
            list.models.insert(
                0,
                ModelInfo {
                    id: name.clone(),
                    description: Some(format!("defined by {MODEL_FROM_ENV}; jobs of this profile use it")),
                    efforts: Effort::LOW_TO_MAX.iter().map(|e| e.to_string()).collect(),
                    default: true,
                    ..ModelInfo::default()
                },
            );
        }
        if list.models.is_empty() {
            return Err(AdapterError(format!(
                "{} defines no models; run `kimi login`, which writes them, or define one with {MODEL_FROM_ENV}",
                list.from
            )));
        }
        list.notes.push("without an effort, these models use `[thinking] effort` of config.toml".into());
        Ok(list)
    }

    fn run(&self, profile: &Profile, req: &RunRequest, sink: &dyn EventSink, cancel: &CancelToken) -> RunOutcome {
        let plan = match self.plan(profile, req) {
            Ok(p) => p,
            Err(e) => return RunOutcome::failed(hufu_contract::reason::UNSUPPORTED, e.0),
        };
        if from_file(req)
            && let Some(failed) = common::write_prompt(req, &full_prompt(req))
        {
            return failed;
        }
        let mut c = Collected::default();
        let ended = common::run_plan(profile, DEFAULT, req, &plan, sink, cancel, &mut |stream, line| {
            if stream == RawStream::Stdout {
                parse_line(&mut c, sink, line);
            }
        });
        // The retired kimi-cli used exit code 75 for transient failures; keep honouring it.
        c.retryable = ended.exit_code == Some(75);
        if ended.exit_code == Some(4) && c.error.is_none() {
            c.fail(
                sink,
                "the Kimi session is held by another process (exit code 4); wait for it to end, or start a new session",
            );
        }
        c.outcome(sink, ended, req, true, "run `kimi login`")
    }
}

/// Print mode reads the prompt from a file since 2.11.0.
fn from_file(req: &RunRequest) -> bool {
    common::at_least(req.agent_version.as_deref(), [2, 11, 0])
}

fn full_prompt(req: &RunRequest) -> String {
    match &req.output_schema {
        Some(schema) => instruct_json(&req.prompt, schema),
        None => req.prompt.clone(),
    }
}

pub(crate) fn parse_line(c: &mut Collected, sink: &dyn EventSink, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if v.get("type").and_then(Value::as_str) == Some("session.resume_hint") {
        if let Some(id) = v.get("session_id").and_then(Value::as_str).filter(|x| !x.is_empty()) {
            c.session = Some(id.to_string());
        }
        return;
    }
    match v.get("role").and_then(Value::as_str).unwrap_or("") {
        "assistant" => {
            if let Some(content) = v.get("content") {
                c.message(sink, &common::text_of(content));
            }
            for call in v.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                let id = call.get("id").and_then(Value::as_str).unwrap_or("call");
                let name = call.pointer("/function/name").and_then(Value::as_str).unwrap_or("tool");
                let args = call.pointer("/function/arguments").map(common::title_of).unwrap_or_default();
                let input = call.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("");
                if common::tool_kind(name) == "edit"
                    && let Ok(input) = serde_json::from_str::<Value>(input)
                {
                    c.calls.insert(id.to_string(), input);
                }
                c.tool(sink, id, common::tool_kind(name), &format!("{name} {args}"), "in_progress");
            }
        }
        "tool" => {
            let id = v.get("tool_call_id").and_then(Value::as_str).unwrap_or("call");
            c.tool(sink, id, "other", "", "completed");
            if let Some(path) = c.calls.remove(id).as_ref().and_then(|i| i.get("path")).and_then(Value::as_str) {
                c.touch(path);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::*;

    #[test]
    fn own_rules_and_modes_that_skip_the_question_are_reported() {
        let config = r#"
            default_permission_mode = "yolo"
            [[permission.rules]]
            decision = "allow"
            pattern = "Bash(git push*)"
            [[permission.rules]]
            decision = "allow"
            pattern = "Read"
            [[permission.rules]]
            decision = "deny"
            pattern = "Bash(rm *)"
        "#;
        let warnings = own_warnings(&Settings::with(&[("config.toml", config)]));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].ends_with(": Bash(git push*), default_permission_mode yolo (at workspace-write)"),
            "{warnings:?}"
        );
        let asks = Settings::with(&[("config.toml", "default_permission_mode = \"manual\"\n")]);
        assert!(own_warnings(&asks).is_empty());
    }

    #[test]
    fn model_aliases_come_from_config_toml() {
        let text = "default_model = \"kimi-code/k3\"\n\n[models.\"kimi-code/k3\"]\nprovider = \"kimi\"\nmodel = \"k3\"\n\n[models.\"kimi-code/k3.1-pro\"]\nmodel = \"k3.1-pro\"\nsupport_efforts = [\"low\", \"high\", \"max\"]\ndefault_effort = \"high\"\n\n[thinking]\neffort = \"high\"\n";
        let list = parse_models(text, "config.toml".into());
        let ids: Vec<&str> = list.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["kimi-code/k3", "kimi-code/k3.1-pro"]);
        assert!(list.models[0].default && !list.models[1].default);
        assert_eq!(list.models[1].description.as_deref(), Some("model `k3.1-pro`"));
        assert_eq!(list.models[1].efforts, ["low", "high", "max"]);
        assert_eq!(list.models[1].default_effort.as_deref(), Some("high"));
        assert!(parse_models("", "x".into()).models.is_empty());
    }

    #[test]
    fn only_full_access_is_accepted() {
        let p = profile("kimi-cli");
        assert_eq!(KimiCli.capabilities(&p).permission_tiers, [Tier::FullAccess]);
        assert!(KimiCli.plan(&p, &request(Tier::ReadOnly)).unwrap_err().0.contains("full-access"));
        let plan = KimiCli.plan(&p, &request(Tier::FullAccess)).unwrap();
        assert!(plan.args.starts_with(&["-p".to_string(), "do the thing".to_string()]));
        // Kimi stops waiting for background tasks before Hufu gives up on a silent run.
        assert_eq!(plan.env.get(WAIT_CEILING).map(String::as_str), Some("540"));
        let mut own = profile("kimi-cli");
        own.vars.insert(WAIT_CEILING.into(), "3000".into());
        assert!(KimiCli.plan(&own, &request(Tier::FullAccess)).unwrap().env.is_empty());
        own.args = vec!["-w".into()];
        assert!(KimiCli.plan(&own, &request(Tier::FullAccess)).is_err(), "the work would go elsewhere");
        let mut req = request(Tier::FullAccess);
        req.add_dirs = vec!["/shared".into()];
        assert!(KimiCli.plan(&p, &req).unwrap().args.windows(2).any(|w| w == ["--add-dir", "/shared"]));
        req.resume_session = Some("s".into());
        assert!(!KimiCli.plan(&p, &req).unwrap().args.contains(&"--add-dir".to_string()));
    }

    #[test]
    fn an_effort_goes_to_models_that_have_it() {
        let text = "default_model = \"k3\"\n[models.k3]\nsupport_efforts = [\"low\", \"high\", \"max\"]\n[models.plain]\nmodel = \"p\"\n";
        let models = parse_models(text, "config.toml".into());
        let pick = |model, wanted, fallback| effort_for(&models, model, &wanted, fallback);
        assert_eq!(pick(None, Effort::High, EffortFallback::Error).unwrap(), "high");
        let refused = pick(None, Effort::Medium, EffortFallback::Error).unwrap_err().0;
        assert!(refused.ends_with("`k3` has no effort `medium`; it accepts: low, high, max"), "{refused}");
        assert_eq!(pick(None, Effort::XHigh, EffortFallback::Nearest).unwrap(), "high");
        assert_eq!(pick(Some("plain"), Effort::Medium, EffortFallback::Error).unwrap(), "medium");

        let mut req = request(Tier::FullAccess);
        let mut env_model = profile("kimi-cli");
        env_model.env = vec!["KIMI_MODEL_NAME".into(), "KIMI_MODEL_API_KEY".into()];
        req.effort = Effort::XHigh;
        let plan = KimiCli.plan(&env_model, &req).unwrap();
        assert_eq!(plan.env.get("KIMI_MODEL_THINKING_EFFORT").map(String::as_str), Some("xhigh"));
        req.effort = Effort::Off;
        assert!(KimiCli.plan(&env_model, &req).is_err());
    }

    #[test]
    fn a_session_hint_makes_the_job_resumable() {
        let p = profile("kimi-cli");
        let mut req = request(Tier::FullAccess);
        req.resume_session = Some("s-42".into());
        let plan = KimiCli.plan(&p, &req).unwrap();
        assert!(plan.args.windows(2).any(|w| w == ["-S", "s-42"]), "{:?}", plan.args);
        let sink = Memory::default();
        let mut c = Collected::default();
        parse_line(&mut c, &sink, r#"{"role":"assistant","content":"Done."}"#);
        parse_line(&mut c, &sink, r#"{"type":"session.resume_hint","session_id":"s-43"}"#);
        let out = c.outcome(&sink, ended(0), &req, true, "");
        let session = out.session.unwrap();
        assert_eq!((session.id.as_str(), session.resumable), ("s-43", true));
        assert_eq!(out.final_message.as_deref(), Some("Done."));
    }

    #[test]
    fn parses_role_lines() {
        let sink = Memory::default();
        let mut c = Collected::default();
        for line in [
            r#"{"role":"assistant","content":"","tool_calls":[{"type":"function","id":"tc_1","function":{"name":"Shell","arguments":"{\"command\":\"ls\"}"}}]}"#,
            r#"{"role":"tool","tool_call_id":"tc_1","content":"file1.py\nfile2.py"}"#,
            r#"{"role":"assistant","content":"Two files."}"#,
        ] {
            parse_line(&mut c, &sink, line);
        }
        let out = c.outcome(&sink, ended(0), &request(Tier::FullAccess), false, "");
        assert_eq!(out.final_message.as_deref(), Some("Two files."));
        assert_eq!(sink.types(), ["tool.call", "tool.call", "agent.message"]);

        let mut c = Collected::default();
        parse_line(
            &mut c,
            &sink,
            r#"{"role":"assistant","content":"","tool_calls":[{"type":"function","id":"w","function":{"name":"Write","arguments":"{\"path\":\"a.rs\",\"content\":\"x\"}"}}]}"#,
        );
        assert!(c.touched.is_empty());
        parse_line(&mut c, &sink, r#"{"role":"tool","tool_call_id":"w","content":"ok"}"#);
        assert_eq!(c.touched, ["a.rs"]);
    }

    #[test]
    fn the_prompt_goes_through_a_file_where_kimi_reads_one() {
        let mut p = profile("kimi-cli");
        p.allow_full_access = true;
        let mut req = request(Tier::FullAccess);
        assert!(KimiCli.plan(&p, &req).unwrap().args.iter().any(|a| a == "-p"));
        req.agent_version = Some("kimi 2.11.3".into());
        let args = KimiCli.plan(&p, &req).unwrap().args;
        assert!(args.iter().any(|a| a == "--file") && !args.iter().any(|a| a == "-p" || a.contains(&req.prompt)));
    }
}
