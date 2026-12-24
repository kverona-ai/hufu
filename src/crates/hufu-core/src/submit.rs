//! Submission: a task spec becomes a validated job spec, a job directory and a running runner.
//! Everything that can be rejected is rejected here, before any agent is started.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use hufu_contract::time::{new_id, now_rfc3339, parse_duration};
use hufu_contract::{
    AdapterRegistry, Approvals, Effort, EffortFallback, FORMAT_VERSION, LaunchPlan, McpServerSpec, Profile, RunRequest,
    Tier, effort_list, headless, image, proc, tier_list,
};
use serde::{Deserialize, Serialize};

use crate::capability;
use crate::config::{AgentRef, Config, Home, Isolation, Route, Strategy};
use crate::error::{HufuError, IoContext, Result};
use crate::spec::{JobSpec, SchemaRef, TaskSpec, title_from_prompt};
use crate::store::{self, JobState, State};
use crate::{quota, slots, workspace};

/// What a submission needs besides the task.
pub struct Context<'a> {
    pub home: &'a Home,
    pub config: &'a Config,
    pub adapters: &'a dyn AdapterRegistry,
}

/// Where a submission comes from and what it is part of.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Relative paths in the task (`cwd`, schema files) are resolved against this directory.
    pub base_dir: PathBuf,
    pub parent: Option<String>,
    pub mission: Option<String>,
    /// Missions cap the tier their tasks may ask for.
    pub max_tier: Option<Tier>,
    pub resume_session: Option<String>,
    /// Create the job but do not start a runner (the caller runs it itself).
    pub hold: bool,
    /// Only look whether the task could run. It takes no turn in a round-robin pool.
    pub check_only: bool,
}

/// `run/daemon.json`: written by a running daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub started_at: String,
    pub version: String,
    /// Refreshed every few seconds, so that a recycled process id is not mistaken for the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<String>,
}

/// How long a daemon may go without refreshing its file before it counts as gone.
pub const DAEMON_STALE_AFTER: Duration = Duration::from_secs(20);

pub fn daemon_file(home: &Home) -> PathBuf {
    home.run().join("daemon.json")
}

/// The running daemon, if there is one.
pub fn daemon_info(home: &Home) -> Option<DaemonInfo> {
    let info: DaemonInfo = store::read_json(&daemon_file(home)).ok()?;
    let seen =
        info.heartbeat_at.as_deref().or(Some(info.started_at.as_str())).and_then(hufu_contract::time::parse_rfc3339)?;
    let fresh = hufu_contract::time::now_ms().saturating_sub(seen) < DAEMON_STALE_AFTER.as_millis() as u64;
    (proc::pid_alive(info.pid) && fresh).then_some(info)
}

struct Fit {
    permission: Tier,
    effort: Effort,
    model: Option<String>,
    warnings: Vec<String>,
}

/// The profile as it runs today: another one when its agent has become another agent.
pub fn current(adapters: &dyn AdapterRegistry, profile: &Profile) -> (Profile, Option<String>) {
    match adapters.get(&profile.adapter).and_then(|a| a.successor(profile)) {
        Some((now, said)) => (now, Some(said)),
        None => (profile.clone(), None),
    }
}

