//! Port of electron/lib/git.ts + electron/ipc/git.ts — repo status (cached
//! 30 s) and serialized per-repo mutations (init/stage/unstage/commit/pull/
//! push/fetch/addRemote). The advanced workspace (branches, history, diffs,
//! stashes, tags, the `git:op` mutations) lives in [`crate::git_ops`] and
//! reuses the helpers here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use devflow_core::{handle, now_ms, store, Args, Value};
use futures::StreamExt;
use parking_lot::Mutex;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map};

use crate::exec::{exec_tool, ExecResult};
use crate::jsutil::{js_trim, or_str};

pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_millis(20_000);
pub(crate) const NETWORK_TIMEOUT: Duration = Duration::from_millis(60_000);
const CACHE_TTL_MS: u64 = 30_000;

/// `git(cwd, args, timeoutMs = 20000)`. GIT_TERMINAL_PROMPT=0 makes
/// auth-required network ops fail fast with a clear error instead of hanging
/// on an invisible username/password prompt. Git Credential Manager (which
/// uses the credential protocol, not the tty) still works for its
/// browser-based GitHub sign-in.
///
/// Every call also runs with `core.quotepath=false` (non-ASCII paths come back
/// verbatim instead of octal-escaped), `GIT_MERGE_AUTOEDIT=no` and
/// `GIT_EDITOR=true` — a GUI has no editor to open, so `merge`, `revert`,
/// `rebase --continue` … accept their default messages instead of hanging.
pub(crate) async fn git(cwd: &str, args: &[&str], timeout: Duration) -> ExecResult {
    git_env(cwd, args, timeout, &[]).await
}

/// [`git`] with extra environment variables.
pub(crate) async fn git_env(cwd: &str, args: &[&str], timeout: Duration, extra: &[(&str, &str)]) -> ExecResult {
    let mut full: Vec<String> = Vec::with_capacity(args.len() + 2);
    full.push("-c".into());
    full.push("core.quotepath=false".into());
    full.extend(args.iter().map(|s| s.to_string()));
    let mut env: Vec<(&str, &str)> =
        vec![("GIT_TERMINAL_PROMPT", "0"), ("GIT_MERGE_AUTOEDIT", "no"), ("GIT_EDITOR", "true")];
    env.extend_from_slice(extra);
    exec_tool("git", &full, timeout, Some(Path::new(cwd)), &env).await
}

/// `GitFileEntry`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileEntry {
    pub path: String,
    /// porcelain XY status letters
    pub index: String,
    pub worktree: String,
    /// the path before a rename/copy
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// unmerged XY (UU, AA, DU, UD, AU, UA, DD) for conflicted paths
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCommit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub date_iso: String,
}

/// `GitStatus`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub git_installed: bool,
    pub is_repo: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub has_upstream: bool,
    /// upstream ref, e.g. `origin/main`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// full HEAD commit id (absent before the first commit)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    /// an operation that stopped half-way: merge | rebase | cherry-pick | revert | bisect
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// rebase progress (current step / total) while a rebase is stopped
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebase_step: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebase_total: Option<u32>,
    /// unmerged (conflicted) paths
    pub conflicted_count: usize,
    /// whether an `origin` remote is configured
    pub has_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    pub dirty_count: usize,
    pub staged: Vec<GitFileEntry>,
    pub unstaged: Vec<GitFileEntry>,
    pub untracked: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_commit: Option<LastCommit>,
    pub fetched_at: u64,
}

impl GitStatus {
    /// `NOT_INSTALLED`
    pub fn not_installed() -> Self {
        Self {
            git_installed: false,
            is_repo: false,
            branch: None,
            ahead: 0,
            behind: 0,
            has_upstream: false,
            upstream: None,
            head_oid: None,
            operation: None,
            rebase_step: None,
            rebase_total: None,
            conflicted_count: 0,
            has_remote: false,
            remote_url: None,
            dirty_count: 0,
            staged: vec![],
            unstaged: vec![],
            untracked: vec![],
            last_commit: None,
            fetched_at: 0,
        }
    }
}

