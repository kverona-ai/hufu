//! Helpers shared by the headless CLI adapters.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hufu_contract::proc::{self, StreamResult};
pub use hufu_contract::proc::{expand_tilde, home_dir};
use hufu_contract::{
    AdapterError, Answer, Capabilities, DeniedAction, EventBody, EventSink, LaunchPlan, ProbeResult, Profile, Question,
    RunOutcome, RunRequest, RunStatus, SessionRef, Tier, ToolFailure, Usage, headless, json::extract_json, reason,
};
use serde_json::Value;

/// A resolved agent executable plus any arguments that come before the adapter's own.
#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
    pub prefix: Vec<String>,
    /// The environment a job of the profile gets. Its helper commands run in the same one, so that
    /// a login they report is the login a job will find.
    pub env: BTreeMap<String, String>,
}

impl Program {
    /// Whether a job of the profile gets the variable `name`, with a value.
    pub fn has_env(&self, name: &str) -> bool {
        self.env.iter().any(|(k, v)| k.eq_ignore_ascii_case(name) && !v.trim().is_empty())
    }

    /// Runs `<agent> <args>` briefly, for its output and exit code.
    pub fn ask(&self, args: &[&str], timeout: Duration) -> Option<proc::Captured> {
        let mut cmd = proc::command_for(&self.path);
        cmd.args(&self.prefix).args(args);
        cmd.env_clear();
        cmd.envs(&self.env);
        proc::run_capture(cmd, timeout).ok()
    }
}

/// The command a profile runs: its own `command`, or the adapter's default.
pub fn command_of(profile: &Profile, default: &[&str]) -> Vec<String> {
    if profile.command.is_empty() { default.iter().map(|s| s.to_string()).collect() } else { profile.command.clone() }
}

/// Finds the agent executable on the `PATH` of `env`, the environment the agent itself will see.
pub fn resolve(profile: &Profile, default: &[&str], env: &BTreeMap<String, String>) -> Result<Program, String> {
    let command = command_of(profile, default);
    let name = command.first().cloned().unwrap_or_default();
    let found = match env_path(env) {
        Some(p) => proc::which_in(&name, Some(std::ffi::OsStr::new(p))),
        None => proc::which(&name),
    };
    match found {
        Some(path) => Ok(Program { path, prefix: command[1..].to_vec(), env: env.clone() }),
        None => Err(format!("`{name}` was not found on PATH")),
    }
}

/// The `PATH` in an agent environment, whatever its case (Windows spells it `Path`).
pub fn env_path(env: &BTreeMap<String, String>) -> Option<&str> {
    env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.as_str())
}

/// Builds the process for a launch plan: resolved program, clean environment, workspace as cwd.
pub fn command_from_plan(
    profile: &Profile,
    default: &[&str],
    req: &RunRequest,
    plan: &LaunchPlan,
) -> Result<Command, String> {
    let program = resolve(profile, default, &req.env)?;
    let mut cmd = proc::command_for(&program.path);
    // `plan.args` already starts with the profile's prefix arguments.
    cmd.args(&plan.args);
    cmd.env_clear();
    cmd.envs(&req.env);
    cmd.envs(&plan.env);
    cmd.current_dir(&req.cwd);
    fits(&plan.args)?;
    Ok(cmd)
}

/// The longest single argument, and all of them together, that this system takes, in bytes.
const ARG_LIMITS: (usize, usize) = if cfg!(windows) {
    (32_000, 32_000)
} else if cfg!(target_os = "linux") {
    (128 * 1024 - 1, 2 * 1024 * 1024 - 64 * 1024)
} else {
    (1024 * 1024 - 64 * 1024, 1024 * 1024 - 64 * 1024)
};

/// Some agents take the prompt only as an argument, where the system limits its length. Its own
/// error ("Argument list too long") names neither the cause nor a way out.
fn fits(args: &[String]) -> Result<(), String> {
    let (one, all) = ARG_LIMITS;
    let longest = args.iter().map(String::len).max().unwrap_or(0);
    if longest <= one && args.iter().map(|a| a.len() + 1).sum::<usize>() <= all {
        return Ok(());
    }
    Err(format!(
        "the prompt is too long for this agent: it takes the prompt as a command-line argument, and {longest} bytes \
         are over this system's limit of {one}. Put the long part in a file in the workspace and name the file in the \
         prompt, or use an agent that reads its prompt from standard input"
    ))
}

/// Starts a launch plan's argument list with the profile's prefix arguments.
pub fn plan_start(profile: &Profile, default: &[&str]) -> LaunchPlan {
    let command = command_of(profile, default);
    LaunchPlan {
        program: command.first().cloned().unwrap_or_default(),
        args: command.iter().skip(1).cloned().collect(),
        ..LaunchPlan::default()
    }
}

/// The file in the job directory that carries the prompt, for agents that read it from a file. As an
/// argument it would show in the machine's process list and have a length limit.
pub const PROMPT_FILE: &str = "prompt.txt";

/// Writes the prompt file a plan names with [`PROMPT_FILE`]. Returns how the run ends when it cannot.
pub fn write_prompt(req: &RunRequest, prompt: &str) -> Option<RunOutcome> {
    let path = req.scratch_dir.join(PROMPT_FILE);
    let e = std::fs::write(&path, prompt).err()?;
    Some(RunOutcome::failed(hufu_contract::reason::INTERNAL, format!("cannot write {}: {e}", path.display())))
}

/// Whether a prompt is too long to go on the command line: Linux takes 128 KiB per argument, and
/// Windows 32767 characters for the whole line.
pub fn too_long_for_argument(prompt: &str) -> bool {
    prompt.len() > if cfg!(windows) { 24_000 } else { 120_000 }
}

/// Whether the version an agent printed is `wanted` or later. `None` or a text without a version:
/// no, so that an option a release added is only used where it is known to be there.
pub fn at_least(version: Option<&str>, wanted: [u64; 3]) -> bool {
    let numbers = |word: &str| -> Option<[u64; 3]> {
        let mut parts = word.trim_start_matches('v').split('.');
        let mut next = || -> Option<u64> {
            let digits: String = parts.next()?.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        };
        Some([next()?, next()?, next().unwrap_or(0)])
    };
    version.and_then(|v| v.split_whitespace().find_map(numbers)).is_some_and(|v| v >= wanted)
}

