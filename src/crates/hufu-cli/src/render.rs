//! Plain-text rendering for people. Machines use `--json`.

use hufu_contract::time::fmt_duration;
use hufu_contract::{Effort, effort_list, tier_list};
use hufu_core::approval::OpenAsk;
use hufu_core::doctor::{DoctorReport, SelfTest};
use hufu_core::error::exit;
use hufu_core::mission::Mission;
use hufu_core::ops::{AgentView, ModelsView};
use hufu_core::prune::{PruneReport, human_bytes};
use hufu_core::quota::UsageView;
use hufu_core::store::{JobResult, JobState, State, Verdict};
use serde_json::Value;

/// Prints rows as aligned columns.
pub fn table(headers: &[&str], rows: &[Vec<String>]) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let line = |cells: Vec<String>| {
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                out.push_str(cell);
            } else {
                out.push_str(&format!("{cell:<width$}  ", width = widths[i]));
            }
        }
        println!("{}", out.trim_end());
    };
    line(headers.iter().map(|h| h.to_string()).collect());
    for row in rows {
        line(row.clone());
    }
}

pub fn clip(text: &str, max: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        format!("{}…", one.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        one
    }
}

/// The process exit code that reports how a job ended.
pub fn exit_code(state: State, verdict: Verdict, reason: Option<&str>) -> i32 {
    match state {
        State::Succeeded if verdict == Verdict::Rejected => exit::JOB_REJECTED,
        State::Succeeded => exit::OK,
        State::Failed if matches!(reason, Some("auth_required" | "agent_unavailable")) => exit::AGENT_UNAVAILABLE,
        State::Failed => exit::JOB_FAILED,
        State::Cancelled => exit::JOB_CANCELLED,
        State::TimedOut => exit::JOB_TIMED_OUT,
        State::Lost => exit::JOB_LOST,
        State::Queued | State::Starting | State::Running => exit::WAIT_TIMED_OUT,
    }
}

pub fn job_row(j: &JobState) -> Vec<String> {
    let state = match (&j.queue, j.state) {
        (Some(q), State::Queued) => format!("queued ({q})"),
        _ => j.state.as_str().to_string(),
    };
    let what = match (&j.last_activity, j.state.is_terminal(), &j.reason) {
        (_, true, Some(reason)) => format!("{} [{reason}]", j.title),
        (Some(activity), false, _) => format!("{} · {}", clip(&j.title, 40), activity),
        _ => j.title.clone(),
    };
    let agent = if j.agent == j.profile { j.agent.clone() } else { format!("{}→{}", j.agent, j.profile) };
    vec![
        j.id.clone(),
        state,
        if j.verdict == Verdict::Unchecked { "-".into() } else { j.verdict.as_str().into() },
        agent,
        fmt_duration(j.elapsed_s()),
        clip(&what, 90),
    ]
}

pub fn jobs(list: &[JobState]) {
    if list.is_empty() {
        println!("no jobs");
        return;
    }
    let rows: Vec<Vec<String>> = list.iter().map(job_row).collect();
    table(&["JOB", "STATE", "VERDICT", "AGENT", "TIME", "TITLE"], &rows);
}

pub fn job(j: &JobState) {
    println!("{}  {}  {}", j.id, j.state.as_str(), j.title);
    println!(
        "  agent       {} (profile {}, adapter {}{})",
        j.agent,
        j.profile,
        j.adapter,
        j.agent_version.as_ref().map(|v| format!(", {v}")).unwrap_or_default()
    );
    println!("  permission  {}", j.permission);
    println!("  workspace   {}", j.workspace.as_ref().map(|w| w.path.clone()).unwrap_or_else(|| j.cwd.clone()));
    if let Some(branch) = j.workspace.as_ref().and_then(|w| w.branch.as_ref()) {
        println!("  branch      {branch}");
    }
    println!("  elapsed     {}", fmt_duration(j.elapsed_s()));
    if j.verdict != Verdict::Unchecked {
        println!("  verdict     {}", j.verdict.as_str());
    }
    if let Some(reason) = &j.reason {
        println!("  reason      {reason}");
    }
    if let Some(detail) = &j.detail {
        println!("  detail      {detail}");
    }
    if let Some(activity) = &j.last_activity {
        println!("  last        {activity}");
    }
    if let Some(mission) = &j.mission {
        println!("  mission     {mission}");
    }
}

