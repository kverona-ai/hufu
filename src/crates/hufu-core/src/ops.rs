//! Operations shared by the command line and the MCP server: listing agents and editing
//! configuration. Pruning is in [`crate::prune`].

use std::path::{Path, PathBuf};

use hufu_contract::{AdapterRegistry, Capabilities, Effort, ModelList, ProbeResult};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{self, Config, Home, Loaded, Strategy};
use crate::error::{HufuError, Result};

/// One row of `hufu agents`.
#[derive(Clone, Debug, Serialize)]
pub struct AgentView {
    pub name: String,
    /// `profile` or `pool`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Comes from Hufu's built-in presets, not from a configuration file.
    pub builtin: bool,
    /// `advisor`, `executor`, `computer_use`.
    pub roles: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,
    /// Pools this profile is a member of.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pools: Vec<String>,
    /// Set while the account's usage limit is used up, as far as Hufu knows (`hufu usage`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_up_until: Option<String>,
}

/// Every profile and pool, with what each can do. `probe` also checks installation and login.
pub fn agents(home: &Home, loaded: &Loaded, adapters: &dyn AdapterRegistry, probe: bool) -> Vec<AgentView> {
    let config = &loaded.config;
    let role_of = |name: &str| {
        let mut roles = Vec::new();
        if config.roles.advisor.as_deref() == Some(name) {
            roles.push("advisor");
        }
        if config.roles.executors.iter().any(|e| e == name) {
            roles.push("executor");
        }
        if config.capabilities.computer_use.agent.as_deref() == Some(name) {
            roles.push("computer_use");
        }
        roles
    };
    let mut out = Vec::new();
    for (name, profile) in &config.profiles {
        let now = if probe { crate::submit::current(adapters, profile) } else { (profile.clone(), None) };
        let (profile, moved) = (&now.0, now.1);
        let adapter = adapters.get(&profile.adapter);
        out.push(AgentView {
            name: name.clone(),
            kind: "profile",
            adapter: Some(profile.adapter.clone()),
            account: profile.account.clone(),
            description: profile.description.clone(),
            model: profile.model.clone(),
            builtin: loaded.builtin.contains(name),
            roles: role_of(name),
            capabilities: adapter.map(|a| a.capabilities(profile)),
            probe: adapter.filter(|_| probe).map(|a| {
                let mut found = a.examine(profile);
                found.detail = moved.or(found.detail);
                found
            }),
            members: Vec::new(),
            strategy: None,
            pools: config.pools.iter().filter(|(_, p)| p.members.contains(name)).map(|(n, _)| n.clone()).collect(),
            used_up_until: crate::quota::known(home, profile).and_then(|k| k.used_up_until()),
        });
    }
    for (name, pool) in &config.pools {
        out.push(AgentView {
            name: name.clone(),
            kind: "pool",
            adapter: None,
            account: None,
            description: pool.description.clone(),
            model: None,
            builtin: false,
            roles: role_of(name),
            capabilities: None,
            probe: None,
            members: pool.members.clone(),
            strategy: Some(pool.strategy),
            pools: Vec::new(),
            used_up_until: None,
        });
    }
    out
}

/// What `hufu models` shows for one profile: the agent's own list, and the effort values Hufu
/// accepts for the profile.
#[derive(Clone, Debug, Serialize)]
pub struct ModelsView {
    pub profile: String,
    pub adapter: String,
    /// The model the profile sets, used when a task names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_model: Option<String>,
    /// The `effort` values Hufu accepts for this profile; `native:<value>` passes an agent value through.
    pub hufu_efforts: Vec<Effort>,
    pub native_effort: bool,
    #[serde(flatten)]
    pub list: ModelList,
}

