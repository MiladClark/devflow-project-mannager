//! Compose projects (from container labels + `docker compose ls`) and
//! project-level actions (`docker compose -p <name> up -d | down | restart | stop`).
//! On a remote context the CLI runs on the server through `devflow_remote::exec`
//! (every word single-quoted for the server's `sh`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use bollard::query_parameters::ListContainersOptions;
use devflow_core::{proc, store};
use parking_lot::Mutex;
use serde::Deserialize;

use crate::client::{docker_for, timed, T_QUICK};
use crate::context::{self, Target};
use crate::convert::{
    combined_status, parent_dir, project_for_dir, split_config_files, summary_state, LABEL_CONFIG_FILES,
    LABEL_ENV_FILE, LABEL_PROJECT, LABEL_WORKING_DIR,
};
use crate::types::{ActionResult, ComposeProjectInfo};
use crate::validate;

const T_LS: Duration = Duration::from_secs(15);
const T_UP: Duration = Duration::from_secs(15 * 60);
const T_OTHER: Duration = Duration::from_secs(5 * 60);

/// What the labels of a project's containers tell us.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LabelProject {
    pub name: String,
    pub states: Vec<String>,
    pub config_files: Vec<String>,
    pub working_dir: Option<String>,
    pub env_files: Vec<String>,
}

/// Group containers (label maps + state) by `com.docker.compose.project`.
pub fn group_by_project<'a>(
    containers: impl IntoIterator<Item = (&'a HashMap<String, String>, &'a str)>,
) -> BTreeMap<String, LabelProject> {
    let mut out: BTreeMap<String, LabelProject> = BTreeMap::new();
    for (labels, state) in containers {
        let Some(name) = labels.get(LABEL_PROJECT).map(|s| s.trim()).filter(|s| !s.is_empty()) else { continue };
        let p = out.entry(name.to_string()).or_insert_with(|| LabelProject { name: name.to_string(), ..Default::default() });
        p.states.push(state.to_string());
        for f in labels.get(LABEL_CONFIG_FILES).map(|s| split_config_files(s)).unwrap_or_default() {
            if !p.config_files.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                p.config_files.push(f);
            }
        }
        for f in labels.get(LABEL_ENV_FILE).map(|s| split_config_files(s)).unwrap_or_default() {
            if !p.env_files.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                p.env_files.push(f);
            }
        }
        if p.working_dir.is_none() {
            p.working_dir = labels.get(LABEL_WORKING_DIR).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
    }
    out
}

/// One entry of `docker compose ls --format json`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct LsEntry {
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub config_files: String,
}

pub fn parse_ls(stdout: &str) -> Vec<LsEntry> {
    serde_json::from_str::<Vec<LsEntry>>(stdout.trim()).unwrap_or_default()
}

/// Merge label data with `compose ls` (which wins for status / files) and
/// map each project to the DevFlow project containing its folder.
pub fn merge_projects(
    labels: &BTreeMap<String, LabelProject>,
    ls: &[LsEntry],
    projects: &[(String, String)],
) -> Vec<ComposeProjectInfo> {
    let mut out: BTreeMap<String, ComposeProjectInfo> = BTreeMap::new();
    for p in labels.values() {
        out.insert(
            p.name.clone(),
            ComposeProjectInfo {
                name: p.name.clone(),
                status: combined_status(p.states.iter().map(String::as_str)),
                config_files: p.config_files.clone(),
                project_id: None,
            },
        );
    }
    for e in ls {
        if e.name.is_empty() {
            continue;
        }
        let entry = out.entry(e.name.clone()).or_insert_with(|| ComposeProjectInfo {
            name: e.name.clone(),
            status: String::new(),
            config_files: vec![],
            project_id: None,
        });
        if !e.status.trim().is_empty() {
            entry.status = e.status.trim().to_string();
        }
        let files = split_config_files(&e.config_files);
        if !files.is_empty() {
            entry.config_files = files;
        }
    }
    for info in out.values_mut() {
        let dirs = labels
            .get(&info.name)
            .and_then(|l| l.working_dir.clone())
            .into_iter()
            .chain(info.config_files.iter().filter_map(|f| parent_dir(f)));
        info.project_id = dirs.into_iter().find_map(|d| project_for_dir(&d, projects));
    }
    out.into_values().collect()
}

async fn docker_cli() -> Option<(String, String)> {
    tokio::task::spawn_blocking(|| {
        devflow_sys::env::which("docker").map(|exe| (exe, devflow_sys::env::detect_path()))
    })
    .await
    .ok()
    .flatten()
}