/// The action a question is about.
pub fn what(ask: &OpenAsk) -> String {
    let q = &ask.question;
    if q.detail.is_empty() || q.detail == q.tool { q.tool.clone() } else { format!("{} ({})", q.detail, q.tool) }
}

/// A question a job waits with, and how to answer it.
pub fn ask(job: &str, ask: &OpenAsk) {
    println!("\n{job} waits for your answer until {}:", ask.expires_at);
    println!("  {}: {}", ask.question.kind, what(ask));
    if !ask.question.why.is_empty() {
        println!("  {}", ask.question.why);
    }
    println!("allow it once: hufu approve {job}     refuse it: hufu approve {job} --deny [--reason \"...\"]");
}

pub fn usage(list: &[UsageView]) {
    if list.is_empty() {
        println!("no installed agent reports its usage limits; name a profile to see what Hufu knows about it");
        return;
    }
    let mut rows = Vec::new();
    for u in list {
        let status = match (&u.used_up_until, u.source) {
            (Some(until), _) => format!("used up until {until}"),
            (None, "none") => "unknown".to_string(),
            (None, "last") => format!("as of {}", u.at.as_deref().unwrap_or("-")),
            _ => "ok".to_string(),
        };
        let account = u.account.clone().unwrap_or_else(|| "-".into());
        let windows = u.quota.as_ref().map(|q| q.windows.as_slice()).unwrap_or_default();
        if windows.is_empty() {
            rows.push(vec![u.profile.clone(), account, "-".into(), "-".into(), "-".into(), status]);
            continue;
        }
        for (i, w) in windows.iter().enumerate() {
            let name = match &w.group {
                Some(group) => format!("{group} {}", w.name),
                None => w.name.clone(),
            };
            let first = i == 0;
            rows.push(vec![
                if first { u.profile.clone() } else { String::new() },
                if first { account.clone() } else { String::new() },
                name,
                w.used_percent.map(|p| format!("{p:.0}%")).unwrap_or_else(|| "-".into()),
                w.resets_at.clone().unwrap_or_else(|| "-".into()),
                if first { status.clone() } else { String::new() },
            ]);
        }
    }
    table(&["PROFILE", "ACCOUNT", "LIMIT", "USED", "RESETS", "STATUS"], &rows);
    for u in list {
        let notes = u.quota.iter().flat_map(|q| q.notes.iter()).chain(u.detail.iter());
        for note in notes {
            println!("{}: {note}", u.profile);
        }
    }
}