/// `GitActionResult`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// the command line(s) that ran, for the workspace's operation log
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl GitActionResult {
    pub(crate) fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, output: None, error: Some(e.into()), command: None }
    }
}

fn ab_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\+([0-9]+) -([0-9]+)").expect("static regex"))
}

fn nth_char(s: &str, i: usize) -> String {
    s.chars().nth(i).map(String::from).unwrap_or_default()
}

/// Parse `git status --porcelain=v2 --branch -z` into a repo status
/// (everything except lastCommit/remote/fetchedAt).
pub fn parse_porcelain_v2(stdout: &str) -> GitStatus {
    let mut st = GitStatus { git_installed: true, is_repo: true, ..GitStatus::not_installed() };
    let mut entries = stdout.split('\0');
    while let Some(entry) = entries.next() {
        if entry.is_empty() {
            continue;
        }
        if let Some(oid) = entry.strip_prefix("# branch.oid ") {
            if oid != "(initial)" {
                st.head_oid = Some(oid.to_string());
            }
        } else if let Some(b) = entry.strip_prefix("# branch.head ") {
            st.branch = Some(b.to_string());
        } else if let Some(u) = entry.strip_prefix("# branch.upstream ") {
            st.has_upstream = true;
            st.upstream = Some(u.to_string());
        } else if entry.starts_with("# branch.ab ") {
            if let Some(m) = ab_re().captures(entry) {
                st.ahead = m[1].parse().unwrap_or(0);
                st.behind = m[2].parse().unwrap_or(0);
            }
        } else if entry.starts_with("1 ") || entry.starts_with("2 ") {
            // ordinary: "1 XY sub mH mI mW hH hI path"
            // renamed:  "2 XY sub mH mI mW hH hI Xscore path\0origPath"
            let renamed = entry.starts_with("2 ");
            let parts: Vec<&str> = entry.split(' ').collect();
            let xy = parts.get(1).copied().unwrap_or("..");
            let skip = if renamed { 9 } else { 8 };
            let file_path = parts.get(skip..).map(|p| p.join(" ")).unwrap_or_default();
            // with -z the original path of a rename is its own NUL-terminated field
            let orig_path = if renamed { entries.next().map(str::to_string) } else { None };
            let e = GitFileEntry {
                path: file_path,
                index: nth_char(xy, 0),
                worktree: nth_char(xy, 1),
                orig_path,
                conflict: None,
            };
            if e.index != "." {
                st.staged.push(e.clone());
            }
            if e.worktree != "." {
                st.unstaged.push(e);
            }
        } else if entry.starts_with("u ") {
            // unmerged: "u XY sub m1 m2 m3 mW h1 h2 h3 path"
            let parts: Vec<&str> = entry.split(' ').collect();
            let file_path = parts.get(10..).map(|p| p.join(" ")).unwrap_or_default();
            let xy = parts.get(1).copied().unwrap_or("UU").to_string();
            st.conflicted_count += 1;
            st.unstaged.push(GitFileEntry {
                path: file_path,
                index: "U".into(),
                worktree: "U".into(),
                orig_path: None,
                conflict: Some(xy),
            });
        } else if let Some(p) = entry.strip_prefix("? ") {
            st.untracked.push(p.to_string());
        }
    }
    st.dirty_count = st.staged.len() + st.unstaged.len() + st.untracked.len();
    st
}

/// Parse `git log -1 --format=%H\x1f%s\x1f%an\x1f%cI`.
pub fn parse_last_commit(stdout: &str) -> Option<LastCommit> {
    let t = js_trim(stdout);
    if t.is_empty() {
        return None;
    }
    let mut parts = t.split('\u{1f}');
    let hash = parts.next().unwrap_or("");
    if hash.is_empty() {
        return None;
    }
    Some(LastCommit {
        hash: hash.chars().take(7).collect(),
        subject: parts.next().unwrap_or("").to_string(),
        author: parts.next().unwrap_or("").to_string(),
        date_iso: parts.next().unwrap_or("").to_string(),
    })
}