async fn compose_ls() -> Vec<LsEntry> {
    let Some((exe, path)) = docker_cli().await else { return vec![] };
    let mut c = proc::command(exe);
    c.args(["compose", "ls", "--all", "--format", "json"]).env("PATH", path);
    let out = proc::output(c, T_LS).await;
    if out.ok() {
        parse_ls(&out.stdout)
    } else {
        vec![]
    }
}

async fn label_projects(target: &Target, only: Option<&str>) -> Result<BTreeMap<String, LabelProject>, String> {
    let d = docker_for(target).await?;
    let filter = match only {
        Some(name) => format!("{LABEL_PROJECT}={name}"),
        None => LABEL_PROJECT.to_string(),
    };
    let opts = ListContainersOptions {
        all: true,
        filters: Some(HashMap::from([("label".to_string(), vec![filter])])),
        ..Default::default()
    };
    let list = timed(T_QUICK, d.list_containers(Some(opts))).await?;
    let rows: Vec<(HashMap<String, String>, &str)> =
        list.iter().map(|c| (c.labels.clone().unwrap_or_default(), summary_state(c.state))).collect();
    Ok(group_by_project(rows.iter().map(|(l, s)| (l, *s))))
}

async fn remote_compose_ls(host: &str) -> Vec<LsEntry> {
    match devflow_remote::exec(host, "docker compose ls --all --format json", T_LS).await {
        Ok(out) if out.ok() => parse_ls(&out.stdout),
        _ => vec![],
    }
}

pub async fn projects() -> Result<Vec<ComposeProjectInfo>, String> {
    let target = context::current();
    match &target {
        Target::Local => {
            let (labels, ls) = tokio::join!(label_projects(&target, None), compose_ls());
            let labels = labels?;
            let devflow: Vec<(String, String)> = store::projects().into_iter().map(|p| (p.id, p.path)).collect();
            Ok(merge_projects(&labels, &ls, &devflow))
        }
        Target::Remote(host) => {
            let (labels, ls) = tokio::join!(label_projects(&target, None), remote_compose_ls(host));
            // server folders never belong to a DevFlow project on this computer
            Ok(merge_projects(&labels?, &ls, &[]))
        }
    }
}

// ---------------------------------------------------------------------------
// actions

/// `docker compose` arguments for an action (unit-tested). Config files are
/// passed only when they all still exist; `up` requires them.
pub fn action_args(
    name: &str,
    action: &str,
    project: Option<&LabelProject>,
    exists: impl Fn(&str) -> bool,
    parent: impl Fn(&str) -> Option<String>,
) -> Result<(Vec<String>, Option<String>), String> {
    let verb: &[&str] = match action {
        "up" => &["up", "-d"],
        "down" => &["down"],
        "restart" => &["restart"],
        "stop" => &["stop"],
        _ => return Err(format!("Unknown compose action: {action}")),
    };
    let files: Vec<String> = project.map(|p| p.config_files.clone()).unwrap_or_default();
    let files_ok = !files.is_empty() && files.iter().all(|f| exists(f));
    match (action, project) {
        ("up", None) => return Err(format!("Compose project not found: {name}")),
        ("up", Some(_)) if !files_ok => {
            return Err(if files.is_empty() {
                format!("No compose file is recorded for {name}")
            } else {
                let missing: Vec<&str> = files.iter().filter(|f| !exists(f)).map(String::as_str).collect();
                format!("Compose file not found: {}", missing.join(", "))
            })
        }
        ("restart" | "stop", None) => return Err(format!("No containers found for compose project {name}")),
        _ => {}
    }
    let mut args: Vec<String> = vec!["compose".into(), "--ansi".into(), "never".into(), "-p".into(), name.into()];
    let mut cwd = None;
    if files_ok {
        for f in &files {
            args.push("-f".into());
            args.push(f.clone());
        }
        if let Some(p) = project {
            for e in p.env_files.iter().filter(|e| exists(e)) {
                args.push("--env-file".into());
                args.push(e.clone());
            }
            cwd = p.working_dir.clone().filter(|d| exists(d)).or_else(|| files.first().and_then(|f| parent(f)));
        }
    }
    args.extend(verb.iter().map(|s| s.to_string()));
    Ok((args, cwd))
}

/// POSIX `sh` single-quoting.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Parent folder of a path on the (Linux) server.
pub fn posix_parent(file: &str) -> Option<String> {
    let i = file.rfind('/')?;
    Some(if i == 0 { "/".to_string() } else { file[..i].to_string() })
}

/// Label paths we are willing to put on a remote command line (absolute, no
/// control characters — those can't be probed line by line).
fn remote_path_ok(p: &str) -> bool {
    p.starts_with('/') && !p.chars().any(char::is_control)
}

