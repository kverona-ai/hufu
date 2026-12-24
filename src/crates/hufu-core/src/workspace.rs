//! Workspaces: finding what a job changed, and running it in a fresh git worktree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use hufu_contract::proc::{self, Captured};

use crate::config::Home;
use crate::error::{HufuError, Result};

/// Runs git in `cwd`. `None` when git itself cannot be started.
pub fn git(cwd: &Path, args: &[&str]) -> Option<Captured> {
    let mut cmd = Command::new("git");
    cmd.arg("-c").arg("core.quotepath=off").args(args).current_dir(cwd);
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
    proc::run_capture(cmd, Duration::from_secs(120)).ok()
}

fn git_ok(cwd: &Path, args: &[&str]) -> Option<String> {
    git(cwd, args).filter(Captured::ok).map(|c| c.stdout.trim_end().to_string())
}

/// The top of the work tree that contains `cwd`, if it is in one.
pub fn repo_root(cwd: &Path) -> Option<PathBuf> {
    git_ok(cwd, &["rev-parse", "--show-toplevel"]).filter(|s| !s.is_empty()).map(PathBuf::from)
}

pub fn head(cwd: &Path) -> Option<String> {
    git_ok(cwd, &["rev-parse", "HEAD"]).filter(|s| !s.is_empty())
}

/// The state of a work tree at one moment: its commit and a fingerprint of every dirty file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub root: PathBuf,
    pub head: Option<String>,
    pub dirty: BTreeMap<String, String>,
    /// In a directory outside git, the repositories inside it, by their path relative to it, with
    /// their commit: their files are fingerprinted through git, like a work tree's.
    pub nested: BTreeMap<String, String>,
}

/// The most files a directory outside git may hold for Hufu to fingerprint it, besides those of
/// the repositories inside it.
const PLAIN_LIMIT: usize = 20_000;

/// The longest Hufu spends fingerprinting a directory outside git.
const PLAIN_BUDGET: Duration = Duration::from_secs(15);

/// Directories that hold what tools download or generate, left out of a directory outside git as
/// `.gitignore` usually leaves them out of a repository. So is any directory with a `CACHEDIR.TAG`.
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "__pycache__",
    ".venv",
    ".gradle",
    ".next",
    ".nuxt",
    ".cache",
    ".pytest_cache",
    ".mypy_cache",
    ".tox",
];

/// How many repositories inside a directory are looked at side by side.
const NESTED_AT_ONCE: usize = 8;

fn stamp_of(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) => {
            let modified = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("{}:{modified}", m.len())
        }
        Err(_) => "gone".into(),
    }
}

fn slashes(text: &str) -> String {
    if cfg!(windows) { text.replace('\\', "/") } else { text.to_string() }
}

/// A path as the agent named it, relative to the workspace when it lies inside, with `/`.
pub fn relative_to(root: &Path, path: &str) -> String {
    let p = Path::new(path);
    let inside = p.strip_prefix(root).map(Path::to_path_buf).ok().or_else(|| {
        let canonical = root.canonicalize().ok()?;
        p.strip_prefix(&canonical).map(Path::to_path_buf).ok()
    });
    match inside {
        Some(rel) => slashes(&rel.to_string_lossy()),
        None => slashes(path),
    }
}