/// A reset time as an agent writes it: RFC 3339, seconds or milliseconds since 1970, or an object
/// with `seconds`. Zero means there is none.
pub fn reset_time(v: &Value) -> Option<String> {
    let number = |n: f64| match n as u64 {
        0 => None,
        ms if ms > 100_000_000_000 => Some(hufu_contract::time::rfc3339(ms)),
        s => Some(hufu_contract::time::rfc3339(s * 1000)),
    };
    match v {
        Value::Number(n) => number(n.as_f64()?),
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(n) => number(n),
            Err(_) => match hufu_contract::time::parse_rfc3339(s.trim()) {
                Some(0) | None => None,
                Some(ms) => Some(hufu_contract::time::rfc3339(ms)),
            },
        },
        Value::Object(o) => reset_time(o.get("seconds")?),
        _ => None,
    }
}

/// The first of `keys` an object has, for figures whose spelling differs between releases.
pub fn any<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(*k)).filter(|x| !x.is_null())
}

/// Rejects extra arguments that would change the permission tier behind Hufu's back.
pub fn check_extra_args(profile: &Profile, forbidden: &[&str]) -> Result<(), AdapterError> {
    for arg in &profile.args {
        let flag = arg.split('=').next().unwrap_or(arg);
        if forbidden.contains(&flag) {
            return Err(AdapterError(format!(
                "profile `{}`: `args` may not contain `{flag}`: it changes the permission tier, or a setting \
                 Hufu makes itself to follow the job. For the tier, set `permission` on the task or profile",
                profile.name
            )));
        }
    }
    Ok(())
}

/// Runs `<agent> <args>` briefly and returns the first non-empty line it printed.
pub fn first_line(program: &Program, args: &[&str], timeout: Duration) -> Option<String> {
    let out = program.ask(args, timeout)?;
    let text = if out.stdout.trim().is_empty() { out.stderr } else { out.stdout };
    text.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)
}

/// The usual probe: is the binary on PATH, and what does `--version` say. `home_var` is the
/// adapter's own ([`hufu_contract::Adapter::home_var`]).
pub fn probe_cli(
    profile: &Profile,
    default: &[&str],
    home_var: Option<&str>,
    install_hint: &str,
) -> (ProbeResult, Option<Program>) {
    match resolve(profile, default, &proc::profile_env(profile, home_var)) {
        Err(detail) => (
            ProbeResult {
                installed: false,
                detail: Some(detail),
                hint: Some(install_hint.to_string()),
                ..ProbeResult::default()
            },
            None,
        ),
        Ok(program) => {
            let version = first_line(&program, &["--version"], Duration::from_secs(10));
            (
                ProbeResult {
                    installed: true,
                    path: Some(program.path.display().to_string()),
                    version,
                    ..ProbeResult::default()
                },
                Some(program),
            )
        }
    }
}

/// What an agent's own login check says by its exit code: 0 when logged in, 1 when not. Its
/// output is not looked at, as it may name the account. A version that does not know the command
/// answers with another code, or with 1 and a complaint about the command.
pub fn logged_in(program: &Program, check: &[&str]) -> Option<bool> {
    let out = program.ask(check, Duration::from_secs(15))?;
    let unknown = ["unknown", "unrecognized", "unexpected", "not defined"];
    let complaint = out.stderr.to_ascii_lowercase();
    match out.code {
        Some(0) => Some(true),
        Some(1) if !unknown.iter().any(|u| complaint.contains(u)) => Some(false),
        _ => None,
    }
}

/// Another agent CLI that `--version` names, for programs whose name several CLIs install. The
/// Grok CLI installs `agent` into `~/.local/bin`, the same name Cursor uses, and the last one
/// installed wins (reported to Cursor in July 2026).
pub fn foreign_agent(version: &str) -> Option<&'static str> {
    let v = version.trim_start().to_ascii_lowercase();
    if v.starts_with("grok") { Some("Grok") } else { None }
}

/// Whether `--version` names Grok Build's unified CLI: version 2 or later, which since
/// 2026-11-30 also answers to `cursor-agent` and `agent` (it prints, for example,
/// `grok 2.0.5 (d7d7ffad0170, public 1.0.96) [unified]`).
pub fn grok_unified(version: &str) -> bool {
    let v = version.trim().to_ascii_lowercase();
    let Some(rest) = v.strip_prefix("grok") else { return false };
    let number = rest.trim_start_matches([' ', 'v']);
    let major = number.split(|c: char| !c.is_ascii_digit()).next().and_then(|m| m.parse::<u32>().ok());
    v.contains("[unified]") || major.map(|m| m >= 2).unwrap_or(false)
}