/// `sh` snippet printing which of `paths` exist on the server, one per line.
pub fn remote_exists_probe(paths: &[&str]) -> String {
    let quoted: Vec<String> = paths.iter().map(|p| sh_quote(p)).collect();
    format!("for p in {}; do [ -e \"$p\" ] && printf '%s\\n' \"$p\"; done; true", quoted.join(" "))
}

/// The full server command for `docker <args>` run in `cwd` (unit-tested).
pub fn remote_compose_command(args: &[String], cwd: Option<&str>) -> String {
    let words: Vec<String> = args.iter().map(|a| sh_quote(a)).collect();
    // without config files compose runs on the project name alone: keep it
    // away from any compose.yaml in the login folder
    format!("cd {} && docker {}", sh_quote(cwd.unwrap_or("/tmp")), words.join(" "))
}

/// The most useful line of compose's stderr on failure.
pub fn error_text(stderr: &str, stdout: &str, code: Option<i32>) -> String {
    let lines: Vec<&str> = stderr.lines().chain(stdout.lines()).map(str::trim).filter(|l| !l.is_empty()).collect();
    lines
        .iter()
        .rev()
        .find(|l| l.to_ascii_lowercase().contains("error"))
        .or_else(|| lines.last())
        .map(|l| l.to_string())
        .unwrap_or_else(|| format!("docker compose exited with code {}", code.map_or("?".to_string(), |c| c.to_string())))
}

static RUNNING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
/// PIDs of compose children (killed on shutdown).
static CHILDREN: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

struct Running(String);
impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.lock().remove(&self.0);
    }
}

/// Runs on `target`: the engine whose write permission was checked.
pub async fn action(target: &Target, name: &str, action: &str) -> ActionResult {
    let name = match validate::compose_project(name) {
        Ok(n) => n,
        Err(e) => return ActionResult::fail(e),
    };
    if !matches!(action, "up" | "down" | "restart" | "stop") {
        return ActionResult::fail(format!("Unknown compose action: {action}"));
    }
    let target = target.clone();
    let key = format!("{}|{name}", target.host_id().unwrap_or(""));
    if !RUNNING.lock().insert(key.clone()) {
        return ActionResult::fail(format!("A compose action is already running for {name}"));
    }
    let _running = Running(key);
    let labels = match label_projects(&target, Some(&name)).await {
        Ok(l) => l,
        Err(e) => return ActionResult::fail(e),
    };
    if let Target::Remote(host) = &target {
        return remote_action(host, &name, action, labels.get(&name)).await;
    }
    let (args, cwd) = match action_args(&name, action, labels.get(&name), |p| Path::new(p).exists(), parent_dir) {
        Ok(a) => a,
        Err(e) => return ActionResult::fail(e),
    };
    let Some((exe, path)) = docker_cli().await else {
        return ActionResult::fail("The docker CLI was not found on PATH.");
    };
    let mut c = proc::command(exe);
    c.args(&args).env("PATH", path);
    // without config files compose runs on the project name alone; keep it
    // away from any compose.yaml in the process's current folder
    c.current_dir(cwd.unwrap_or_else(|| std::env::temp_dir().to_string_lossy().into_owned()));
    let timeout = if action == "up" { T_UP } else { T_OTHER };
    let out = run_tracked(c, timeout).await;
    if out.ok() {
        ActionResult::success()
    } else if out.timed_out {
        ActionResult::fail(format!("docker compose {action} timed out"))
    } else {
        ActionResult::fail(error_text(&out.stderr, &out.stdout, out.code))
    }
}

/// `docker compose …` on the server (files probed there; every word quoted).
async fn remote_action(host: &str, name: &str, action: &str, project: Option<&LabelProject>) -> ActionResult {
    let mut paths: Vec<&str> = Vec::new();
    if let Some(p) = project {
        paths.extend(p.config_files.iter().map(String::as_str));
        paths.extend(p.env_files.iter().map(String::as_str));
        paths.extend(p.working_dir.as_deref());
    }
    paths.retain(|p| remote_path_ok(p));
    let existing: HashSet<String> = if paths.is_empty() {
        HashSet::new()
    } else {
        match devflow_remote::exec(host, &remote_exists_probe(&paths), T_LS).await {
            Ok(out) => out.stdout.lines().map(str::to_string).collect(),
            Err(e) => return ActionResult::fail(e),
        }
    };
    let exists = |p: &str| remote_path_ok(p) && existing.contains(p);
    let (args, cwd) = match action_args(name, action, project, exists, posix_parent) {
        Ok(a) => a,
        Err(e) => return ActionResult::fail(e),
    };
    let timeout = if action == "up" { T_UP } else { T_OTHER };
    match devflow_remote::exec(host, &remote_compose_command(&args, cwd.as_deref()), timeout).await {
        Ok(out) if out.ok() => ActionResult::success(),
        Ok(out) => ActionResult::fail(error_text(&out.stderr, &out.stdout, out.code)),
        Err(e) => ActionResult::fail(e),
    }
}

