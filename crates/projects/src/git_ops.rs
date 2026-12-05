//! The Git workspace backend: branches, history, commit details, diffs,
//! compare, stashes, tags, remotes, config and `.gitignore` (read channels),
//! plus every mutation behind ONE channel, `git:op(projectId, op)`, whose `op`
//! is a `{ "type": "...", ... }` object (see [`Op`]).
//!
//! Path-based commands run from the repository top level: `git status`
//! porcelain paths are relative to it, so a project that lives in a
//! subdirectory of its repo (monorepos) still stages the right files.
//! Mutations take the per-repo lock from [`crate::git`] and drop its cached
//! status so the next `git:status` is fresh.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::{handle, store, Args, Value};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::exec::ExecResult;
use crate::git::{git, invalidate, is_remote_url, repo_lock, GitActionResult, DEFAULT_TIMEOUT, NETWORK_TIMEOUT};
use crate::jsutil::{js_trim, or_str};

const LONG_TIMEOUT: Duration = Duration::from_millis(120_000);
/// Diffs above this are cut (at a line boundary) and flagged `truncated`.
pub const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;
const FS: char = '\u{1f}';
const RS: char = '\u{1e}';
const LOG_FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%cn%x1f%ct%x1f%D%x1f%s%x1e";

// ================================================================ helpers

/// `git rev-parse --show-toplevel` for `cwd`, cached.
pub(crate) async fn toplevel(cwd: &str) -> Result<String, String> {
    static C: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let c = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(t) = c.lock().get(cwd) {
        return Ok(t.clone());
    }
    let res = git(cwd, &["rev-parse", "--show-toplevel"], DEFAULT_TIMEOUT).await;
    if res.not_found {
        return Err("Git is not installed.".into());
    }
    let top = js_trim(&res.stdout).to_string();
    if res.code != 0 || top.is_empty() {
        return Err("This project is not a git repository.".into());
    }
    c.lock().insert(cwd.to_string(), top.clone());
    Ok(top)
}

fn err_text(res: &ExecResult, fallback: &str) -> String {
    if res.not_found {
        return "Git is not installed.".into();
    }
    let e = js_trim(or_str(&res.stderr, &res.stdout));
    if e.is_empty() {
        fallback.to_string()
    } else {
        e.to_string()
    }
}

/// Refuse values that git would read as an option (`-x`, `--upload-pack=…`).
fn safe_rev(r: &str) -> Result<&str, String> {
    let t = r.trim();
    if t.is_empty() || t.starts_with('-') || t.contains('\0') || t.contains('\n') {
        return Err(format!("Invalid revision: {r:?}"));
    }
    Ok(t)
}

fn ms(unix_secs: &str) -> u64 {
    unix_secs.trim().parse::<u64>().map(|s| s * 1000).unwrap_or(0)
}

fn nonempty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// Render an argv as one shell-ish line for the operation log.
fn show_cmd(args: &[&str]) -> String {
    let mut s = String::from("git");
    for a in args {
        s.push(' ');
        if a.is_empty() || a.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'') {
            s.push('"');
            s.push_str(&a.replace('"', "\\\""));
            s.push('"');
        } else {
            s.push_str(a);
        }
    }
    s
}

/// Runs a sequence of git commands for one operation and records them.
struct Run {
    root: String,
    cmds: Vec<String>,
}

impl Run {
    fn new(root: &str) -> Self {
        Self { root: root.to_string(), cmds: vec![] }
    }

    async fn git(&mut self, args: &[&str], timeout: Duration) -> ExecResult {
        self.cmds.push(show_cmd(args));
        git(&self.root, args, timeout).await
    }

    fn ok(&self, res: &ExecResult) -> GitActionResult {
        GitActionResult {
            ok: true,
            output: Some(js_trim(or_str(&res.stdout, &res.stderr)).to_string()),
            error: None,
            command: Some(self.cmds.join("\n")),
        }
    }

    fn ok_text(&self, text: impl Into<String>) -> GitActionResult {
        GitActionResult { ok: true, output: Some(text.into()), error: None, command: Some(self.cmds.join("\n")) }
    }

    fn fail(&self, e: impl Into<String>) -> GitActionResult {
        GitActionResult {
            ok: false,
            output: None,
            error: Some(e.into()),
            command: if self.cmds.is_empty() { None } else { Some(self.cmds.join("\n")) },
        }
    }

    /// `ok` when the command succeeded, otherwise its error text.
    fn finish(&self, res: &ExecResult, fallback: &str) -> GitActionResult {
        if res.ok() {
            self.ok(res)
        } else {
            let e = err_text(res, fallback);
            self.fail(e)
        }
    }
}

// ================================================================ refs & commits

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefLabel {
    /// head (detached HEAD) | branch | remote | tag
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    /// author date, ms since the epoch
    pub date: u64,
    pub committer: String,
    pub committed: u64,
    pub subject: String,
    pub refs: Vec<RefLabel>,
    /// HEAD points at this commit
    pub is_head: bool,
}

/// Parse a `%D` decoration printed with `--decorate=full`.
pub fn parse_decorations(d: &str) -> (Vec<RefLabel>, bool) {
    let mut refs = vec![];
    let mut is_head = false;
    for part in d.split(", ").map(str::trim).filter(|p| !p.is_empty()) {
        let mut p = part;
        if p == "HEAD" {
            is_head = true;
            refs.push(RefLabel { kind: "head".into(), name: "HEAD".into() });
            continue;
        }
        if let Some(rest) = p.strip_prefix("HEAD -> ") {
            is_head = true;
            p = rest;
        }
        if let Some(t) = p.strip_prefix("tag: ") {
            let name = t.strip_prefix("refs/tags/").unwrap_or(t);
            refs.push(RefLabel { kind: "tag".into(), name: name.into() });
        } else if let Some(b) = p.strip_prefix("refs/heads/") {
            refs.push(RefLabel { kind: "branch".into(), name: b.into() });
        } else if let Some(r) = p.strip_prefix("refs/remotes/") {
            if r.ends_with("/HEAD") {
                continue;
            }
            refs.push(RefLabel { kind: "remote".into(), name: r.into() });
        } else if p.starts_with("refs/stash") {
            continue;
        } else {
            refs.push(RefLabel { kind: "branch".into(), name: p.into() });
        }
    }
    (refs, is_head)
}

fn parse_commit_fields(f: &[&str]) -> Option<CommitInfo> {
    let sha = f.first()?.trim();
    if sha.is_empty() {
        return None;
    }
    let (refs, is_head) = parse_decorations(f.get(7).copied().unwrap_or(""));
    Some(CommitInfo {
        sha: sha.to_string(),
        short_sha: sha.chars().take(7).collect(),
        parents: f.get(1).copied().unwrap_or("").split_whitespace().map(str::to_string).collect(),
        author: f.get(2).copied().unwrap_or("").to_string(),
        email: f.get(3).copied().unwrap_or("").to_string(),
        date: ms(f.get(4).copied().unwrap_or("")),
        committer: f.get(5).copied().unwrap_or("").to_string(),
        committed: ms(f.get(6).copied().unwrap_or("")),
        subject: f.get(8).copied().unwrap_or("").to_string(),
        refs,
        is_head,
    })
}

