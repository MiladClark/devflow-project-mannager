//! GitHub for the Git workspace, through the GitHub CLI (`gh`): sign-in state,
//! repository overview, pull requests (list / detail / diff / create /
//! checkout / merge / review / comment / close / reopen / ready / edit),
//! Actions runs and issues.
//!
//! DevFlow never sees a token: `gh` keeps its own credentials (keyring) and
//! the user signs in with `gh auth login`. Every call names the repository
//! explicitly (`-R`, parsed from the chosen remote's URL) so `gh` never has to
//! ask which remote is the default one.

use std::path::Path;
use std::time::Duration;

use devflow_core::{handle, store, Args, Value};
use serde::Deserialize;
use serde_json::json;

use crate::exec::{exec_tool, ExecResult};
use crate::git::{git, invalidate, repo_lock, GitActionResult, DEFAULT_TIMEOUT};
use crate::git_ops::{cap_patch, parse_github_url, toplevel, GhRepo, MAX_PATCH_BYTES};
use crate::jsutil::{js_trim, or_str};

const GH_TIMEOUT: Duration = Duration::from_millis(90_000);
const GH_LONG_TIMEOUT: Duration = Duration::from_millis(180_000);

pub const PR_LIST_FIELDS: &str = "number,title,state,isDraft,author,headRefName,baseRefName,createdAt,updatedAt,url,reviewDecision,labels,additions,deletions,changedFiles,statusCheckRollup,isCrossRepository,headRepositoryOwner,reviewRequests,assignees,mergeable,milestone";
pub const PR_VIEW_FIELDS: &str = "number,title,body,state,isDraft,author,headRefName,headRefOid,baseRefName,createdAt,updatedAt,closedAt,mergedAt,mergedBy,url,reviewDecision,mergeable,mergeStateStatus,additions,deletions,changedFiles,labels,assignees,reviewRequests,reviews,latestReviews,comments,commits,files,statusCheckRollup,milestone,isCrossRepository,headRepositoryOwner,maintainerCanModify,autoMergeRequest,closingIssuesReferences";
pub const REPO_FIELDS: &str = "nameWithOwner,name,owner,description,url,sshUrl,homepageUrl,isPrivate,visibility,isFork,parent,isArchived,defaultBranchRef,stargazerCount,forkCount,watchers,primaryLanguage,licenseInfo,pushedAt,createdAt,diskUsage,viewerPermission,viewerHasStarred,squashMergeAllowed,mergeCommitAllowed,rebaseMergeAllowed,deleteBranchOnMerge,viewerDefaultMergeMethod,hasIssuesEnabled,hasWikiEnabled,hasDiscussionsEnabled,repositoryTopics,latestRelease,issues,pullRequests";
pub const REPO_META_FIELDS: &str = "assignableUsers,labels,pullRequestTemplates,milestones";
pub const RUN_FIELDS: &str = "databaseId,number,displayTitle,name,workflowName,status,conclusion,event,headBranch,headSha,createdAt,updatedAt,startedAt,url,attempt";
pub const ISSUE_FIELDS: &str = "number,title,state,stateReason,author,labels,assignees,createdAt,updatedAt,closedAt,url,milestone";

pub const NOT_INSTALLED: &str = "GitHub CLI (gh) is not installed. Install it from App & Tools, then sign in with `gh auth login`.";
pub const NOT_SIGNED_IN: &str = "You are not signed in to the GitHub CLI. Run `gh auth login` in a terminal, then refresh.";