/// Checks one profile against one task and works out the settings it would run with.
fn fit(ctx: &Context, profile: &Profile, task: &TaskSpec, opts: &Options) -> Result<Fit> {
    let name = &profile.name;
    let adapter = ctx.adapters.get(&profile.adapter).ok_or_else(|| {
        HufuError::usage(format!(
            "profile `{name}` uses unknown adapter `{}`; accepted: {}",
            profile.adapter,
            ctx.adapters.kinds().join(", ")
        ))
    })?;
    // Asked for the model this job uses: a model can have fewer effort levels than its agent.
    let model = task.model.clone().or_else(|| profile.model.clone());
    let caps = adapter.capabilities(&Profile { model: model.clone(), ..profile.clone() });
    let mut warnings = Vec::new();

    // Permission tier: the task, then the profile, then the global default.
    let permission = task.permission.or(profile.permission).unwrap_or(ctx.config.defaults.permission);
    if permission == Tier::FullAccess
        && task.permission.is_none()
        && !(profile.permission == Some(Tier::FullAccess) && profile.allow_full_access)
    {
        return Err(HufuError::usage(
            "`full-access` must be asked for explicitly: pass `--permission full-access`, or set it on a profile together with `allow_full_access: true`",
        ));
    }
    if let Some(max) = opts.max_tier
        && permission > max
    {
        return Err(HufuError::usage(format!(
            "permission `{permission}` exceeds the mission's limit `{max}` (`missions.max_tier`)"
        )));
    }
    if !task.add_dirs.is_empty() && !caps.extra_dirs {
        return Err(HufuError::usage(format!(
            "profile `{name}` (adapter `{}`) cannot be given more directories beside its workspace; the agy-cli, claude-cli, codex-cli, codex-app, kimi-cli and acp adapters can, and adapter programs that declare `extra_dirs`",
            profile.adapter
        )));
    }
    if !task.images.is_empty() && !caps.images {
        return Err(HufuError::usage(format!(
            "profile `{name}` (adapter `{}`) takes no images with its prompt; `hufu agents --json` shows `images: true` for those that do",
            profile.adapter
        )));
    }
    if task.own_mcp.or(profile.own_mcp) == Some(false) && !caps.own_mcp_off {
        return Err(HufuError::usage(format!(
            "profile `{name}` (adapter `{}`) cannot run without the MCP servers of the agent's own configuration (`own_mcp: false`); `hufu agents --json` shows `own_mcp_off: true` for those that can",
            profile.adapter
        )));
    }
    if task.approvals == Some(Approvals::Ask) {
        if opts.mission.is_some() {
            return Err(HufuError::usage(
                "`approvals: ask` is for single jobs: a mission runs without anyone who answers",
            ));
        }
        if !caps.asks {
            return Err(HufuError::usage(format!(
                "profile `{name}` (adapter `{}`) runs its agent in a way that cannot wait for an answer (`approvals: ask`); `hufu agents --json` shows `asks: true` for those that can",
                profile.adapter
            )));
        }
        if permission == Tier::FullAccess {
            warnings.push("`approvals: ask` has no effect at `full-access`, where nothing is refused".into());
        }
    }
    if !caps.supports_tier(permission) {
        return Err(HufuError::usage(format!(
            "profile `{name}` (adapter `{}`) cannot enforce permission `{permission}`; it supports: {}. Hufu does not silently widen or narrow a tier",
            profile.adapter,
            tier_list(&caps.permission_tiers)
        )));
    }

    // Effort.
    let (asked, explicit) = match (&task.effort, &profile.effort) {
        (Some(e), _) => (e.clone(), true),
        (None, Some(e)) => (e.clone(), true),
        (None, None) => (ctx.config.defaults.effort.clone(), false),
    };
    let effort = match &asked {
        Effort::Default => Effort::Default,
        Effort::Native(v) => {
            if caps.native_effort || caps.checked_at_runtime {
                asked.clone()
            } else {
                return Err(HufuError::usage(format!(
                    "profile `{name}` does not accept a native effort value (`native:{v}`); accepted: {}",
                    effort_list(&caps.efforts)
                )));
            }
        }
        level if caps.efforts.contains(level) || caps.checked_at_runtime => level.clone(),
        level => {
            if !explicit {
                warnings.push(format!(
                    "the default effort `{level}` has no mapping for profile `{name}`; the agent's own default is used"
                ));
                Effort::Default
            } else if profile.effort_fallback == EffortFallback::Nearest {
                match level.nearest(&caps.efforts) {
                    Some(near) => {
                        warnings.push(format!(
                            "effort `{level}` has no mapping for profile `{name}`; using the nearest level `{near}`"
                        ));
                        near
                    }
                    None => {
                        warnings.push(format!("profile `{name}` has no effort control; effort `{level}` is ignored"));
                        Effort::Default
                    }
                }
            } else {
                return Err(HufuError::usage(format!(
                    "effort `{level}` has no mapping for profile `{name}`; accepted: {}. Set `effort_fallback: nearest` on the profile to use the closest level instead",
                    effort_list(&caps.efforts)
                )));
            }
        }
    };

    // Model.
    if let Some(m) = &model
        && !caps.models.is_empty()
        && !caps.models.contains(m)
        && !caps.checked_at_runtime
    {
        warnings.push(format!(
            "model `{m}` is not in the list profile `{name}` reports; the agent decides whether it exists"
        ));
    }

    if opts.resume_session.is_some() && !caps.resume {
        return Err(HufuError::usage(format!(
            "profile `{name}` (adapter `{}`) cannot resume a session",
            profile.adapter
        )));
    }
    Ok(Fit { permission, effort, model, warnings })
}