/// Runs one of the agent's own listing commands (never a prompt) with the environment a job of
/// this profile would get, and returns its standard output and the command line it ran.
pub fn run_listing(
    profile: &Profile,
    default: &[&str],
    env: &BTreeMap<String, String>,
    cwd: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(String, String), AdapterError> {
    run_listing_until(profile, default, env, cwd, args, timeout, &|| false)
}

/// Like [`run_listing`], and gives up as soon as `stop` answers true.
pub fn run_listing_until(
    profile: &Profile,
    default: &[&str],
    env: &BTreeMap<String, String>,
    cwd: &Path,
    args: &[&str],
    timeout: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<(String, String), AdapterError> {
    let program = resolve(profile, default, env).map_err(AdapterError)?;
    let shown = std::iter::once(command_of(profile, default)[0].clone())
        .chain(program.prefix.iter().cloned())
        .chain(args.iter().map(|a| a.to_string()))
        .collect::<Vec<_>>()
        .join(" ");
    let mut cmd = proc::command_for(&program.path);
    cmd.args(&program.prefix).args(args);
    cmd.env_clear();
    cmd.envs(env);
    cmd.current_dir(cwd);
    let out = proc::run_capture_until(cmd, timeout, stop)
        .map_err(|e| AdapterError(format!("`{shown}` could not run: {e}")))?;
    if out.stopped {
        return Err(AdapterError(format!("`{shown}` was stopped before it answered")));
    }
    if out.code != Some(0) {
        let said = if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr };
        let detail = proc::tail(said.trim(), 600);
        let hint = if looks_like_auth_error(&detail) { " (log in to the agent first)" } else { "" };
        return Err(AdapterError(match out.code {
            Some(code) => format!("`{shown}` exited with code {code}{hint}: {detail}"),
            None => format!("`{shown}` did not finish within {}s{hint}", timeout.as_secs()),
        }));
    }
    Ok((out.stdout, shown))
}

/// Model ids from a listing printed as text, one model per line: `id<TAB>name`, `id - name`,
/// `id  (current)` or a bare id, with optional bullets. Headers, blank lines and box drawing are
/// skipped. A line that says `current` or `default` marks the default model.
pub fn parse_model_lines(text: &str) -> Vec<hufu_contract::ModelInfo> {
    let mut out: Vec<hufu_contract::ModelInfo> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches(['-', '*', '•', '›', '>', '│', '|']).trim();
        if line.is_empty() || line.ends_with(':') || line.ends_with("...") || line.chars().all(|c| !c.is_alphanumeric())
        {
            continue;
        }
        let (id, rest) = match line.split_once('\t') {
            Some((id, rest)) => (id.trim(), rest.trim()),
            None => match line.split_once(char::is_whitespace) {
                Some((id, rest)) => (id, rest.trim()),
                None => (line, ""),
            },
        };
        let looks_like_id = id.chars().any(|c| c.is_ascii_alphabetic())
            && id.chars().all(|c| c.is_ascii_alphanumeric() || "._:/@-[]=".contains(c))
            && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
        if !looks_like_id || id.ends_with(':') || out.iter().any(|m| m.id == id) {
            continue;
        }
        let lower = rest.to_ascii_lowercase();
        let default = lower.contains("(current)") || lower.contains("(default)") || lower.contains("[current]");
        let name = rest
            .trim_start_matches(['-', '–', '—', ':'])
            .replace("(current)", "")
            .replace("(default)", "")
            .replace("[current]", "")
            .trim()
            .to_string();
        out.push(hufu_contract::ModelInfo {
            id: id.to_string(),
            name: (!name.is_empty()).then_some(name),
            default,
            ..hufu_contract::ModelInfo::default()
        });
    }
    out
}

/// The string value of a top-level `key = "value"` line in a TOML file, before the first table.
/// Enough for the one or two keys Hufu reads from an agent's configuration; not a TOML parser.
pub fn toml_top_string(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            return None;
        }
        if let Some(value) = toml_assignment(line, key) {
            return toml_unquote(value);
        }
    }
    None
}

/// The value text of `key = value` on one line, if the line assigns `key`.
pub fn toml_assignment<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (k, v) = line.split_once('=')?;
    (k.trim() == key).then_some(v.trim())
}

/// A quoted TOML string's content, with any trailing comment removed.
pub fn toml_unquote(value: &str) -> Option<String> {
    let value = value.trim();
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let rest = &value[1..];
    rest.find(quote).map(|end| rest[..end].to_string())
}

/// The quoted strings of a one-line TOML array such as `["low", "high"]`.
pub fn toml_string_array(value: &str) -> Vec<String> {
    let value = value.trim();
    let Some(inner) = value.strip_prefix('[').and_then(|v| v.split(']').next()) else {
        return Vec::new();
    };
    inner.split(',').filter_map(toml_unquote).collect()
}

/// Whether an environment variable is set to a non-empty value in Hufu's own environment.
pub fn env_set(name: &str) -> bool {
    std::env::var(name).map(|v| !v.trim().is_empty()).unwrap_or(false)
}

/// Whether `dir` is inside a git work tree.
pub fn in_git_repo(dir: &Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists())
}

/// A doctor warning about grants in an agent's own settings that Hufu cannot narrow: `wide`, the
/// grants that go beyond Hufu's lower tiers (see [`crate::own_rules`]), found in `file`, which apply
/// to `scope`. `None` when there are none.
pub fn grants_warning(wide: &[String], file: &str, scope: &str) -> Option<String> {
    const SHOWN: usize = 8;
    if wide.is_empty() {
        return None;
    }
    let mut list = wide.iter().take(SHOWN).map(|g| shown_grant(g)).collect::<Vec<_>>().join(", ");
    if wide.len() > SHOWN {
        list.push_str(&format!(" and {} more", wide.len() - SHOWN));
    }
    Some(format!(
        "{} grant(s) in {file} go beyond Hufu's lower tiers and apply to {scope}; Hufu cannot narrow them: {list}",
        wide.len()
    ))
}

/// A grant as a report may show it. Agents save whole command lines as grants, with whatever
/// password or token was typed on them, so of a command only the program is shown, and for tools
/// that take one the subcommand; nothing of a line that starts with a variable or a quote.
fn shown_grant(grant: &str) -> String {
    const LONGEST: usize = 100;
    let cut = |text: &str| match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    };
    const COMMANDS: &[&str] = &["command", "bash", "shell", "unsandboxed"];
    let command = |kind: &str| COMMANDS.contains(&kind.to_ascii_lowercase().as_str());
    let Some((kind, rest)) = grant.split_once('(').filter(|(kind, _)| command(kind)) else {
        return cut(grant);
    };
    let line = rest.strip_suffix(')').unwrap_or(rest).trim();
    let first = line.split_whitespace().next().unwrap_or("");
    let shown = headless::command_prefix(line).unwrap_or_else(|| first.to_string());
    if shown.contains(['=', '"', '\'', '$', '@']) {
        return format!("{kind}(…)");
    }
    let more = if shown == line { "" } else { " …" };
    format!("{kind}({}{more})", cut(&shown))
}

/// Whether an MCP tool's name says it changes something: one of its words (split at `_`, `-`,
/// `.` and lower-to-upper case changes) is a verb that writes, deletes or runs.
pub fn changes_data(tool: &str) -> bool {
    const VERBS: &[&str] = &[
        "execute",
        "exec",
        "run",
        "write",
        "delete",
        "del",
        "remove",
        "rm",
        "drop",
        "truncate",
        "update",
        "insert",
        "upsert",
        "create",
        "set",
        "put",
        "post",
        "push",
        "apply",
        "modify",
        "edit",
        "kill",
        "restart",
        "send",
        "save",
        "move",
        "rename",
        "install",
        "uninstall",
        "reload",
        "patch",
        "merge",
        "deploy",
    ];
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut last_lower = false;
    for ch in tool.chars() {
        if !ch.is_alphanumeric() {
            words.push(std::mem::take(&mut word));
            last_lower = false;
            continue;
        }
        if ch.is_uppercase() && last_lower {
            words.push(std::mem::take(&mut word));
        }
        last_lower = ch.is_lowercase();
        word.extend(ch.to_lowercase());
    }
    words.push(word);
    words.iter().any(|w| VERBS.contains(&w.as_str()))
}

