//! Standing permissions in an agent's own settings.
//!
//! Every agent has its own name for a rule such as "`git push` needs no approval", and its own file
//! for it. Hufu starts an agent at a tier, but a rule the user saved in the agent applies on top.
//! Adapters collect such rules from the agent's files with the readers here, [`widens`] says which
//! of them go beyond Hufu's lower tiers, and `hufu doctor` reports them.

use std::path::PathBuf;

use hufu_contract::{Profile, headless};
use serde_json::Value;

use crate::common;

/// Whether a rule that allows something without asking goes beyond reading, whatever the agent
/// calls it: a shell command other than Hufu's read-only ones, a command outside the sandbox, a
/// file write, or an MCP tool whose name says it changes data, or a whole MCP server.
pub fn widens(rule: &str) -> bool {
    let (kind, spec) = match rule.split_once('(') {
        Some((kind, rest)) => (kind.trim(), rest.trim_end().strip_suffix(')').unwrap_or(rest).trim()),
        None => (rule.trim(), ""),
    };
    let any = spec.is_empty() || spec == "*";
    match kind.to_ascii_lowercase().as_str() {
        "any" | "*" | "unsandboxed" => true,
        "command" | "bash" | "shell" => {
            let command = spec.trim_end_matches(":*").trim_end_matches('*').trim();
            let read_only: Vec<String> = headless::READ_ONLY_COMMANDS.iter().map(|c| c.to_string()).collect();
            any || !headless::command_allowed(command, &read_only)
        }
        "write_file" | "edit" | "write" | "multiedit" | "notebookedit" => true,
        "mcp" | "mcptool" => any || tool_widens(spec),
        _ => kind.strip_prefix("mcp__").is_some_and(tool_widens),
    }
}

/// `server/tool`, `server:tool` or `server__tool`: no tool, or `*`, is all of the server's tools.
fn tool_widens(name: &str) -> bool {
    let tool = ["/", ":", "__"].iter().find_map(|sep| name.split_once(sep)).map(|(_, tool)| tool);
    tool.is_none_or(|t| t.is_empty() || t == "*" || common::changes_data(t))
}

/// The rules in the JSON settings `text` at `pointer` that [`widens`] picks out.
pub fn from_json(text: &str, pointer: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let rules = v.pointer(pointer).and_then(Value::as_array).into_iter().flatten();
    rules.filter_map(Value::as_str).filter(|r| widens(r)).map(str::to_string).collect()
}

/// The directory with an agent's settings, and what a report calls it.
pub struct Settings {
    dir: Option<PathBuf>,
    shown: String,
}

impl Settings {
    /// The directory of this profile's agent: the one the profile names, as its `home` or in the
    /// agent's own variable `var`, or `default_dir` under the user's home directory.
    pub fn of(profile: &Profile, var: &str, default_dir: &str) -> Settings {
        let shown = match common::named_dir(profile, var) {
            Some(dir) => dir.trim_end_matches('/').to_string(),
            None => format!("~/{default_dir}"),
        };
        Settings { dir: common::agent_home(profile, var, default_dir), shown }
    }

    /// `dir` under the user's home directory.
    pub fn in_home(dir: &str) -> Settings {
        Settings { dir: common::home_dir().map(|h| h.join(dir)), shown: format!("~/{dir}") }
    }

    /// A directory that a test filled with `files`, shown as `~/agent`.
    #[cfg(test)]
    pub fn with(files: &[(&str, &str)]) -> Settings {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("hufu-own-rules-{}-{nth}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, text) in files {
            let file = dir.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        Settings { dir: Some(dir), shown: "~/agent".into() }
    }

    /// A file's name in a report.
    pub fn shown(&self, name: &str) -> String {
        format!("{}/{name}", self.shown)
    }

    /// A file's text, or nothing when it is missing or unreadable.
    pub fn read(&self, name: &str) -> String {
        self.dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(name)).ok()).unwrap_or_default()
    }

    /// The names in the directory `name`, sorted.
    pub fn list(&self, name: &str) -> Vec<String> {
        let entries = self.dir.as_ref().and_then(|d| std::fs::read_dir(d.join(name)).ok());
        let mut names: Vec<String> =
            entries.into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        names.sort();
        names
    }
}