pub fn result(r: &JobResult, max_chars: Option<usize>) {
    let verdict =
        if r.verdict == Verdict::Unchecked { String::new() } else { format!("  verdict: {}", r.verdict.as_str()) };
    println!("{}  {}{}  {}", r.job, r.state.as_str(), verdict, r.title);
    let mut facts = vec![format!(
        "agent {} ({}{})",
        r.agent.profile,
        r.agent.adapter,
        r.agent.version.as_ref().map(|v| format!(", {v}")).unwrap_or_default()
    )];
    if let Some(account) = &r.agent.account {
        facts.push(format!("account {account}"));
    }
    if let Some(model) = &r.agent.model {
        facts.push(format!("model {model}"));
    }
    if r.agent.effort != Effort::Default {
        facts.push(format!("effort {}", r.agent.effort));
    }
    if let Some(tier) = r.agent.permission {
        facts.push(format!("permission {tier}"));
    }
    facts.push(fmt_duration(r.timing.duration_s));
    if let Some(u) = &r.usage {
        facts.push(format!("{} tokens", u.tokens()));
        if let Some(cost) = u.cost_usd {
            facts.push(format!("${cost:.4}"));
        }
    }
    if r.attempts > 1 {
        facts.push(format!("{} attempts", r.attempts));
    }
    println!("  {}", facts.join(" · "));
    if let Some(reason) = &r.reason {
        println!("  reason: {reason}{}", r.detail.as_ref().map(|d| format!("\n  {d}")).unwrap_or_default());
    }
    for warning in &r.warnings {
        println!("  warning: {warning}");
    }
    if let Some(message) = &r.final_message {
        println!("\n--- final message ---");
        // A long message keeps its start and its end, where agents put their conclusion.
        match max_chars.and_then(|max| hufu_core::runner::clip_middle(message, max)) {
            Some(short) => {
                println!("{}", short.trim_end());
                println!("… (clipped from {} characters; use --full)", message.chars().count());
            }
            None => println!("{}", message.trim_end()),
        }
    }
    if !r.changes.files.is_empty() {
        println!("\n--- changed files ({}) ---", r.changes.files.len());
        for f in &r.changes.files {
            println!("{f}");
        }
        if let (Some(branch), Some(worktree)) = (&r.changes.branch, &r.changes.worktree) {
            println!("on branch {branch}, in {worktree}");
        }
    }
    if !r.denied_actions.is_empty() {
        println!("\n--- skipped for lack of permission ---");
        for d in &r.denied_actions {
            println!("{} {} {}", d.kind, d.tool, d.detail);
        }
    }
    if !r.tool_failures.is_empty() {
        println!("\n--- MCP tools that failed for the agent ---");
        for f in &r.tool_failures {
            let times = if f.count > 1 { format!(" ({} times)", f.count) } else { String::new() };
            println!("{}{times}: {}", f.tool, f.error);
        }
    }
    if !r.tally.is_empty() {
        println!("\n--- tally ---");
        for t in &r.tally {
            println!(
                "{} {} {}{}",
                if t.passed { "pass" } else { "FAIL" },
                t.check,
                t.description,
                if t.detail.is_empty() { String::new() } else { format!("\n     {}", t.detail) }
            );
        }
    }
    if let Some(session) = r.session.as_ref().filter(|s| s.resumable) {
        println!("\nfollow up with: hufu resume {} \"...\"   (session {})", r.job, session.id);
    }
}

pub fn agents(list: &[AgentView], probed: bool) {
    let mut rows = Vec::new();
    let mut limited = Vec::new();
    for a in list {
        let caps = a.capabilities.as_ref();
        let mut row = vec![
            a.name.clone(),
            match a.kind {
                "pool" => format!("pool of {}", a.members.join(", ")),
                _ => a.adapter.clone().unwrap_or_default(),
            },
            a.account.clone().or(a.model.clone()).unwrap_or_else(|| "-".into()),
            caps.map(|c| tier_list(&c.permission_tiers)).unwrap_or_else(|| "-".into()),
            caps.map(|c| if c.checked_at_runtime { "per session".to_string() } else { effort_list(&c.efforts) })
                .unwrap_or_else(|| "-".into()),
            if a.roles.is_empty() {
                if a.builtin { "(preset)".to_string() } else { "-".into() }
            } else {
                a.roles.join(",")
            },
        ];
        if probed {
            row.push(match &a.probe {
                Some(p) if !p.installed => "not installed".into(),
                Some(p) => match p.authenticated {
                    Some(true) => "ready".into(),
                    Some(false) => "not logged in".into(),
                    None => "installed".into(),
                },
                None => "-".into(),
            });
        }
        rows.push(row);
        if let Some(until) = &a.used_up_until {
            limited.push(format!("{}: the usage limit is used up until about {until}", a.name));
        }
    }
    let mut headers = vec!["NAME", "ADAPTER", "ACCOUNT/MODEL", "TIERS", "EFFORT", "ROLES"];
    if probed {
        headers.push("STATUS");
    }
    table(&headers, &rows);
    for line in limited {
        println!("{line}");
    }
}

pub fn models(v: &ModelsView) {
    let source = match v.list.source.as_str() {
        "agent" => "asked the agent",
        "config" => "read the agent's configuration",
        "documentation" => "Hufu's copy of the agent's documentation",
        other => other,
    };
    println!("{} ({}): {source}, {}", v.profile, v.adapter, v.list.from);
    let rows: Vec<Vec<String>> = v
        .list
        .models
        .iter()
        .map(|m| {
            vec![
                format!("{}{}", m.id, if m.default { " *" } else { "" }),
                m.name.clone().or(m.description.clone()).unwrap_or_else(|| "-".into()),
                if m.efforts.is_empty() { "-".into() } else { m.efforts.join(", ") },
                m.default_effort.clone().unwrap_or_else(|| "-".into()),
            ]
        })
        .collect();
    table(&["MODEL", "ABOUT", "AGENT EFFORTS", "DEFAULT EFFORT"], &rows);
    if v.list.models.iter().any(|m| m.default) {
        println!("* the model the agent uses when none is named");
    }
    if !v.list.efforts.is_empty() {
        println!("agent efforts for every model: {}", v.list.efforts.join(", "));
    }
    if let Some(model) = &v.profile_model {
        println!("profile model: {model}");
    }
    let native = if v.native_effort { ", or native:<agent value>" } else { "" };
    println!("hufu effort for this profile: {}{native}", effort_list(&v.hufu_efforts));
    for note in &v.list.notes {
        println!("note: {note}");
    }
}