#[cfg(test)]
mod listing_tests {
    #[test]
    fn model_lines_in_the_shapes_agents_print() {
        let agy = "gemini-4-neon-high\tGemini 4 Neon (High)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n";
        let m = super::parse_model_lines(agy);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1].name.as_deref(), Some("Orchestrator (Carbon)"));
        let cursor = "Available models:\n\n  - auto (current)\n  - composer-2 - Composer 2\n  * gpt-6.2-sol\n----\nTip: use --model\n";
        let m = super::parse_model_lines(cursor);
        let ids: Vec<&str> = m.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["auto", "composer-2", "gpt-6.2-sol"]);
        assert!(m[0].default && m[0].name.is_none());
        assert_eq!(m[1].name.as_deref(), Some("Composer 2"));
    }

    #[test]
    fn toml_values() {
        let text = "# c\nmodel = \"gpt-6.2-sol\" # pinned\n[profiles.x]\nmodel = \"other\"\n";
        assert_eq!(super::toml_top_string(text, "model").as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(super::toml_top_string("[a]\nmodel = \"x\"", "model"), None);
        assert_eq!(super::toml_string_array(r#"["low", 'high']"#), ["low", "high"]);
    }

    #[test]
    fn grok_is_told_apart() {
        assert_eq!(super::foreign_agent("grok 1.0.89 (28be5bb1bf65)"), Some("Grok"));
        assert_eq!(super::foreign_agent("2026.11.17-eacade1"), None);
        assert!(super::grok_unified("grok 2.0.5 (d7d7ffad0170, public 1.0.96) [unified]"));
        assert!(super::grok_unified("grok 2.1.0"));
        assert!(!super::grok_unified("grok 1.0.89 (28be5bb1bf65)"));
        assert!(!super::grok_unified("2026.11.30-6facbbb"));
    }
}

/// Text that means "log in first", across the agents Hufu drives.
pub fn looks_like_auth_error(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "authentication required",
        "not logged in",
        "not signed in",
        "not authenticated",
        "please run /login",
        "please log in",
        "please login",
        "run /login",
        "login expired",
        "login required",
        "failed to authenticate",
        "invalid authentication",
        "token revoked",
        "token has expired",
        "disabled organization",
        "unauthorized",
        "invalid api key",
        "no api key",
        "missing api key",
        "api key not found",
        "authrequired",
        "auth_required",
    ]
    .iter()
    .any(|needle| t.contains(needle))
}

/// Text that means "this account is out of quota or being throttled": worth trying another one.
pub fn looks_like_rate_limit(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "rate limit",
        "rate_limit",
        "ratelimit",
        "too many requests",
        "quota",
        "usage limit",
        "limit reached",
        "ve hit your",
        "spend limit",
        "credit balance",
        "credits required",
        "limiting requests",
        "rejected (429)",
        "overloaded",
        "resource_exhausted",
        "resource exhausted",
        "insufficient credit",
        "insufficient balance",
        "status 429",
        "http 429",
        "429 too many",
        // Anthropic's "overloaded". The number alone also turns up in times and line numbers.
        "status 529",
        "http 529",
        "error 529",
        "error: 529",
        "(529)",
    ]
    .iter()
    .any(|needle| t.contains(needle))
}

/// The directory that holds this profile's agent login and settings: the one the profile names
/// ([`named_dir`]), or a default under the user's home directory.
pub fn agent_home(profile: &Profile, var: &str, default_dir: &str) -> Option<PathBuf> {
    named_dir(profile, var).map(|d| expand_tilde(&d)).or_else(|| home_dir().map(|h| h.join(default_dir)))
}

/// The agent's directory as the profile names it: its `home`, or the agent's own variable `var`
/// when the profile hands that to the agent. A job's agent does not get the variable from Hufu's
/// own environment otherwise, so a value that is only set there does not count.
pub fn named_dir(profile: &Profile, var: &str) -> Option<String> {
    named_dir_in(profile, var, |name| std::env::var(name).ok())
}

fn named_dir_in(profile: &Profile, var: &str, env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let passed = || profile.env.iter().any(|name| name.eq_ignore_ascii_case(var)).then(|| env(var)).flatten();
    let value = profile.home.clone();
    let value = value.or_else(|| profile.vars.get(var).cloned());
    let value = value.or_else(|| profile.env_from.get(var).and_then(|source| env(source))).or_else(passed);
    value.filter(|v| !v.is_empty())
}

/// Text that means "blocked by a sandbox or permission rule".
pub fn looks_like_denial(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "permission denied",
        "operation not permitted",
        "read-only file system",
        "not permitted",
        "was denied",
        "denied by",
        "requires approval",
        "needs approval",
        "not allowed",
        "sandbox",
        "soft-denied",
        "auto-denied",
        "denied permission",
        "permission check failed",
        "rejected",
    ]
    .iter()
    .any(|needle| t.contains(needle))
}

/// Maps a tool name from any agent onto ACP's tool kinds.
pub fn tool_kind(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["delete", "remove"]) {
        "delete"
    } else if has(&["move", "rename"]) {
        "move"
    } else if has(&["write", "edit", "patch", "create", "replace", "notebook"]) {
        "edit"
    } else if has(&["bash", "shell", "command", "exec", "terminal", "powershell", "run"]) {
        "execute"
    } else if has(&["grep", "glob", "search", "find", "ls", "list"]) && !has(&["web"]) {
        "search"
    } else if has(&["fetch", "web", "url", "browse", "http"]) {
        "fetch"
    } else if has(&["read", "view", "cat", "open"]) {
        "read"
    } else if has(&["think", "plan", "todo", "task"]) {
        "think"
    } else {
        "other"
    }
}

/// Clips a value for use as an event title.
pub fn title_of(value: &Value) -> String {
    match value {
        Value::String(s) => clip(s, 200),
        Value::Null => String::new(),
        other => clip(&other.to_string(), 200),
    }
}

/// Text on one line, cut after `max` characters.
fn clip(text: &str, max: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > max {
        format!("{}…", one_line.chars().take(max).collect::<String>())
    } else {
        one_line
    }
}