/// Fingerprints the files of a directory that is not under git: the repositories inside it through
/// git, side by side, and the other files one by one, leaving out what tools generate. `None` when
/// it holds too many such files, takes longer than [`PLAIN_BUDGET`] or cannot be read.
fn snapshot_plain(cwd: &Path) -> Option<Snapshot> {
    let deadline = Instant::now() + PLAIN_BUDGET;
    let mut dirty = BTreeMap::new();
    let mut repos = Vec::new();
    walk_plain(cwd, cwd, &mut dirty, &mut repos, deadline)?;
    let looked: Vec<(PathBuf, Option<Snapshot>)> = std::thread::scope(|scope| {
        repos
            .chunks(NESTED_AT_ONCE)
            .flat_map(|chunk| {
                let running: Vec<_> =
                    chunk.iter().map(|repo| scope.spawn(move || snapshot_git(repo.clone()))).collect();
                chunk.iter().cloned().zip(running.into_iter().map(|r| r.join().ok().flatten())).collect::<Vec<_>>()
            })
            .collect()
    });
    let mut nested = BTreeMap::new();
    for (repo, found) in looked {
        let rel = slashes(&repo.strip_prefix(cwd).unwrap_or(&repo).to_string_lossy());
        match found {
            Some(found) => {
                dirty.extend(found.dirty.into_iter().map(|(path, mark)| (format!("{rel}/{path}"), mark)));
                if let Some(head) = found.head {
                    nested.insert(rel, head);
                }
            }
            // git could not read it: its files one by one, then.
            None => walk_plain(cwd, &repo, &mut dirty, &mut Vec::new(), deadline)?,
        }
    }
    Some(Snapshot { root: cwd.to_path_buf(), head: None, dirty, nested })
}

/// Fingerprints the files under `start`, by their path relative to `root`, and collects the
/// repositories it finds there instead of going into them.
fn walk_plain(
    root: &Path,
    start: &Path,
    dirty: &mut BTreeMap<String, String>,
    repos: &mut Vec<PathBuf>,
    deadline: Instant,
) -> Option<()> {
    let mut pending = vec![start.to_path_buf()];
    let mut walked = 0usize;
    while let Some(dir) = pending.pop() {
        if Instant::now() > deadline {
            return None;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if dir == start => return None,
            // A directory nobody may read is one the agent could not change either.
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                let name = entry.file_name();
                if SKIPPED_DIRS.iter().any(|skip| name == *skip) || path.join("CACHEDIR.TAG").is_file() {
                    continue;
                }
                if path.join(".git").exists() {
                    repos.push(path);
                } else {
                    pending.push(path);
                }
            } else {
                walked += 1;
                if walked > PLAIN_LIMIT {
                    return None;
                }
                dirty.insert(slashes(&path.strip_prefix(root).unwrap_or(&path).to_string_lossy()), stamp_of(&path));
            }
        }
    }
    Some(())
}

/// Takes a snapshot: through git inside a work tree, by fingerprinting the files elsewhere.
/// `None` when neither is possible (a very large directory outside git).
pub fn snapshot(cwd: &Path) -> Option<Snapshot> {
    match repo_root(cwd) {
        Some(root) => snapshot_git(root),
        None => snapshot_plain(cwd),
    }
}

/// A work tree's snapshot, through `git status`.
fn snapshot_git(root: PathBuf) -> Option<Snapshot> {
    let status = git(&root, &["status", "--porcelain=v1", "-z", "--untracked-files=all"]).filter(Captured::ok)?;
    let mut dirty = BTreeMap::new();
    let mut entries = status.stdout.split('\0');
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let (code, path) = entry.split_at(3);
        if code.starts_with('R') || code.starts_with('C') {
            entries.next(); // the original path of a rename or copy
        }
        let stamp = stamp_of(&root.join(path));
        dirty.insert(path.to_string(), format!("{}|{stamp}", code.trim()));
    }
    Some(Snapshot { head: head(&root), root, dirty, nested: BTreeMap::new() })
}