/// Parse `git log` output printed with [`LOG_FORMAT`].
pub fn parse_log(stdout: &str) -> Vec<CommitInfo> {
    stdout
        .split(RS)
        .map(|r| r.trim_start_matches(['\n', '\r']))
        .filter(|r| !r.trim().is_empty())
        .filter_map(|r| {
            let f: Vec<&str> = r.split(FS).collect();
            parse_commit_fields(&f)
        })
        .collect()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogOpts {
    #[serde(rename = "ref")]
    pub rev: Option<String>,
    pub all: bool,
    pub skip: u32,
    pub limit: Option<u32>,
    pub search: Option<String>,
    pub author: Option<String>,
    pub path: Option<String>,
}

fn no_commits_yet(res: &ExecResult) -> bool {
    let e = res.stderr.to_lowercase();
    e.contains("does not have any commits")
        || e.contains("unknown revision")
        || e.contains("ambiguous argument 'head'")
        || e.contains("bad default revision")
}

pub async fn log(root: &str, o: LogOpts) -> Result<Value, String> {
    let limit = o.limit.unwrap_or(150).clamp(1, 1000);
    let skip = format!("--skip={}", o.skip);
    let n = format!("-n{}", limit + 1);
    let mut args: Vec<String> = vec![
        "log".into(),
        "--no-color".into(),
        "--topo-order".into(),
        "--decorate=full".into(),
        LOG_FORMAT.into(),
        skip,
        n,
    ];
    if let Some(s) = o.search.as_deref().and_then(nonempty) {
        args.push(format!("--grep={s}"));
        args.push("-i".into());
        args.push("--fixed-strings".into());
    }
    if let Some(a) = o.author.as_deref().and_then(nonempty) {
        args.push(format!("--author={a}"));
        args.push("-i".into());
    }
    if o.all {
        args.extend(["--branches", "--remotes", "--tags", "HEAD"].map(String::from));
    } else if let Some(r) = o.rev.as_deref().and_then(nonempty) {
        args.push(safe_rev(&r)?.to_string());
    }
    if let Some(p) = o.path.as_deref().and_then(nonempty) {
        args.push("--".into());
        args.push(p);
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let res = git(root, &refs, DEFAULT_TIMEOUT).await;
    if !res.ok() {
        if no_commits_yet(&res) {
            return Ok(json!({ "commits": [], "hasMore": false }));
        }
        return Err(err_text(&res, "git log failed"));
    }
    let mut commits = parse_log(&res.stdout);
    let has_more = commits.len() > limit as usize;
    commits.truncate(limit as usize);
    Ok(json!({ "commits": commits, "hasMore": has_more }))
}

// ================================================================ branches

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    /// short name: `main` / `origin/feature`
    pub name: String,
    pub full_ref: String,
    pub sha: String,
    pub is_current: bool,
    pub is_remote: bool,
    /// remote branches: the remote (`origin`) and the branch part (`feature/x`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// the upstream was deleted on the remote
    pub gone: bool,
    pub date: u64,
    pub author: String,
    pub subject: String,
}

const BRANCH_FORMAT: &str = "--format=%(HEAD)%1f%(refname)%1f%(refname:short)%1f%(objectname)%1f%(upstream:short)%1f%(upstream:track,nobracket)%1f%(committerdate:unix)%1f%(authorname)%1f%(subject)%1f%(symref)";

/// `ahead 1, behind 2` / `ahead 3` / `behind 1` / `gone` / `` → (ahead, behind, gone)
pub fn parse_track(t: &str) -> (u32, u32, bool) {
    let t = t.trim();
    if t == "gone" {
        return (0, 0, true);
    }
    let (mut a, mut b) = (0, 0);
    for part in t.split(',').map(str::trim) {
        if let Some(n) = part.strip_prefix("ahead ") {
            a = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            b = n.trim().parse().unwrap_or(0);
        }
    }
    (a, b, false)
}

pub fn parse_branches(stdout: &str) -> Vec<BranchInfo> {
    let mut out = vec![];
    for line in stdout.lines() {
        let f: Vec<&str> = line.split(FS).collect();
        if f.len() < 10 {
            continue;
        }
        if !f[9].trim().is_empty() {
            continue; // symref, e.g. refs/remotes/origin/HEAD
        }
        let full = f[1].trim();
        let is_remote = full.starts_with("refs/remotes/");
        let (remote, branch) = if let Some(rest) = full.strip_prefix("refs/remotes/") {
            match rest.split_once('/') {
                Some((r, b)) => (Some(r.to_string()), b.to_string()),
                None => (Some(rest.to_string()), String::new()),
            }
        } else {
            (None, full.strip_prefix("refs/heads/").unwrap_or(full).to_string())
        };
        let (ahead, behind, gone) = parse_track(f[5]);
        out.push(BranchInfo {
            name: f[2].to_string(),
            full_ref: full.to_string(),
            sha: f[3].to_string(),
            is_current: f[0].trim() == "*",
            is_remote,
            remote,
            branch,
            upstream: nonempty(f[4]),
            ahead,
            behind,
            gone,
            date: ms(f[6]),
            author: f[7].to_string(),
            subject: f[8].to_string(),
        });
    }
    out
}

pub async fn branches(root: &str) -> Result<Value, String> {
    let res = git(root, &["for-each-ref", BRANCH_FORMAT, "refs/heads", "refs/remotes"], DEFAULT_TIMEOUT).await;
    if !res.ok() {
        return Err(err_text(&res, "Could not list branches"));
    }
    let all = parse_branches(&res.stdout);
    let (remote, local): (Vec<_>, Vec<_>) = all.into_iter().partition(|b| b.is_remote);
    Ok(json!({ "local": local, "remote": remote }))
}

// ================================================================ file stats

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStat {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// A | M | D | R | C | T | U
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    pub binary: bool,
    /// a stash's untracked file (lives in the stash's third parent)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub untracked: bool,
}

/// Parse `--name-status -z` (+ `-M`) output → (status letter, old path, path).
pub fn parse_name_status_z(s: &str) -> Vec<(String, Option<String>, String)> {
    let mut out = vec![];
    let mut it = s.split('\0');
    while let Some(st) = it.next() {
        let st = st.trim_start_matches(['\n', '\r']);
        if st.is_empty() {
            continue;
        }
        let letter: String = st.chars().take(1).collect();
        if letter == "R" || letter == "C" {
            let old = it.next().unwrap_or("").to_string();
            let new = it.next().unwrap_or("").to_string();
            out.push((letter, Some(old), new));
        } else {
            let p = it.next().unwrap_or("").to_string();
            out.push((letter, None, p));
        }
    }
    out
}

/// Parse `--numstat -z` output → path → (additions, deletions, binary).
pub fn parse_numstat_z(s: &str) -> HashMap<String, (u64, u64, bool)> {
    let mut out = HashMap::new();
    let mut it = s.split('\0');
    while let Some(entry) = it.next() {
        let entry = entry.trim_start_matches(['\n', '\r']);
        if entry.is_empty() {
            continue;
        }
        let mut f = entry.splitn(3, '\t');
        let a = f.next().unwrap_or("");
        let d = f.next().unwrap_or("");
        let p = f.next().unwrap_or("");
        let path = if p.is_empty() {
            // rename: "a\td\t\0old\0new\0"
            let _old = it.next();
            it.next().unwrap_or("").to_string()
        } else {
            p.to_string()
        };
        let binary = a == "-" || d == "-";
        out.insert(path, (a.parse().unwrap_or(0), d.parse().unwrap_or(0), binary));
    }
    out
}

/// Files changed by `base` (a `git diff …` / `git diff-tree …` argv prefix).
async fn diff_files(root: &str, base: &[&str]) -> Result<Vec<FileStat>, String> {
    let mut a: Vec<&str> = base.to_vec();
    a.extend(["--numstat", "-z", "-M"]);
    let num = git(root, &a, DEFAULT_TIMEOUT).await;
    if !num.ok() {
        return Err(err_text(&num, "git diff failed"));
    }
    let mut b: Vec<&str> = base.to_vec();
    b.extend(["--name-status", "-z", "-M"]);
    let ns = git(root, &b, DEFAULT_TIMEOUT).await;
    if !ns.ok() {
        return Err(err_text(&ns, "git diff failed"));
    }
    let stats = parse_numstat_z(&num.stdout);
    Ok(parse_name_status_z(&ns.stdout)
        .into_iter()
        .map(|(status, old_path, path)| {
            let (additions, deletions, binary) = stats.get(&path).copied().unwrap_or((0, 0, false));
            FileStat { path, old_path, status, additions, deletions, binary, untracked: false }
        })
        .collect())
}

fn totals(files: &[FileStat]) -> Value {
    let add: u64 = files.iter().map(|f| f.additions).sum();
    let del: u64 = files.iter().map(|f| f.deletions).sum();
    json!({ "files": files.len(), "additions": add, "deletions": del })
}

// ================================================================ commit detail

pub async fn commit_detail(root: &str, rev: &str) -> Result<Value, String> {
    let rev = safe_rev(rev)?;
    let fmt = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%cn%x1f%ce%x1f%ct%x1f%D%x1f%B";
    let res = git(root, &["show", "-s", "--no-color", "--decorate=full", fmt, rev], DEFAULT_TIMEOUT).await;
    if !res.ok() {
        return Err(err_text(&res, "Commit not found"));
    }
    let f: Vec<&str> = res.stdout.splitn(10, FS).collect();
    if f.len() < 10 {
        return Err("Unexpected git show output".into());
    }
    let sha = f[0].trim().to_string();
    let parents: Vec<String> = f[1].split_whitespace().map(str::to_string).collect();
    let (refs, is_head) = parse_decorations(f[8]);
    let message = f[9].trim_end().to_string();
    let (subject, body) = match message.split_once('\n') {
        Some((s, b)) => (s.trim_end().to_string(), b.trim().to_string()),
        None => (message.clone(), String::new()),
    };
    let files = if let Some(p) = parents.first() {
        diff_files(root, &["diff", "--no-color", "--no-ext-diff", p, &sha]).await?
    } else {
        diff_files(root, &["diff-tree", "--no-color", "--root", "-r", "--no-commit-id", &sha]).await?
    };
    Ok(json!({
        "sha": sha,
        "shortSha": sha.chars().take(7).collect::<String>(),
        "parents": parents,
        "author": f[2],
        "email": f[3],
        "date": ms(f[4]),
        "committer": f[5],
        "committerEmail": f[6],
        "committed": ms(f[7]),
        "refs": refs,
        "isHead": is_head,
        "subject": subject,
        "body": body,
        "files": files,
        "stats": totals(&files),
    }))
}

// ================================================================ diff

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DiffReq {
    /// unstaged changes of one file (`untracked`: a new file not yet in the index)
    #[serde(rename_all = "camelCase")]
    Worktree {
        path: String,
        #[serde(default)]
        untracked: bool,
    },
    /// staged changes of one file
    #[serde(rename_all = "camelCase")]
    Index {
        path: String,
        #[serde(default)]
        orig_path: Option<String>,
    },
    /// what a commit changed (vs `parent`, or the whole tree for a root commit)
    #[serde(rename_all = "camelCase")]
    Commit {
        sha: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        old_path: Option<String>,
    },
    /// between two revisions; `threeDot` (default) diffs against the merge base like a PR
    #[serde(rename_all = "camelCase")]
    Range {
        from: String,
        to: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        old_path: Option<String>,
        #[serde(default = "yes")]
        three_dot: bool,
    },
    /// one stash entry (`untracked`: the file lives in the stash's untracked tree)
    #[serde(rename_all = "camelCase")]
    Stash {
        index: u32,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        untracked: bool,
    },
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiffOpts {
    pub ignore_whitespace: bool,
    pub context: Option<u32>,
}

/// Cut a patch at the last line break before `max` bytes.
pub fn cap_patch(mut s: String, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s, false);
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    if let Some(nl) = s[..cut].rfind('\n') {
        cut = nl + 1;
    }
    s.truncate(cut);
    (s, true)
}

async fn empty_tree(root: &str) -> Result<String, String> {
    // stdin is /dev/null → the hash of the empty tree, whatever the object format
    let res = git(root, &["hash-object", "-t", "tree", "--stdin"], DEFAULT_TIMEOUT).await;
    let h = js_trim(&res.stdout).to_string();
    if res.ok() && !h.is_empty() {
        Ok(h)
    } else {
        Err(err_text(&res, "Could not resolve the empty tree"))
    }
}

pub async fn diff(root: &str, req: DiffReq, o: DiffOpts) -> Result<Value, String> {
    let mut args: Vec<String> = vec!["diff".into(), "--no-color".into(), "--no-ext-diff".into(), "-M".into()];
    if o.ignore_whitespace {
        args.push("-w".into());
    }
    if let Some(c) = o.context {
        args.push(format!("-U{}", c.min(10_000)));
    }
    let mut no_index = false;
    match req {
        DiffReq::Worktree { path, untracked } => {
            if untracked {
                no_index = true;
                args.extend(["--no-index".into(), "--".into(), "/dev/null".into(), path]);
            } else {
                args.extend(["--".into(), path]);
            }
        }
        DiffReq::Index { path, orig_path } => {
            args.push("--cached".into());
            args.push("--".into());
            if let Some(o) = orig_path.filter(|o| !o.is_empty() && *o != path) {
                args.push(o);
            }
            args.push(path);
        }
        DiffReq::Commit { sha, parent, path, old_path } => {
            let sha = safe_rev(&sha)?.to_string();
            match parent.as_deref().and_then(nonempty) {
                Some(p) => {
                    args.push(safe_rev(&p)?.to_string());
                    args.push(sha);
                }
                None => {
                    // root commit: diff against the empty tree
                    args.push(empty_tree(root).await?);
                    args.push(sha);
                }
            }
            if let Some(p) = path {
                args.push("--".into());
                if let Some(o) = old_path.filter(|o| !o.is_empty() && *o != p) {
                    args.push(o);
                }
                args.push(p);
            }
        }
        DiffReq::Range { from, to, path, old_path, three_dot } => {
            let (f, t) = (safe_rev(&from)?, safe_rev(&to)?);
            args.push(if three_dot { format!("{f}...{t}") } else { format!("{f}..{t}") });
            if let Some(p) = path {
                args.push("--".into());
                if let Some(o) = old_path.filter(|o| !o.is_empty() && *o != p) {
                    args.push(o);
                }
                args.push(p);
            }
        }
        DiffReq::Stash { index, path, untracked } => {
            let s = format!("stash@{{{index}}}");
            if untracked {
                args.push(empty_tree(root).await?);
                args.push(format!("{s}^3"));
            } else {
                args.push(format!("{s}^1"));
                args.push(s);
            }
            if let Some(p) = path {
                args.push("--".into());
                args.push(p);
            }
        }
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let res = git(root, &refs, DEFAULT_TIMEOUT).await;
    // `--no-index` exits 1 when the files differ (always, for a new file)
    let ok = res.ok() || (no_index && !res.not_found && res.code == 1);
    if !ok {
        return Err(err_text(&res, "git diff failed"));
    }
    let (patch, truncated) = cap_patch(res.stdout, MAX_PATCH_BYTES);
    Ok(json!({ "patch": patch, "truncated": truncated }))
}

// ================================================================ compare

pub async fn compare(root: &str, base: &str, head: &str) -> Result<Value, String> {
    let (b, h) = (safe_rev(base)?, safe_rev(head)?);
    let counts = git(root, &["rev-list", "--left-right", "--count", &format!("{b}...{h}")], DEFAULT_TIMEOUT).await;
    if !counts.ok() {
        return Err(err_text(&counts, "Could not compare these revisions"));
    }
    let mut nums = counts.stdout.split_whitespace().map(|n| n.parse::<u64>().unwrap_or(0));
    let behind = nums.next().unwrap_or(0);
    let ahead = nums.next().unwrap_or(0);
    let lg = git(
        root,
        &["log", "--no-color", "--topo-order", "--decorate=full", LOG_FORMAT, "-n300", &format!("{b}..{h}")],
        DEFAULT_TIMEOUT,
    )
    .await;
    let commits = if lg.ok() { parse_log(&lg.stdout) } else { vec![] };
    let files = diff_files(root, &["diff", "--no-color", "--no-ext-diff", &format!("{b}...{h}")]).await?;
    let mb = git(root, &["merge-base", b, h], DEFAULT_TIMEOUT).await;
    Ok(json!({
        "base": b,
        "head": h,
        "ahead": ahead,
        "behind": behind,
        "mergeBase": nonempty(&mb.stdout),
        "commits": commits,
        "files": files,
        "stats": totals(&files),
    }))
}

// ================================================================ stashes

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashInfo {
    pub index: u32,
    #[serde(rename = "ref")]
    pub reference: String,
    pub sha: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub date: u64,
}

/// `On main: msg` / `WIP on main: abc1234 subject` → (branch, message)
fn split_stash_subject(gs: &str) -> (Option<String>, String) {
    for prefix in ["WIP on ", "On "] {
        if let Some(rest) = gs.strip_prefix(prefix) {
            if let Some((b, m)) = rest.split_once(": ") {
                return (Some(b.to_string()), m.to_string());
            }
        }
    }
    (None, gs.to_string())
}

pub fn parse_stashes(stdout: &str) -> Vec<StashInfo> {
    stdout
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(FS).collect();
            if f.len() < 4 {
                return None;
            }
            let index = f[0].trim().strip_prefix("stash@{")?.strip_suffix('}')?.parse().ok()?;
            let (branch, message) = split_stash_subject(f[2]);
            Some(StashInfo {
                index,
                reference: f[0].trim().to_string(),
                sha: f[1].to_string(),
                message,
                branch,
                date: ms(f[3]),
            })
        })
        .collect()
}