/// Whose turn it is in a round-robin pool. `take` moves the turn on to the next member.
fn rotate(home: &Home, pool: &str, len: usize, take: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let path = home.run().join(format!("rr-{pool}"));
    let n: usize = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    if take {
        let _ = std::fs::create_dir_all(home.run());
        let _ = store::write_atomic(&path, (n.wrapping_add(1)).to_string().as_bytes());
    }
    n % len
}

/// Orders the members of a pool for one job.
fn order_members(home: &Home, name: &str, strategy: Strategy, mut members: Vec<Profile>, take: bool) -> Vec<Profile> {
    match strategy {
        Strategy::Failover => {}
        Strategy::RoundRobin => {
            let start = rotate(home, name, members.len(), take);
            members.rotate_left(start);
        }
        Strategy::LeastBusy => {
            let live = slots::live(home);
            members.sort_by_key(|m| live.iter().filter(|s| s.profile == m.name).count());
        }
    }
    members
}

fn resolve_cwd(task: &TaskSpec, base: &Path) -> Result<PathBuf> {
    resolve_dir("cwd", task.cwd.as_deref().unwrap_or("."), base)
}

/// An existing directory, absolute and without symbolic links. Relative to `base`.
fn resolve_dir(field: &str, raw: &str, base: &Path) -> Result<PathBuf> {
    let expanded = proc::expand_tilde(raw);
    let joined = if expanded.is_absolute() { expanded } else { base.join(expanded) };
    let real =
        std::fs::canonicalize(&joined).map_err(|e| HufuError::usage(format!("{field} {}: {e}", joined.display())))?;
    if !real.is_dir() {
        return Err(HufuError::usage(format!("{field} {} is not a directory", real.display())));
    }
    Ok(strip_verbatim(real))
}

