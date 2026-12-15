//! What a run below `full-access` may do without approval, the same for every agent.
//!
//! Nobody can approve anything in a headless run. Hufu works that out once, here, and each adapter
//! translates it into its own agent's terms:
//!
//! - An adapter that can let single shell commands run without approval for one run
//!   ([`Capabilities::command_rules`]) gets [`allowed_commands`] in
//!   `RunRequest::allowed_commands` and turns them into its agent's own rules.
//! - For an agent that ends its turn at an action that needs approval
//!   ([`Capabilities::stops_at_approval`]), the prompt starts with [`note`], so that it picks
//!   what it may do instead of stopping, and the runner continues a turn it ended unfinished
//!   ([`Unfinished`]) with [`continue_prompt`].
//! - A refused action carries [`allow_hint`]: what would let it through next time, in Hufu's own
//!   terms, so the advice is the same whichever agent was refused.

use std::path::{Path, PathBuf};

use crate::types::{Capabilities, Profile, Tier, Unfinished};

/// Shell commands that only read, which every run below `full-access` may use without approval
/// where the adapter can allow commands. An agent with command rules matches them against the
/// start of the command line and refuses a line with any part that is not allowed (`ls > f`,
/// `ls; touch f`). Commands with an option that writes a file or runs another program
/// (`git diff --output`, `sort -o`, `find -delete`, `rg --pre`) are left out.
pub const READ_ONLY_COMMANDS: &[&str] = &[
    "ls",
    "pwd",
    "cat",
    "head",
    "tail",
    "wc",
    "which",
    "grep",
    "cd",
    "git status",
    "git rev-parse",
    "git ls-files",
    "git branch --show-current",
];

/// The commands a run at `tier` may use without approval: none at `full-access`, which needs no
/// rule; the read-only ones below it; and at `workspace-write` also the profile's `allow_execute`
/// prefixes (`fetch` there allows web fetches in ACP agents and is no command).
pub fn allowed_commands(profile: &Profile, tier: Tier) -> Vec<String> {
    if tier == Tier::FullAccess {
        return Vec::new();
    }
    let mut commands: Vec<String> = READ_ONLY_COMMANDS.iter().map(|c| c.to_string()).collect();
    if tier == Tier::WorkspaceWrite {
        for prefix in profile.allow_execute.iter().map(|p| p.trim()).filter(|p| !p.is_empty() && *p != "fetch") {
            if !commands.iter().any(|c| c == prefix) {
                commands.push(prefix.to_string());
            }
        }
    }
    commands
}

/// Whether `line` is allowed by `commands`: it starts with one of them, as a whole word, and does not
/// redirect, substitute or run anything else. Allowed commands may be joined with `|` and `&&`:
/// every part must then start with one of them. Splitting without regard to quotes only adds
/// parts, so it can refuse a line the shell would take as one command, but never lets one through.
pub fn command_allowed(line: &str, commands: &[String]) -> bool {
    let line = line.trim();
    if line.is_empty() || line.contains(['>', '<', ';', '`', '\n']) || line.contains("$(") {
        return false;
    }
    line.split("&&").flat_map(|chained| chained.split('|')).all(|part| {
        let part = part.trim();
        // A single `&` starts something in the background.
        !part.contains('&')
            && commands
                .iter()
                .any(|c| part == c || part.strip_prefix(c.as_str()).is_some_and(|rest| rest.starts_with(' ')))
    })
}

/// The start of a command line that one rule would name: the program, and for tools that take a
/// subcommand, the subcommand. `None` for a line that chains, pipes or redirects, which one rule
/// cannot allow.
pub fn command_prefix(line: &str) -> Option<String> {
    if line.contains(['|', '>', '<', ';', '&', '`', '\n']) || line.contains("$(") {
        return None;
    }
    let mut words = line.split_whitespace();
    let program = words.next()?;
    const WITH_SUBCOMMAND: &[&str] =
        &["git", "npm", "pnpm", "yarn", "cargo", "go", "mvn", "gradle", "docker", "kubectl", "uv", "pip", "make"];
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    match words.next() {
        Some(sub) if WITH_SUBCOMMAND.contains(&name) && !sub.starts_with('-') => Some(format!("{program} {sub}")),
        _ => Some(program.to_string()),
    }
}