pub async fn stashes(root: &str) -> Result<Value, String> {
    let res = git(root, &["stash", "list", "--format=%gd%x1f%H%x1f%gs%x1f%ct"], DEFAULT_TIMEOUT).await;
    if !res.ok() {
        return Err(err_text(&res, "Could not list stashes"));
    }
    Ok(serde_json::to_value(parse_stashes(&res.stdout)).unwrap_or(Value::Null))
}

pub async fn stash_files(root: &str, index: u32) -> Result<Value, String> {
    let s = format!("stash@{{{index}}}");
    let mut files = diff_files(root, &["diff", "--no-color", "--no-ext-diff", &format!("{s}^1"), &s]).await?;
    let u = git(root, &["rev-parse", "-q", "--verify", &format!("{s}^3")], DEFAULT_TIMEOUT).await;
    if u.ok() {
        let et = empty_tree(root).await?;
        let mut extra = diff_files(root, &["diff", "--no-color", "--no-ext-diff", &et, &format!("{s}^3")]).await?;
        for f in &mut extra {
            f.untracked = true;
        }
        files.extend(extra);
    }
    Ok(json!({ "files": files, "stats": totals(&files) }))
}

// ================================================================ tags, remotes, config

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagInfo {
    pub name: String,
    /// the tagged commit
    pub sha: String,
    pub annotated: bool,
    pub date: u64,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tagger: Option<String>,
}

pub fn parse_tags(stdout: &str) -> Vec<TagInfo> {
    stdout
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(FS).collect();
            if f.len() < 8 || f[0].is_empty() {
                return None;
            }
            let annotated = f[1] == "tag";
            Some(TagInfo {
                name: f[0].to_string(),
                sha: if annotated && !f[3].is_empty() { f[3].to_string() } else { f[2].to_string() },
                annotated,
                date: ms(f[4]),
                subject: f[5].to_string(),
                tagger: nonempty(if annotated { f[6] } else { f[7] }),
            })
        })
        .collect()
}