/// The task's extra directories, resolved like `cwd`; the workspace itself and repeats are left out.
fn resolve_add_dirs(task: &TaskSpec, base: &Path, cwd: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for (i, raw) in task.add_dirs.iter().enumerate() {
        if raw.trim().is_empty() {
            return Err(HufuError::usage(format!("add_dirs[{i}]: is empty")));
        }
        let dir = resolve_dir(&format!("add_dirs[{i}]"), raw, base)?;
        if dir != cwd && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

/// The most images one task takes, and the largest one: what the agents' services accept.
const MAX_IMAGES: usize = 20;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// The task's images, resolved like `cwd` and looked at, so that a wrong file fails here and not
/// at the model.
fn resolve_images(task: &TaskSpec, base: &Path) -> Result<Vec<PathBuf>> {
    if task.images.len() > MAX_IMAGES {
        return Err(HufuError::usage(format!("images: {} are given; a task takes {MAX_IMAGES}", task.images.len())));
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for (i, raw) in task.images.iter().enumerate() {
        let expanded = proc::expand_tilde(raw);
        let joined = if expanded.is_absolute() { expanded } else { base.join(expanded) };
        let bad = |why: String| HufuError::usage(format!("images[{i}] {}: {why}", joined.display()));
        let path = strip_verbatim(std::fs::canonicalize(&joined).map_err(|e| bad(e.to_string()))?);
        let size = std::fs::metadata(&path).ok().filter(|m| m.is_file()).map(|m| m.len());
        let size = size.ok_or_else(|| bad("is not a file".into()))?;
        if image::media_type(&path).is_none() {
            let known: Vec<&str> = image::TYPES.iter().map(|(ext, _)| *ext).collect();
            return Err(bad(format!("is not an image type agents read; accepted: {}", known.join(", "))));
        }
        if size > MAX_IMAGE_BYTES {
            return Err(bad(format!("has {size} bytes; the limit is {MAX_IMAGE_BYTES}. Make it smaller")));
        }
        let mut head = [0u8; 16];
        let read = std::fs::File::open(&path).and_then(|mut f| std::io::Read::read(&mut f, &mut head));
        let read = read.map_err(|e| bad(e.to_string()))?;
        if !image::matches_content(&path, &head[..read]) {
            return Err(bad("does not hold the kind of image its name says".into()));
        }
        if !out.contains(&path) {
            out.push(path);
        }
    }
    Ok(out)
}

/// `canonicalize` on Windows returns `\\?\C:\...`, which many tools reject.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\")
            && !rest.starts_with("UNC\\")
        {
            return PathBuf::from(rest);
        }
    }
    path
}

fn seconds(field: &str, text: &str) -> Result<u64> {
    let d = parse_duration(text).map_err(|e| HufuError::usage(format!("{field}: {e}")))?;
    if d.as_secs() == 0 {
        return Err(HufuError::usage(format!("{field}: must be at least one second")));
    }
    Ok(d.as_secs())
}

/// Validates a task and resolves it into the job spec that would run. Nothing is written, except
/// that the task takes its turn in a round-robin pool unless `opts.check_only` is set.
pub fn prepare(ctx: &Context, task: &TaskSpec, opts: &Options) -> Result<JobSpec> {
    ctx.config.ensure_valid(ctx.adapters)?;
    if let Some(v) = task.version
        && v != FORMAT_VERSION
    {
        return Err(HufuError::usage(format!(
            "task spec version {v} is not supported; this build reads version {FORMAT_VERSION}"
        )));
    }
    if task.prompt.trim().is_empty() {
        return Err(HufuError::usage(
            "the task has no prompt; pass it as an argument, with `--prompt-file`, on stdin with `-`, or as `prompt:` in a task file",
        ));
    }
    if task.agent.trim().is_empty() {
        return Err(HufuError::usage("the task names no agent; pass `--agent <profile-or-pool>` (see `hufu agents`)"));
    }
    let cwd = resolve_cwd(task, &opts.base_dir)?;
    let add_dirs = resolve_add_dirs(task, &opts.base_dir, &cwd)?;
    let images = resolve_images(task, &opts.base_dir)?;

    // Profile or pool.
    let mut warnings = Vec::new();
    let candidates = match ctx.config.agent(&task.agent)? {
        AgentRef::Profile(p) => vec![*p],
        AgentRef::Pool { name, strategy, members } => {
            if members.is_empty() {
                return Err(HufuError::usage(format!("pool `{name}` has no members")));
            }
            // Apart from each other, so that the turn of a used-up account in a round-robin pool goes
            // to the others evenly and not always to the one after it.
            let (first, last) = quota::split_used_up(ctx.home, members, &mut warnings);
            let take = !opts.check_only;
            let last = order_members(ctx.home, &name, strategy, last, take && first.is_empty());
            let mut members = order_members(ctx.home, &name, strategy, first, take);
            members.extend(last);
            members
        }
    };
    let is_pool = candidates.len() > 1 || ctx.config.pools.contains_key(&task.agent);
    let mut usable: Vec<(Profile, Fit, capability::Resolved)> = Vec::new();
    let mut first_error: Option<HufuError> = None;
    for profile in candidates {
        let (profile, moved) = current(ctx.adapters, &profile);
        warnings.extend(moved);
        let checked = fit(ctx, &profile, task, opts).and_then(|f| {
            let cu = capability::resolve(ctx.config, ctx.adapters, &profile, &task.grants, task.computer_use.as_ref())?;
            Ok((f, cu))
        });
        match checked {
            Ok((f, cu)) => {
                // Every member must run the task under the same limits; one that would not is left out.
                if let Some((_, first, first_cu)) = usable.first() {
                    if first.permission != f.permission {
                        warnings.push(format!(
                            "pool member `{}` would run this task at a different permission tier and is left out",
                            profile.name
                        ));
                        continue;
                    }
                    if first_cu.plan.is_some() {
                        // Computer use is planned for one operator; a stand-in would change who operates the desktop.
                        continue;
                    }
                }
                usable.push((profile, f, cu));
            }
            Err(e) if is_pool => {
                warnings.push(format!("pool member `{}` cannot take this task: {}", profile.name, e.message));
                first_error.get_or_insert(e);
            }
            Err(e) => return Err(e),
        }
    }
    if usable.is_empty() {
        let why = first_error.map(|e| e.message).unwrap_or_default();
        return Err(HufuError::usage(format!("no member of pool `{}` can take this task. {why}", task.agent)));
    }
    let (profile, chosen, cu) = usable.remove(0);
    warnings.extend(chosen.warnings);
    warnings.extend(cu.warnings);
    let alternates: Vec<Profile> = usable
        .into_iter()
        .map(|(mut p, f, _)| {
            // An alternate carries its own resolved settings.
            p.effort = Some(f.effort);
            p.model = f.model;
            p
        })
        .collect();

    // Output schema and acceptance checks. Schema files are read now, so the job is self-contained.
    let output_schema = match &task.output {
        Some(out) => {
            let schema = out.schema.load(&opts.base_dir)?;
            if !schema.is_object() {
                return Err(HufuError::usage("output.schema must be a JSON Schema object"));
            }
            Some(schema)
        }
        None => None,
    };
    let mut acceptance = task.acceptance.clone();
    for (i, check) in acceptance.iter_mut().enumerate() {
        let at = format!("acceptance[{i}]");
        let kind = check.kind().map_err(|e| HufuError::usage(format!("{at}: {e}")))?;
        match kind {
            "command" => {
                if check.command.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(HufuError::usage(format!("{at}.command: is empty")));
                }
                if let Some(t) = &check.timeout {
                    seconds(&format!("{at}.timeout"), t)?;
                }
            }
            "schema" => {
                let schema = check.schema.as_ref().map(|s| s.load(&opts.base_dir)).transpose()?.unwrap_or_default();
                check.schema = Some(SchemaRef::Inline(schema));
            }
            "review" => {
                if opts.mission.is_none() {
                    return Err(HufuError::usage(format!(
                        "{at}.review: a review check needs an advisor, so it is only valid inside a mission"
                    )));
                }
                if check.review.as_deref() != Some("advisor") {
                    return Err(HufuError::usage(format!("{at}.review: the only accepted value is `advisor`")));
                }
            }
            _ => {}
        }
        if kind != "command" && check.timeout.is_some() {
            return Err(HufuError::usage(format!("{at}.timeout: only applies to a `command` check")));
        }
    }

    let timeout_s = seconds("timeout", task.timeout.as_deref().unwrap_or(&ctx.config.defaults.timeout))?;
    let inactivity_timeout_s = seconds(
        "inactivity_timeout",
        task.inactivity_timeout.as_deref().unwrap_or(&ctx.config.defaults.inactivity_timeout),
    )?;
    let retry = task.retry.clone().unwrap_or_else(|| ctx.config.defaults.retry.clone());
    if retry.max_attempts == 0 {
        return Err(HufuError::usage("retry.max_attempts: must be at least 1"));
    }
    parse_duration(&retry.backoff).map_err(|e| HufuError::usage(format!("retry.backoff: {e}")))?;

    // Workspace.
    let isolation = task.isolation.unwrap_or(ctx.config.defaults.isolation);
    if isolation == Isolation::Worktree {
        let root = workspace::repo_root(&cwd).ok_or_else(|| {
            HufuError::usage(format!(
                "{} is not inside a git repository, which `isolation: worktree` needs",
                cwd.display()
            ))
        })?;
        if workspace::head(&root).is_none() {
            return Err(HufuError::usage(
                "the repository has no commit yet; `isolation: worktree` needs one to branch from",
            ));
        }
    } else if chosen.permission >= Tier::WorkspaceWrite {
        let here = cwd.display().to_string();
        let sharing: Vec<String> = store::list_jobs(ctx.home)
            .into_iter()
            .filter(|j| {
                !j.state.is_terminal()
                    && j.permission >= Tier::WorkspaceWrite
                    && j.cwd == here
                    && j.workspace.as_ref().map(|w| !w.worktree).unwrap_or(true)
            })
            .map(|j| j.id)
            .collect();
        if !sharing.is_empty() {
            warnings.push(format!(
                "{} already writes to this workspace; two writers in one directory can overwrite each other. Use `--isolation worktree` to give this job its own copy",
                sharing.join(", ")
            ));
        }
    }

    let mut depends_on = Vec::new();
    for dep in &task.depends_on {
        depends_on.push(
            store::resolve_job(ctx.home, dep).map_err(|e| HufuError::usage(format!("depends_on: {}", e.message)))?,
        );
    }

    Ok(JobSpec {
        v: FORMAT_VERSION,
        id: new_id("j"),
        title: task.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| title_from_prompt(&task.prompt)),
        prompt: task.prompt.clone(),
        agent: task.agent.clone(),
        profile,
        alternates,
        cwd,
        add_dirs,
        images,
        permission: chosen.permission,
        // Nobody follows the jobs of a mission or a desktop step to answer for them.
        approvals: if opts.mission.is_some() || task.labels.contains_key(crate::runner::OPERATOR_LABEL) {
            Some(Approvals::Deny)
        } else {
            task.approvals
        },
        own_mcp: task.own_mcp,
        effort: chosen.effort,
        model: chosen.model,
        timeout_s,
        inactivity_timeout_s,
        isolation,
        output_schema,
        acceptance,
        strict_permissions: task.strict_permissions.unwrap_or(false),
        depends_on,
        labels: task.labels.clone(),
        grants: task.grants.clone(),
        retry,
        resume_session: opts.resume_session.clone(),
        fork: false,
        parent: opts.parent.clone(),
        continues: None,
        mission: opts.mission.clone(),
        computer_use: cu.plan,
        warnings,
    })
}

