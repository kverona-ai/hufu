//! What Hufu knows about the usage limits of each profile's account.
//!
//! `run/quota/<profile>.json` holds the last report: from `hufu usage`, from an agent that reports
//! its limits while it works, or from a job that ended because the account was limited. A pool tries
//! a member whose account is used up last, until the limit resets; it is never left out, because a
//! report can be wrong and a last choice is better than none. A submission only reads the file: it
//! asks no agent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hufu_contract::time::{now_ms, now_rfc3339, parse_rfc3339, rfc3339};
use hufu_contract::{AdapterRegistry, FORMAT_VERSION, Profile, Quota};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Home, Loaded};
use crate::error::{HufuError, Result};
use crate::store;

/// How long a limit without a known end counts: most short limits are over by then.
const UNKNOWN_RESET_MS: u64 = 15 * 60 * 1000;

/// How long a report is kept after nothing was heard about the account.
pub const KEEP_MS: u64 = 30 * 24 * 3600 * 1000;

/// How long a job that was limited waits for the agent to say when the limit ends. The next member
/// of a pool, or the caller, waits as long.
const ASK_LIMIT: Duration = Duration::from_secs(15);

/// The last report on one profile's account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub v: u32,
    pub profile: String,
    pub adapter: String,
    /// The profile's `home` and `account`: with others, the profile means another account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub at: String,
    pub quota: Quota,
}

impl Known {
    /// When the account serves again, while it is used up. `None`: it is not, as far as is known.
    pub fn used_up_until(&self) -> Option<String> {
        if !self.quota.exhausted {
            return None;
        }
        let end = match self.quota.resets_at.as_deref().and_then(parse_rfc3339) {
            Some(at) => at,
            None => parse_rfc3339(&self.at)? + UNKNOWN_RESET_MS,
        };
        (end > now_ms()).then(|| rfc3339(end))
    }
}

pub fn dir(home: &Home) -> PathBuf {
    home.run().join("quota")
}

fn file(home: &Home, profile: &str) -> PathBuf {
    dir(home).join(format!("{profile}.json"))
}

/// The last report on the account this profile uses today.
pub fn known(home: &Home, profile: &Profile) -> Option<Known> {
    let k: Known = store::read_json(&file(home, &profile.name)).ok()?;
    (k.adapter == profile.adapter && k.home == profile.home && k.account == profile.account).then_some(k)
}

/// Writes a report down. It is a help for later submissions, so a failure is not an error.
pub fn remember(home: &Home, profile: &Profile, quota: Quota) -> Known {
    let known = Known {
        v: FORMAT_VERSION,
        profile: profile.name.clone(),
        adapter: profile.adapter.clone(),
        home: profile.home.clone(),
        account: profile.account.clone(),
        at: now_rfc3339(),
        quota,
    };
    let _ = std::fs::create_dir_all(dir(home));
    let _ = store::write_json(&file(home, &profile.name), &known);
    known
}

/// Takes over what an agent reported while it worked: some report one limit at a time.
pub fn update(home: &Home, profile: &Profile, news: &Quota) {
    let mut quota = known(home, profile).map(|k| k.quota).unwrap_or_default();
    quota.merge(news);
    remember(home, profile, quota);
}

/// After a job ended because the account was limited: asks the agent for its limits when it can
/// say, else notes the limit without an end. `stop`: the job is being cancelled.
pub fn limited(
    home: &Home,
    adapters: &dyn AdapterRegistry,
    profile: &Profile,
    env: &BTreeMap<String, String>,
    cwd: &Path,
    stop: &dyn Fn() -> bool,
) {
    let began = Instant::now();
    let stop = || stop() || began.elapsed() >= ASK_LIMIT;
    let asked = adapters
        .get(&profile.adapter)
        .filter(|a| a.capabilities(profile).reports_quota)
        .and_then(|a| a.quota(profile, env, cwd, &stop).ok());
    let mut quota = match asked {
        Some(q) => q,
        // It may have said how much is left just now, while it worked.
        None => match known(home, profile) {
            Some(k) if k.used_up_until().is_some() => return,
            // What it says about an earlier limit is over, its reset time as well.
            Some(k) => Quota { exhausted: false, resets_at: None, ..k.quota },
            None => Quota::default(),
        },
    };
    if !quota.exhausted {
        // Used up for the model of this job, though another group of models has some left; or the
        // agent sees nothing used up, and the limit was a short one.
        let first = quota.windows.iter().filter(|w| w.used_up()).filter_map(|w| w.resets_at.clone());
        quota.resets_at = first.min_by_key(|t| parse_rfc3339(t));
        quota.exhausted = true;
        quota.notes = vec!["a job ended because the agent said the account is limited".into()];
    }
    remember(home, profile, quota);
}