/// What a failed call says of itself: the `message` of an error object, or the value as text.
pub fn error_text(error: &Value) -> String {
    match error {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => match other.get("message").and_then(Value::as_str) {
            Some(message) => message.to_string(),
            None => other.to_string(),
        },
    }
}

/// What starts the title of a call to an MCP server's tool, whichever agent made it.
const MCP: &str = "mcp: ";

/// The title of a call to an MCP server's tool: `mcp: server/tool`.
pub fn mcp_title(server: &str, tool: &str) -> String {
    match (server.is_empty(), tool.is_empty()) {
        (false, false) => format!("{MCP}{server}/{tool}"),
        _ => format!("{MCP}{server}{tool}"),
    }
}

/// A tool call's title, with the name `mcp__server__tool`, which several agents give an MCP
/// server's tool, in the form of [`mcp_title`].
fn plain_title(title: &str) -> String {
    match title.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => mcp_title(server, tool),
        _ => title.to_string(),
    }
}

/// The most of a failed call's own words kept in its event, in characters.
const MAX_TOOL_ERROR: usize = 500;

/// What a CLI adapter gathers while it reads an agent's output.
#[derive(Default)]
pub struct Collected {
    pending: Option<String>,
    pub final_message: Option<String>,
    pub session: Option<String>,
    pub usage: Usage,
    /// Figures the agent counts for its whole session, earlier runs included.
    pub session_usage: Usage,
    pub denied: Vec<DeniedAction>,
    /// An error the agent itself reported.
    pub error: Option<String>,
    /// An error the agent was still dealing with when last heard of.
    retrying: Option<String>,
    pub structured: Option<Value>,
    /// The answer as of the last finished turn, for agents that add to it in turns of their own.
    pub answer: Option<String>,
    /// What each tool call is about to do, for agents that report a refusal by the call's id.
    pub calls: BTreeMap<String, Value>,
    /// The ids of the calls recorded as refused.
    pub refused: Vec<String>,
    /// Why the requester refused a call, by the call's id.
    pub reasons: BTreeMap<String, String>,
    pub touched: Vec<String>,
    pub retryable: bool,
    pub auth_required: bool,
    pub rate_limited: bool,
    /// The run's tier and the adapter's capabilities, so that a refused action can say what would
    /// let it through ([`Collected::hint`]).
    pub hints: Option<(Tier, Capabilities)>,
    /// The names of the MCP servers Hufu handed to the run.
    pub servers: Vec<String>,
    /// The kind and title of each open tool call, for agents that name a call only when it starts.
    open: BTreeMap<String, (String, String)>,
    failures: Vec<ToolFailure>,
}

impl Collected {
    /// A collector for one run, which can say what would allow the actions it records as refused.
    pub fn for_run(req: &RunRequest, caps: Capabilities) -> Collected {
        let servers = req.mcp_servers.iter().map(|s| s.name.clone()).collect();
        Collected { hints: Some((req.permission, caps)), servers, ..Collected::default() }
    }

    /// What would let a refused action of `kind` on `target` (a command line or a path) through
    /// next time, in Hufu's terms.
    pub fn hint(&self, kind: &str, target: &str) -> Option<String> {
        let (tier, caps) = self.hints.as_ref()?;
        headless::allow_hint(kind, target, *tier, caps)
    }

    /// Records a complete agent message. The newest one is held back until it is known whether
    /// it is the final answer.
    pub fn message(&mut self, sink: &dyn EventSink, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.flush(sink);
        self.pending = Some(text.to_string());
        self.final_message = Some(text.to_string());
    }

    /// Emits the held-back message as an ordinary one. Call before any later event.
    pub fn flush(&mut self, sink: &dyn EventSink) {
        if let Some(text) = self.pending.take() {
            sink.emit(EventBody::message(text, false));
        }
    }

    /// Replaces the final answer, for agents that state it in a result record.
    pub fn set_final(&mut self, sink: &dyn EventSink, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if self.pending.as_deref() != Some(text) {
            self.flush(sink);
        }
        self.pending = Some(text.to_string());
        self.final_message = Some(text.to_string());
    }

    /// Reports that a tool call started or changed. An empty `title` stands for the one the call
    /// started with.
    pub fn tool(&mut self, sink: &dyn EventSink, id: &str, kind: &str, title: &str, status: &str) {
        self.flush(sink);
        let (kind, title) = self.named(id, kind, title, matches!(status, "pending" | "in_progress"));
        sink.emit(EventBody::tool(id, &kind, title, status));
    }

    /// Reports that a tool call failed and what the tool said, as far as the agent tells. The
    /// result also lists the failures of MCP servers' tools: whoever gave the task can mend those.
    pub fn tool_failed(&mut self, sink: &dyn EventSink, id: &str, kind: &str, title: &str, error: &str) {
        self.flush(sink);
        let (kind, title) = self.named(id, kind, title, false);
        let error = clip(error, MAX_TOOL_ERROR);
        if let Some(tool) = title.strip_prefix(MCP) {
            let error = if error.is_empty() { "it gave no reason".to_string() } else { error.clone() };
            ToolFailure::add(&mut self.failures, ToolFailure { tool: tool.to_string(), error, count: 1 });
        }
        sink.emit(EventBody::tool_failed(id, &kind, title, &error));
    }

    fn named(&mut self, id: &str, kind: &str, title: &str, open: bool) -> (String, String) {
        let known = self.open.remove(id);
        let named = match known {
            Some(known) if title.is_empty() => known,
            _ => (kind.to_string(), plain_title(title)),
        };
        if open {
            self.open.insert(id.to_string(), named.clone());
        }
        named
    }

    pub fn deny(&mut self, sink: &dyn EventSink, tool: &str, kind: &str, detail: &str) {
        self.deny_with(sink, tool, kind, detail, None);
    }

    /// Records a refused action with what would let it through next time
    /// (`hufu_contract::headless::allow_hint`).
    pub fn deny_with(&mut self, sink: &dyn EventSink, tool: &str, kind: &str, detail: &str, allow: Option<String>) {
        self.flush(sink);
        // A refused call is listed as refused, not as failed too.
        if let Some(refused) = plain_title(tool).strip_prefix(MCP) {
            self.failures.retain(|f| f.tool != refused);
        }
        let action = DeniedAction { tool: tool.to_string(), kind: kind.to_string(), detail: detail.to_string(), allow };
        sink.emit(EventBody::PermissionDenied {
            tool: action.tool.clone(),
            kind: action.kind.clone(),
            detail: action.detail.clone(),
            allow: action.allow.clone(),
        });
        if !self.denied.contains(&action) {
            self.denied.push(action);
        }
    }