/// The length of the quoted string `text` starts with, quotes included. Also takes the `"""` and
/// `'''` strings of TOML and Starlark; a one-line string that never closes ends with its line.
fn quoted_len(text: &str) -> usize {
    let quote = &text[..1];
    let triple = quote.repeat(3);
    let end = if text.starts_with(&triple) { triple.as_str() } else { quote };
    let mut at = end.len();
    while let Some(ch) = text[at..].chars().next() {
        if text[at..].starts_with(end) {
            return at + end.len();
        }
        if ch == '\n' && end.len() == 1 {
            return at;
        }
        at += ch.len_utf8();
        if ch == '\\' && quote == "\"" {
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    text.len()
}

/// Splits `text` at every `sep` outside strings, brackets and comments (`#`), which are dropped.
/// With `sep` a newline this gives the statements of a TOML or Starlark file, however many lines
/// one takes.
fn split(text: &str, sep: char) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0usize;
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let len = match ch {
            '"' | '\'' => quoted_len(rest),
            '#' => {
                rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
                continue;
            }
            _ => ch.len_utf8(),
        };
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if ch == sep && depth == 0 {
            parts.push(String::new());
        } else if let Some(part) = parts.last_mut() {
            part.push_str(&rest[..len]);
        }
        rest = &rest[len..];
    }
    parts.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// The text between `open` and `close`, when `text` starts and ends with them.
fn within<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    text.strip_prefix(open)?.strip_suffix(close).map(str::trim)
}

/// The content of a quoted string, or the bare word itself.
pub fn word(value: &str) -> String {
    let value = value.trim();
    for quote in ["\"\"\"", "'''", "\"", "'"] {
        if value.len() >= 2 * quote.len()
            && let Some(inner) = within(value, quote, quote)
        {
            let escaped = quote.starts_with('"');
            return if escaped { inner.replace("\\\"", "\"").replace("\\\\", "\\") } else { inner.to_string() };
        }
    }
    value.to_string()
}

/// The items of a list such as `["a", "b"]`, each as [`word`] reads it.
pub fn words(value: &str) -> Vec<String> {
    within(value.trim(), "[", "]").map(|inner| split(inner, ',').iter().map(|w| word(w)).collect()).unwrap_or_default()
}

/// One `key = value` of a TOML file: the key with its table in front (the place of a table in an
/// array of tables counts as a part, from `0`), and the value as it is written.
pub struct Entry {
    pub path: Vec<String>,
    pub value: String,
}

impl Entry {
    /// Whether the path is `parts`, where `*` stands for any one part.
    pub fn is(&self, parts: &[&str]) -> bool {
        self.path.len() == parts.len() && self.path.iter().zip(parts).all(|(have, want)| *want == "*" || have == want)
    }
}

/// The entries of a TOML file, inline tables included. It reads what Hufu looks for in an agent's
/// configuration and passes over the rest; it does not check the file.
pub fn toml(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut table: Vec<String> = Vec::new();
    let mut arrays: Vec<Vec<String>> = Vec::new();
    for statement in split(text, '\n') {
        if let Some(name) = within(&statement, "[[", "]]") {
            table = path(name);
            let nth = arrays.iter().filter(|a| **a == table).count();
            arrays.push(table.clone());
            table.push(nth.to_string());
        } else if let Some(name) = within(&statement, "[", "]") {
            table = path(name);
        } else {
            assign(&table, &statement, &mut out);
        }
    }
    out
}

fn path(name: &str) -> Vec<String> {
    split(name, '.').iter().map(|part| word(part)).collect()
}