/// `gh args…` in `cwd`, never prompting, no colors, no update notices.
async fn gh(cwd: &str, args: &[String], timeout: Duration) -> ExecResult {
    exec_tool(
        "gh",
        args,
        timeout,
        Some(Path::new(cwd)),
        &[
            ("GH_PROMPT_DISABLED", "1"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
            ("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1"),
            ("GH_SPINNER_DISABLED", "1"),
            ("NO_COLOR", "1"),
            ("CLICOLOR", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ],
    )
    .await
}

/// A friendly message for a failed `gh` call.
pub fn gh_error(res: &ExecResult) -> String {
    if res.not_found {
        return NOT_INSTALLED.into();
    }
    let e = js_trim(or_str(&res.stderr, &res.stdout)).to_string();
    let l = e.to_lowercase();
    if l.contains("gh auth login") || l.contains("not logged into") || l.contains("authentication required") {
        return NOT_SIGNED_IN.into();
    }
    if l.contains("could not resolve to a repository") {
        return format!("GitHub could not find this repository, or your account has no access to it.\n{e}");
    }
    if e.is_empty() {
        format!("gh exited with code {}", res.code)
    } else {
        e
    }
}

fn show_cmd(args: &[String]) -> String {
    let mut s = String::from("gh");
    for a in args {
        s.push(' ');
        if a.is_empty() || a.contains(|c: char| c.is_whitespace() || c == '"') {
            // bodies can be long — keep the log line readable
            let shown: String = a.chars().take(60).collect();
            let more = if a.chars().count() > 60 { "…" } else { "" };
            s.push('"');
            s.push_str(&shown.replace('"', "\\\"").replace('\n', "⏎"));
            s.push_str(more);
            s.push('"');
        } else {
            s.push_str(a);
        }
    }
    s
}

/// The GitHub repository behind `remote` (default: origin, else the first
/// remote that points at GitHub).
pub async fn target_repo(root: &str, remote: Option<&str>) -> Result<(GhRepo, String), String> {
    if let Some(r) = remote.map(str::trim).filter(|r| !r.is_empty()) {
        if r.starts_with('-') {
            return Err("Invalid remote name.".into());
        }
        let res = git(root, &["remote", "get-url", r], DEFAULT_TIMEOUT).await;
        let url = js_trim(&res.stdout).to_string();
        if !res.ok() || url.is_empty() {
            return Err(format!("The remote \"{r}\" does not exist."));
        }
        return parse_github_url(&url)
            .map(|g| (g, r.to_string()))
            .ok_or_else(|| format!("The remote \"{r}\" ({url}) is not a GitHub repository."));
    }
    let res = git(root, &["remote", "-v"], DEFAULT_TIMEOUT).await;
    let remotes = crate::git_ops::parse_remotes(&res.stdout);
    if let Some(o) = remotes.iter().find(|r| r.name == "origin").and_then(|r| r.github.clone().map(|g| (g, "origin".to_string()))) {
        return Ok(o);
    }
    remotes
        .into_iter()
        .find_map(|r| r.github.map(|g| (g, r.name)))
        .ok_or_else(|| "This repository has no GitHub remote. Add one in Git → Settings → Remotes.".into())
}

async fn gh_json(root: &str, args: Vec<String>) -> Result<Value, String> {
    let res = gh(root, &args, GH_TIMEOUT).await;
    if !res.ok() {
        return Err(gh_error(&res));
    }
    serde_json::from_str(&res.stdout).map_err(|e| format!("Unexpected gh output: {e}"))
}

fn s(v: &str) -> String {
    v.to_string()
}

// ================================================================ status

/// Parse `gh auth status --json hosts` → accounts.
pub fn parse_auth_hosts(stdout: &str) -> Vec<Value> {
    let Ok(v) = serde_json::from_str::<Value>(stdout) else { return vec![] };
    let mut out = vec![];
    if let Some(hosts) = v.get("hosts").and_then(Value::as_object) {
        for (host, entries) in hosts {
            for e in entries.as_array().into_iter().flatten() {
                out.push(json!({
                    "host": e.get("host").and_then(Value::as_str).unwrap_or(host),
                    "login": e.get("login").and_then(Value::as_str).unwrap_or(""),
                    "active": e.get("active").and_then(Value::as_bool).unwrap_or(false),
                    "state": e.get("state").and_then(Value::as_str).unwrap_or(""),
                    "error": e.get("error").and_then(Value::as_str),
                    "scopes": e.get("scopes").and_then(Value::as_str).unwrap_or(""),
                    "tokenSource": e.get("tokenSource").and_then(Value::as_str).unwrap_or(""),
                    "gitProtocol": e.get("gitProtocol").and_then(Value::as_str).unwrap_or(""),
                }));
            }
        }
    }
    out
}

pub async fn status(root: &str, remote: Option<&str>) -> Value {
    let ver = gh(root, &[s("--version")], DEFAULT_TIMEOUT).await;
    let repo = target_repo(root, remote).await;
    let (repo_v, repo_err) = match &repo {
        Ok((g, r)) => (
            json!({ "host": g.host, "owner": g.owner, "name": g.name, "slug": g.slug(), "url": g.web_url(), "remote": r }),
            Value::Null,
        ),
        Err(e) => (Value::Null, Value::String(e.clone())),
    };
    if ver.not_found {
        return json!({ "installed": false, "authenticated": false, "accounts": [], "repo": repo_v, "repoError": repo_err });
    }
    let version = ver.stdout.lines().next().unwrap_or("").trim().to_string();
    let auth = gh(root, &[s("auth"), s("status"), s("--json"), s("hosts")], GH_TIMEOUT).await;
    let accounts = parse_auth_hosts(&auth.stdout);
    let host = repo.as_ref().map(|(g, _)| g.host.clone()).unwrap_or_else(|_| "github.com".into());
    let active = accounts
        .iter()
        .find(|a| a["host"] == host.as_str() && a["active"] == true && a["state"] == "success")
        .cloned();
    json!({
        "installed": true,
        "version": version,
        "authenticated": active.is_some(),
        "login": active.as_ref().and_then(|a| a["login"].as_str()),
        "host": host,
        "accounts": accounts,
        "repo": repo_v,
        "repoError": repo_err,
    })
}

// ================================================================ reads

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PrListOpts {
    pub remote: Option<String>,
    /// open | closed | merged | all
    pub state: Option<String>,
    /// all | mine | review | assigned
    pub filter: Option<String>,
    pub search: Option<String>,
    pub limit: Option<u32>,
    pub base: Option<String>,
    pub head: Option<String>,
}

pub fn pr_list_args(repo: &str, o: &PrListOpts) -> Vec<String> {
    let state = match o.state.as_deref() {
        Some("closed") => "closed",
        Some("merged") => "merged",
        Some("all") => "all",
        _ => "open",
    };
    let mut a = vec![
        s("pr"),
        s("list"),
        s("-R"),
        s(repo),
        s("--state"),
        s(state),
        s("--limit"),
        o.limit.unwrap_or(50).clamp(1, 200).to_string(),
        s("--json"),
        s(PR_LIST_FIELDS),
    ];
    let mut search: Vec<String> = vec![];
    match o.filter.as_deref() {
        Some("mine") => a.extend([s("--author"), s("@me")]),
        Some("assigned") => a.extend([s("--assignee"), s("@me")]),
        Some("review") => search.push(s("review-requested:@me")),
        _ => {}
    }
    if let Some(q) = o.search.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        search.push(q.to_string());
    }
    if !search.is_empty() {
        a.extend([s("--search"), search.join(" ")]);
    }
    if let Some(b) = o.base.as_deref().filter(|b| !b.is_empty()) {
        a.extend([s("--base"), s(b)]);
    }
    if let Some(h) = o.head.as_deref().filter(|h| !h.is_empty()) {
        a.extend([s("--head"), s(h)]);
    }
    a
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListOpts {
    pub remote: Option<String>,
    pub state: Option<String>,
    pub filter: Option<String>,
    pub search: Option<String>,
    pub branch: Option<String>,
    pub limit: Option<u32>,
}

pub fn issue_list_args(repo: &str, o: &ListOpts) -> Vec<String> {
    let state = match o.state.as_deref() {
        Some("closed") => "closed",
        Some("all") => "all",
        _ => "open",
    };
    let mut a = vec![
        s("issue"),
        s("list"),
        s("-R"),
        s(repo),
        s("--state"),
        s(state),
        s("--limit"),
        o.limit.unwrap_or(50).clamp(1, 200).to_string(),
        s("--json"),
        s(ISSUE_FIELDS),
    ];
    match o.filter.as_deref() {
        Some("mine") => a.extend([s("--author"), s("@me")]),
        Some("assigned") => a.extend([s("--assignee"), s("@me")]),
        _ => {}
    }
    if let Some(q) = o.search.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        a.extend([s("--search"), s(q)]);
    }
    a
}

pub fn run_list_args(repo: &str, o: &ListOpts) -> Vec<String> {
    let mut a = vec![
        s("run"),
        s("list"),
        s("-R"),
        s(repo),
        s("--limit"),
        o.limit.unwrap_or(30).clamp(1, 100).to_string(),
        s("--json"),
        s(RUN_FIELDS),
    ];
    if let Some(b) = o.branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        a.extend([s("--branch"), s(b)]);
    }
    a
}