/// The executable that runs jobs: this binary, unless `HUFU_EXE` says otherwise.
pub fn hufu_exe() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("HUFU_EXE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let exe =
        std::env::current_exe().map_err(|e| HufuError::internal(format!("cannot find the hufu executable: {e}")))?;
    Ok(replaced_exe(&exe).unwrap_or(exe))
}

/// After an update replaced the program, Linux names the file of a process that is still running
/// the old one `<path> (deleted)`. Such a process starts its helpers from the new program at the
/// old path: a long-lived MCP server, daemon or mission driver keeps working across an update.
fn replaced_exe(exe: &Path) -> Option<PathBuf> {
    if exe.exists() {
        return None;
    }
    let name = exe.file_name()?.to_str()?.strip_suffix(" (deleted)")?;
    Some(exe.with_file_name(name)).filter(|p| p.is_file())
}

/// Starts a detached helper process of this binary (`__runner`, `__mission`, `daemon run`).
pub fn spawn_detached(home: &Home, args: &[&str], log: &Path) -> Result<u32> {
    let exe = hufu_exe()?;
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent).at(parent)?;
    }
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log).at(log)?;
    let err = out.try_clone().at(log)?;
    let mut cmd = Command::new(&exe);
    cmd.args(args).env("HUFU_HOME", &home.root).stdin(Stdio::null()).stdout(out).stderr(err);
    if home.root.is_dir() {
        cmd.current_dir(&home.root);
    }
    proc::detach(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| HufuError::internal(format!("cannot start {}: {e}", exe.display())))?;
    let pid = child.id();
    // Reap the child if this process outlives it; a short-lived caller simply exits first.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Starts the runner of a queued job.