pub fn doctor(r: &DoctorReport) {
    println!("hufu {}  ({})", r.version, r.exe);
    println!("home     {}", r.home);
    println!(
        "config   {}",
        if r.config_files.is_empty() {
            "none yet (built-in presets only)".to_string()
        } else {
            r.config_files.join(", ")
        }
    );
    println!(
        "daemon   {}",
        r.daemon
            .as_ref()
            .map(|d| format!("running (pid {})", d.pid))
            .unwrap_or_else(|| "not running (optional)".into())
    );
    println!("jobs     {} running, {} queued", r.running_jobs, r.queued_jobs);
    println!("advisor  {}", r.advisor.clone().unwrap_or_else(|| "not set".into()));
    println!("executors  {}", if r.executors.is_empty() { "not set".to_string() } else { r.executors.join(", ") });
    println!("computer use  {}", r.computer_use.detail);
    println!("MCP hosts found  {}", if r.hosts.is_empty() { "none".to_string() } else { r.hosts.join(", ") });
    println!();
    let rows: Vec<Vec<String>> = r
        .profiles
        .iter()
        .map(|p| {
            vec![
                p.name.clone(),
                p.adapter.clone(),
                p.account.clone().unwrap_or_else(|| "-".into()),
                if p.installed {
                    p.version.clone().unwrap_or_else(|| "installed".into())
                } else {
                    "not installed".into()
                },
                match (p.installed, p.authenticated) {
                    (false, _) => "-".into(),
                    (_, Some(true)) => "yes".into(),
                    (_, Some(false)) => "NO".into(),
                    (_, None) => "unknown".into(),
                },
                clip(p.detail.as_deref().unwrap_or(""), 70),
            ]
        })
        .collect();
    table(&["PROFILE", "ADAPTER", "ACCOUNT", "VERSION", "LOGIN", "NOTE"], &rows);
    if !r.problems.is_empty() {
        println!("\nconfiguration problems:");
        for p in &r.problems {
            println!("  - {p}");
        }
    }
    if !r.hints.is_empty() {
        println!("\nnext steps:");
        for h in &r.hints {
            println!("  - {h}");
        }
    }
}

pub fn self_test(tests: &[SelfTest]) {
    println!("\nself-test (built-in fake agents, no network):");
    for t in tests {
        println!("  {} {} — {}", if t.ok { "ok  " } else { "FAIL" }, t.name, t.detail);
    }
}

pub fn mission(m: &Mission) {
    println!("{}  {}  {}", m.id, m.state.as_str(), m.title);
    println!("  advisor    {}", m.advisor);
    println!("  executors  {}", m.executors.join(", "));
    println!("  workspace  {}", m.workdir);
    if let Some(branch) = &m.branch {
        println!("  branch     {branch}");
    }
    if let Some(reason) = &m.reason {
        println!("  reason     {reason}");
    }
    if let Some(detail) = &m.detail {
        println!("  detail     {detail}");
    }
    if let Some(summary) = &m.summary {
        println!("  plan       {summary}");
    }
    if !m.tasks.is_empty() {
        println!();
        let rows: Vec<Vec<String>> = m
            .tasks
            .iter()
            .map(|t| {
                vec![
                    t.id.clone(),
                    t.state.as_str().into(),
                    t.agent.clone(),
                    t.rounds.to_string(),
                    t.jobs.last().cloned().unwrap_or_else(|| "-".into()),
                    clip(&t.title, 60),
                ]
            })
            .collect();
        table(&["TASK", "STATE", "AGENT", "ROUNDS", "LAST JOB", "TITLE"], &rows);
    }
}