/// Asks the agent behind a profile which models it offers (`hufu models`). Runs only the
/// agent's own listing command or an ACP handshake, never a prompt.
pub fn models(loaded: &Loaded, adapters: &dyn AdapterRegistry, name: &str, cwd: &Path) -> Result<ModelsView> {
    let config = &loaded.config;
    let Some(profile) = config.profiles.get(name) else {
        return Err(HufuError::usage(match config.pools.get(name) {
            Some(pool) => format!("`{name}` is a pool; name one of its members: {}", pool.members.join(", ")),
            None => format!("no profile `{name}`; `hufu agents` lists them"),
        }));
    };
    let (profile, moved) = crate::submit::current(adapters, profile);
    let profile = &profile;
    let adapter = adapters
        .get(&profile.adapter)
        .ok_or_else(|| HufuError::usage(format!("profile `{name}` uses unknown adapter `{}`", profile.adapter)))?;
    let env = crate::submit::env_for(adapters, profile);
    let mut list = adapter.models(profile, &env, cwd).map_err(|e| HufuError::unavailable(e.0))?;
    list.notes.extend(moved);
    let caps = adapter.capabilities(profile);
    Ok(ModelsView {
        profile: name.to_string(),
        adapter: profile.adapter.clone(),
        profile_model: profile.model.clone(),
        hufu_efforts: caps.efforts,
        native_effort: caps.native_effort,
        list,
    })
}

// ---------------------------------------------------------------------------------------------
// Editing configuration
// ---------------------------------------------------------------------------------------------

/// The file an edit goes to. For a project file, `base` is the user-wide file it overlays, so
/// that the edit is checked against what Hufu will actually load.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub path: PathBuf,
    pub base: Option<PathBuf>,
}

impl Target {
    pub fn display(&self) -> std::path::Display<'_> {
        self.path.display()
    }
}

/// The user-wide file, or `.hufu/config.yaml` of a project.
pub fn config_target(home: &Home, project: Option<&Path>) -> Target {
    match project {
        Some(dir) => Target { path: dir.join(".hufu").join("config.yaml"), base: Some(home.config_file()) },
        None => Target { path: home.config_file(), base: None },
    }
}

/// Applies an edit to a configuration file. The file is only written if the result is valid.
pub fn edit(
    target: &Target,
    adapters: &dyn AdapterRegistry,
    change: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<()> {
    let mut raw = config::read_raw(&target.path)?;
    change(&mut raw)?;
    let base = target.base.as_deref().map(config::read_raw).transpose()?;
    config::write_raw(&target.path, &raw, base.as_ref(), adapters)
}

fn check_name(kind: &str, name: &str) -> Result<()> {
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(HufuError::usage(format!("{kind} name `{name}` may only use letters, digits, `-`, `_` and `.`")))
    }
}

/// Creates or replaces a profile. `body` is the profile as it would appear in YAML.
pub fn profile_set(path: &Target, adapters: &dyn AdapterRegistry, name: &str, body: Value, merge: bool) -> Result<()> {
    check_name("profile", name)?;
    edit(path, adapters, |raw| {
        let mut body = body;
        if merge
            && let (Some(old), Some(new)) = (
                config::get_path(raw, &format!("profiles.{name}")).and_then(Value::as_object).cloned(),
                body.as_object_mut(),
            )
        {
            for (k, v) in old {
                new.entry(k).or_insert(v);
            }
        }
        if let Some(obj) = body.as_object_mut() {
            obj.retain(|_, v| !v.is_null());
        }
        // `set_path` splits on dots, so a dotted profile name is inserted by hand.
        if !raw.is_object() {
            *raw = json!({});
        }
        let profiles = raw.as_object_mut().expect("an object").entry("profiles").or_insert(json!({}));
        if !profiles.is_object() {
            *profiles = json!({});
        }
        profiles.as_object_mut().expect("an object").insert(name.to_string(), body);
        Ok(())
    })
}

fn remove_named(raw: &mut Value, section: &str, name: &str) -> bool {
    raw.get_mut(section).and_then(Value::as_object_mut).map(|m| m.remove(name).is_some()).unwrap_or(false)
}

pub fn profile_remove(path: &Target, adapters: &dyn AdapterRegistry, name: &str) -> Result<()> {
    edit(path, adapters, |raw| {
        if remove_named(raw, "profiles", name) {
            Ok(())
        } else {
            Err(HufuError::usage(format!("{} has no profile `{name}`", path.display())))
        }
    })
}