pub fn launch(home: &Home, id: &str) -> Result<u32> {
    spawn_detached(home, &["__runner", id], &home.job(id).join("runner.log"))
}

/// Starts a job that was left for a daemon which is no longer running.
pub fn kick(home: &Home, id: &str) {
    if let Ok(state) = store::load_state(home, id) {
        kick_left(home, &state);
    }
}

/// Calls [`kick`] now and then for a job somebody waits for: the daemon may go away meanwhile.
#[derive(Default)]
pub struct Kicks(Option<Instant>);

impl Kicks {
    /// `state` is the job's, as just read.
    pub fn due(&mut self, home: &Home, state: &JobState) {
        if self.0.is_none_or(|t| t.elapsed() >= Duration::from_secs(3)) {
            kick_left(home, state);
            self.0 = Some(Instant::now());
        }
    }
}

/// Several callers may do this at once, or again before the runner is up: a job takes one runner,
/// and any other ends at once.
fn kick_left(home: &Home, state: &JobState) {
    if state.state == State::Queued
        && state.runner_pid.is_none()
        && state.queue.as_deref() == Some("daemon")
        && daemon_info(home).is_none()
    {
        let _ = launch(home, &state.id);
    }
}

/// Validates, stores and starts a job.
pub fn submit(ctx: &Context, task: &TaskSpec, opts: &Options) -> Result<JobState> {
    let spec = prepare(ctx, task, opts)?;
    submit_spec(ctx.home, &spec, opts.hold)
}

/// Stores a prepared job and starts it, unless a daemon will or the caller holds it.
pub fn submit_spec(home: &Home, spec: &JobSpec, hold: bool) -> Result<JobState> {
    let state = store::create_job(home, spec)?;
    if let Some(parent) = &spec.parent {
        let _ = store::add_child(home, parent, &spec.id);
    }
    if hold {
        return Ok(state);
    }
    start(home, spec, state)
}