// ================================================================ ops

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum GhOp {
    #[serde(rename_all = "camelCase")]
    PrCreate {
        base: String,
        head: String,
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        draft: bool,
        #[serde(default)]
        reviewers: Vec<String>,
        #[serde(default)]
        assignees: Vec<String>,
        #[serde(default)]
        labels: Vec<String>,
        #[serde(default)]
        milestone: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    PrCheckout {
        number: u64,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        force: bool,
    },
    #[serde(rename_all = "camelCase")]
    PrMerge {
        number: u64,
        /// merge | squash | rebase
        method: String,
        #[serde(default)]
        delete_branch: bool,
        #[serde(default)]
        auto: bool,
        #[serde(default)]
        admin: bool,
        #[serde(default)]
        subject: Option<String>,
        #[serde(default)]
        body: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    PrReview {
        number: u64,
        /// approve | requestChanges | comment
        event: String,
        #[serde(default)]
        body: String,
    },
    #[serde(rename_all = "camelCase")]
    PrComment { number: u64, body: String },
    #[serde(rename_all = "camelCase")]
    PrClose {
        number: u64,
        #[serde(default)]
        comment: Option<String>,
        #[serde(default)]
        delete_branch: bool,
    },
    #[serde(rename_all = "camelCase")]
    PrReopen { number: u64 },
    #[serde(rename_all = "camelCase")]
    PrReady {
        number: u64,
        #[serde(default)]
        undo: bool,
    },
    #[serde(rename_all = "camelCase")]
    PrEdit {
        number: u64,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        base: Option<String>,
        #[serde(default)]
        add_reviewers: Vec<String>,
        #[serde(default)]
        remove_reviewers: Vec<String>,
        #[serde(default)]
        add_labels: Vec<String>,
        #[serde(default)]
        remove_labels: Vec<String>,
        #[serde(default)]
        add_assignees: Vec<String>,
        #[serde(default)]
        remove_assignees: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    RunRerun {
        id: u64,
        #[serde(default)]
        failed_only: bool,
    },
    #[serde(rename_all = "camelCase")]
    RunCancel { id: u64 },
}

impl GhOp {
    /// ops that change the local repository (checkout, merge --delete-branch)
    fn touches_repo(&self) -> bool {
        matches!(self, GhOp::PrCheckout { .. } | GhOp::PrMerge { delete_branch: true, .. })
    }
}

fn clean_list(v: &[String]) -> Option<String> {
    let items: Vec<&str> = v.iter().map(|x| x.trim()).filter(|x| !x.is_empty() && !x.starts_with('-')).collect();
    if items.is_empty() {
        None
    } else {
        Some(items.join(","))
    }
}

/// The `gh` argv for an op against `repo` (an `-R` value).
pub fn op_args(repo: &str, op: &GhOp) -> Result<Vec<String>, String> {
    let r = |cmd: &[&str]| -> Vec<String> {
        let mut a: Vec<String> = cmd.iter().map(|x| x.to_string()).collect();
        a.extend([s("-R"), s(repo)]);
        a
    };
    let a = match op {
        GhOp::PrCreate { base, head, title, body, draft, reviewers, assignees, labels, milestone } => {
            if title.trim().is_empty() {
                return Err("A pull request needs a title.".into());
            }
            if base.trim().is_empty() || head.trim().is_empty() || base.starts_with('-') || head.starts_with('-') {
                return Err("Pick a base and a head branch.".into());
            }
            let mut a = r(&["pr", "create"]);
            a.extend([s("--base"), s(base.trim()), s("--head"), s(head.trim()), s("--title"), s(title.trim())]);
            a.extend([s("--body"), body.clone()]);
            if *draft {
                a.push(s("--draft"));
            }
            if let Some(x) = clean_list(reviewers) {
                a.extend([s("--reviewer"), x]);
            }
            if let Some(x) = clean_list(assignees) {
                a.extend([s("--assignee"), x]);
            }
            if let Some(x) = clean_list(labels) {
                a.extend([s("--label"), x]);
            }
            if let Some(m) = milestone.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                a.extend([s("--milestone"), s(m)]);
            }
            a
        }
        GhOp::PrCheckout { number, branch, force } => {
            let mut a = r(&["pr", "checkout", &number.to_string()]);
            if let Some(b) = branch.as_deref().map(str::trim).filter(|b| !b.is_empty() && !b.starts_with('-')) {
                a.extend([s("--branch"), s(b)]);
            }
            if *force {
                a.push(s("--force"));
            }
            a
        }
        GhOp::PrMerge { number, method, delete_branch, auto, admin, subject, body } => {
            let flag = match method.as_str() {
                "merge" => "--merge",
                "squash" => "--squash",
                "rebase" => "--rebase",
                other => return Err(format!("Unknown merge method: {other}")),
            };
            let mut a = r(&["pr", "merge", &number.to_string(), flag]);
            if *delete_branch {
                a.push(s("--delete-branch"));
            }
            if *auto {
                a.push(s("--auto"));
            }
            if *admin {
                a.push(s("--admin"));
            }
            if let Some(x) = subject.as_deref().filter(|x| !x.trim().is_empty()) {
                a.extend([s("--subject"), s(x)]);
            }
            if let Some(x) = body.as_deref().filter(|x| !x.trim().is_empty()) {
                a.extend([s("--body"), s(x)]);
            }
            a
        }
        GhOp::PrReview { number, event, body } => {
            let flag = match event.as_str() {
                "approve" => "--approve",
                "requestChanges" => "--request-changes",
                "comment" => "--comment",
                other => return Err(format!("Unknown review: {other}")),
            };
            if flag != "--approve" && body.trim().is_empty() {
                return Err("Write a review comment.".into());
            }
            let mut a = r(&["pr", "review", &number.to_string(), flag]);
            if !body.trim().is_empty() {
                a.extend([s("--body"), body.clone()]);
            }
            a
        }
        GhOp::PrComment { number, body } => {
            if body.trim().is_empty() {
                return Err("Write a comment.".into());
            }
            let mut a = r(&["pr", "comment", &number.to_string()]);
            a.extend([s("--body"), body.clone()]);
            a
        }
        GhOp::PrClose { number, comment, delete_branch } => {
            let mut a = r(&["pr", "close", &number.to_string()]);
            if let Some(c) = comment.as_deref().filter(|c| !c.trim().is_empty()) {
                a.extend([s("--comment"), s(c)]);
            }
            if *delete_branch {
                a.push(s("--delete-branch"));
            }
            a
        }
        GhOp::PrReopen { number } => r(&["pr", "reopen", &number.to_string()]),
        GhOp::PrReady { number, undo } => {
            let mut a = r(&["pr", "ready", &number.to_string()]);
            if *undo {
                a.push(s("--undo"));
            }
            a
        }
        GhOp::PrEdit {
            number,
            title,
            body,
            base,
            add_reviewers,
            remove_reviewers,
            add_labels,
            remove_labels,
            add_assignees,
            remove_assignees,
        } => {
            let mut a = r(&["pr", "edit", &number.to_string()]);
            let before = a.len();
            if let Some(t) = title.as_deref().filter(|t| !t.trim().is_empty()) {
                a.extend([s("--title"), s(t.trim())]);
            }
            if let Some(b) = body.as_deref() {
                a.extend([s("--body"), s(b)]);
            }
            if let Some(b) = base.as_deref().map(str::trim).filter(|b| !b.is_empty() && !b.starts_with('-')) {
                a.extend([s("--base"), s(b)]);
            }
            for (flag, list) in [
                ("--add-reviewer", add_reviewers),
                ("--remove-reviewer", remove_reviewers),
                ("--add-label", add_labels),
                ("--remove-label", remove_labels),
                ("--add-assignee", add_assignees),
                ("--remove-assignee", remove_assignees),
            ] {
                if let Some(x) = clean_list(list) {
                    a.extend([s(flag), x]);
                }
            }
            if a.len() == before {
                return Err("Nothing to change.".into());
            }
            a
        }
        GhOp::RunRerun { id, failed_only } => {
            let mut a = r(&["run", "rerun", &id.to_string()]);
            if *failed_only {
                a.push(s("--failed"));
            }
            a
        }
        GhOp::RunCancel { id } => r(&["run", "cancel", &id.to_string()]),
    };
    Ok(a)
}

pub async fn run_gh_op(project_path: &str, op: GhOp, remote: Option<String>) -> GitActionResult {
    let root = match toplevel(project_path).await {
        Ok(r) => r,
        Err(e) => return GitActionResult::fail(e),
    };
    let repo = match target_repo(&root, remote.as_deref()).await {
        Ok((g, _)) => g,
        Err(e) => return GitActionResult::fail(e),
    };
    let args = match op_args(&repo.repo_arg(), &op) {
        Ok(a) => a,
        Err(e) => return GitActionResult::fail(e),
    };
    let lock = if op.touches_repo() { Some(repo_lock(project_path)) } else { None };
    let _guard = match &lock {
        Some(l) => Some(l.lock().await),
        None => None,
    };
    let timeout = if matches!(op, GhOp::PrCreate { .. } | GhOp::PrCheckout { .. }) { GH_LONG_TIMEOUT } else { GH_TIMEOUT };
    let res = gh(&root, &args, timeout).await;
    if op.touches_repo() {
        invalidate(project_path);
    }
    let command = Some(show_cmd(&args));
    if res.ok() {
        GitActionResult {
            ok: true,
            output: Some(js_trim(or_str(&res.stdout, &res.stderr)).to_string()),
            error: None,
            command,
        }
    } else {
        GitActionResult { ok: false, output: None, error: Some(gh_error(&res)), command }
    }
}

// ================================================================ registration

/// `(projectId, …)` → `{ ok: true, data }` | `{ ok: false, error }`, with the repo top level.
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

async fn repo_arg(root: &str, remote: Option<String>) -> Result<String, String> {
    target_repo(root, remote.as_deref()).await.map(|(g, _)| g.repo_arg())
}

pub fn register() {
    reader("gh:status", |root, a| async move { Ok(status(&root, a.opt_str(1).as_deref()).await) });
    reader("gh:repo", |root, a| async move {
        let repo = repo_arg(&root, a.opt_str(1)).await?;
        gh_json(&root, vec![s("repo"), s("view"), repo, s("--json"), s(REPO_FIELDS)]).await
    });
    reader("gh:repoMeta", |root, a| async move {
        let repo = repo_arg(&root, a.opt_str(1)).await?;
        gh_json(&root, vec![s("repo"), s("view"), repo, s("--json"), s(REPO_META_FIELDS)]).await
    });
    reader("gh:prs", |root, a| async move {
        let o: PrListOpts = a.opt(1).unwrap_or_default();
        let repo = repo_arg(&root, o.remote.clone()).await?;
        gh_json(&root, pr_list_args(&repo, &o)).await
    });
    reader("gh:pr", |root, a| async move {
        let n: u64 = a.get(1)?;
        let repo = repo_arg(&root, a.opt_str(2)).await?;
        gh_json(&root, vec![s("pr"), s("view"), n.to_string(), s("-R"), repo, s("--json"), s(PR_VIEW_FIELDS)]).await
    });
    reader("gh:prDiff", |root, a| async move {
        let n: u64 = a.get(1)?;
        let repo = repo_arg(&root, a.opt_str(2)).await?;
        let res = gh(&root, &[s("pr"), s("diff"), n.to_string(), s("-R"), repo, s("--color"), s("never")], GH_TIMEOUT).await;
        if !res.ok() {
            return Err(gh_error(&res));
        }
        let (patch, truncated) = cap_patch(res.stdout, MAX_PATCH_BYTES);
        Ok(json!({ "patch": patch, "truncated": truncated }))
    });
    reader("gh:runs", |root, a| async move {
        let o: ListOpts = a.opt(1).unwrap_or_default();
        let repo = repo_arg(&root, o.remote.clone()).await?;
        gh_json(&root, run_list_args(&repo, &o)).await
    });
    reader("gh:issues", |root, a| async move {
        let o: ListOpts = a.opt(1).unwrap_or_default();
        let repo = repo_arg(&root, o.remote.clone()).await?;
        gh_json(&root, issue_list_args(&repo, &o)).await
    });

    handle("gh:op", |a: Args| async move {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else {
            return Ok(json!({ "ok": false, "error": "Project not found" }));
        };
        let op: GhOp = match serde_json::from_value(a.raw(1).clone()) {
            Ok(op) => op,
            Err(e) => return Ok(json!({ "ok": false, "error": format!("Invalid GitHub operation: {e}") })),
        };
        serde_json::to_value(run_gh_op(&p.path, op, a.opt_str(2)).await).map_err(|e| e.to_string())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_hosts() {
        let a = parse_auth_hosts(
            r#"{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"ada","tokenSource":"keyring","scopes":"repo, workflow","gitProtocol":"https"},{"state":"error","error":"bad token","active":false,"host":"github.com","login":"old","tokenSource":"keyring","gitProtocol":"ssh"}]}}"#,
        );
        assert_eq!(a.len(), 2);
        assert_eq!(a[0]["login"], "ada");
        assert_eq!(a[0]["active"], true);
        assert_eq!(a[1]["error"], "bad token");
        assert!(parse_auth_hosts(r#"{"hosts":{}}"#).is_empty());
        assert!(parse_auth_hosts("not json").is_empty());
    }

    #[test]
    fn errors() {
        let nf = ExecResult { code: -1, not_found: true, ..Default::default() };
        assert_eq!(gh_error(&nf), NOT_INSTALLED);
        let na = ExecResult { code: 4, stderr: "To get started with GitHub CLI, please run:  gh auth login\n".into(), ..Default::default() };
        assert_eq!(gh_error(&na), NOT_SIGNED_IN);
        let other = ExecResult { code: 1, stderr: "pull request #9 not found\n".into(), ..Default::default() };
        assert_eq!(gh_error(&other), "pull request #9 not found");
    }

    #[test]
    fn list_args() {
        let a = pr_list_args(
            "o/r",
            &PrListOpts { state: Some("merged".into()), filter: Some("review".into()), search: Some("fix".into()), ..Default::default() },
        );
        assert_eq!(&a[..6], &["pr", "list", "-R", "o/r", "--state", "merged"]);
        let i = a.iter().position(|x| x == "--search").unwrap();
        assert_eq!(a[i + 1], "review-requested:@me fix");
        let a = pr_list_args("o/r", &PrListOpts { filter: Some("mine".into()), limit: Some(9999), ..Default::default() });
        assert!(a.windows(2).any(|w| w == ["--author", "@me"]));
        assert!(a.windows(2).any(|w| w == ["--limit", "200"]));
        let r = run_list_args("h/o/r", &ListOpts { branch: Some("main".into()), ..Default::default() });
        assert!(r.windows(2).any(|w| w == ["--branch", "main"]));
        let i = issue_list_args("o/r", &ListOpts { state: Some("all".into()), filter: Some("assigned".into()), ..Default::default() });
        assert!(i.windows(2).any(|w| w == ["--assignee", "@me"]));
    }

    #[test]
    fn op_argv() {
        let op: GhOp = serde_json::from_value(json!({
            "type": "prCreate", "base": "main", "head": "feat/x", "title": "Add x", "body": "Why\nand how",
            "draft": true, "reviewers": ["ada", " ", "-x"], "labels": ["bug", "ui"]
        }))
        .unwrap();
        let a = op_args("o/r", &op).unwrap();
        assert_eq!(&a[..4], &["pr", "create", "-R", "o/r"]);
        assert!(a.windows(2).any(|w| w == ["--head", "feat/x"]));
        assert!(a.windows(2).any(|w| w == ["--body", "Why\nand how"]));
        assert!(a.windows(2).any(|w| w == ["--reviewer", "ada"]));
        assert!(a.windows(2).any(|w| w == ["--label", "bug,ui"]));
        assert!(a.contains(&"--draft".to_string()));

        let m: GhOp = serde_json::from_value(json!({ "type": "prMerge", "number": 7, "method": "squash", "deleteBranch": true })).unwrap();
        assert!(m.touches_repo());
        assert_eq!(op_args("o/r", &m).unwrap(), vec!["pr", "merge", "7", "--squash", "-R", "o/r", "--delete-branch"]);
        let bad: GhOp = serde_json::from_value(json!({ "type": "prMerge", "number": 7, "method": "octopus" })).unwrap();
        assert!(op_args("o/r", &bad).is_err());

        let rv: GhOp = serde_json::from_value(json!({ "type": "prReview", "number": 3, "event": "requestChanges", "body": "" })).unwrap();
        assert!(op_args("o/r", &rv).is_err());
        let ap: GhOp = serde_json::from_value(json!({ "type": "prReview", "number": 3, "event": "approve" })).unwrap();
        assert_eq!(op_args("o/r", &ap).unwrap(), vec!["pr", "review", "3", "--approve", "-R", "o/r"]);

        let e: GhOp = serde_json::from_value(json!({ "type": "prEdit", "number": 3 })).unwrap();
        assert!(op_args("o/r", &e).is_err());
        let e: GhOp = serde_json::from_value(json!({ "type": "prEdit", "number": 3, "addLabels": ["a"] })).unwrap();
        assert!(op_args("o/r", &e).unwrap().windows(2).any(|w| w == ["--add-label", "a"]));

        let rr: GhOp = serde_json::from_value(json!({ "type": "runRerun", "id": 42, "failedOnly": true })).unwrap();
        assert_eq!(op_args("o/r", &rr).unwrap(), vec!["run", "rerun", "42", "-R", "o/r", "--failed"]);
        assert_eq!(show_cmd(&[s("pr"), s("comment"), s("a \"quoted\" body")]), "gh pr comment \"a \\\"quoted\\\" body\"");
    }

    #[tokio::test]
    async fn target_repo_from_remotes() {
        let t = crate::detect::tests::TempDir::new("gh-target");
        let cwd = t.str();
        if !git(&cwd, &["--version"], DEFAULT_TIMEOUT).await.ok() {
            return;
        }
        assert!(git(&cwd, &["init", "-q"], DEFAULT_TIMEOUT).await.ok());
        assert!(target_repo(&cwd, None).await.is_err());
        assert!(git(&cwd, &["remote", "add", "upstream", "git@github.com:org/app.git"], DEFAULT_TIMEOUT).await.ok());
        let (g, r) = target_repo(&cwd, None).await.unwrap();
        assert_eq!((g.slug().as_str(), r.as_str()), ("org/app", "upstream"));
        assert!(git(&cwd, &["remote", "add", "origin", "https://github.com/me/app.git"], DEFAULT_TIMEOUT).await.ok());
        let (g, r) = target_repo(&cwd, None).await.unwrap();
        assert_eq!((g.slug().as_str(), r.as_str()), ("me/app", "origin"));
        let (g, _) = target_repo(&cwd, Some("upstream")).await.unwrap();
        assert_eq!(g.slug(), "org/app");
        assert!(target_repo(&cwd, Some("nope")).await.is_err());
        // gh status works (installed or not) and reports the repo
        let st = status(&cwd, None).await;
        assert_eq!(st["repo"]["slug"], "me/app");
    }
}