pub fn pool_set(
    path: &Target,
    adapters: &dyn AdapterRegistry,
    name: &str,
    members: &[String],
    strategy: Option<&str>,
    description: Option<&str>,
) -> Result<()> {
    check_name("pool", name)?;
    edit(path, adapters, |raw| {
        let mut body = json!({"members": members});
        if let Some(s) = strategy {
            body["strategy"] = json!(s);
        }
        if let Some(d) = description {
            body["description"] = json!(d);
        }
        if !raw.is_object() {
            *raw = json!({});
        }
        let pools = raw.as_object_mut().expect("an object").entry("pools").or_insert(json!({}));
        if !pools.is_object() {
            *pools = json!({});
        }
        pools.as_object_mut().expect("an object").insert(name.to_string(), body);
        Ok(())
    })
}

pub fn pool_remove(path: &Target, adapters: &dyn AdapterRegistry, name: &str) -> Result<()> {
    edit(path, adapters, |raw| {
        if remove_named(raw, "pools", name) {
            Ok(())
        } else {
            Err(HufuError::usage(format!("{} has no pool `{name}`", path.display())))
        }
    })
}

pub fn config_set(path: &Target, adapters: &dyn AdapterRegistry, key: &str, value: Value) -> Result<()> {
    edit(path, adapters, |raw| config::set_path(raw, key, value))
}

pub fn config_unset(path: &Target, adapters: &dyn AdapterRegistry, key: &str) -> Result<()> {
    edit(path, adapters, |raw| {
        if config::remove_path(raw, key) {
            Ok(())
        } else {
            Err(HufuError::usage(format!("{} does not set `{key}`", path.display())))
        }
    })
}

/// The merged configuration as a JSON value, or one key of it.
pub fn config_get(config: &Config, key: Option<&str>) -> Result<Value> {
    let all = serde_json::to_value(config).map_err(|e| HufuError::internal(e.to_string()))?;
    match key {
        None => Ok(all),
        Some(k) => {
            config::get_path(&all, k).cloned().ok_or_else(|| HufuError::usage(format!("no configuration key `{k}`")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests_support::kinds;

    #[test]
    fn profiles_and_pools_are_edited_and_validated() {
        let dir = std::env::temp_dir().join(format!("hufu-ops-{}", hufu_contract::time::new_id("t")));
        let path = Target { path: dir.join("config.yaml"), base: None };
        let reg = kinds();
        profile_set(
            &path,
            reg,
            "codex-work",
            json!({"adapter": "codex-cli", "account": "work", "home": "~/.codex-work"}),
            false,
        )
        .unwrap();
        profile_set(
            &path,
            reg,
            "codex-home",
            json!({"adapter": "codex-cli", "account": "home", "home": "~/.codex-home"}),
            false,
        )
        .unwrap();
        profile_set(&path, reg, "codex-work", json!({"effort": "high", "account": null}), true).unwrap();
        pool_set(&path, reg, "codex-any", &["codex-work".into(), "codex-home".into()], Some("round-robin"), None)
            .unwrap();
        config_set(&path, reg, "roles.advisor", json!("codex-work")).unwrap();
        config_set(&path, reg, "roles.executors", json!(["codex-any"])).unwrap();
        let raw = config::read_raw(&path.path).unwrap();
        assert_eq!(config::get_path(&raw, "profiles.codex-work.effort"), Some(&json!("high")));
        assert_eq!(
            config::get_path(&raw, "profiles.codex-work.adapter"),
            Some(&json!("codex-cli")),
            "a merge keeps what was there"
        );
        assert_eq!(config::get_path(&raw, "profiles.codex-work.account"), None, "null removes a field");
        // Invalid edits are refused and leave the file as it was.
        assert!(pool_set(&path, reg, "bad", &["ghost".into()], None, None).is_err());
        assert!(
            profile_remove(&path, reg, "codex-home").unwrap_err().message.contains("pools.codex-any"),
            "a profile a pool still uses cannot be removed"
        );
        assert!(config_set(&path, reg, "limits.max_concurrent_jobs", json!(0)).is_err());
        assert!(profile_set(&path, reg, "bad name", json!({"adapter": "codex-cli"}), false).is_err());
        pool_remove(&path, reg, "codex-any").unwrap_err();
        config_unset(&path, reg, "roles.executors").unwrap();
        pool_remove(&path, reg, "codex-any").unwrap();
        profile_remove(&path, reg, "codex-home").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