fn assign(table: &[String], statement: &str, out: &mut Vec<Entry>) {
    let parts = split(statement, '=');
    let [key, value] = parts.as_slice() else { return };
    let path: Vec<String> = table.iter().cloned().chain(path(key)).collect();
    assign_value(path, value, out);
}

fn assign_value(path: Vec<String>, value: &str, out: &mut Vec<Entry>) {
    if let Some(inner) = within(value, "{", "}") {
        split(inner, ',').iter().for_each(|part| assign(&path, part, out));
        return;
    }
    let tables: Vec<String> = within(value, "[", "]")
        .map(|v| split(v, ','))
        .unwrap_or_default()
        .into_iter()
        .filter(|v| v.starts_with('{'))
        .collect();
    if tables.is_empty() {
        out.push(Entry { path, value: value.to_string() });
        return;
    }
    for (nth, inner) in tables.iter().enumerate() {
        assign_value(path.iter().cloned().chain([nth.to_string()]).collect(), inner, out);
    }
}

/// The value of the entry at `parts`, as [`word`] reads it.
pub fn value(entries: &[Entry], parts: &[&str]) -> Option<String> {
    entries.iter().rev().find(|e| e.is(parts)).map(|e| word(&e.value))
}

/// The tables of the array of tables `name`: for each, the values of `keys`, as [`word`] reads them.
pub fn rows<const N: usize>(entries: &[Entry], name: &[&str], keys: [&str; N]) -> Vec<[Option<String>; N]> {
    let mut out = Vec::new();
    for nth in 0.. {
        let index = nth.to_string();
        let at = |key: &str| value(entries, &[name, &[index.as_str(), key]].concat());
        let row = keys.map(at);
        if row.iter().all(Option::is_none) {
            return out;
        }
        out.push(row);
    }
    out
}