/// After a job the account served: an older note that it is used up no longer holds.
pub fn served(home: &Home, profile: &Profile, since_ms: u64) {
    if let Some(k) = known(home, profile)
        && k.quota.exhausted
        && parse_rfc3339(&k.at).is_none_or(|at| at < since_ms)
    {
        let mut quota = k.quota;
        quota.exhausted = false;
        quota.resets_at = None;
        remember(home, profile, quota);
    }
}

/// Splits the members of a pool into those to try first and those whose account is used up, and says
/// which those are.
pub fn split_used_up(home: &Home, members: Vec<Profile>, warnings: &mut Vec<String>) -> (Vec<Profile>, Vec<Profile>) {
    let mut first = Vec::new();
    let mut last = Vec::new();
    for p in members {
        match known(home, &p).and_then(|k| k.used_up_until()) {
            Some(until) => last.push((p, until)),
            None => first.push(p),
        }
    }
    if !first.is_empty() {
        for (p, until) in &last {
            warnings.push(format!(
                "the usage limit of profile `{}` is used up until about {until}, so it is tried last; `hufu usage {}` asks again",
                p.name, p.name
            ));
        }
    }
    (first, last.into_iter().map(|(p, _)| p).collect())
}

/// Files of profiles that are gone, and reports nobody has renewed for long. For the cleanup.
pub fn stale(home: &Home, config: &Config, now: u64) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir(home)).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(profile) = name.strip_suffix(".json").filter(|n| !n.starts_with('.')) else {
            continue;
        };
        let at = store::read_json::<Known>(&path).ok().and_then(|k| parse_rfc3339(&k.at));
        if !config.profiles.contains_key(profile) || at.is_none_or(|at| now.saturating_sub(at) > KEEP_MS) {
            out.push(path);
        }
    }
    out
}