/// What a run below `full-access` is told first, for agents that end their turn at an action that
/// needs approval: such an action is refused, and this is what it may do without one. `sandboxed`
/// is [`Capabilities::sandboxed_commands`].
pub fn note(tier: Tier, add_dirs: &[PathBuf], commands: &[String], sandboxed: bool) -> String {
    let files = if tier == Tier::ReadOnly { "read files" } else { "read and edit files" };
    let place = if add_dirs.is_empty() {
        "in the workspace".to_string()
    } else {
        let dirs: Vec<String> = add_dirs.iter().map(|d| d.display().to_string()).collect();
        format!("in the workspace and in {}", dirs.join(", "))
    };
    let sandboxed = sandboxed && tier == Tier::WorkspaceWrite;
    let mut shell = String::new();
    if sandboxed {
        shell.push_str(
            ", and run any shell command inside your sandbox, which lets it write there but not elsewhere and \
             gives it no network. A command that fails because of the sandbox stays failed: do not ask to run it \
             outside",
        );
    }
    if !commands.is_empty() {
        shell.push_str(if sandboxed {
            ". Only these may run outside the sandbox"
        } else {
            ", and run these shell commands"
        });
        shell.push_str(", alone or piped into each other, without redirection: ");
        shell.push_str(&commands.join(", "));
    }
    format!(
        "[Hufu: nobody can approve anything in this headless run, so an action that needs approval is \
         refused and ends your turn. Without approval you can {files} {place}{shell}. Do the task with \
         those; for anything else, say in your answer what you could not do.]\n\n"
    )
}

/// The follow-up prompt for a turn the agent ended without its answer.
pub fn continue_prompt(unfinished: &Unfinished, refused: &[String]) -> String {
    match unfinished {
        Unfinished::Refused => {
            let what = if refused.is_empty() { "an action".to_string() } else { refused.join("; ") };
            format!(
                "Your last turn ended because an action needed approval, and in this headless run nobody can \
                 give it, so it was denied: {what}. Do not retry it or work around the denial. Continue the \
                 original task with the tools you are allowed to use, say in your answer what you could not \
                 do, and finish with your final answer in the language of the original task."
            )
        }
        Unfinished::Delegated { roles } => format!(
            "Your last turn ended while the subagents you started ({}) were still working, so your answer was \
             only a progress note. This headless run ends with your turn: their results will not reach you. \
             Do their part of the work yourself with your own tools, without starting subagents, and finish \
             with your complete final answer in the language of the original task.",
            if roles.is_empty() { "unnamed".to_string() } else { roles.join(", ") }
        ),
    }
}