pub async fn tags(root: &str) -> Result<Value, String> {
    let res = git(
        root,
        &[
            "for-each-ref",
            "refs/tags",
            "--sort=-creatordate",
            "--format=%(refname:short)%1f%(objecttype)%1f%(objectname)%1f%(*objectname)%1f%(creatordate:unix)%1f%(contents:subject)%1f%(taggername)%1f%(authorname)",
        ],
        DEFAULT_TIMEOUT,
    )
    .await;
    if !res.ok() {
        return Err(err_text(&res, "Could not list tags"));
    }
    Ok(serde_json::to_value(parse_tags(&res.stdout)).unwrap_or(Value::Null))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GhRepo {
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl GhRepo {
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
    /// value for `gh … -R`
    pub fn repo_arg(&self) -> String {
        if self.host == "github.com" {
            self.slug()
        } else {
            format!("{}/{}/{}", self.host, self.owner, self.name)
        }
    }
    pub fn web_url(&self) -> String {
        format!("https://{}/{}/{}", self.host, self.owner, self.name)
    }
}

/// Parse a GitHub (or GitHub Enterprise) remote URL: https, ssh://, scp-like
/// `git@host:owner/repo.git`. Other hosts (GitLab, Gitea…) → None.
pub fn parse_github_url(url: &str) -> Option<GhRepo> {
    let u = url.trim();
    let lower = u.to_lowercase();
    let (host, path) = if let Some(i) = ["https://", "http://", "ssh://", "git://", "git+ssh://"]
        .iter()
        .find_map(|p| lower.starts_with(p).then_some(p.len()))
    {
        let rest = &u[i..];
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        let host = host.split(':').next()?;
        (host.to_string(), path.to_string())
    } else if let Some((left, path)) = u.split_once(':') {
        if left.contains('/') || left.contains('\\') || !(left.contains('@') || left.contains('.')) {
            return None;
        }
        (left.rsplit('@').next()?.to_string(), path.to_string())
    } else {
        return None;
    };
    let mut host = host.to_lowercase();
    if host == "ssh.github.com" || host == "www.github.com" {
        host = "github.com".into();
    }
    if !(host == "github.com" || host.contains("github")) {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut seg = path.split('/').filter(|s| !s.is_empty());
    let owner = seg.next()?.to_string();
    let name = seg.next()?.to_string();
    Some(GhRepo { host, owner, name })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInfo {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<GhRepo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
}

pub fn parse_remotes(stdout: &str) -> Vec<RemoteInfo> {
    let mut out: Vec<RemoteInfo> = vec![];
    for line in stdout.lines() {
        let Some((name, rest)) = line.split_once('\t') else { continue };
        let (url, kind) = match rest.rsplit_once(' ') {
            Some((u, k)) => (u.trim(), k.trim()),
            None => (rest.trim(), "(fetch)"),
        };
        let idx = match out.iter().position(|r| r.name == name) {
            Some(i) => i,
            None => {
                out.push(RemoteInfo {
                    name: name.to_string(),
                    fetch_url: String::new(),
                    push_url: String::new(),
                    github: None,
                    web_url: None,
                });
                out.len() - 1
            }
        };
        if kind == "(push)" {
            out[idx].push_url = url.to_string();
        } else {
            out[idx].fetch_url = url.to_string();
        }
    }
    for r in &mut out {
        if r.push_url.is_empty() {
            r.push_url = r.fetch_url.clone();
        }
        r.github = parse_github_url(&r.fetch_url);
        r.web_url = r.github.as_ref().map(GhRepo::web_url);
    }
    out
}

pub async fn remotes(root: &str) -> Result<Vec<RemoteInfo>, String> {
    let res = git(root, &["remote", "-v"], DEFAULT_TIMEOUT).await;
    if !res.ok() {
        return Err(err_text(&res, "Could not list remotes"));
    }
    Ok(parse_remotes(&res.stdout))
}

/// Config keys the workspace reads and writes (never credentials or URLs).
pub const CONFIG_KEYS: &[&str] = &[
    "user.name",
    "user.email",
    "user.signingkey",
    "commit.gpgsign",
    "tag.gpgsign",
    "pull.rebase",
    "pull.ff",
    "fetch.prune",
    "fetch.prunetags",
    "push.autosetupremote",
    "push.followtags",
    "push.default",
    "core.autocrlf",
    "core.ignorecase",
    "core.filemode",
    "core.editor",
    "rebase.autostash",
    "rebase.autosquash",
    "merge.ff",
    "init.defaultbranch",
    "diff.algorithm",
    "rerere.enabled",
    "credential.helper",
];

pub fn parse_config_z(stdout: &str) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    for entry in stdout.split('\0').filter(|e| !e.is_empty()) {
        let (k, v) = entry.split_once('\n').unwrap_or((entry, ""));
        let k = k.trim().to_lowercase();
        if CONFIG_KEYS.contains(&k.as_str()) {
            m.insert(k, Value::String(v.to_string()));
        }
    }
    m
}

pub async fn config(root: &str) -> Result<Value, String> {
    let local = git(root, &["config", "--local", "--list", "-z"], DEFAULT_TIMEOUT).await;
    let global = git(root, &["config", "--global", "--list", "-z"], DEFAULT_TIMEOUT).await;
    Ok(json!({
        "local": if local.ok() { parse_config_z(&local.stdout) } else { serde_json::Map::new() },
        "global": if global.ok() { parse_config_z(&global.stdout) } else { serde_json::Map::new() },
    }))
}

async fn read_ignore(root: &str) -> Result<Value, String> {
    let p = std::path::Path::new(root).join(".gitignore");
    match tokio::fs::read_to_string(&p).await {
        Ok(c) => Ok(json!({ "path": p.to_string_lossy(), "content": c, "exists": true })),
        Err(_) => Ok(json!({ "path": p.to_string_lossy(), "content": "", "exists": false })),
    }
}

async fn write_ignore(root: &str, content: &str) -> Result<Value, String> {
    let p = std::path::Path::new(root).join(".gitignore");
    tokio::fs::write(&p, content).await.map_err(|e| format!("Could not write .gitignore: {e}"))?;
    Ok(json!({ "path": p.to_string_lossy() }))
}

// ================================================================ mutations

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CheckoutMode {
    /// carry local changes along (git refuses when they conflict)
    #[default]
    Carry,
    /// stash local changes (incl. untracked) first
    Stash,
    /// throw local changes away
    Force,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SeqOp {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl SeqOp {
    fn cmd(self) -> &'static str {
        match self {
            SeqOp::Merge => "merge",
            SeqOp::Rebase => "rebase",
            SeqOp::CherryPick => "cherry-pick",
            SeqOp::Revert => "revert",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Op {
    #[serde(rename_all = "camelCase")]
    Stage {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        all: bool,
    },
    #[serde(rename_all = "camelCase")]
    Unstage {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        all: bool,
    },
    /// drop unstaged changes of tracked `paths`, delete `untracked` paths
    #[serde(rename_all = "camelCase")]
    Discard {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        untracked: Vec<String>,
    },
    /// everything: unstaged (+ staged when `includeStaged`) and untracked files
    #[serde(rename_all = "camelCase")]
    DiscardAll {
        #[serde(default)]
        include_staged: bool,
    },
    /// apply a (hunk) patch to the index (`cached`) or the working tree, optionally reversed
    #[serde(rename_all = "camelCase")]
    ApplyPatch {
        patch: String,
        #[serde(default)]
        cached: bool,
        #[serde(default)]
        reverse: bool,
    },
    #[serde(rename_all = "camelCase")]
    Commit {
        #[serde(default)]
        message: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        amend: bool,
        #[serde(default)]
        signoff: bool,
        #[serde(default)]
        no_verify: bool,
        #[serde(default)]
        allow_empty: bool,
    },
    UndoLastCommit,
    #[serde(rename_all = "camelCase")]
    Checkout {
        branch: String,
        #[serde(default)]
        mode: CheckoutMode,
    },
    /// check out a remote branch: switch to its local twin or create a tracking branch
    #[serde(rename_all = "camelCase")]
    CheckoutRemote {
        remote_branch: String,
        #[serde(default)]
        local_name: Option<String>,
        #[serde(default)]
        mode: CheckoutMode,
    },
    #[serde(rename_all = "camelCase")]
    CheckoutDetached {
        rev: String,
        #[serde(default)]
        mode: CheckoutMode,
    },
    #[serde(rename_all = "camelCase")]
    CreateBranch {
        name: String,
        #[serde(default)]
        start: Option<String>,
        #[serde(default)]
        checkout: bool,
    },
    #[serde(rename_all = "camelCase")]
    RenameBranch { from: String, to: String },
    #[serde(rename_all = "camelCase")]
    DeleteBranch {
        name: String,
        #[serde(default)]
        force: bool,
    },
    #[serde(rename_all = "camelCase")]
    DeleteRemoteBranch { remote: String, branch: String },
    #[serde(rename_all = "camelCase")]
    SetUpstream {
        branch: String,
        #[serde(default)]
        upstream: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Merge {
        rev: String,
        /// default | noFf | ffOnly | squash
        #[serde(default)]
        strategy: Option<String>,
        #[serde(default)]
        message: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Rebase {
        onto: String,
        #[serde(default)]
        autostash: bool,
    },
    ContinueOp { op: SeqOp },
    AbortOp { op: SeqOp },
    SkipOp { op: SeqOp },
    #[serde(rename_all = "camelCase")]
    CherryPick {
        revs: Vec<String>,
        #[serde(default)]
        no_commit: bool,
    },
    #[serde(rename_all = "camelCase")]
    Revert {
        rev: String,
        #[serde(default)]
        no_commit: bool,
    },
    #[serde(rename_all = "camelCase")]
    Reset {
        rev: String,
        /// soft | mixed | hard
        mode: String,
    },
    #[serde(rename_all = "camelCase")]
    StashPush {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        include_untracked: bool,
        #[serde(default)]
        keep_index: bool,
        #[serde(default)]
        staged: bool,
        #[serde(default)]
        paths: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    StashApply {
        index: u32,
        #[serde(default)]
        pop: bool,
        #[serde(default)]
        reinstate_index: bool,
    },
    StashDrop { index: u32 },
    StashBranch { index: u32, name: String },
    #[serde(rename_all = "camelCase")]
    CreateTag {
        name: String,
        #[serde(default)]
        rev: Option<String>,
        #[serde(default)]
        message: Option<String>,
    },
    DeleteTag { name: String },
    PushTag { remote: String, name: String },
    PushTags { remote: String },
    DeleteRemoteTag { remote: String, name: String },
    #[serde(rename_all = "camelCase")]
    Fetch {
        #[serde(default)]
        remote: Option<String>,
        #[serde(default)]
        all: bool,
        #[serde(default)]
        prune: bool,
        #[serde(default)]
        tags: bool,
    },
    #[serde(rename_all = "camelCase")]
    Pull {
        /// default | merge | rebase | ffOnly
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        autostash: bool,
    },
    #[serde(rename_all = "camelCase")]
    Push {
        #[serde(default)]
        remote: Option<String>,
        #[serde(default)]
        branch: Option<String>,
        /// none | lease | force
        #[serde(default)]
        force: Option<String>,
        #[serde(default)]
        follow_tags: bool,
        #[serde(default)]
        set_upstream: bool,
    },
    AddRemote { name: String, url: String },
    RemoveRemote { name: String },
    RenameRemote { from: String, to: String },
    #[serde(rename_all = "camelCase")]
    SetRemoteUrl {
        name: String,
        url: String,
        #[serde(default)]
        push: bool,
    },
    #[serde(rename_all = "camelCase")]
    SetConfig {
        key: String,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        global: bool,
    },
    /// take one side of a conflicted file and mark it resolved
    #[serde(rename_all = "camelCase")]
    Resolve { path: String, side: String },
    AddIgnore { pattern: String },
}

fn valid_name_chars(n: &str) -> bool {
    !n.is_empty() && !n.starts_with('-') && !n.contains(char::is_whitespace)
}

async fn check_branch_name(run: &mut Run, name: &str) -> Result<(), String> {
    if !valid_name_chars(name) {
        return Err(format!("\"{name}\" is not a valid branch name."));
    }
    let res = git(&run.root, &["check-ref-format", "--branch", name], DEFAULT_TIMEOUT).await;
    if res.ok() {
        Ok(())
    } else {
        Err(format!("\"{name}\" is not a valid branch name."))
    }
}

async fn has_head(root: &str) -> bool {
    git(root, &["rev-parse", "--verify", "-q", "HEAD"], DEFAULT_TIMEOUT).await.ok()
}

async fn ref_exists(root: &str, full_ref: &str) -> bool {
    git(root, &["show-ref", "--verify", "-q", full_ref], DEFAULT_TIMEOUT).await.ok()
}

async fn is_merge_commit(root: &str, rev: &str) -> bool {
    let res = git(root, &["rev-list", "--parents", "-n", "1", rev], DEFAULT_TIMEOUT).await;
    res.ok() && res.stdout.split_whitespace().count() > 2
}

/// Stash local changes before a branch switch (no-op on a clean tree).
async fn auto_stash(run: &mut Run, target: &str) -> Result<(), ExecResult> {
    let msg = format!("DevFlow: auto-stash before switching to {target}");
    let res = run.git(&["stash", "push", "--include-untracked", "-m", &msg], DEFAULT_TIMEOUT).await;
    if res.ok() {
        Ok(())
    } else {
        Err(res)
    }
}

async fn switch(run: &mut Run, args: &[&str], mode: CheckoutMode, label: &str) -> GitActionResult {
    if mode == CheckoutMode::Stash {
        if let Err(res) = auto_stash(run, label).await {
            let e = err_text(&res, "Could not stash local changes");
            return run.fail(e);
        }
    }
    let mut a: Vec<&str> = vec!["switch"];
    if mode == CheckoutMode::Force {
        a.push("--discard-changes");
    }
    a.extend_from_slice(args);
    let res = run.git(&a, DEFAULT_TIMEOUT).await;
    run.finish(&res, "Could not switch branches")
}

fn paths_args<'a>(base: &[&'a str], paths: &'a [String]) -> Vec<&'a str> {
    let mut a = base.to_vec();
    a.push("--");
    a.extend(paths.iter().map(String::as_str));
    a
}

async fn add_ignore_pattern(root: &str, pattern: &str) -> Result<bool, String> {
    let p = std::path::Path::new(root).join(".gitignore");
    let pat = pattern.trim();
    if pat.is_empty() || pat.contains('\n') {
        return Err("Enter a pattern.".into());
    }
    let cur = tokio::fs::read_to_string(&p).await.unwrap_or_default();
    if cur.lines().any(|l| l.trim() == pat) {
        return Ok(false);
    }
    let mut next = cur.clone();
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(pat);
    next.push('\n');
    tokio::fs::write(&p, next).await.map_err(|e| format!("Could not write .gitignore: {e}"))?;
    Ok(true)
}

pub async fn run_op(root: &str, op: Op) -> GitActionResult {
    let mut run = Run::new(root);
    let t = DEFAULT_TIMEOUT;
    match op {
        Op::Stage { paths, all } => {
            let res = if all || paths.is_empty() {
                run.git(&["add", "-A"], t).await
            } else {
                run.git(&paths_args(&["add"], &paths), t).await
            };
            run.finish(&res, "git add failed")
        }
        Op::Unstage { paths, all } => {
            let everything = all || paths.is_empty();
            let res = if has_head(root).await {
                if everything {
                    run.git(&["reset", "-q", "HEAD"], t).await
                } else {
                    run.git(&paths_args(&["reset", "-q", "HEAD"], &paths), t).await
                }
            } else if everything {
                run.git(&["rm", "-r", "-q", "--cached", "--", "."], t).await
            } else {
                run.git(&paths_args(&["rm", "-r", "-q", "--cached"], &paths), t).await
            };
            run.finish(&res, "Could not unstage")
        }
        Op::Discard { paths, untracked } => {
            if paths.is_empty() && untracked.is_empty() {
                return run.fail("Nothing to discard.");
            }
            if !paths.is_empty() {
                let res = run.git(&paths_args(&["checkout", "-q"], &paths), t).await;
                if !res.ok() {
                    return run.fail(err_text(&res, "Could not discard changes"));
                }
            }
            if !untracked.is_empty() {
                let res = run.git(&paths_args(&["clean", "-f", "-d", "-q"], &untracked), t).await;
                if !res.ok() {
                    return run.fail(err_text(&res, "Could not delete untracked files"));
                }
            }
            run.ok_text("Changes discarded.")
        }
        Op::DiscardAll { include_staged } => {
            let res = if include_staged && has_head(root).await {
                run.git(&["reset", "--hard", "-q"], t).await
            } else {
                run.git(&["checkout", "-q", "--", "."], t).await
            };
            if !res.ok() && !res.stderr.contains("did not match any") {
                return run.fail(err_text(&res, "Could not discard changes"));
            }
            let res = run.git(&["clean", "-f", "-d", "-q"], t).await;
            run.finish(&res, "Could not delete untracked files")
        }
        Op::ApplyPatch { patch, cached, reverse } => {
            if patch.trim().is_empty() {
                return run.fail("Empty patch.");
            }
            let file = std::env::temp_dir().join(format!("devflow-hunk-{}.patch", devflow_core::new_id()));
            let mut body = patch;
            if !body.ends_with('\n') {
                body.push('\n');
            }
            if let Err(e) = tokio::fs::write(&file, body).await {
                return run.fail(format!("Could not write the patch: {e}"));
            }
            let fp = file.to_string_lossy().to_string();
            let mut a = vec!["apply", "--recount", "--whitespace=nowarn"];
            if cached {
                a.push("--cached");
            }
            if reverse {
                a.push("--reverse");
            }
            a.push(&fp);
            let res = run.git(&a, t).await;
            let _ = tokio::fs::remove_file(&file).await;
            run.finish(&res, "The patch does not apply")
        }
        Op::Commit { message, body, amend, signoff, no_verify, allow_empty } => {
            let subject = message.trim().to_string();
            if subject.is_empty() && !amend {
                return run.fail("Commit message is required.");
            }
            let body = body.trim().to_string();
            let mut a: Vec<&str> = vec!["commit"];
            if subject.is_empty() {
                a.push("--no-edit");
            } else {
                a.extend(["-m", &subject]);
                if !body.is_empty() {
                    a.extend(["-m", &body]);
                }
            }
            if amend {
                a.push("--amend");
            }
            if signoff {
                a.push("--signoff");
            }
            if no_verify {
                a.push("--no-verify");
            }
            if allow_empty {
                a.push("--allow-empty");
            }
            let res = run.git(&a, LONG_TIMEOUT).await;
            run.finish(&res, "git commit failed")
        }
        Op::UndoLastCommit => {
            if !has_head(root).await {
                return run.fail("There is no commit to undo.");
            }
            let parent = git(root, &["rev-parse", "--verify", "-q", "HEAD~1"], t).await;
            let res = if parent.ok() {
                run.git(&["reset", "--soft", "HEAD~1"], t).await
            } else {
                // the very first commit: drop the branch ref, keep its files staged
                run.git(&["update-ref", "-d", "HEAD"], t).await
            };
            if res.ok() {
                run.ok_text("Last commit undone — its changes are staged.")
            } else {
                run.finish(&res, "Could not undo the last commit")
            }
        }
        Op::Checkout { branch, mode } => {
            let b = match safe_rev(&branch) {
                Ok(b) => b.to_string(),
                Err(e) => return run.fail(e),
            };
            switch(&mut run, &[&b], mode, &b).await
        }
        Op::CheckoutRemote { remote_branch, local_name, mode } => {
            let rb = match safe_rev(&remote_branch) {
                Ok(b) => b.to_string(),
                Err(e) => return run.fail(e),
            };
            let local = local_name
                .and_then(|n| nonempty(&n))
                .unwrap_or_else(|| rb.split_once('/').map(|(_, b)| b.to_string()).unwrap_or(rb.clone()));
            if let Err(e) = check_branch_name(&mut run, &local).await {
                return run.fail(e);
            }
            if ref_exists(root, &format!("refs/heads/{local}")).await {
                switch(&mut run, &[&local], mode, &local).await
            } else {
                switch(&mut run, &["-c", &local, "--track", &rb], mode, &local).await
            }
        }
        Op::CheckoutDetached { rev, mode } => {
            let r = match safe_rev(&rev) {
                Ok(r) => r.to_string(),
                Err(e) => return run.fail(e),
            };
            switch(&mut run, &["--detach", &r], mode, &r).await
        }
        Op::CreateBranch { name, start, checkout } => {
            let name = name.trim().to_string();
            if let Err(e) = check_branch_name(&mut run, &name).await {
                return run.fail(e);
            }
            let start = match start.as_deref().and_then(nonempty) {
                Some(s) => match safe_rev(&s) {
                    Ok(s) => Some(s.to_string()),
                    Err(e) => return run.fail(e),
                },
                None => None,
            };
            let mut a: Vec<&str> = if checkout { vec!["switch", "-c", &name] } else { vec!["branch", &name] };
            if let Some(s) = start.as_deref() {
                a.push(s);
            }
            let res = run.git(&a, t).await;
            run.finish(&res, "Could not create the branch")
        }
        Op::RenameBranch { from, to } => {
            let to = to.trim().to_string();
            if let Err(e) = check_branch_name(&mut run, &to).await {
                return run.fail(e);
            }
            let from = match safe_rev(&from) {
                Ok(f) => f.to_string(),
                Err(e) => return run.fail(e),
            };
            let res = run.git(&["branch", "-m", &from, &to], t).await;
            run.finish(&res, "Could not rename the branch")
        }
        Op::DeleteBranch { name, force } => {
            let n = match safe_rev(&name) {
                Ok(n) => n.to_string(),
                Err(e) => return run.fail(e),
            };
            let res = run.git(&["branch", if force { "-D" } else { "-d" }, &n], t).await;
            run.finish(&res, "Could not delete the branch")
        }
        Op::DeleteRemoteBranch { remote, branch } => {
            let (r, b) = match (safe_rev(&remote), safe_rev(&branch)) {
                (Ok(r), Ok(b)) => (r.to_string(), b.to_string()),
                (Err(e), _) | (_, Err(e)) => return run.fail(e),
            };
            let res = run.git(&["push", &r, "--delete", &b], NETWORK_TIMEOUT).await;
            run.finish(&res, "Could not delete the remote branch")
        }
        Op::SetUpstream { branch, upstream } => {
            let b = match safe_rev(&branch) {
                Ok(b) => b.to_string(),
                Err(e) => return run.fail(e),
            };
            let res = match upstream.as_deref().and_then(nonempty) {
                Some(u) => match safe_rev(&u) {
                    Ok(u) => run.git(&["branch", &format!("--set-upstream-to={u}"), &b], t).await,
                    Err(e) => return run.fail(e),
                },
                None => run.git(&["branch", "--unset-upstream", &b], t).await,
            };
            run.finish(&res, "Could not change the upstream")
        }
        Op::Merge { rev, strategy, message } => {
            let r = match safe_rev(&rev) {
                Ok(r) => r.to_string(),
                Err(e) => return run.fail(e),
            };
            let mut a: Vec<&str> = vec!["merge"];
            match strategy.as_deref() {
                Some("noFf") => a.push("--no-ff"),
                Some("ffOnly") => a.push("--ff-only"),
                Some("squash") => a.push("--squash"),
                _ => {}
            }
            let msg = message.as_deref().and_then(nonempty);
            if let Some(m) = msg.as_deref() {
                a.extend(["-m", m]);
            }
            a.push(&r);
            let res = run.git(&a, LONG_TIMEOUT).await;
            run.finish(&res, "Merge failed")
        }
        Op::Rebase { onto, autostash } => {
            let o = match safe_rev(&onto) {
                Ok(o) => o.to_string(),
                Err(e) => return run.fail(e),
            };
            let mut a = vec!["rebase"];
            if autostash {
                a.push("--autostash");
            }
            a.push(&o);
            let res = run.git(&a, LONG_TIMEOUT).await;
            run.finish(&res, "Rebase failed")
        }
        Op::ContinueOp { op } => {
            let res = run.git(&[op.cmd(), "--continue"], LONG_TIMEOUT).await;
            run.finish(&res, "Could not continue")
        }
        Op::AbortOp { op } => {
            let res = run.git(&[op.cmd(), "--abort"], t).await;
            run.finish(&res, "Could not abort")
        }
        Op::SkipOp { op } => {
            if op == SeqOp::Merge {
                return run.fail("A merge cannot skip — continue or abort it.");
            }
            let res = run.git(&[op.cmd(), "--skip"], LONG_TIMEOUT).await;
            run.finish(&res, "Could not skip")
        }
        Op::CherryPick { revs, no_commit } => {
            let mut list = vec![];
            for r in &revs {
                match safe_rev(r) {
                    Ok(r) => list.push(r.to_string()),
                    Err(e) => return run.fail(e),
                }
            }
            if list.is_empty() {
                return run.fail("Pick at least one commit.");
            }
            let merge = list.len() == 1 && is_merge_commit(root, &list[0]).await;
            let mut a: Vec<&str> = vec!["cherry-pick"];
            if no_commit {
                a.push("--no-commit");
            }
            if merge {
                a.extend(["-m", "1"]);
            }
            a.extend(list.iter().map(String::as_str));
            let res = run.git(&a, LONG_TIMEOUT).await;
            run.finish(&res, "Cherry-pick failed")
        }
        Op::Revert { rev, no_commit } => {
            let r = match safe_rev(&rev) {
                Ok(r) => r.to_string(),
                Err(e) => return run.fail(e),
            };
            let mut a: Vec<&str> = vec!["revert"];
            a.push(if no_commit { "--no-commit" } else { "--no-edit" });
            if is_merge_commit(root, &r).await {
                a.extend(["-m", "1"]);
            }
            a.push(&r);
            let res = run.git(&a, LONG_TIMEOUT).await;
            run.finish(&res, "Revert failed")
        }
        Op::Reset { rev, mode } => {
            let r = match safe_rev(&rev) {
                Ok(r) => r.to_string(),
                Err(e) => return run.fail(e),
            };
            let flag = match mode.as_str() {
                "soft" => "--soft",
                "hard" => "--hard",
                "mixed" => "--mixed",
                other => return run.fail(format!("Unknown reset mode: {other}")),
            };
            let res = run.git(&["reset", flag, &r], t).await;
            run.finish(&res, "Reset failed")
        }
        Op::StashPush { message, include_untracked, keep_index, staged, paths } => {
            let mut a: Vec<&str> = vec!["stash", "push"];
            if include_untracked {
                a.push("--include-untracked");
            }
            if keep_index {
                a.push("--keep-index");
            }
            if staged {
                a.push("--staged");
            }
            let msg = message.as_deref().and_then(nonempty);
            if let Some(m) = msg.as_deref() {
                a.extend(["-m", m]);
            }
            if !paths.is_empty() {
                a.push("--");
                a.extend(paths.iter().map(String::as_str));
            }
            let res = run.git(&a, t).await;
            if res.ok() && js_trim(or_str(&res.stdout, &res.stderr)).starts_with("No local changes") {
                return run.fail("No local changes to stash.");
            }
            run.finish(&res, "Could not stash")
        }
        Op::StashApply { index, pop, reinstate_index } => {
            let s = format!("stash@{{{index}}}");
            let mut a: Vec<&str> = vec!["stash", if pop { "pop" } else { "apply" }];
            if reinstate_index {
                a.push("--index");
            }
            a.push(&s);
            let res = run.git(&a, t).await;
            run.finish(&res, "Could not apply the stash")
        }
        Op::StashDrop { index } => {
            let s = format!("stash@{{{index}}}");
            let res = run.git(&["stash", "drop", &s], t).await;
            run.finish(&res, "Could not drop the stash")
        }
        Op::StashBranch { index, name } => {
            let name = name.trim().to_string();
            if let Err(e) = check_branch_name(&mut run, &name).await {
                return run.fail(e);
            }
            let s = format!("stash@{{{index}}}");
            let res = run.git(&["stash", "branch", &name, &s], t).await;
            run.finish(&res, "Could not create a branch from the stash")
        }
        Op::CreateTag { name, rev, message } => {
            let name = name.trim().to_string();
            if !valid_name_chars(&name)
                || !git(root, &["check-ref-format", &format!("refs/tags/{name}")], t).await.ok()
            {
                return run.fail(format!("\"{name}\" is not a valid tag name."));
            }
            let msg = message.as_deref().and_then(nonempty);
            let target = match rev.as_deref().and_then(nonempty) {
                Some(r) => match safe_rev(&r) {
                    Ok(r) => Some(r.to_string()),
                    Err(e) => return run.fail(e),
                },
                None => None,
            };
            let mut a: Vec<&str> = vec!["tag"];
            if let Some(m) = msg.as_deref() {
                a.extend(["-a", &name, "-m", m]);
            } else {
                a.push(&name);
            }
            if let Some(r) = target.as_deref() {
                a.push(r);
            }
            let res = run.git(&a, t).await;
            run.finish(&res, "Could not create the tag")
        }
        Op::DeleteTag { name } => {
            let n = match safe_rev(&name) {
                Ok(n) => n.to_string(),
                Err(e) => return run.fail(e),
            };
            let res = run.git(&["tag", "-d", &n], t).await;
            run.finish(&res, "Could not delete the tag")
        }
        Op::PushTag { remote, name } => {
            let (r, n) = match (safe_rev(&remote), safe_rev(&name)) {
                (Ok(r), Ok(n)) => (r.to_string(), n.to_string()),
                (Err(e), _) | (_, Err(e)) => return run.fail(e),
            };
            let res = run.git(&["push", &r, &format!("refs/tags/{n}")], NETWORK_TIMEOUT).await;
            run.finish(&res, "Could not push the tag")
        }
        Op::PushTags { remote } => {
            let r = match safe_rev(&remote) {
                Ok(r) => r.to_string(),
                Err(e) => return run.fail(e),
            };
            let res = run.git(&["push", &r, "--tags"], NETWORK_TIMEOUT).await;
            run.finish(&res, "Could not push tags")
        }
        Op::DeleteRemoteTag { remote, name } => {
            let (r, n) = match (safe_rev(&remote), safe_rev(&name)) {
                (Ok(r), Ok(n)) => (r.to_string(), n.to_string()),
                (Err(e), _) | (_, Err(e)) => return run.fail(e),
            };
            let res = run.git(&["push", &r, "--delete", &format!("refs/tags/{n}")], NETWORK_TIMEOUT).await;
            run.finish(&res, "Could not delete the remote tag")
        }
        Op::Fetch { remote, all, prune, tags } => {
            let mut a: Vec<String> = vec!["fetch".into()];
            if all {
                a.push("--all".into());
            }
            if prune {
                a.push("--prune".into());
            }
            if tags {
                a.push("--tags".into());
            }
            if !all {
                if let Some(r) = remote.as_deref().and_then(nonempty) {
                    match safe_rev(&r) {
                        Ok(r) => a.push(r.to_string()),
                        Err(e) => return run.fail(e),
                    }
                }
            }
            let refs: Vec<&str> = a.iter().map(String::as_str).collect();
            let res = run.git(&refs, NETWORK_TIMEOUT).await;
            if res.ok() {
                let out = js_trim(or_str(&res.stderr, &res.stdout)).to_string();
                run.ok_text(if out.is_empty() { "Already up to date with the remote.".into() } else { out })
            } else {
                run.finish(&res, "git fetch failed")
            }
        }
        Op::Pull { mode, autostash } => {
            let mut a: Vec<&str> = vec!["pull"];
            match mode.as_deref() {
                Some("merge") => a.push("--no-rebase"),
                Some("rebase") => a.push("--rebase"),
                Some("ffOnly") => a.push("--ff-only"),
                _ => {}
            }
            if autostash {
                a.push("--autostash");
            }
            let res = run.git(&a, LONG_TIMEOUT).await;
            run.finish(&res, "git pull failed")
        }
        Op::Push { remote, branch, force, follow_tags, set_upstream } => {
            let remote = match remote.as_deref().and_then(nonempty) {
                Some(r) => match safe_rev(&r) {
                    Ok(r) => Some(r.to_string()),
                    Err(e) => return run.fail(e),
                },
                None => None,
            };
            let branch = match branch.as_deref().and_then(nonempty) {
                Some(b) => match safe_rev(&b) {
                    Ok(b) => Some(b.to_string()),
                    Err(e) => return run.fail(e),
                },
                None => None,
            };
            let mut a: Vec<String> = vec!["push".into()];
            match force.as_deref() {
                Some("lease") => a.push("--force-with-lease".into()),
                Some("force") => a.push("--force".into()),
                _ => {}
            }
            if follow_tags {
                a.push("--follow-tags".into());
            }
            if let Some(b) = branch {
                if set_upstream {
                    a.push("-u".into());
                }
                a.push(remote.unwrap_or_else(|| "origin".into()));
                a.push(b);
            } else {
                let upstream =
                    git(root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"], t).await;
                if !upstream.ok() || set_upstream || remote.is_some() {
                    // first push of this branch (or an explicit remote): publish HEAD and track it
                    a.push("-u".into());
                    a.push(remote.unwrap_or_else(|| "origin".into()));
                    a.push("HEAD".into());
                }
            }
            let refs: Vec<&str> = a.iter().map(String::as_str).collect();
            let res = run.git(&refs, NETWORK_TIMEOUT).await;
            run.finish(&res, "git push failed")
        }
        Op::AddRemote { name, url } => {
            let (name, url) = (name.trim().to_string(), url.trim().to_string());
            if !valid_name_chars(&name) {
                return run.fail("Enter a remote name (letters, digits, - and _).");
            }
            if !is_remote_url(&url) {
                return run.fail("Enter a valid git URL (https://…, git@…, or ssh://…).");
            }
            let res = run.git(&["remote", "add", &name, &url], t).await;
            run.finish(&res, "Could not add the remote")
        }
        Op::RemoveRemote { name } => {
            let n = match safe_rev(&name) {
                Ok(n) => n.to_string(),
                Err(e) => return run.fail(e),
            };
            let res = run.git(&["remote", "remove", &n], t).await;
            run.finish(&res, "Could not remove the remote")
        }
        Op::RenameRemote { from, to } => {
            let (f, to) = (from.trim().to_string(), to.trim().to_string());
            if !valid_name_chars(&f) || !valid_name_chars(&to) {
                return run.fail("Enter a valid remote name.");
            }
            let res = run.git(&["remote", "rename", &f, &to], t).await;
            run.finish(&res, "Could not rename the remote")
        }
        Op::SetRemoteUrl { name, url, push } => {
            let (n, url) = (name.trim().to_string(), url.trim().to_string());
            if !valid_name_chars(&n) {
                return run.fail("Enter a valid remote name.");
            }
            if !is_remote_url(&url) {
                return run.fail("Enter a valid git URL (https://…, git@…, or ssh://…).");
            }
            let mut a = vec!["remote", "set-url"];
            if push {
                a.push("--push");
            }
            a.extend([n.as_str(), url.as_str()]);
            let res = run.git(&a, t).await;
            run.finish(&res, "Could not change the remote URL")
        }
        Op::SetConfig { key, value, global } => {
            let k = key.trim().to_lowercase();
            if !CONFIG_KEYS.contains(&k.as_str()) {
                return run.fail(format!("{key} cannot be changed here."));
            }
            let scope = if global { "--global" } else { "--local" };
            match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                Some(v) => {
                    let res = run.git(&["config", scope, &k, v], t).await;
                    run.finish(&res, "Could not save the setting")
                }
                None => {
                    let res = run.git(&["config", scope, "--unset", &k], t).await;
                    // exit 5 = the key was not set — nothing to do
                    if res.ok() || res.code == 5 {
                        run.ok_text(format!("{k} unset"))
                    } else {
                        run.finish(&res, "Could not reset the setting")
                    }
                }
            }
        }
        Op::Resolve { path, side } => {
            let flag = match side.as_str() {
                "ours" => "--ours",
                "theirs" => "--theirs",
                _ => return run.fail("Pick ours or theirs."),
            };
            let co = run.git(&["checkout", flag, "--", &path], t).await;
            let res = if co.ok() {
                run.git(&["add", "--", &path], t).await
            } else if co.stderr.contains("does not have") {
                // that side deleted the file — take the deletion
                run.git(&["rm", "-q", "--", &path], t).await
            } else {
                co
            };
            run.finish(&res, "Could not resolve the conflict")
        }
        Op::AddIgnore { pattern } => match add_ignore_pattern(root, &pattern).await {
            Ok(true) => run.ok_text(format!("Added {} to .gitignore", pattern.trim())),
            Ok(false) => run.ok_text(format!("{} is already in .gitignore", pattern.trim())),
            Err(e) => run.fail(e),
        },
    }
}

/// Lock the repo, run the op from the top level, drop the cached status.
pub async fn run_op_locked(project_path: &str, op: Op) -> GitActionResult {
    let root = match toplevel(project_path).await {
        Ok(r) => r,
        Err(e) => return GitActionResult::fail(e),
    };
    let lock = repo_lock(project_path);
    let _guard = lock.lock().await;
    let res = run_op(&root, op).await;
    invalidate(project_path);
    res
}

// ================================================================ registration

/// Register a read channel: `(projectId, …)` → `{ ok: true, data }` | `{ ok: false, error }`.
fn reader<F, Fut>(channel: &'static str, f: F)
where
    F: Fn(String, Args) -> Fut + Send + Sync + Clone + 'static,
    Fut: std::future::Future<Output = Result<Value, String>> + Send + 'static,
{
    handle(channel, move |a: Args| {
        let f = f.clone();
        async move {
            let id = a.str(0)?;
            let Some(p) = store::project(&id) else {
                return Ok(json!({ "ok": false, "error": "Project not found" }));
            };
            let root = match toplevel(&p.path).await {
                Ok(r) => r,
                Err(e) => return Ok(json!({ "ok": false, "error": e })),
            };
            Ok(match f(root, a).await {
                Ok(v) => json!({ "ok": true, "data": v }),
                Err(e) => json!({ "ok": false, "error": e }),
            })
        }
    });
}

pub fn register() {
    reader("git:branches", |root, _a| async move { branches(&root).await });
    reader("git:log", |root, a| async move { log(&root, a.opt::<LogOpts>(1).unwrap_or_default()).await });
    reader("git:commit", |root, a| async move { commit_detail(&root, &a.str(1)?).await });
    reader("git:diff", |root, a| async move {
        let req: DiffReq = a.get(1)?;
        diff(&root, req, a.opt::<DiffOpts>(2).unwrap_or_default()).await
    });
    reader("git:compare", |root, a| async move { compare(&root, &a.str(1)?, &a.str(2)?).await });
    reader("git:stashes", |root, _a| async move { stashes(&root).await });
    reader("git:stashFiles", |root, a| async move { stash_files(&root, a.get::<u32>(1)?).await });
    reader("git:tags", |root, _a| async move { tags(&root).await });
    reader("git:remotes", |root, _a| async move {
        remotes(&root).await.map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
    });
    reader("git:config", |root, _a| async move { config(&root).await });
    reader("git:readIgnore", |root, _a| async move { read_ignore(&root).await });
    reader("git:writeIgnore", |root, a| async move { write_ignore(&root, &a.str(1)?).await });

    handle("git:op", |a: Args| async move {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else {
            return Ok(json!({ "ok": false, "error": "Project not found" }));
        };
        let op: Op = match serde_json::from_value(a.raw(1).clone()) {
            Ok(op) => op,
            Err(e) => return Ok(json!({ "ok": false, "error": format!("Invalid git operation: {e}") })),
        };
        serde_json::to_value(run_op_locked(&p.path, op).await).map_err(|e| e.to_string())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorations() {
        let (r, head) = parse_decorations(
            "HEAD -> refs/heads/main, refs/remotes/origin/main, refs/remotes/origin/HEAD, tag: refs/tags/v1.0, refs/stash",
        );
        assert!(head);
        let got: Vec<(&str, &str)> = r.iter().map(|x| (x.kind.as_str(), x.name.as_str())).collect();
        assert_eq!(got, vec![("branch", "main"), ("remote", "origin/main"), ("tag", "v1.0")]);
        let (r, head) = parse_decorations("HEAD, refs/heads/feature/x");
        assert!(head);
        assert_eq!(r[0].kind, "head");
        assert_eq!(r[1].name, "feature/x");
        assert_eq!(parse_decorations("").0.len(), 0);
    }

    #[test]
    fn log_records() {
        let out = format!(
            "{a}\x1f{p}\x1fAda\x1fada@x.io\x1f1700000000\x1fBob\x1f1700000100\x1fHEAD -> refs/heads/main\x1fFix: thing\x1e\n{b}\x1f\x1fAda\x1fada@x.io\x1f1690000000\x1fAda\x1f1690000000\x1f\x1fInitial\x1e\n",
            a = "a".repeat(40),
            p = format!("{} {}", "b".repeat(40), "c".repeat(40)),
            b = "b".repeat(40)
        );
        let c = parse_log(&out);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].parents.len(), 2);
        assert_eq!(c[0].short_sha, "aaaaaaa");
        assert_eq!(c[0].date, 1_700_000_000_000);
        assert_eq!(c[0].committed, 1_700_000_100_000);
        assert!(c[0].is_head);
        assert_eq!(c[0].subject, "Fix: thing");
        assert!(c[1].parents.is_empty());
        assert!(!c[1].is_head);
    }

    #[test]
    fn track_and_branches() {
        assert_eq!(parse_track("ahead 1, behind 2"), (1, 2, false));
        assert_eq!(parse_track("behind 4"), (0, 4, false));
        assert_eq!(parse_track("gone"), (0, 0, true));
        assert_eq!(parse_track(""), (0, 0, false));
        let out = [
            "*\x1frefs/heads/main\x1fmain\x1fabc\x1forigin/main\x1fahead 2\x1f1700000000\x1fAda\x1fsubj\x1f",
            " \x1frefs/heads/feat/x\x1ffeat/x\x1fdef\x1f\x1f\x1f1700000001\x1fBob\x1fwip\x1f",
            " \x1frefs/remotes/origin/HEAD\x1forigin\x1fabc\x1f\x1f\x1f1700000000\x1fAda\x1fsubj\x1frefs/remotes/origin/main",
            " \x1frefs/remotes/origin/feat/y\x1forigin/feat/y\x1f123\x1f\x1f\x1f1700000002\x1fCy\x1fy\x1f",
        ]
        .join("\n");
        let b = parse_branches(&out);
        assert_eq!(b.len(), 3);
        assert!(b[0].is_current && !b[0].is_remote);
        assert_eq!(b[0].upstream.as_deref(), Some("origin/main"));
        assert_eq!(b[0].ahead, 2);
        assert_eq!(b[1].branch, "feat/x");
        assert!(b[1].upstream.is_none());
        assert!(b[2].is_remote);
        assert_eq!(b[2].remote.as_deref(), Some("origin"));
        assert_eq!(b[2].branch, "feat/y");
        assert_eq!(b[2].name, "origin/feat/y");
    }

    #[test]
    fn numstat_and_name_status() {
        let ns = parse_name_status_z("M\0src/a.ts\0R087\0old name.ts\0new name.ts\0A\0b.bin\0D\0gone.ts\0");
        assert_eq!(ns.len(), 4);
        assert_eq!(ns[1], ("R".into(), Some("old name.ts".into()), "new name.ts".into()));
        let num = parse_numstat_z("3\t1\tsrc/a.ts\0" .to_string().as_str());
        assert_eq!(num.get("src/a.ts"), Some(&(3, 1, false)));
        let num = parse_numstat_z("2\t2\t\0old name.ts\0new name.ts\0-\t-\tb.bin\0");
        assert_eq!(num.get("new name.ts"), Some(&(2, 2, false)));
        assert_eq!(num.get("b.bin"), Some(&(0, 0, true)));
    }

    #[test]
    fn stash_tags_remotes_config() {
        let s = parse_stashes("stash@{0}\x1fabc\x1fOn main: before refactor\x1f1700000000\nstash@{1}\x1fdef\x1fWIP on feat/x: 1234567 subj\x1f1690000000\n");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].branch.as_deref(), Some("main"));
        assert_eq!(s[0].message, "before refactor");
        assert_eq!(s[1].index, 1);
        assert_eq!(s[1].message, "1234567 subj");

        let t = parse_tags("v1.0\x1ftag\x1ftagobj\x1fcommit1\x1f1700000000\x1fRelease 1.0\x1fAda\x1f\nlight\x1fcommit\x1fcommit2\x1f\x1f1690000000\x1fsubj\x1f\x1fBob\n");
        assert_eq!(t[0].sha, "commit1");
        assert!(t[0].annotated);
        assert_eq!(t[0].tagger.as_deref(), Some("Ada"));
        assert_eq!(t[1].sha, "commit2");
        assert_eq!(t[1].tagger.as_deref(), Some("Bob"));

        let r = parse_remotes(
            "origin\thttps://github.com/Ada/app.git (fetch)\norigin\thttps://github.com/Ada/app.git (push)\nup\tgit@gitlab.com:x/y.git (fetch)\nup\tgit@gitlab.com:x/y.git (push)\n",
        );
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].github.as_ref().map(GhRepo::slug).as_deref(), Some("Ada/app"));
        assert_eq!(r[0].web_url.as_deref(), Some("https://github.com/Ada/app"));
        assert!(r[1].github.is_none());

        let c = parse_config_z("user.name\nAda Lovelace\0remote.origin.url\nhttps://tok@github.com/x\0Pull.Rebase\ntrue\0");
        assert_eq!(c.get("user.name").and_then(Value::as_str), Some("Ada Lovelace"));
        assert_eq!(c.get("pull.rebase").and_then(Value::as_str), Some("true"));
        assert!(c.get("remote.origin.url").is_none());
    }

    #[test]
    fn github_urls() {
        let p = |u: &str| parse_github_url(u).map(|r| (r.host, r.owner, r.name));
        let gh = |o: &str, n: &str| Some(("github.com".to_string(), o.to_string(), n.to_string()));
        assert_eq!(p("https://github.com/MiladClark/blog-iranrender.git"), gh("MiladClark", "blog-iranrender"));
        assert_eq!(p("https://user:tok@github.com/a/b"), gh("a", "b"));
        assert_eq!(p("git@github.com:a/b.git"), gh("a", "b"));
        assert_eq!(p("ssh://git@ssh.github.com:443/a/b.git"), gh("a", "b"));
        assert_eq!(p("https://github.com/a/b/"), gh("a", "b"));
        assert_eq!(
            p("https://github.acme.io/team/app.git"),
            Some(("github.acme.io".into(), "team".into(), "app".into()))
        );
        assert_eq!(p("https://gitlab.com/a/b.git"), None);
        assert_eq!(p("C:\\repos\\x"), None);
        assert_eq!(p("https://github.com/onlyowner"), None);
        let r = parse_github_url("https://github.acme.io/team/app").unwrap();
        assert_eq!(r.repo_arg(), "github.acme.io/team/app");
        assert_eq!(parse_github_url("git@github.com:a/b.git").unwrap().repo_arg(), "a/b");
    }

    #[test]
    fn patch_cap_and_op_json() {
        let (p, t) = cap_patch("line1\nline2\nline3\n".into(), 9);
        assert_eq!(p, "line1\n");
        assert!(t);
        let (p, t) = cap_patch("short".into(), 100);
        assert_eq!(p, "short");
        assert!(!t);

        let op: Op = serde_json::from_value(json!({ "type": "checkoutRemote", "remoteBranch": "origin/x", "mode": "stash" })).unwrap();
        assert!(matches!(op, Op::CheckoutRemote { ref remote_branch, mode: CheckoutMode::Stash, .. } if remote_branch == "origin/x"));
        let op: Op = serde_json::from_value(json!({ "type": "abortOp", "op": "cherry-pick" })).unwrap();
        assert!(matches!(op, Op::AbortOp { op: SeqOp::CherryPick }));
        let op: Op = serde_json::from_value(json!({ "type": "undoLastCommit" })).unwrap();
        assert!(matches!(op, Op::UndoLastCommit));
        let req: DiffReq = serde_json::from_value(json!({ "kind": "index", "path": "b", "origPath": "a" })).unwrap();
        assert!(matches!(req, DiffReq::Index { ref orig_path, .. } if orig_path.as_deref() == Some("a")));
        let req: DiffReq = serde_json::from_value(json!({ "kind": "range", "from": "main", "to": "dev" })).unwrap();
        assert!(matches!(req, DiffReq::Range { three_dot: true, .. }));
        assert!(safe_rev("--upload-pack=x").is_err());
        assert!(safe_rev("main").is_ok());
        assert_eq!(show_cmd(&["commit", "-m", "two words"]), "git commit -m \"two words\"");
    }

    /// Full round trip against the real git binary in a temp repo (skipped without git).
    #[tokio::test]
    async fn real_repo_workspace_round_trip() {
        let t = crate::detect::tests::TempDir::new("gitops");
        let cwd = t.str();
        if !git(&cwd, &["--version"], DEFAULT_TIMEOUT).await.ok() {
            return;
        }
        let g = |args: &'static [&'static str]| {
            let cwd = cwd.clone();
            async move { git(&cwd, args, DEFAULT_TIMEOUT).await }
        };
        assert!(g(&["init", "-q", "-b", "main"]).await.ok());
        assert!(g(&["config", "user.name", "Test"]).await.ok());
        assert!(g(&["config", "user.email", "t@example.com"]).await.ok());
        assert!(g(&["config", "commit.gpgsign", "false"]).await.ok());
        let root = toplevel(&cwd).await.unwrap();

        // empty repo: history is empty, not an error
        let l = log(&root, LogOpts { all: true, ..Default::default() }).await.unwrap();
        assert_eq!(l["commits"].as_array().unwrap().len(), 0);

        std::fs::write(t.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let d = diff(&root, DiffReq::Worktree { path: "a.txt".into(), untracked: true }, DiffOpts::default())
            .await
            .unwrap();
        assert!(d["patch"].as_str().unwrap().contains("+one"));

        assert!(run_op(&root, Op::Stage { paths: vec!["a.txt".into()], all: false }).await.ok);
        let r = run_op(
            &root,
            Op::Commit {
                message: "First".into(),
                body: "Body text".into(),
                amend: false,
                signoff: false,
                no_verify: false,
                allow_empty: false,
            },
        )
        .await;
        assert!(r.ok, "{r:?}");
        assert!(r.command.unwrap().starts_with("git commit -m First"));

        // modify → hunk staging through applyPatch
        std::fs::write(t.path().join("a.txt"), "one\nTWO\nthree\n").unwrap();
        let d = diff(&root, DiffReq::Worktree { path: "a.txt".into(), untracked: false }, DiffOpts::default())
            .await
            .unwrap();
        let patch = d["patch"].as_str().unwrap().to_string();
        assert!(patch.contains("-two") && patch.contains("+TWO"));
        let r = run_op(&root, Op::ApplyPatch { patch: patch.clone(), cached: true, reverse: false }).await;
        assert!(r.ok, "{r:?}");
        let staged = diff(&root, DiffReq::Index { path: "a.txt".into(), orig_path: None }, DiffOpts::default())
            .await
            .unwrap();
        assert!(staged["patch"].as_str().unwrap().contains("+TWO"));
        assert!(run_op(&root, Op::ApplyPatch { patch, cached: true, reverse: true }).await.ok);
        assert!(run_op(&root, Op::Stage { paths: vec![], all: true }).await.ok);
        assert!(
            run_op(
                &root,
                Op::Commit {
                    message: "Second".into(),
                    body: String::new(),
                    amend: false,
                    signoff: true,
                    no_verify: true,
                    allow_empty: false
                }
            )
            .await
            .ok
        );

        // branches, compare, merge
        assert!(run_op(&root, Op::CreateBranch { name: "feat/x".into(), start: None, checkout: true }).await.ok);
        assert!(!run_op(&root, Op::CreateBranch { name: "bad name".into(), start: None, checkout: false }).await.ok);
        std::fs::write(t.path().join("b.txt"), "b\n").unwrap();
        assert!(run_op(&root, Op::Stage { paths: vec![], all: true }).await.ok);
        assert!(
            run_op(
                &root,
                Op::Commit {
                    message: "Feature".into(),
                    body: String::new(),
                    amend: false,
                    signoff: false,
                    no_verify: false,
                    allow_empty: false
                }
            )
            .await
            .ok
        );
        let b = branches(&root).await.unwrap();
        let local = b["local"].as_array().unwrap();
        assert_eq!(local.len(), 2);
        assert!(local.iter().any(|x| x["name"] == "feat/x" && x["isCurrent"] == true));

        let c = compare(&root, "main", "feat/x").await.unwrap();
        assert_eq!(c["ahead"], 1);
        assert_eq!(c["behind"], 0);
        assert_eq!(c["files"][0]["path"], "b.txt");
        assert_eq!(c["files"][0]["status"], "A");

        assert!(run_op(&root, Op::Checkout { branch: "main".into(), mode: CheckoutMode::Carry }).await.ok);
        let r = run_op(&root, Op::Merge { rev: "feat/x".into(), strategy: Some("noFf".into()), message: None }).await;
        assert!(r.ok, "{r:?}");

        let l = log(&root, LogOpts { all: true, ..Default::default() }).await.unwrap();
        let commits = l["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 4);
        assert_eq!(commits[0]["parents"].as_array().unwrap().len(), 2, "merge commit first");
        assert_eq!(commits[0]["isHead"], true);
        let searched = log(&root, LogOpts { all: true, search: Some("feature".into()), ..Default::default() })
            .await
            .unwrap();
        assert_eq!(searched["commits"].as_array().unwrap().len(), 1);
        let paged = log(&root, LogOpts { all: true, limit: Some(2), ..Default::default() }).await.unwrap();
        assert_eq!(paged["hasMore"], true);

        // commit detail (root + normal)
        let first = commits.last().unwrap()["sha"].as_str().unwrap().to_string();
        let d = commit_detail(&root, &first).await.unwrap();
        assert_eq!(d["subject"], "First");
        assert_eq!(d["body"], "Body text");
        assert_eq!(d["files"][0]["path"], "a.txt");
        assert_eq!(d["files"][0]["additions"], 3);
        let cd = diff(
            &root,
            DiffReq::Commit { sha: first.clone(), parent: None, path: Some("a.txt".into()), old_path: None },
            DiffOpts::default(),
        )
        .await
        .unwrap();
        assert!(cd["patch"].as_str().unwrap().contains("+three"));

        // stash with an untracked file
        std::fs::write(t.path().join("a.txt"), "changed\n").unwrap();
        std::fs::write(t.path().join("new.txt"), "n\n").unwrap();
        let r = run_op(
            &root,
            Op::StashPush {
                message: Some("wip".into()),
                include_untracked: true,
                keep_index: false,
                staged: false,
                paths: vec![],
            },
        )
        .await;
        assert!(r.ok, "{r:?}");
        let s = stashes(&root).await.unwrap();
        assert_eq!(s[0]["message"], "wip");
        let sf = stash_files(&root, 0).await.unwrap();
        let files = sf["files"].as_array().unwrap();
        assert!(files.iter().any(|f| f["path"] == "new.txt" && f["untracked"] == true));
        let sd = diff(&root, DiffReq::Stash { index: 0, path: Some("new.txt".into()), untracked: true }, DiffOpts::default())
            .await
            .unwrap();
        assert!(sd["patch"].as_str().unwrap().contains("+n"));
        assert!(run_op(&root, Op::StashApply { index: 0, pop: true, reinstate_index: false }).await.ok);
        assert_eq!(stashes(&root).await.unwrap().as_array().unwrap().len(), 0);

        // discard (tracked + untracked) and the auto-stash checkout path
        let r = run_op(&root, Op::Discard { paths: vec!["a.txt".into()], untracked: vec!["new.txt".into()] }).await;
        assert!(r.ok, "{r:?}");
        assert!(!t.path().join("new.txt").exists());
        assert_eq!(std::fs::read_to_string(t.path().join("a.txt")).unwrap().replace("\r\n", "\n"), "one\nTWO\nthree\n");

        // tags
        assert!(run_op(&root, Op::CreateTag { name: "v1.0".into(), rev: None, message: Some("Release".into()) }).await.ok);
        let tg = tags(&root).await.unwrap();
        assert_eq!(tg[0]["name"], "v1.0");
        assert_eq!(tg[0]["annotated"], true);
        assert!(run_op(&root, Op::DeleteTag { name: "v1.0".into() }).await.ok);

        // remotes + config + ignore
        assert!(run_op(&root, Op::AddRemote { name: "origin".into(), url: "https://github.com/a/b.git".into() }).await.ok);
        let rm = remotes(&root).await.unwrap();
        assert_eq!(rm[0].github.as_ref().unwrap().slug(), "a/b");
        assert!(run_op(&root, Op::SetConfig { key: "pull.rebase".into(), value: Some("true".into()), global: false }).await.ok);
        assert!(!run_op(&root, Op::SetConfig { key: "remote.origin.url".into(), value: Some("x".into()), global: false }).await.ok);
        let cfg = config(&root).await.unwrap();
        assert_eq!(cfg["local"]["pull.rebase"], "true");
        assert!(run_op(&root, Op::SetConfig { key: "pull.rebase".into(), value: None, global: false }).await.ok);
        assert!(run_op(&root, Op::AddIgnore { pattern: "dist/".into() }).await.ok);
        assert!(run_op(&root, Op::AddIgnore { pattern: "dist/".into() }).await.output.unwrap().contains("already"));
        assert!(read_ignore(&root).await.unwrap()["content"].as_str().unwrap().contains("dist/"));

        // undo last commit keeps the changes staged
        let r = run_op(&root, Op::UndoLastCommit).await;
        assert!(r.ok, "{r:?}");
        assert!(run_op(&root, Op::DeleteBranch { name: "feat/x".into(), force: true }).await.ok);
        assert!(run_op(&root, Op::Reset { rev: "HEAD".into(), mode: "bogus".into() }).await.error.is_some());
    }

    #[tokio::test]
    async fn real_repo_conflict_and_operation_state() {
        let t = crate::detect::tests::TempDir::new("gitops-conflict");
        let cwd = t.str();
        if !git(&cwd, &["--version"], DEFAULT_TIMEOUT).await.ok() {
            return;
        }
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "t@example.com"],
            &["config", "commit.gpgsign", "false"],
        ] {
            assert!(git(&cwd, args, DEFAULT_TIMEOUT).await.ok());
        }
        let root = toplevel(&cwd).await.unwrap();
        let commit = |msg: &'static str| Op::Commit {
            message: msg.into(),
            body: String::new(),
            amend: false,
            signoff: false,
            no_verify: false,
            allow_empty: false,
        };
        std::fs::write(t.path().join("f.txt"), "base\n").unwrap();
        assert!(run_op(&root, Op::Stage { paths: vec![], all: true }).await.ok);
        assert!(run_op(&root, commit("base")).await.ok);
        assert!(run_op(&root, Op::CreateBranch { name: "other".into(), start: None, checkout: true }).await.ok);
        std::fs::write(t.path().join("f.txt"), "theirs\n").unwrap();
        assert!(run_op(&root, Op::Stage { paths: vec![], all: true }).await.ok);
        assert!(run_op(&root, commit("theirs")).await.ok);
        assert!(run_op(&root, Op::Checkout { branch: "main".into(), mode: CheckoutMode::Carry }).await.ok);
        std::fs::write(t.path().join("f.txt"), "ours\n").unwrap();
        assert!(run_op(&root, Op::Stage { paths: vec![], all: true }).await.ok);
        assert!(run_op(&root, commit("ours")).await.ok);

        let m = run_op(&root, Op::Merge { rev: "other".into(), strategy: None, message: None }).await;
        assert!(!m.ok);
        let st = crate::git::get_git_status(&cwd, true).await;
        assert_eq!(st.operation.as_deref(), Some("merge"));
        assert_eq!(st.conflicted_count, 1);
        assert_eq!(st.unstaged[0].conflict.as_deref(), Some("UU"));

        assert!(run_op(&root, Op::Resolve { path: "f.txt".into(), side: "theirs".into() }).await.ok);
        let r = run_op(&root, Op::ContinueOp { op: SeqOp::Merge }).await;
        assert!(r.ok, "{r:?}");
        let st = crate::git::get_git_status(&cwd, true).await;
        assert!(st.operation.is_none());
        assert_eq!(std::fs::read_to_string(t.path().join("f.txt")).unwrap().trim(), "theirs");

        // a conflicting carry-checkout fails, the stash mode succeeds
        assert!(run_op(&root, Op::CreateBranch { name: "side".into(), start: Some("HEAD~1".into()), checkout: false }).await.ok);
        std::fs::write(t.path().join("f.txt"), "dirty\n").unwrap();
        let r = run_op(&root, Op::Checkout { branch: "side".into(), mode: CheckoutMode::Carry }).await;
        assert!(!r.ok);
        let r = run_op(&root, Op::Checkout { branch: "side".into(), mode: CheckoutMode::Stash }).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(stashes(&root).await.unwrap().as_array().unwrap().len(), 1);
        assert!(run_op(&root, Op::Checkout { branch: "main".into(), mode: CheckoutMode::Force }).await.ok);
    }
}