/// The repository's git dir for `cwd`: walks up to the first `.git` — a
/// directory, or a file holding `gitdir: <path>` (worktrees, submodules).
pub(crate) fn find_git_dir(cwd: &str) -> Option<PathBuf> {
    let mut dir = Some(Path::new(cwd));
    while let Some(d) = dir {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let target = text.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?.trim().to_string();
            let p = PathBuf::from(&target);
            return Some(if p.is_absolute() { p } else { d.join(p) });
        }
        dir = d.parent();
    }
    None
}

fn read_u32(p: &Path) -> Option<u32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// `(operation, rebase step, rebase total)` for a repo whose git dir is `gd`.
pub(crate) fn detect_operation(gd: &Path) -> (Option<String>, Option<u32>, Option<u32>) {
    let rm = gd.join("rebase-merge");
    if rm.is_dir() {
        return (Some("rebase".into()), read_u32(&rm.join("msgnum")), read_u32(&rm.join("end")));
    }
    let ra = gd.join("rebase-apply");
    if ra.is_dir() {
        return (Some("rebase".into()), read_u32(&ra.join("next")), read_u32(&ra.join("last")));
    }
    let op = if gd.join("MERGE_HEAD").is_file() {
        Some("merge")
    } else if gd.join("CHERRY_PICK_HEAD").is_file() {
        Some("cherry-pick")
    } else if gd.join("REVERT_HEAD").is_file() {
        Some("revert")
    } else if gd.join("BISECT_LOG").is_file() {
        Some("bisect")
    } else {
        None
    };
    (op.map(str::to_string), None, None)
}

fn cache() -> &'static Mutex<HashMap<String, GitStatus>> {
    static C: OnceLock<Mutex<HashMap<String, GitStatus>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn invalidate(cwd: &str) {
    cache().lock().remove(cwd);
}

/// Per-repo FIFO lock so concurrent git mutations never overlap.
pub(crate) fn repo_lock(cwd: &str) -> Arc<tokio::sync::Mutex<()>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new())).lock().entry(cwd.to_string()).or_default().clone()
}

/// `getGitStatus(cwd, refresh = false)`
pub async fn get_git_status(cwd: &str, refresh: bool) -> GitStatus {
    if !refresh {
        if let Some(c) = cache().lock().get(cwd) {
            if now_ms().saturating_sub(c.fetched_at) < CACHE_TTL_MS {
                return c.clone();
            }
        }
    }

    let res = git(cwd, &["status", "--porcelain=v2", "--branch", "-z"], DEFAULT_TIMEOUT).await;
    if res.not_found {
        return GitStatus::not_installed();
    }
    if res.code != 0 {
        let st = GitStatus { git_installed: true, fetched_at: now_ms(), ..GitStatus::not_installed() };
        cache().lock().insert(cwd.to_string(), st.clone());
        return st;
    }

    let mut st = parse_porcelain_v2(&res.stdout);
    st.fetched_at = now_ms();
    if let Some(gd) = find_git_dir(cwd) {
        let (op, step, total) = detect_operation(&gd);
        st.operation = op;
        st.rebase_step = step;
        st.rebase_total = total;
    }

    let log = git(cwd, &["log", "-1", "--format=%H\x1f%s\x1f%an\x1f%cI"], DEFAULT_TIMEOUT).await;
    if log.ok() {
        st.last_commit = parse_last_commit(&log.stdout);
    }

    let remote = git(cwd, &["remote", "get-url", "origin"], DEFAULT_TIMEOUT).await;
    let url = js_trim(&remote.stdout);
    if remote.ok() && !url.is_empty() {
        st.has_remote = true;
        st.remote_url = Some(url.to_string());
    }

    cache().lock().insert(cwd.to_string(), st.clone());
    st
}

/// `toResult(res, failMsg)`
pub(crate) fn to_result(res: &ExecResult, fail_msg: &str) -> GitActionResult {
    if res.not_found {
        return GitActionResult::fail("Git is not installed.");
    }
    if res.code != 0 {
        let e = js_trim(or_str(&res.stderr, &res.stdout));
        return GitActionResult::fail(if e.is_empty() { fail_msg } else { e });
    }
    GitActionResult {
        ok: true,
        output: Some(js_trim(or_str(&res.stdout, &res.stderr)).to_string()),
        error: None,
        command: None,
    }
}