/// What would let a refused action through next time, in Hufu's own terms: `kind` is one of the
/// kinds of `tool.call` events (`read`, `edit`, `delete`, `move`, `search`, `execute`, `fetch`,
/// ...) and `target` what the agent named, a command line or a path. `None` when Hufu has nothing
/// to offer short of `full-access`.
pub fn allow_hint(kind: &str, target: &str, tier: Tier, caps: &Capabilities) -> Option<String> {
    if tier == Tier::FullAccess {
        return None;
    }
    let target = target.trim();
    let dir_of = |path: &str| -> Option<String> {
        let p = Path::new(path);
        let dir = if path.ends_with(['/', '\\']) { Some(p) } else { p.parent() };
        dir.filter(|d| !d.as_os_str().is_empty()).map(|d| d.display().to_string())
    };
    match kind {
        "execute" if caps.command_rules => {
            let prefix = command_prefix(target)?;
            Some(match tier {
                Tier::WorkspaceWrite => format!("`{prefix}` in the profile's `allow_execute`"),
                _ => format!("permission `workspace-write` with `{prefix}` in the profile's `allow_execute`"),
            })
        }
        "read" | "search" if caps.extra_dirs => dir_of(target).map(|d| format!("`add_dirs: [{d}]` on the job")),
        "edit" | "delete" | "move" => match tier {
            Tier::ReadOnly => Some("permission `workspace-write`".to_string()),
            _ if caps.extra_dirs => dir_of(target).map(|d| format!("`add_dirs: [{d}]` on the job")),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(command_rules: bool, extra_dirs: bool) -> Capabilities {
        Capabilities {
            permission_tiers: vec![Tier::ReadOnly, Tier::WorkspaceWrite, Tier::FullAccess],
            efforts: Vec::new(),
            native_effort: false,
            checked_at_runtime: false,
            models: Vec::new(),
            resume: true,
            structured_output: crate::types::StructuredOutput::Instructed,
            reports_usage: false,
            reports_denials: true,
            accepts_mcp_servers: false,
            provides: Vec::new(),
            notes: Vec::new(),
            live_input: false,
            resume_after_stop: false,
            extra_dirs,
            command_rules,
            stops_at_approval: false,
            sandboxed_commands: false,
        }
    }

    #[test]
    fn the_allowed_commands_depend_on_the_tier_and_the_profile() {
        let profile =
            Profile { allow_execute: vec!["cargo test".into(), "fetch".into(), "ls".into()], ..Profile::default() };
        assert!(allowed_commands(&profile, Tier::FullAccess).is_empty());
        let ro = allowed_commands(&profile, Tier::ReadOnly);
        assert_eq!(ro.len(), READ_ONLY_COMMANDS.len());
        let ww = allowed_commands(&profile, Tier::WorkspaceWrite);
        assert_eq!(ww.iter().filter(|c| *c == "ls").count(), 1);
        assert!(ww.contains(&"cargo test".to_string()) && !ww.contains(&"fetch".to_string()));
    }

    #[test]
    fn a_command_line_is_allowed_only_as_a_whole() {
        let allowed: Vec<String> = ["ls", "grep", "git status"].iter().map(|c| c.to_string()).collect();
        for ok in ["ls", "ls -la src", "ls | grep x", "git status --short", "ls -la && git status | grep x"] {
            assert!(command_allowed(ok, &allowed), "{ok}");
        }
        for refused in [
            "lsof",
            "ls > out",
            "ls; rm x",
            "ls && rm x",
            "cat x",
            "ls $(rm x)",
            "ls | sh",
            "git statusx",
            "ls & grep x",
            "ls &&& ls",
            "ls &&",
            "ls || ls",
            "ls |& sh",
            "ls && git push",
        ] {
            assert!(!command_allowed(refused, &allowed), "{refused}");
        }
    }

    #[test]
    fn hints_are_in_hufus_terms_and_only_what_the_agent_can_use() {
        let rules = caps(true, true);
        assert_eq!(
            allow_hint("execute", "git log -5", Tier::WorkspaceWrite, &rules).as_deref(),
            Some("`git log` in the profile's `allow_execute`")
        );
        assert!(allow_hint("execute", "git log -5", Tier::ReadOnly, &rules).unwrap().contains("workspace-write"));
        assert!(allow_hint("execute", "ls | sh", Tier::WorkspaceWrite, &rules).is_none());
        assert!(allow_hint("execute", "git log", Tier::WorkspaceWrite, &caps(false, true)).is_none());
        let read = allow_hint("read", "/data/other/a.txt", Tier::ReadOnly, &rules).unwrap();
        assert!(read.starts_with("`add_dirs: [") && read.contains("other"), "{read}");
        assert!(allow_hint("read", "/data/other/a.txt", Tier::ReadOnly, &caps(true, false)).is_none());
        assert_eq!(
            allow_hint("edit", "a.txt", Tier::ReadOnly, &caps(false, false)).as_deref(),
            Some("permission `workspace-write`")
        );
        assert!(allow_hint("edit", "a.txt", Tier::FullAccess, &rules).is_none());
    }

    #[test]
    fn the_note_and_the_follow_up_say_what_the_run_may_do() {
        let commands = vec!["ls".to_string()];
        let other = [PathBuf::from("/data/other")];
        let told = note(Tier::WorkspaceWrite, &other, &commands, false);
        assert!(told.contains("read and edit files in the workspace and in /data/other") && told.contains(": ls."));
        assert!(!told.contains("sandbox"));
        assert!(!note(Tier::ReadOnly, &[], &[], false).contains("shell"));
        // With a sandbox any command runs, but only at the tier that lets it write.
        let told = note(Tier::WorkspaceWrite, &[], &commands, true);
        assert!(told.contains("any shell command inside your sandbox") && told.contains("outside the sandbox, alone"));
        assert!(!note(Tier::ReadOnly, &[], &commands, true).contains("sandbox"));
        assert!(continue_prompt(&Unfinished::Refused, &["command \"find .\"".into()]).contains("find ."));
        assert!(
            continue_prompt(&Unfinished::Delegated { roles: vec!["Researcher".into()] }, &[]).contains("Researcher")
        );
    }
}