/// Leaves a stored job to the daemon when one runs, else starts a runner of its own.
fn start(home: &Home, spec: &JobSpec, mut state: JobState) -> Result<JobState> {
    // A computer-use step works for a job that holds a slot meanwhile: in the daemon's queue it
    // would wait for its own parent once every slot is taken.
    let operator = spec.labels.contains_key(crate::runner::OPERATOR_LABEL);
    if !operator && daemon_info(home).is_some() {
        state.queue = Some("daemon".into());
        store::save_state(home, &state)?;
        return Ok(state);
    }
    if let Err(e) = launch(home, &spec.id) {
        state.state = State::Failed;
        state.reason = Some(hufu_contract::reason::INTERNAL.into());
        state.detail = Some(e.message.clone());
        state.finished_at = Some(now_rfc3339());
        store::save_state(home, &state)?;
        return Err(e);
    }
    Ok(state)
}

/// Starts a follow-up in the session of a finished job. The follow-up keeps the workspace, tier,
/// acceptance checks and output schema of that job; `edit` may change what differs this time. With
/// `fork` set there it goes on in a copy of the session, so that the session itself stays as it is.
pub fn resume(
    ctx: &Context,
    previous: &str,
    prompt: &str,
    hold: bool,
    edit: impl FnOnce(&mut JobSpec),
) -> Result<JobState> {
    let old = store::load_spec(ctx.home, previous)?;
    let state = store::load_state(ctx.home, previous)?;
    if !state.state.is_terminal() {
        return Err(HufuError::usage(format!(
            "job `{previous}` is still {}; wait for it or cancel it before resuming its session",
            state.state.as_str()
        )));
    }
    let result = store::load_result(ctx.home, previous)?;
    let session = result.as_ref().and_then(|r| r.session.clone()).filter(|s| s.resumable).ok_or_else(|| {
        HufuError::usage(format!(
            "job `{previous}` left no resumable session; start a new job with the context it needs instead"
        ))
    })?;
    if prompt.trim().is_empty() {
        return Err(HufuError::usage("the follow-up has no prompt"));
    }
    // The follow-up runs with the profile the session belongs to, as it is configured today.
    let profile_name = state.profile.clone();
    let profile = ctx.config.profile(&profile_name).cloned().unwrap_or_else(|| old.profile.clone());
    let (profile, moved) = current(ctx.adapters, &profile);
    if let Some(said) = &moved
        && state.adapter != profile.adapter
    {
        return Err(HufuError::usage(format!(
            "job `{previous}` left its session in an agent that is gone. {said}. Start a new job with the context it needs instead"
        )));
    }
    let caps = ctx.adapters.get(&profile.adapter).map(|a| a.capabilities(&profile));
    let caps = caps.unwrap_or_default();
    if !caps.resume {
        return Err(HufuError::usage(format!("profile `{profile_name}` cannot resume a session")));
    }
    let mut spec = old.clone();
    spec.id = new_id("j");
    spec.title = title_from_prompt(prompt);
    spec.prompt = prompt.to_string();
    spec.agent = profile_name;
    spec.profile = profile;
    spec.alternates = Vec::new();
    spec.resume_session = Some(session.id);
    spec.fork = false;
    // They are part of the session already.
    spec.images = Vec::new();
    spec.parent = Some(previous.to_string());
    spec.depends_on = Vec::new();
    spec.warnings = moved.into_iter().collect();
    // A capability grant does not carry over to a follow-up.
    spec.grants = Vec::new();
    spec.computer_use = None;
    // Continue where the first job worked: its worktree, brought back from its branch if it was
    // cleaned up meanwhile.
    if let Some((cwd, isolation)) = crate::talk::follow_up_place(ctx.home, previous) {
        spec.cwd = cwd;
        spec.isolation = isolation;
    }
    edit(&mut spec);
    if spec.fork && !caps.fork {
        return Err(HufuError::usage(format!(
            "profile `{}` (adapter `{}`) cannot copy a session; `hufu agents --json` shows `fork: true` for those that can. Leave out the fork to go on in the session itself",
            spec.profile.name, spec.profile.adapter
        )));
    }
    if hold {
        return store::create_job(ctx.home, &spec);
    }
    start_created(ctx.home, &spec)
}