/// `string[] | 'all'`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paths {
    All,
    List(Vec<String>),
}

impl Paths {
    pub fn from_value(v: &Value) -> Self {
        match v {
            Value::String(s) if s == "all" => Paths::All,
            Value::String(s) => Paths::List(vec![s.clone()]),
            Value::Array(a) => Paths::List(a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
            _ => Paths::List(vec![]),
        }
    }
}

/// `/^(https?:\/\/|git@|ssh:\/\/)/i`
pub fn is_remote_url(url: &str) -> bool {
    let l = url.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("git@") || l.starts_with("ssh://")
}

/// The serialized git mutations.
#[derive(Debug, Clone)]
pub enum Mutation {
    Init,
    Stage(Paths),
    Unstage(Paths),
    Commit(String),
    Pull,
    Push,
    Fetch,
    AddRemote(String),
}

async fn run_mutation(cwd: &str, m: Mutation) -> GitActionResult {
    let lock = repo_lock(cwd);
    let _guard = lock.lock().await;
    match m {
        Mutation::Init => {
            let res = git(cwd, &["init"], DEFAULT_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git init failed")
        }
        Mutation::Stage(paths) => {
            let mut args = vec!["add".to_string()];
            match paths {
                Paths::All => args.push("-A".into()),
                Paths::List(l) => {
                    args.push("--".into());
                    args.extend(l);
                }
            }
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let res = git(cwd, &refs, DEFAULT_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git add failed")
        }
        Mutation::Unstage(paths) => {
            let mut args = vec!["reset".to_string(), "HEAD".to_string()];
            if let Paths::List(l) = paths {
                args.push("--".into());
                args.extend(l);
            }
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let res = git(cwd, &refs, DEFAULT_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git reset failed")
        }
        Mutation::Commit(message) => {
            if js_trim(&message).is_empty() {
                return GitActionResult::fail("Commit message is required.");
            }
            let res = git(cwd, &["commit", "-m", &message], DEFAULT_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git commit failed")
        }
        Mutation::Pull => {
            let res = git(cwd, &["pull"], NETWORK_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git pull failed")
        }
        Mutation::Push => {
            // on the first push a branch has no upstream — set it so future pushes are plain
            let upstream =
                git(cwd, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"], DEFAULT_TIMEOUT).await;
            let args: &[&str] = if upstream.ok() { &["push"] } else { &["push", "-u", "origin", "HEAD"] };
            let res = git(cwd, args, NETWORK_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git push failed")
        }
        Mutation::Fetch => {
            let res = git(cwd, &["fetch"], NETWORK_TIMEOUT).await;
            invalidate(cwd);
            to_result(&res, "git fetch failed")
        }
        Mutation::AddRemote(url) => {
            let trimmed = js_trim(&url).to_string();
            if !is_remote_url(&trimmed) {
                return GitActionResult::fail("Enter a valid git URL (https://…, git@…, or ssh://…).");
            }
            // add origin, or repoint it if one already exists
            let mut res = git(cwd, &["remote", "add", "origin", &trimmed], DEFAULT_TIMEOUT).await;
            if !res.ok() && res.stderr.to_lowercase().contains("already exists") {
                res = git(cwd, &["remote", "set-url", "origin", &trimmed], DEFAULT_TIMEOUT).await;
            }
            invalidate(cwd);
            to_result(&res, "Could not add remote")
        }
    }
}

/// `statusAll()` — every project's status, at most 3 git processes at a time.
async fn status_all() -> Map<String, Value> {
    let projects = store::projects();
    let results: Vec<(String, GitStatus)> = futures::stream::iter(projects)
        .map(|p| async move {
            let st = get_git_status(&p.path, false).await;
            (p.id, st)
        })
        .buffered(3)
        .collect()
        .await;
    results.into_iter().map(|(id, st)| (id, serde_json::to_value(st).unwrap_or(Value::Null))).collect()
}

fn register_mutation(channel: &'static str, build: fn(&Args) -> Result<Mutation, String>) {
    handle(channel, move |a: Args| async move {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else {
            return Ok(json!({ "ok": false, "error": "Project not found" }));
        };
        let m = build(&a)?;
        serde_json::to_value(run_mutation(&p.path, m).await).map_err(|e| e.to_string())
    });
}

pub fn register() {
    handle("git:status", |a: Args| async move {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else { return Ok(Value::Null) };
        let refresh = a.raw(1).get("refresh").and_then(Value::as_bool).unwrap_or(false);
        serde_json::to_value(get_git_status(&p.path, refresh).await).map_err(|e| e.to_string())
    });
    handle("git:statusAll", |_a: Args| async move { Ok(status_all().await) });

    register_mutation("git:init", |_| Ok(Mutation::Init));
    register_mutation("git:stage", |a| Ok(Mutation::Stage(Paths::from_value(a.raw(1)))));
    register_mutation("git:unstage", |a| Ok(Mutation::Unstage(Paths::from_value(a.raw(1)))));
    register_mutation("git:commit", |a| Ok(Mutation::Commit(a.str(1)?)));
    register_mutation("git:pull", |_| Ok(Mutation::Pull));
    register_mutation("git:push", |_| Ok(Mutation::Push));
    register_mutation("git:fetch", |_| Ok(Mutation::Fetch));
    register_mutation("git:addRemote", |a| Ok(Mutation::AddRemote(a.str(1)?)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_v2_full() {
        let out = [
            "# branch.oid 1234567890abcdef",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -3",
            "1 M. N... 100644 100644 100644 aaaa bbbb src/staged file.ts",
            "1 .M N... 100644 100644 100644 aaaa bbbb README.md",
            "1 MM N... 100644 100644 100644 aaaa bbbb both.ts",
            "2 R. N... 100644 100644 100644 aaaa bbbb R100 new name.ts",
            "1 old/path.ts", // original path of the rename — must not be parsed as an entry
            "u UU N... 100644 100644 100644 100644 aaaa bbbb cccc conflict.ts",
            "? untracked dir/",
            "! ignored.log",
            "",
        ]
        .join("\0");
        let st = parse_porcelain_v2(&out);
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert!(st.has_upstream);
        assert_eq!((st.ahead, st.behind), (2, 3));
        let staged: Vec<&str> = st.staged.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(staged, vec!["src/staged file.ts", "both.ts", "new name.ts"]);
        let unstaged: Vec<(&str, &str, &str)> =
            st.unstaged.iter().map(|e| (e.path.as_str(), e.index.as_str(), e.worktree.as_str())).collect();
        assert_eq!(unstaged, vec![("README.md", ".", "M"), ("both.ts", "M", "M"), ("conflict.ts", "U", "U")]);
        assert_eq!(st.staged[2].index, "R");
        assert_eq!(st.staged[2].orig_path.as_deref(), Some("1 old/path.ts"));
        assert_eq!(st.unstaged[2].conflict.as_deref(), Some("UU"));
        assert_eq!(st.conflicted_count, 1);
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
        assert_eq!(st.head_oid.as_deref(), Some("1234567890abcdef"));
        assert_eq!(st.untracked, vec!["untracked dir/"]);
        assert_eq!(st.dirty_count, 3 + 3 + 1);
        assert!(st.git_installed && st.is_repo);
    }

    #[test]
    fn porcelain_v2_fresh_repo() {
        let st = parse_porcelain_v2("# branch.oid (initial)\0# branch.head master\0");
        assert_eq!(st.branch.as_deref(), Some("master"));
        assert!(!st.has_upstream);
        assert!(st.head_oid.is_none());
        assert_eq!(st.dirty_count, 0);
        let v = serde_json::to_value(&st).unwrap();
        assert!(v.get("remoteUrl").is_none());
        assert!(v.get("lastCommit").is_none());
        assert_eq!(v["gitInstalled"], true);
        assert_eq!(v["dirtyCount"], 0);
    }

    #[test]
    fn last_commit_parsing() {
        let c = parse_last_commit("0123456789abcdef\x1fFix: a thing\x1fAda\x1f2024-05-01T10:00:00+02:00\n").unwrap();
        assert_eq!(c.hash, "0123456");
        assert_eq!(c.subject, "Fix: a thing");
        assert_eq!(c.author, "Ada");
        assert_eq!(c.date_iso, "2024-05-01T10:00:00+02:00");
        assert!(parse_last_commit("  \n").is_none());
        let v = serde_json::to_value(c).unwrap();
        assert!(v.get("dateIso").is_some());
    }

    #[test]
    fn action_results() {
        let nf = ExecResult { code: -1, not_found: true, ..Default::default() };
        assert_eq!(to_result(&nf, "x").error.as_deref(), Some("Git is not installed."));
        let fail = ExecResult { code: 128, stderr: "fatal: not a git repository\n".into(), ..Default::default() };
        assert_eq!(to_result(&fail, "x").error.as_deref(), Some("fatal: not a git repository"));
        let silent = ExecResult { code: 1, ..Default::default() };
        assert_eq!(to_result(&silent, "git add failed").error.as_deref(), Some("git add failed"));
        let ok = ExecResult { code: 0, stderr: "Everything up-to-date\n".into(), ..Default::default() };
        let r = to_result(&ok, "x");
        assert!(r.ok);
        assert_eq!(r.output.as_deref(), Some("Everything up-to-date"));
        assert_eq!(serde_json::to_value(r).unwrap(), json!({ "ok": true, "output": "Everything up-to-date" }));
    }

    #[test]
    fn paths_and_urls() {
        assert_eq!(Paths::from_value(&json!("all")), Paths::All);
        assert_eq!(Paths::from_value(&json!(["a", "b c"])), Paths::List(vec!["a".into(), "b c".into()]));
        assert!(is_remote_url("https://github.com/x/y.git"));
        assert!(is_remote_url("GIT@github.com:x/y.git"));
        assert!(is_remote_url("ssh://git@host/x"));
        assert!(!is_remote_url("ftp://x"));
        assert!(!is_remote_url("github.com/x"));
    }

    #[tokio::test]
    async fn real_git_repo_round_trip() {
        // exercises the git binary when available; silently passes otherwise
        let t = crate::detect::tests::TempDir::new("git");
        let cwd = t.str();
        let probe = git(&cwd, &["--version"], DEFAULT_TIMEOUT).await;
        let git_on_path = devflow_core::proc::std_command("git").arg("--version").output().is_ok_and(|o| o.status.success());
        // when git is reachable at all, the refreshed-PATH lookup must find it too
        assert!(!git_on_path || probe.ok(), "git on PATH but not resolved: {probe:?}");
        if !probe.ok() {
            return;
        }
        let st = get_git_status(&cwd, true).await;
        assert!(st.git_installed);
        assert!(!st.is_repo);

        assert!(run_mutation(&cwd, Mutation::Init).await.ok);
        std::fs::write(t.path().join("a.txt"), "hi").unwrap();
        let st = get_git_status(&cwd, true).await;
        assert!(st.is_repo);
        assert_eq!(st.untracked, vec!["a.txt"]);

        assert!(run_mutation(&cwd, Mutation::Stage(Paths::All)).await.ok);
        let st = get_git_status(&cwd, false).await; // cache was invalidated by the mutation
        assert_eq!(st.staged.len(), 1);
        assert_eq!(st.staged[0].index, "A");

        let empty = run_mutation(&cwd, Mutation::Commit("  ".into())).await;
        assert_eq!(empty.error.as_deref(), Some("Commit message is required."));
        let bad = run_mutation(&cwd, Mutation::AddRemote("nope".into())).await;
        assert!(!bad.ok);
        assert!(run_mutation(&cwd, Mutation::AddRemote(" https://example.com/x.git ".into())).await.ok);
        assert!(run_mutation(&cwd, Mutation::AddRemote("https://example.com/y.git".into())).await.ok);
        let st = get_git_status(&cwd, true).await;
        assert_eq!(st.remote_url.as_deref(), Some("https://example.com/y.git"));
        assert!(st.has_remote);
    }
}