/// `proc::output` with the child's PID registered for shutdown.
async fn run_tracked(mut cmd: tokio::process::Command, timeout: Duration) -> proc::Output {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return proc::Output { code: None, stdout: String::new(), stderr: e.to_string(), timed_out: false },
    };
    let pid = child.id();
    if let Some(p) = pid {
        CHILDREN.lock().insert(p);
    }
    let res = tokio::time::timeout(timeout, child.wait_with_output()).await;
    if let Some(p) = pid {
        CHILDREN.lock().remove(&p);
    }
    match res {
        Ok(Ok(o)) => proc::Output {
            code: o.status.code(),
            stdout: proc::decode(&o.stdout),
            stderr: proc::decode(&o.stderr),
            timed_out: false,
        },
        Ok(Err(e)) => proc::Output { code: None, stdout: String::new(), stderr: e.to_string(), timed_out: false },
        Err(_) => {
            if let Some(p) = pid {
                proc::kill_tree(p);
            }
            proc::Output { code: None, stdout: String::new(), stderr: "timed out".into(), timed_out: true }
        }
    }
}

/// Kill running compose commands (shutdown).
pub fn kill_all() {
    let pids: Vec<u32> = CHILDREN.lock().drain().collect();
    for p in pids {
        proc::kill_tree(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn projects_from_labels_and_ls() {
        let pg = labels(&[
            (LABEL_PROJECT, "iranrender-devkit"),
            (LABEL_CONFIG_FILES, r"D:\dev\iranrender-dev-kit\iranrender\.local-dev\compose.yml"),
            (LABEL_WORKING_DIR, r"D:\dev\iranrender-dev-kit\iranrender\.local-dev"),
            (LABEL_ENV_FILE, r"D:\dev\iranrender-dev-kit\iranrender\.local-dev\.local.env"),
        ]);
        let redis = pg.clone();
        let hosh = labels(&[
            (LABEL_PROJECT, "hosh"),
            (LABEL_CONFIG_FILES, r"D:\dev\hosh\compose.yaml"),
            (LABEL_WORKING_DIR, r"D:\dev\hosh"),
        ]);
        let lone = labels(&[("other", "x")]);
        let rows = [(&pg, "exited"), (&redis, "exited"), (&hosh, "running"), (&lone, "running")];
        let grouped = group_by_project(rows.iter().map(|(l, s)| (*l, *s)));
        assert_eq!(grouped.len(), 2);
        let dk = &grouped["iranrender-devkit"];
        assert_eq!(dk.states, vec!["exited", "exited"]);
        assert_eq!(dk.config_files.len(), 1);
        assert_eq!(dk.env_files, vec![r"D:\dev\iranrender-dev-kit\iranrender\.local-dev\.local.env"]);

        let ls = parse_ls(
            r#"[{"Name":"hosh","Status":"running(1)","ConfigFiles":"D:\\dev\\hosh\\compose.yaml"},
                {"Name":"siq","Status":"running(1)","ConfigFiles":"D:\\dev\\siq\\docker-compose.yml"}]"#,
        );
        assert_eq!(ls.len(), 2);
        assert!(parse_ls("not json").is_empty());
        let devflow = vec![
            ("p1".to_string(), r"D:\dev\iranrender-dev-kit".to_string()),
            ("p2".to_string(), r"D:\dev\siq".to_string()),
        ];
        let merged = merge_projects(&grouped, &ls, &devflow);
        let short: Vec<(&str, &str, Option<&str>)> =
            merged.iter().map(|p| (p.name.as_str(), p.status.as_str(), p.project_id.as_deref())).collect();
        assert_eq!(
            short,
            vec![
                ("hosh", "running(1)", None),
                ("iranrender-devkit", "exited(2)", Some("p1")),
                ("siq", "running(1)", Some("p2")), // only known from `compose ls`: mapped via its file's folder
            ]
        );
        assert_eq!(merged[2].config_files, vec![r"D:\dev\siq\docker-compose.yml"]);
    }

    #[test]
    fn compose_action_args() {
        let p = LabelProject {
            name: "app".into(),
            states: vec!["running".into()],
            config_files: vec![r"D:\x\compose.yml".into(), r"D:\x\compose.dev.yml".into()],
            working_dir: Some(r"D:\x".into()),
            env_files: vec![r"D:\x\.env.local".into()],
        };
        let all = |_: &str| true;
        let (args, cwd) = action_args("app", "up", Some(&p), all, parent_dir).unwrap();
        assert_eq!(
            args.join(" "),
            r"compose --ansi never -p app -f D:\x\compose.yml -f D:\x\compose.dev.yml --env-file D:\x\.env.local up -d"
        );
        assert_eq!(cwd.as_deref(), Some(r"D:\x"));
        let (args, _) = action_args("app", "down", Some(&p), all, parent_dir).unwrap();
        assert!(args.ends_with(&["down".to_string()]));
        // a deleted compose file: `up` refuses, the others fall back to the project name alone
        let missing = |f: &str| !f.ends_with("compose.dev.yml");
        assert_eq!(
            action_args("app", "up", Some(&p), missing, parent_dir).unwrap_err(),
            r"Compose file not found: D:\x\compose.dev.yml"
        );
        let (args, cwd) = action_args("app", "stop", Some(&p), missing, parent_dir).unwrap();
        assert_eq!(args.join(" "), "compose --ansi never -p app stop");
        assert_eq!(cwd, None);
        // project without containers
        assert!(action_args("gone", "up", None, all, parent_dir).unwrap_err().contains("not found"));
        assert!(action_args("gone", "restart", None, all, parent_dir).unwrap_err().contains("No containers"));
        assert_eq!(action_args("gone", "down", None, all, parent_dir).unwrap().0.join(" "), "compose --ansi never -p gone down");
        assert!(action_args("app", "rm", Some(&p), all, parent_dir).is_err());
    }

    #[test]
    fn remote_compose_commands() {
        assert_eq!(sh_quote("plain"), "'plain'");
        assert_eq!(sh_quote("it's; rm -rf / $(x) `y`"), r#"'it'\''s; rm -rf / $(x) `y`'"#);
        assert_eq!(posix_parent("/srv/app/compose.yml").as_deref(), Some("/srv/app"));
        assert_eq!(posix_parent("/compose.yml").as_deref(), Some("/"));
        assert_eq!(posix_parent("compose.yml"), None);
        let probe = remote_exists_probe(&["/srv/app/compose.yml", "/srv/my app/.env"]);
        assert_eq!(
            probe,
            r#"for p in '/srv/app/compose.yml' '/srv/my app/.env'; do [ -e "$p" ] && printf '%s\n' "$p"; done; true"#
        );
        let p = LabelProject {
            name: "shop".into(),
            states: vec!["running".into()],
            config_files: vec!["/srv/shop/compose.yml".into()],
            working_dir: Some("/srv/shop".into()),
            env_files: vec!["/srv/shop/.env".into(), "/srv/shop/missing.env".into()],
        };
        let on_server = |f: &str| f != "/srv/shop/missing.env";
        let (args, cwd) = action_args("shop", "up", Some(&p), on_server, posix_parent).unwrap();
        assert_eq!(
            remote_compose_command(&args, cwd.as_deref()),
            "cd '/srv/shop' && docker 'compose' '--ansi' 'never' '-p' 'shop' '-f' '/srv/shop/compose.yml' '--env-file' '/srv/shop/.env' 'up' '-d'"
        );
        // no files on the server any more: project-name-only, run from /tmp
        let (args, cwd) = action_args("shop", "down", Some(&p), |_| false, posix_parent).unwrap();
        assert_eq!(remote_compose_command(&args, cwd.as_deref()), "cd '/tmp' && docker 'compose' '--ansi' 'never' '-p' 'shop' 'down'");
        // working dir gone → the compose file's folder
        let no_wd = |f: &str| f.ends_with(".yml");
        let (_, cwd) = action_args("shop", "restart", Some(&p), no_wd, posix_parent).unwrap();
        assert_eq!(cwd.as_deref(), Some("/srv/shop"));
        assert!(remote_path_ok("/srv/x") && !remote_path_ok("relative") && !remote_path_ok("/a\nb"));
    }

    #[test]
    fn compose_error_text() {
        let stderr = " Container app-db-1  Creating\n Error response from daemon: Conflict. The container name \"/db\" is already in use\n";
        assert_eq!(
            error_text(stderr, "", Some(1)),
            "Error response from daemon: Conflict. The container name \"/db\" is already in use"
        );
        assert_eq!(error_text("no such service: web\n", "", Some(1)), "no such service: web");
        assert_eq!(error_text("", "", Some(3)), "docker compose exited with code 3");
    }
}