/// Stores a job and starts it: through the daemon when one runs, else with a runner of its own.
pub fn start_created(home: &Home, spec: &JobSpec) -> Result<JobState> {
    let state = store::create_job(home, spec)?;
    start(home, spec, state)
}

/// The environment an agent process gets for one profile.
pub fn env_for(adapters: &dyn AdapterRegistry, profile: &Profile) -> std::collections::BTreeMap<String, String> {
    proc::profile_env(profile, adapters.get(&profile.adapter).and_then(|a| a.home_var()))
}

/// Variables a profile names that are not set, so that a missing key is reported before launch.
pub fn missing_env(profile: &Profile) -> Vec<String> {
    let mut out: Vec<String> = profile.env_from.values().filter(|v| std::env::var_os(v).is_none()).cloned().collect();
    out.sort();
    out.dedup();
    out
}

/// The MCP server an executor gets when computer use is handed to a dedicated agent.
pub fn handover_server(home: &Home, job: &str) -> Result<McpServerSpec> {
    let mut env = std::collections::BTreeMap::new();
    env.insert("HUFU_HOME".to_string(), home.root.display().to_string());
    Ok(McpServerSpec {
        name: "hufu".into(),
        command: hufu_exe()?.display().to_string(),
        args: vec!["mcp".into(), "--child-of".into(), job.to_string()],
        env,
    })
}

/// The request an adapter receives for one attempt with one profile.
pub fn run_request(
    home: &Home,
    adapters: &dyn AdapterRegistry,
    spec: &JobSpec,
    profile: &Profile,
    primary: bool,
    cwd: &Path,
) -> Result<RunRequest> {
    let (effort, model) = if primary {
        (spec.effort.clone(), spec.model.clone())
    } else {
        (profile.effort.clone().unwrap_or_default(), profile.model.clone())
    };
    let mut prompt = spec.prompt.clone();
    // What the run may do without approval, as far as the adapter can say so to its agent.
    let caps = adapters.get(&profile.adapter).map(|a| a.capabilities(profile));
    let allowed_commands = match &caps {
        Some(c) if c.command_rules => headless::allowed_commands(profile, spec.permission),
        _ => Vec::new(),
    };
    if let Some(caps) = caps.as_ref().filter(|c| c.stops_at_approval && spec.permission != Tier::FullAccess) {
        let note = headless::note(spec.permission, &spec.add_dirs, &allowed_commands, caps.sandboxed_commands);
        prompt = format!("{note}{prompt}");
    }
    let mut mcp_servers = Vec::new();
    if let Some(plan) = &spec.computer_use {
        prompt = format!("{}{}", capability::preamble(plan), prompt);
        if plan.route == Route::Dedicated {
            mcp_servers.push(handover_server(home, &spec.id)?);
        }
    }
    Ok(RunRequest {
        job_id: spec.id.clone(),
        prompt,
        cwd: cwd.to_path_buf(),
        permission: spec.permission,
        effort,
        model,
        output_schema: spec.output_schema.clone(),
        resume_session: spec.resume_session.clone(),
        env: env_for(adapters, profile),
        mcp_servers,
        add_dirs: spec.add_dirs.clone(),
        allowed_commands,
        scratch_dir: home.job(&spec.id),
        inactivity: std::time::Duration::from_secs(spec.inactivity_timeout_s),
        mailbox: None,
        images: spec.images.clone(),
        fork: spec.fork && spec.resume_session.is_some(),
        own_mcp: spec.keeps_own_mcp(profile),
        agent_version: None,
        approver: None,
    })
}

/// The exact invocation a job would use, for `--dry-run`.
pub fn launch_plan(ctx: &Context, spec: &JobSpec) -> Result<LaunchPlan> {
    let adapter = ctx
        .adapters
        .get(&spec.profile.adapter)
        .ok_or_else(|| HufuError::usage(format!("unknown adapter `{}`", spec.profile.adapter)))?;
    let mut req = run_request(ctx.home, ctx.adapters, spec, &spec.profile, true, &spec.cwd)?;
    req.agent_version = adapter.probe(&spec.profile).version;
    adapter.plan(&spec.profile, &req).map_err(|e| HufuError::usage(e.0))
}