/// What `hufu usage` shows for one profile.
#[derive(Clone, Debug, Serialize)]
pub struct UsageView {
    pub profile: String,
    pub adapter: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// `agent`: asked just now. `last`: the last report Hufu got, at `at`. `none`: nothing is known.
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<Quota>,
    /// Set while the account is used up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_up_until: Option<String>,
    /// Why the agent was not asked, or what it said instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Asks the agents behind these profiles for their usage limits; without names, every configured
/// profile that can say and is installed, and every one something is known about. Runs only the
/// agents' own usage commands, never a prompt.
pub fn usage(
    home: &Home,
    loaded: &Loaded,
    adapters: &dyn AdapterRegistry,
    names: &[String],
    cwd: &Path,
) -> Result<Vec<UsageView>> {
    let config = &loaded.config;
    let mut wanted: Vec<Profile> = Vec::new();
    let mut add = |p: &Profile| {
        let p = crate::submit::current(adapters, p).0;
        if !wanted.iter().any(|w| w.name == p.name) {
            wanted.push(p);
        }
    };
    for name in names {
        if let Some(pool) = config.pools.get(name) {
            pool.members.iter().filter_map(|m| config.profiles.get(m)).for_each(&mut add);
        } else if let Some(p) = config.profiles.get(name) {
            add(p);
        } else {
            return Err(HufuError::usage(format!("no profile or pool `{name}`; `hufu agents` lists them")));
        }
    }
    if names.is_empty() {
        let own = |p: &Profile| !loaded.builtin.contains(&p.name);
        for p in config.profiles.values() {
            // A preset is another name for an account a configured profile already stands for.
            let doubled =
                !own(p) && config.profiles.values().any(|o| own(o) && o.adapter == p.adapter && o.home.is_none());
            let asks =
                || adapters.get(&p.adapter).is_some_and(|a| a.capabilities(p).reports_quota && a.probe(p).installed);
            if known(home, p).is_some() || (!doubled && asks()) {
                add(p);
            }
        }
    }
    // Each answer takes an agent start, some also a request to its service.
    Ok(std::thread::scope(|scope| {
        let views: Vec<_> = wanted.iter().map(|p| scope.spawn(|| view(home, adapters, p, cwd))).collect();
        views.into_iter().filter_map(|v| v.join().ok()).collect()
    }))
}

fn view(home: &Home, adapters: &dyn AdapterRegistry, profile: &Profile, cwd: &Path) -> UsageView {
    let asked = match adapters.get(&profile.adapter) {
        Some(a) if a.capabilities(profile).reports_quota => {
            a.quota(profile, &crate::submit::env_for(adapters, profile), cwd, &|| false).map_err(|e| e.0)
        }
        Some(_) => Err(format!(
            "adapter `{}` has no command that says how much is left; Hufu learns it from jobs, where the agent reports it",
            profile.adapter
        )),
        None => Err(format!("unknown adapter `{}`", profile.adapter)),
    };
    let (source, known, detail) = match asked {
        Ok(q) => ("agent", Some(remember(home, profile, q)), None),
        Err(e) => match known(home, profile) {
            Some(k) => ("last", Some(k), Some(e)),
            None => ("none", None, Some(e)),
        },
    };
    UsageView {
        profile: profile.name.clone(),
        adapter: profile.adapter.clone(),
        account: profile.account.clone(),
        source,
        at: known.as_ref().map(|k| k.at.clone()),
        used_up_until: known.as_ref().and_then(Known::used_up_until),
        quota: known.map(|k| k.quota),
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str) -> Profile {
        Profile { name: name.into(), adapter: "codex-cli".into(), ..Profile::default() }
    }

    fn used_up(resets_in_ms: Option<i64>) -> Quota {
        let at = |ms: i64| rfc3339((now_ms() as i64 + ms) as u64);
        Quota { exhausted: true, resets_at: resets_in_ms.map(at), ..Quota::default() }
    }

    #[test]
    fn a_used_up_account_is_tried_last_until_its_reset() {
        let home = Home::at(std::env::temp_dir().join(format!("hufu-quota-{}", hufu_contract::time::new_id("t"))));
        let all = || vec![profile("a"), profile("b"), profile("c")];
        let order = |warnings: &mut Vec<String>| -> Vec<String> {
            let (first, last) = split_used_up(&home, all(), warnings);
            first.into_iter().chain(last).map(|p| p.name).collect()
        };
        remember(&home, &profile("a"), used_up(Some(3_600_000)));
        // Nothing is known about the end: it counts for a while.
        remember(&home, &profile("b"), used_up(None));
        let mut warnings = Vec::new();
        assert_eq!(order(&mut warnings), ["c", "a", "b"]);
        assert_eq!(warnings.len(), 2);
        // The limit was reset, or a job of the account succeeded since.
        remember(&home, &profile("a"), used_up(Some(-1000)));
        served(&home, &profile("b"), now_ms() + 1000);
        assert_eq!(order(&mut Vec::new()), ["a", "b", "c"]);
        // Limited again after a reset, by an agent that cannot say more: the old reset time is over.
        struct NoAdapters;
        impl AdapterRegistry for NoAdapters {
            fn get(&self, _: &str) -> Option<&dyn hufu_contract::Adapter> {
                None
            }
            fn kinds(&self) -> Vec<&'static str> {
                Vec::new()
            }
        }
        limited(&home, &NoAdapters, &profile("a"), &BTreeMap::new(), Path::new("."), &|| false);
        assert_eq!(order(&mut Vec::new()), ["b", "c", "a"]);
        // The profile stands for another account now.
        remember(&home, &profile("a"), used_up(Some(3_600_000)));
        let moved = Profile { home: Some("/elsewhere".into()), ..profile("a") };
        assert!(known(&home, &moved).is_none() && known(&home, &profile("a")).is_some());
        let _ = std::fs::remove_dir_all(&home.root);
    }
}