/// The files that differ between two snapshots of the same work tree, relative to its root.
pub fn changed(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (path, mark) in &after.dirty {
        if before.dirty.get(path) != Some(mark) {
            out.push(path.clone());
        }
    }
    for path in before.dirty.keys() {
        if !after.dirty.contains_key(path) {
            out.push(path.clone());
        }
    }
    if let (Some(a), Some(b)) = (&before.head, &after.head)
        && a != b
        && let Some(names) = git_ok(&after.root, &["diff", "--name-only", a, b])
    {
        out.extend(names.lines().filter(|l| !l.is_empty()).map(str::to_string));
    }
    // A repository inside a plain directory that got new commits: the files they changed.
    for (rel, b) in &after.nested {
        if let Some(a) = before.nested.get(rel)
            && a != b
            && let Some(names) = git_ok(&after.root.join(rel), &["diff", "--name-only", a, b])
        {
            out.extend(names.lines().filter(|l| !l.is_empty()).map(|l| format!("{rel}/{l}")));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A worktree made for one job.
#[derive(Clone, Debug, PartialEq)]
pub struct Worktree {
    pub repo: PathBuf,
    /// The worktree's root.
    pub path: PathBuf,
    /// Where the agent runs: the same sub-directory the task named, inside the worktree.
    pub run_dir: PathBuf,
    pub branch: String,
    pub base: String,
}

/// Creates `hufu/<job>` at the current commit, checked out in a worktree under `$HUFU_HOME`.
pub fn create_worktree(home: &Home, cwd: &Path, job: &str) -> Result<Worktree> {
    let repo = repo_root(cwd).ok_or_else(|| {
        HufuError::usage(format!("{} is not inside a git repository, which `isolation: worktree` needs", cwd.display()))
    })?;
    let base = head(&repo).ok_or_else(|| {
        HufuError::usage("the repository has no commit yet; `isolation: worktree` needs one to branch from")
    })?;
    let path = home.worktrees().join(job);
    std::fs::create_dir_all(home.worktrees()).map_err(|e| HufuError::internal(e.to_string()))?;
    let branch = format!("hufu/{job}");
    let target = path.display().to_string();
    let out = git(&repo, &["worktree", "add", "-b", &branch, &target, &base])
        .ok_or_else(|| HufuError::internal("git could not be started"))?;
    if !out.ok() {
        return Err(HufuError::internal(format!("git worktree add failed: {}", proc::tail(&out.stderr, 500))));
    }
    let run_dir = run_dir_in(&path, &repo, cwd);
    Ok(Worktree { repo, path, run_dir, branch, base })
}

/// The worktree [`create_worktree`] made for `job` from `base`, for a job that is started again.
/// Checked out anew from its branch when only that is left. `None` when neither is there.
pub fn reopen_worktree(home: &Home, cwd: &Path, job: &str, base: &str) -> Option<Worktree> {
    let repo = repo_root(cwd)?;
    let path = home.worktrees().join(job);
    let branch = format!("hufu/{job}");
    if !reattach_worktree(&repo, &path, &branch) || !path.join(".git").exists() {
        return None;
    }
    let run_dir = run_dir_in(&path, &repo, cwd);
    Some(Worktree { repo, path, run_dir, branch, base: base.to_string() })
}

/// The directory in the worktree at `path` that is `cwd` in `repo`.
fn run_dir_in(path: &Path, repo: &Path, cwd: &Path) -> PathBuf {
    let real_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let real_repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    match real_cwd.strip_prefix(&real_repo) {
        Ok(rel) if !rel.as_os_str().is_empty() => path.join(rel),
        _ => path.to_path_buf(),
    }
}

/// Commits whatever the agent left uncommitted, so that the branch holds the whole result.
/// Returns the new commit, or `None` when there was nothing to commit.
pub fn commit_all(worktree: &Path, message: &str) -> Option<String> {
    let status = git_ok(worktree, &["status", "--porcelain"])?;
    if status.trim().is_empty() {
        return None;
    }
    git(worktree, &["add", "-A"])?;
    let has_identity = git_ok(worktree, &["config", "user.email"]).map(|e| !e.is_empty()).unwrap_or(false);
    // Nobody is there to unlock a signing key, and Hufu's commit is not one of the user's own.
    let mut args: Vec<&str> = vec!["-c", "commit.gpgsign=false"];
    if !has_identity {
        args.extend(["-c", "user.name=hufu", "-c", "user.email=hufu@localhost"]);
    }
    args.extend(["commit", "--no-verify", "-q", "-m", message]);
    git(worktree, &args).filter(Captured::ok)?;
    head(worktree)
}

/// Files changed on a worktree branch since its base commit, including uncommitted ones.
pub fn changed_since(worktree: &Path, base: &str) -> Vec<String> {
    let mut out: Vec<String> = git_ok(worktree, &["diff", "--name-only", base])
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(untracked) = git_ok(worktree, &["ls-files", "--others", "--exclude-standard"]) {
        out.extend(untracked.lines().filter(|l| !l.is_empty()).map(str::to_string));
    }
    out.sort();
    out.dedup();
    out
}

/// The repository a worktree belongs to, read from the worktree's `.git` file
/// (`gitdir: <repo>/.git/worktrees/<name>`). `None` when that repository is gone.
pub fn main_repo_of(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let gitdir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let gitdir = if gitdir.is_absolute() { gitdir } else { worktree.join(gitdir) };
    // `<common>/worktrees/<name>`: the common directory is `<repo>/.git`, or a bare repository.
    let common = gitdir.parent()?.parent()?;
    let repo = if common.file_name().map(|n| n == ".git").unwrap_or(false) { common.parent()? } else { common };
    repo.is_dir().then(|| repo.to_path_buf())
}

/// Commits what a worktree holds uncommitted to the branch it is on, so that removing the
/// worktree loses nothing. `Ok(true)` when a commit was made. An error when there is something to
/// save but no branch to save it on. A worktree git can no longer read (its repository is gone)
/// has no branch left to save to, and counts as nothing to save.
pub fn save_uncommitted(worktree: &Path, message: &str) -> std::result::Result<bool, String> {
    if !worktree.join(".git").exists() {
        return Ok(false);
    }
    let Some(status) = git(worktree, &["status", "--porcelain"]).filter(Captured::ok) else {
        return Ok(false);
    };
    if status.stdout.trim().is_empty() {
        return Ok(false);
    }
    if git_ok(worktree, &["symbolic-ref", "-q", "HEAD"]).is_none() {
        return Err("it has uncommitted changes and is not on a branch to save them to".into());
    }
    match commit_all(worktree, message) {
        Some(_) => Ok(true),
        None => Err("its uncommitted changes could not be committed to its branch".into()),
    }
}

/// Checks a kept branch out again at `path`, after its worktree was cleaned up, so that a
/// follow-up goes on with the work. `true` when the worktree is there afterwards.
pub fn reattach_worktree(repo: &Path, path: &Path, branch: &str) -> bool {
    if path.is_dir() {
        return true;
    }
    let _ = git(repo, &["worktree", "prune"]);
    if git_ok(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_none() {
        return false;
    }
    let target = path.display().to_string();
    git(repo, &["worktree", "add", &target, branch]).map(|c| c.ok()).unwrap_or(false) && path.is_dir()
}

/// Deletes a `hufu/<id>` branch whose commits are all reachable from another ref, so that
/// nothing is lost: the job changed nothing, or its work was merged. A branch checked out
/// anywhere is kept (git refuses). `true` when it was deleted.
pub fn delete_branch_if_redundant(repo: &Path, branch: &str) -> bool {
    let full = format!("refs/heads/{branch}");
    if git_ok(repo, &["rev-parse", "--verify", "--quiet", &full]).is_none() {
        return false;
    }
    let exclude = format!("--exclude={full}");
    let Some(only_here) = git_ok(repo, &["rev-list", "--max-count=1", branch, "--not", &exclude, "--all"]) else {
        return false;
    };
    only_here.trim().is_empty() && git(repo, &["branch", "-D", branch]).map(|c| c.ok()).unwrap_or(false)
}

/// Removes a job's worktree. Its branch is kept.
pub fn remove_worktree(repo: &Path, path: &Path) -> bool {
    let target = path.display().to_string();
    let removed = git(repo, &["worktree", "remove", "--force", &target]).map(|c| c.ok()).unwrap_or(false);
    if !removed && path.exists() {
        let _ = std::fs::remove_dir_all(path);
        let _ = git(repo, &["worktree", "prune"]);
    }
    !path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> Option<PathBuf> {
        let dir = std::env::temp_dir().join(format!("hufu-ws-{}", hufu_contract::time::new_id("t")));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        git(&dir, &["init", "-q"])?;
        std::fs::write(dir.join("src/a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("dirty.txt"), "already dirty\n").unwrap();
        git(&dir, &["add", "src/a.txt"])?;
        let done =
            git(&dir, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "init"])?;
        done.ok().then_some(dir)
    }

    #[test]
    fn snapshots_report_only_what_changed_in_between() {
        let Some(dir) = repo() else { return };
        let before = snapshot(&dir).unwrap();
        assert!(before.dirty.contains_key("dirty.txt"));
        std::fs::write(dir.join("src/a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("new file.txt"), "x").unwrap();
        let after = snapshot(&dir).unwrap();
        assert_eq!(
            changed(&before, &after),
            ["new file.txt", "src/a.txt"],
            "a file that was already dirty and untouched is not reported"
        );
        assert!(changed(&after, &after).is_empty());
        assert!(snapshot(&std::env::temp_dir().join("hufu-definitely-not-a-repo")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plain_directory_looks_into_its_repositories_and_skips_generated_files() {
        let Some(inner) = repo() else { return };
        let outer = std::env::temp_dir().join(format!("hufu-plain-{}", hufu_contract::time::new_id("t")));
        std::fs::create_dir_all(outer.join("notes")).unwrap();
        std::fs::create_dir_all(outer.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(outer.join("out")).unwrap();
        std::fs::write(outer.join("out/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55").unwrap();
        std::fs::write(outer.join("notes/a.md"), "a").unwrap();
        std::fs::rename(&inner, outer.join("svc")).unwrap();
        let before = snapshot(&outer).unwrap();
        assert!(before.nested.contains_key("svc") && before.dirty.contains_key("svc/dirty.txt"), "{before:?}");
        assert!(before.dirty.contains_key("notes/a.md") && !before.dirty.contains_key("svc/src/a.txt"));

        std::fs::write(outer.join("notes/a.md"), "changed").unwrap();
        std::fs::write(outer.join("node_modules/pkg/index.js"), "x").unwrap();
        std::fs::write(outer.join("out/build.o"), "x").unwrap();
        std::fs::write(outer.join("svc/src/a.txt"), "two\n").unwrap();
        std::fs::write(outer.join("svc/src/b.txt"), "new\n").unwrap();
        let svc = outer.join("svc");
        git(&svc, &["add", "src/b.txt"]).unwrap();
        git(&svc, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "b"]).unwrap();
        let after = snapshot(&outer).unwrap();
        assert_eq!(changed(&before, &after), ["notes/a.md", "svc/src/a.txt", "svc/src/b.txt"]);
        let _ = std::fs::remove_dir_all(&outer);
    }

    #[test]
    fn worktrees_branch_from_head_and_collect_the_work() {
        let Some(dir) = repo() else { return };
        let home = Home::at(dir.join(".home"));
        let wt = create_worktree(&home, &dir.join("src"), "j_test1").unwrap();
        assert_eq!(wt.branch, "hufu/j_test1");
        assert!(wt.run_dir.ends_with("src") && wt.run_dir.join("a.txt").exists());
        assert!(!wt.path.join("dirty.txt").exists(), "uncommitted files of the main tree do not leak in");
        std::fs::write(wt.run_dir.join("b.txt"), "new\n").unwrap();
        assert_eq!(changed_since(&wt.path, &wt.base), ["src/b.txt"]);
        assert!(commit_all(&wt.path, "hufu: test").is_some());
        assert!(commit_all(&wt.path, "hufu: nothing").is_none());
        assert_eq!(changed_since(&wt.path, &wt.base), ["src/b.txt"]);
        assert!(remove_worktree(&wt.repo, &wt.path));
        assert!(git_ok(&dir, &["rev-parse", "--verify", "hufu/j_test1"]).is_some(), "the branch survives");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