/// What a mission whose advisor is `caller` waits for.
pub fn mission_needs(id: &str, needs: &[Value]) {
    for need in needs {
        println!();
        match need["kind"].as_str() {
            Some("plan") => {
                println!(
                    "waiting for you: the plan. Write it as JSON or YAML and run: hufu mission answer {id} --plan <file>"
                );
                println!("\n{}", need["brief"].as_str().unwrap_or(""));
                println!("Shape of a plan:\n{}", need["example"].as_str().unwrap_or(""));
            }
            _ => {
                let task = need["task"].as_str().unwrap_or("?");
                println!(
                    "waiting for you: review of task {task} ({}), job {} ended {} / {}",
                    need["title"].as_str().unwrap_or(""),
                    need["job"].as_str().unwrap_or("-"),
                    need["job_state"].as_str().unwrap_or("?"),
                    need["job_verdict"].as_str().unwrap_or("?"),
                );
                println!(
                    "  read it with: hufu result {}\n  then: hufu mission answer {id} --task {task} --verdict accept|revise|abort --reason \"...\" [--follow-up \"...\"]",
                    need["job"].as_str().unwrap_or("<job>")
                );
            }
        }
    }
}

pub fn prune(r: &PruneReport) {
    let (verb, freeing) = if r.dry_run { ("would remove", "would free") } else { ("removed", "freed") };
    println!(
        "{verb} {} worktree(s), {} job(s), {} mission(s); {freeing} {}; {} job(s) remain",
        r.removed_worktrees.len(),
        r.removed_jobs.len(),
        r.removed_missions.len(),
        human_bytes(r.freed_bytes),
        r.remaining_jobs
    );
    for path in &r.removed_worktrees {
        println!("  worktree {path}");
    }
    if !r.removed_branches.is_empty() {
        println!(
            "{verb} {} branch(es) whose commits are all on other branches too: {}",
            r.removed_branches.len(),
            r.removed_branches.join(", ")
        );
    }
    if !r.abandoned.is_empty() {
        println!(
            "{} {} job(s) or mission(s) nobody could finish (no runner, paused or driverless past the record limit): {}",
            if r.dry_run { "would end" } else { "ended" },
            r.abandoned.len(),
            r.abandoned.join(", ")
        );
    }
    if !r.removed_raw.is_empty() {
        println!("{verb} the raw agent output of {} job(s); their events and results stay", r.removed_raw.len());
    }
    for path in &r.removed_leftovers {
        println!("  leftover {path}");
    }
    println!(
        "limits: worktrees unused for {}, records older than {}, at most {} finished jobs, raw output older than {}",
        r.limits.worktrees, r.limits.records, r.limits.keep_jobs, r.limits.raw
    );
    if !r.saved_worktrees.is_empty() {
        println!(
            "{} worktree(s) had uncommitted changes; they were committed to the worktree's branch first",
            r.saved_worktrees.len()
        );
    }
    if !r.kept_for_worktree.is_empty() {
        println!(
            "{} finished job(s) or mission(s) keep their record while their worktree stays; `--worktrees` removes both (branches stay)",
            r.kept_for_worktree.len()
        );
    }
    if let Some(d) = &r.disk {
        println!(
            "Hufu {} {} in {}: worktrees {}, jobs {} (raw agent output {}), missions {}, other {}",
            if r.dry_run { "uses" } else { "now uses" },
            human_bytes(d.total_bytes),
            d.home,
            human_bytes(d.worktrees_bytes),
            human_bytes(d.jobs_bytes),
            human_bytes(d.raw_bytes),
            human_bytes(d.missions_bytes),
            human_bytes(d.other_bytes)
        );
    }
    if let Some(last) = &r.last_automatic {
        let took = last.took_ms.map(|ms| format!(", took {:.1}s", ms as f64 / 1000.0)).unwrap_or_default();
        println!(
            "automatic cleanup last ran at {} ({} worktree(s), {} job(s), {} mission(s), {}{took})",
            last.at,
            last.removed_worktrees,
            last.removed_jobs,
            last.removed_missions,
            human_bytes(last.freed_bytes)
        );
    }
    for e in &r.errors {
        eprintln!("not removed: {e}");
    }
}
