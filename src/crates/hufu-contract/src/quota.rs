//! What an agent says about the usage limits of the account behind a profile.

use serde::{Deserialize, Serialize};

use crate::time::{now_ms, parse_rfc3339};

/// One limit of an account: so much per five hours, per week, per model group.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    /// The agent's name for it, such as `5h`, `weekly` or a bucket id.
    pub name: String,
    /// The models it covers, for accounts that count model groups apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 0 to 100. `None`: the agent does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    /// When it starts again (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
}

impl QuotaWindow {
    /// Nothing is left of it now. One whose reset has passed counts as fresh.
    pub fn used_up(&self) -> bool {
        let reset = self.resets_at.as_deref().and_then(parse_rfc3339).is_some_and(|at| at <= now_ms());
        !reset && self.used_percent.is_some_and(|p| p >= 100.0)
    }
}

/// The usage limits of one account, as the agent reports them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    /// The account serves nothing until `resets_at`.
    #[serde(default)]
    pub exhausted: bool,
    /// When an exhausted account serves again, if the agent says (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// What the figures come from, for example `` `agy usage --json` ``.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl Quota {
    /// Works out from the windows whether the account is exhausted. Windows without a group limit
    /// everything, so one that is used up is enough. Model groups are counted apart, so the
    /// account still serves while one of them is left.
    pub fn judged(mut self) -> Quota {
        let mut until: Vec<Option<String>> = Vec::new();
        for w in self.windows.iter().filter(|w| w.group.is_none() && w.used_up()) {
            until.push(w.resets_at.clone());
        }
        let mut groups: Vec<&str> = self.windows.iter().filter_map(|w| w.group.as_deref()).collect();
        groups.sort_unstable();
        groups.dedup();
        // When each group serves again: at the last reset of what is used up in it.
        let ends: Vec<Option<Option<String>>> = groups
            .iter()
            .map(|g| {
                let used = self.windows.iter().filter(|w| w.group.as_deref() == Some(g) && w.used_up());
                last(used.map(|w| w.resets_at.clone()).collect())
            })
            .collect();
        if !ends.is_empty() && ends.iter().all(Option::is_some) {
            // The first group that comes back is enough.
            let first = ends.into_iter().flatten().flatten().min_by_key(|t| parse_rfc3339(t));
            until.push(first);
        }
        if let Some(end) = last(until) {
            self.exhausted = true;
            self.resets_at = end;
        }
        self
    }

    /// Takes over what `newer` says, window by window: some reports carry one window at a time.
    pub fn merge(&mut self, newer: &Quota) {
        for w in &newer.windows {
            match self.windows.iter_mut().find(|k| k.name == w.name && k.group == w.group) {
                Some(known) => *known = w.clone(),
                None => self.windows.push(w.clone()),
            }
        }
        if newer.plan.is_some() {
            self.plan = newer.plan.clone();
        }
        self.exhausted = newer.exhausted;
        self.resets_at = newer.resets_at.clone();
        self.from = newer.from.clone();
        self.notes = newer.notes.clone();
    }
}

/// The latest of some reset times: `None` when there are none, `Some(None)` when one is unknown.
fn last(times: Vec<Option<String>>) -> Option<Option<String>> {
    if times.is_empty() {
        return None;
    }
    let known: Option<Vec<String>> = times.into_iter().collect();
    Some(known.and_then(|all| all.into_iter().max_by_key(|t| parse_rfc3339(t))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::rfc3339;

    fn window(group: Option<&str>, used: f64, in_minutes: i64) -> QuotaWindow {
        let at = (now_ms() as i64 + in_minutes * 60_000) as u64;
        QuotaWindow {
            name: format!("w{used}-{in_minutes}"),
            group: group.map(str::to_string),
            used_percent: Some(used),
            resets_at: Some(rfc3339(at)),
        }
    }

    #[test]
    fn an_account_is_exhausted_until_its_last_used_up_window_resets() {
        let q = Quota { windows: vec![window(None, 100.0, 60), window(None, 40.0, 900)], ..Quota::default() }.judged();
        assert!(q.exhausted);
        assert_eq!(q.resets_at, q.windows[0].resets_at);
        let both = Quota { windows: vec![window(None, 100.0, 60), window(None, 100.0, 900)], ..Quota::default() };
        assert_eq!(both.clone().judged().resets_at, both.windows[1].resets_at);
        // A reset that has passed frees the window.
        let past = Quota { windows: vec![window(None, 100.0, -5)], ..Quota::default() }.judged();
        assert!(!past.exhausted);
    }

    #[test]
    fn model_groups_are_counted_apart() {
        let one =
            Quota { windows: vec![window(Some("a"), 100.0, 60), window(Some("b"), 10.0, 60)], ..Quota::default() };
        assert!(!one.judged().exhausted);
        let all =
            Quota { windows: vec![window(Some("a"), 100.0, 90), window(Some("b"), 100.0, 30)], ..Quota::default() };
        let judged = all.clone().judged();
        assert!(judged.exhausted);
        assert_eq!(judged.resets_at, all.windows[1].resets_at);
    }

    #[test]
    fn a_partial_report_updates_only_its_window() {
        let mut q = Quota { plan: Some("pro".into()), windows: vec![window(None, 10.0, 60)], ..Quota::default() };
        let mut again = window(None, 90.0, 60);
        again.name = q.windows[0].name.clone();
        q.merge(&Quota { windows: vec![again.clone(), window(None, 5.0, 900)], ..Quota::default() });
        assert_eq!((q.windows.len(), q.windows[0].used_percent, q.plan.as_deref()), (2, Some(90.0), Some("pro")));
    }
}