    /// Takes back what was recorded about a refused action, because the agent tried it again: the
    /// last try says how it ended.
    pub fn retried(&mut self, tool: &str, kind: &str) {
        self.denied.retain(|d| d.tool != tool || d.kind != kind);
    }

    pub fn fail(&mut self, sink: &dyn EventSink, message: &str) {
        self.flush(sink);
        sink.emit(EventBody::error(message));
        if looks_like_auth_error(message) {
            self.auth_required = true;
        }
        self.error = Some(message.to_string());
    }

    /// An error the agent deals with itself, such as a lost connection it opens again. It fails
    /// the run only if the agent ends without saying that it got over it ([`Self::recovered`]).
    pub fn retrying(&mut self, sink: &dyn EventSink, message: &str) {
        self.flush(sink);
        sink.emit(EventBody::warning(message));
        self.retrying = Some(message.to_string());
    }

    pub fn recovered(&mut self) {
        self.retrying = None;
    }

    /// Whether the run would fail if the agent stopped here.
    pub fn failing(&self) -> bool {
        self.error.is_some() || self.retrying.is_some()
    }

    pub fn touch(&mut self, path: &str) {
        if !path.is_empty() && !self.touched.iter().any(|p| p == path) {
            self.touched.push(path.to_string());
        }
    }

    /// Turns what was gathered, and how the process ended, into the adapter's outcome.
    pub fn outcome(
        mut self,
        sink: &dyn EventSink,
        ended: StreamResult,
        req: &RunRequest,
        resumable: bool,
        login_hint: &str,
    ) -> RunOutcome {
        if let Some(text) = self.pending.take() {
            sink.emit(EventBody::message(text, true));
        }
        // With running totals only the runner knows what this run used, and it reports that.
        let session_usage = (!self.session_usage.is_empty()).then(|| self.session_usage.clone());
        if !self.usage.is_empty() && session_usage.is_none() {
            sink.emit(EventBody::Usage { usage: self.usage.clone() });
        }
        self.error = self.error.take().or(self.retrying.take());
        let session = self.session.take().map(|id| SessionRef { id, resumable });
        let usage = if self.usage.is_empty() { None } else { Some(self.usage.clone()) };
        let mut out = RunOutcome {
            status: RunStatus::Succeeded,
            reason: None,
            detail: None,
            final_message: self.final_message.take(),
            structured_output: None,
            denied_actions: std::mem::take(&mut self.denied),
            session,
            usage,
            session_usage,
            exit_code: ended.exit_code,
            retryable: self.retryable,
            touched_paths: std::mem::take(&mut self.touched),
            tool_failures: std::mem::take(&mut self.failures),
            unfinished: None,
        };
        let fail = |out: &mut RunOutcome, why: &str, detail: String| {
            out.status = RunStatus::Failed;
            out.reason = Some(why.to_string());
            out.detail = Some(detail);
        };
        if let Some(e) = ended.spawn_error {
            fail(&mut out, reason::AGENT_UNAVAILABLE, format!("could not start the agent: {e}"));
            return out;
        }
        if ended.cancelled {
            out.status = RunStatus::Cancelled;
            out.reason = Some(reason::CANCELLED.to_string());
            return out;
        }
        let exit_failed = ended.exit_code != Some(0);
        if self.error.is_some() || exit_failed {
            let detail = match (&self.error, ended.stderr_tail.is_empty()) {
                (Some(e), _) => e.clone(),
                (None, false) => proc::tail(&ended.stderr_tail, 1500),
                (None, true) => match ended.exit_code {
                    Some(code) => format!("the agent exited with code {code}"),
                    None => "the agent was terminated by a signal".to_string(),
                },
            };
            let auth = self.auth_required
                || !self.rate_limited && (looks_like_auth_error(&detail) || looks_like_auth_error(&ended.stderr_tail));
            if auth {
                fail(&mut out, reason::AUTH_REQUIRED, format!("{detail} ({login_hint})"));
            } else if self.rate_limited || looks_like_rate_limit(&detail) || looks_like_rate_limit(&ended.stderr_tail) {
                out.retryable = true;
                fail(&mut out, reason::RATE_LIMITED, detail);
            } else {
                fail(&mut out, reason::AGENT_ERROR, detail);
            }
            return out;
        }
        if out.final_message.as_deref().map(str::trim).unwrap_or("").is_empty() {
            fail(
                &mut out,
                reason::EMPTY_OUTPUT,
                "the agent exited with code 0 but produced no final message".to_string(),
            );
            return out;
        }
        if req.output_schema.is_some() {
            let structured = self.structured.take().or_else(|| out.final_message.as_deref().and_then(extract_json));
            match structured {
                Some(v) => out.structured_output = Some(v),
                None => fail(
                    &mut out,
                    reason::INVALID_OUTPUT,
                    "the final answer is not JSON, but the task asked for structured output".to_string(),
                ),
            }
        }
        out
    }
}

/// Fails a run whose turn ended for another reason than the agent being done. `stop` is ACP's stop
/// reason, which Grok Build's own output uses too; a new one Hufu does not know counts as a failure.
/// A run that failed or was cancelled for a reason of its own keeps that.
pub fn check_stop_reason(out: &mut RunOutcome, stop: &str) {
    let own = matches!(out.reason.as_deref(), Some(r) if r != reason::EMPTY_OUTPUT && r != reason::INVALID_OUTPUT);
    if stop == "end_turn" || own {
        return;
    }
    let why = match stop {
        "refusal" => reason::REFUSAL,
        "max_tokens" => reason::MAX_TOKENS,
        "max_turn_requests" => reason::MAX_TURNS,
        _ => reason::AGENT_ERROR,
    };
    out.status = RunStatus::Failed;
    out.reason = Some(why.to_string());
    out.detail = Some(format!("the agent stopped with `{stop}`"));
    out.structured_output = None;
}

/// Runs a planned one-shot CLI invocation and feeds each output line to `on_line`.
pub fn run_plan(
    profile: &Profile,
    default: &[&str],
    req: &RunRequest,
    plan: &LaunchPlan,
    sink: &dyn EventSink,
    cancel: &hufu_contract::CancelToken,
    on_line: &mut dyn FnMut(hufu_contract::RawStream, &str),
) -> StreamResult {
    match command_from_plan(profile, default, req, plan) {
        Ok(cmd) => proc::run_streamed(cmd, plan.stdin.as_deref(), sink, cancel, on_line),
        Err(e) => StreamResult { spawn_error: Some(e), ..StreamResult::default() },
    }
}