/// The commands that Codex rules (`rules/*.rules`, a Starlark file) allow, each as
/// `command(<words>)`: `prefix_rule(pattern = [...])` with the decision `allow`, which is also what
/// a rule without a decision means. A word with alternatives is written `a/b`.
pub fn codex_rules(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for statement in split(text, '\n') {
        let Some(inner) = statement.strip_prefix("prefix_rule").and_then(|s| within(s.trim(), "(", ")")) else {
            continue;
        };
        let args: Vec<Vec<String>> = split(inner, ',').iter().map(|a| split(a, '=')).collect();
        let arg = |name: &str| args.iter().find(|a| a.len() == 2 && a[0] == name).map(|a| a[1].as_str());
        if arg("decision").map(word).is_some_and(|d| d != "allow") {
            continue;
        }
        let Some(pattern) = arg("pattern").and_then(|p| within(p, "[", "]")) else { continue };
        let line: Vec<String> =
            split(pattern, ',').iter().map(|w| if w.starts_with('[') { words(w).join("/") } else { word(w) }).collect();
        out.push(format!("command({})", line.join(" ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_judged_the_same_whatever_the_agent_calls_them() {
        for wide in [
            "command(git push)",
            "Bash(git push:*)",
            "Shell(curl)",
            "bash(npm test *)",
            "Bash",
            "Bash(*)",
            "any",
            "unsandboxed(ls)",
            "write_file(/Users/me/.zshrc)",
            "Edit",
            "Write(/tmp/**)",
            "mcp(db/execute_sql)",
            "mcp(db/*)",
            "mcp(*)",
            "Mcp(db:dropTable)",
            "MCPTool(db__run_query)",
            "MCPTool(db__*)",
            "mcp__db__execute_sql",
            "mcp__db",
        ] {
            assert!(widens(wide), "{wide}");
        }
        for fine in [
            "command(ls)",
            "Bash(git status)",
            "Bash(ls:*)",
            "Shell(cat *)",
            "Read",
            "read_file(/data)",
            "Grep",
            "WebFetch(domain:example.com)",
            "execute_url(localhost)",
            "mcp(db/search_objects)",
            "Mcp(db:list)",
            "MCPTool(git__list_commits)",
            "mcp__db__list_tables",
        ] {
            assert!(!widens(fine), "{fine}");
        }
    }

    #[test]
    fn json_rules_are_taken_from_where_the_agent_keeps_them() {
        let agy = r#"{"plugins": {}, "userSettings": {"globalPermissionGrants": {"allow": [
            "command(ls)", "command(git push)", "read_file(/data)", "mcp(db_dbhub/execute_sql_prod)",
            "mcp(db_dbhub/search_objects)", "mcp(surge_surge/get_settings)", "mcp(surge_surge/setConfig)"]}}}"#;
        assert_eq!(
            from_json(agy, "/userSettings/globalPermissionGrants/allow"),
            ["command(git push)", "mcp(db_dbhub/execute_sql_prod)", "mcp(surge_surge/setConfig)"]
        );
        let claude = r#"{"permissions": {"allow": ["Bash(make *)", "Read", 7], "deny": ["Bash(rm:*)"]}}"#;
        assert_eq!(from_json(claude, "/permissions/allow"), ["Bash(make *)"]);
        assert!(from_json("not json", "/permissions/allow").is_empty() && from_json("{}", "/a").is_empty());
    }

    #[test]
    fn toml_is_read_whatever_its_layout() {
        let text = r#"
            model = "m" # a comment with [brackets] and "quotes"
            sandbox.auto = true
            instructions = """
            [permission]
            allow = ["not a rule"]
            """
            [permission]
            allow = [
              "Bash(echo \"a, b\" *)", # why
              'Edit',
            ]
            [[permission.rules]]
            action = "allow"
            [[permission.rules]]
            action = "deny"
            tool = "bash"
            [mcp_servers."my db".tools.run]
            approval_mode = "approve"
            [other]
            inline = { on = true, deep = { x = "y" } }
            list = [{ a = "1" }, { a = "2" }]
        "#;
        let e = toml(text);
        assert_eq!(value(&e, &["model"]).as_deref(), Some("m"));
        assert_eq!(value(&e, &["sandbox", "auto"]).as_deref(), Some("true"));
        assert_eq!(e.iter().filter(|e| e.is(&["permission", "allow"])).count(), 1);
        let allow = e.iter().find(|e| e.is(&["permission", "allow"])).unwrap();
        assert_eq!(words(&allow.value), ["Bash(echo \"a, b\" *)", "Edit"]);
        assert_eq!(
            rows(&e, &["permission", "rules"], ["action", "tool"]),
            [[Some("allow".into()), None], [Some("deny".into()), Some("bash".into())]]
        );
        assert_eq!(value(&e, &["mcp_servers", "my db", "tools", "run", "approval_mode"]).as_deref(), Some("approve"));
        assert!(e.iter().any(|e| e.is(&["mcp_servers", "*", "tools", "*", "approval_mode"])));
        assert_eq!(value(&e, &["other", "inline", "deep", "x"]).as_deref(), Some("y"));
        assert_eq!(rows(&e, &["other", "list"], ["a"]), [[Some("1".into())], [Some("2".into())]]);
        // Broken files give what can be read and never panic.
        for broken in ["[", "a = \"x", "= 1", "[[x]", "a = [1, 2", "\"", "'''", "é = \"ü\\"] {
            toml(broken);
            codex_rules(broken);
        }
    }

    #[test]
    fn codex_rules_that_allow_are_read() {
        let text = r#"
            # prefix_rule(pattern=["in", "a comment"], decision="allow")
            prefix_rule(pattern=["git", "push"], decision="allow")
            prefix_rule(
                pattern = ["cargo", ["build", "test"]],
                justification = "prefix_rule(pattern=[\"rm\"])",
                match = ["cargo build", ["cargo", "test"]],
            )
            prefix_rule(pattern=["rm"], decision="forbidden")
            prefix_rule(pattern=["npm"], decision="prompt")
            network_rule(host="example.com", protocol="https", decision="allow")
        "#;
        assert_eq!(codex_rules(text), ["command(git push)", "command(cargo build/test)"]);
    }
}