/// Asks the requester about an action the tier refuses, and records the answer. `None`: nobody to
/// ask, so the tier's refusal stands.
pub fn ask(req: &RunRequest, sink: &dyn EventSink, question: &Question) -> Option<Answer> {
    let answer = req.ask(sink, question)?;
    let (decision, why) = match &answer {
        Answer::Allow => ("allow", "the requester allowed it".to_string()),
        Answer::Deny(why) => ("reject", why.clone()),
    };
    sink.emit(EventBody::PermissionRequest {
        tool: question.tool.clone(),
        kind: question.kind.clone(),
        decision: decision.into(),
        why: Some(why),
    });
    Some(answer)
}

/// Reads a `u64` out of a JSON object, accepting numbers stored as floats.
pub fn num(v: &Value, key: &str) -> Option<u64> {
    let x = v.get(key)?;
    x.as_u64().or_else(|| x.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
}

/// Joins the text blocks of a content value that is either a string or an array of blocks.
pub fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|b| match b {
                Value::String(s) => Some(s.as_str()),
                _ if b.get("type").and_then(Value::as_str).map(|t| t == "text").unwrap_or(true) => {
                    b.get("text").and_then(Value::as_str)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        Value::Object(_) => content.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
        _ => String::new(),
    }
}

/// The text of an ACP-style tool update's `content`: a list of `{"type": "content", "content": {"text": ...}}`.
pub fn content_text(v: &Value) -> String {
    let items = v.get("content").and_then(Value::as_array).into_iter().flatten();
    items.filter_map(|i| i.pointer("/content/text").or_else(|| i.get("text"))?.as_str()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
pub mod testing {
    //! A sink that remembers everything, and request/profile builders for adapter tests.
    use super::*;
    use hufu_contract::{Effort, RawStream, Tier};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Memory {
        pub events: Mutex<Vec<EventBody>>,
    }

    impl EventSink for Memory {
        fn emit(&self, event: EventBody) {
            self.events.lock().unwrap().push(event);
        }
        fn raw(&self, _: RawStream, _: &str) {}
        fn child_started(&self, _: u32) {}
    }

    impl Memory {
        pub fn types(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .map(|e| serde_json::to_value(e).unwrap()["type"].as_str().unwrap().to_string())
                .collect()
        }
    }

    pub fn profile(adapter: &str) -> Profile {
        Profile { name: "p".into(), adapter: adapter.into(), ..Profile::default() }
    }

    pub fn request(tier: Tier) -> RunRequest {
        RunRequest {
            job_id: "j_test".into(),
            prompt: "do the thing".into(),
            cwd: std::env::temp_dir(),
            permission: tier,
            effort: Effort::Default,
            model: None,
            output_schema: None,
            resume_session: None,
            env: BTreeMap::new(),
            mcp_servers: Vec::new(),
            add_dirs: Vec::new(),
            allowed_commands: Vec::new(),
            scratch_dir: std::env::temp_dir(),
            inactivity: std::time::Duration::from_secs(600),
            mailbox: None,
            images: Vec::new(),
            fork: false,
            own_mcp: true,
            agent_version: None,
            approver: None,
        }
    }

    pub fn ended(code: i32) -> StreamResult {
        StreamResult { exit_code: Some(code), ..StreamResult::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use hufu_contract::Tier;
    use serde_json::json;

    #[test]
    fn versions_and_reset_times_are_read_as_agents_write_them() {
        assert!(at_least(Some("kimi 2.11.0"), [2, 11, 0]) && at_least(Some("v2.12.1-beta"), [2, 11, 0]));
        assert!(!at_least(Some("kimi, version 2.9.4 (build 12)"), [2, 11, 0]) && !at_least(None, [2, 11, 0]));
        assert!(at_least(Some("fake-kimi 3.0"), [2, 11, 0]) && !at_least(Some("dev"), [0, 0, 1]));
        let time = |v: Value| reset_time(&v).unwrap_or_default();
        let at = "2026-12-24T03:00:00";
        for v in
            [json!(1798081200), json!(1798081200000u64), json!("2026-12-24T03:00:00Z"), json!({"seconds": 1798081200})]
        {
            assert!(time(v.clone()).starts_with(at), "{v}: {}", time(v.clone()));
        }
        assert_eq!((time(json!(0)), time(json!("1970-01-01T00:00:00Z")), time(json!("soon"))), Default::default());
    }

    #[test]
    fn the_agents_directory_is_the_one_the_agent_is_given() {
        let env = |name: &str| match name {
            "CODEX_HOME" => Some("/shell".to_string()),
            "WORK_HOME" => Some("/work".to_string()),
            _ => None,
        };
        let dir = |p: &Profile| named_dir_in(p, "CODEX_HOME", env);
        let mut p = Profile { adapter: "codex-cli".into(), ..Default::default() };
        assert_eq!(dir(&p), None, "set in the shell, but not passed on");
        p.env = vec!["CODEX_HOME".into()];
        assert_eq!(dir(&p).as_deref(), Some("/shell"));
        p.env_from.insert("CODEX_HOME".into(), "WORK_HOME".into());
        assert_eq!(dir(&p).as_deref(), Some("/work"));
        p.vars.insert("CODEX_HOME".into(), "/vars".into());
        assert_eq!(dir(&p).as_deref(), Some("/vars"));
        p.home = Some("~/mine".into());
        assert_eq!(dir(&p).as_deref(), Some("~/mine"));
    }

    #[test]
    fn a_529_is_an_overload_only_where_it_is_a_status() {
        assert!(looks_like_rate_limit("API Error: 529 {\"type\":\"error\"}"));
        assert!(looks_like_rate_limit("request failed with status 529"));
        assert!(!looks_like_rate_limit("2026-12-24T03:19:05.529123Z ERROR could not open src/main.rs:529"));
    }

    #[test]
    fn a_prompt_too_long_for_the_command_line_is_named_as_the_cause() {
        assert!(fits(&["-p".into(), "short".into()]).is_ok());
        let e = fits(&["-p".into(), "x".repeat(ARG_LIMITS.0 + 1)]).unwrap_err();
        assert!(e.contains("too long") && e.contains("in a file"), "{e}");
    }

    #[test]
    fn a_grant_is_shown_without_what_was_typed_after_the_program() {
        for (grant, shown) in [
            ("command(git push)", "command(git push)"),
            ("Bash(git push:*)", "Bash(git push:*)"),
            ("Bash(npm run build *)", "Bash(npm run …)"),
            ("Bash(curl -H 'Authorization: Bearer s3cret' https://x)", "Bash(curl …)"),
            ("command(PGPASSWORD='s3 cret' psql -h db)", "command(…)"),
            ("Bash(mysql -ps3cret -e 'drop table t' && ls)", "Bash(mysql …)"),
            ("Bash(make TOKEN=s3cret deploy)", "Bash(…)"),
            ("Bash(git -c http.extraHeader=s3cret push)", "Bash(git …)"),
            ("Shell(curl -u me:s3cret x)", "Shell(curl …)"),
            ("unsandboxed(psql -W s3cret)", "unsandboxed(psql …)"),
            ("Bash", "Bash"),
            ("write_file(/Users/me/.zshrc)", "write_file(/Users/me/.zshrc)"),
            ("mcp(db/execute_sql)", "mcp(db/execute_sql)"),
        ] {
            assert_eq!(shown_grant(grant), shown, "{grant}");
        }
        let many: Vec<String> = (0..10).map(|i| format!("command(tool{i} s3cret)")).collect();
        let warning = grants_warning(&many, "f.json", "every run").unwrap();
        assert!(
            warning.starts_with("10 grant(s) in f.json") && warning.ends_with("command(tool7 …) and 2 more"),
            "{warning}"
        );
        assert!(!warning.contains("s3cret") && grants_warning(&[], "f.json", "every run").is_none());
    }

    #[test]
    fn exit_zero_without_a_message_is_not_success() {
        let sink = Memory::default();
        let out = Collected::default().outcome(&sink, ended(0), &request(Tier::ReadOnly), false, "log in");
        assert_eq!(out.status, RunStatus::Failed);
        assert_eq!(out.reason.as_deref(), Some(reason::EMPTY_OUTPUT));
    }

    #[test]
    fn the_last_message_is_marked_final() {
        let sink = Memory::default();
        let mut c = Collected::default();
        c.message(&sink, "working");
        c.tool(&sink, "1", "read", "a.rs", "completed");
        c.message(&sink, "done");
        let out = c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "log in");
        assert_eq!(out.status, RunStatus::Succeeded);
        assert_eq!(out.final_message.as_deref(), Some("done"));
        let events = sink.events.lock().unwrap();
        let finals: Vec<bool> = events
            .iter()
            .filter_map(|e| match e {
                EventBody::AgentMessage { is_final, .. } => Some(*is_final),
                _ => None,
            })
            .collect();
        assert_eq!(finals, [false, true]);
    }

    #[test]
    fn failed_tools_say_why_and_mcp_failures_reach_the_result() {
        let sink = Memory::default();
        let mut c = Collected::default();
        for id in ["1", "2"] {
            // Named when it starts, by the name several agents share; only its id when it ends.
            c.tool(&sink, id, "other", "mcp__db__run_query", "in_progress");
            c.tool_failed(&sink, id, "other", "", "server failed to load:\n npx: not found");
        }
        c.tool_failed(&sink, "3", "execute", "npm test", "exit code 1");
        c.tool_failed(&sink, "4", "other", &mcp_title("web", "open"), "requires approval");
        c.deny(&sink, "mcp: web/open", "other", "requires approval");
        c.message(&sink, "done");
        let out = c.outcome(&sink, ended(0), &request(Tier::ReadOnly), true, "log in");
        assert_eq!(out.status, RunStatus::Succeeded);
        let error = "server failed to load: npx: not found".to_string();
        assert_eq!(out.tool_failures, [ToolFailure { tool: "db/run_query".into(), error, count: 2 }]);
        let said: Vec<String> = sink.events.lock().unwrap().iter().map(EventBody::summary).collect();
        assert_eq!(said[0], "other mcp: db/run_query [in_progress]");
        assert_eq!(said[1], "other mcp: db/run_query [failed]: server failed to load: npx: not found");
        assert_eq!(said[4], "execute npm test [failed]: exit code 1");
    }

    #[test]
    fn auth_failures_are_classified() {
        let sink = Memory::default();
        let ended = StreamResult {
            exit_code: Some(1),
            stderr_tail: "Error: authentication required".into(),
            ..StreamResult::default()
        };
        let out = Collected::default().outcome(&sink, ended, &request(Tier::ReadOnly), false, "run `x login`");
        assert_eq!(out.reason.as_deref(), Some(reason::AUTH_REQUIRED));
        assert!(out.detail.unwrap().contains("x login"));
    }

    #[test]
    fn structured_output_is_extracted_or_reported() {
        let sink = Memory::default();
        let mut req = request(Tier::ReadOnly);
        req.output_schema = Some(serde_json::json!({"type":"object"}));
        let mut c = Collected::default();
        c.message(&sink, "```json\n{\"ok\":true}\n```");
        let out = c.outcome(&sink, ended(0), &req, false, "");
        assert_eq!(out.structured_output.unwrap()["ok"], true);
        let mut c = Collected::default();
        c.message(&sink, "sorry, no json");
        let out = c.outcome(&sink, ended(0), &req, false, "");
        assert_eq!(out.reason.as_deref(), Some(reason::INVALID_OUTPUT));
    }

    #[test]
    fn tier_changing_args_are_rejected() {
        let mut p = profile("codex-cli");
        p.args = vec!["--sandbox=danger-full-access".into()];
        assert!(check_extra_args(&p, &["--sandbox"]).is_err());
        p.args = vec!["--search".into()];
        assert!(check_extra_args(&p, &["--sandbox"]).is_ok());
    }

    #[test]
    fn tool_names_map_to_acp_kinds() {
        assert_eq!(tool_kind("Bash"), "execute");
        assert_eq!(tool_kind("writeToolCall"), "edit");
        assert_eq!(tool_kind("Grep"), "search");
        assert_eq!(tool_kind("WebFetch"), "fetch");
        assert_eq!(tool_kind("read_file"), "read");
        assert_eq!(tool_kind("mystery"), "other");
    }
}
