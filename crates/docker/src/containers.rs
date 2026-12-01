//! Containers: list (all), inspect, lifecycle actions, interactive shell.

use std::collections::HashMap;
use std::time::Duration;

use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
use bollard::query_parameters::{
    KillContainerOptions, ListContainersOptions, RemoveContainerOptions, RestartContainerOptions,
    StartContainerOptions, StopContainerOptions,
};
use bollard::Docker;
use devflow_core::{json, Value};
use futures::StreamExt;

use crate::client::{docker_for, timed, T_ACTION, T_QUICK};
use crate::context::{self, Target};
use crate::convert::{detail_from, strip_slash, summary_from_list};
use crate::types::{ActionResult, ContainerDetail, ContainerSummary, ShellResult};
use crate::validate;

const T_PROBE: Duration = Duration::from_secs(8);

pub async fn list_all() -> Result<Vec<ContainerSummary>, String> {
    let target = context::current();
    let d = docker_for(&target).await?;
    let opts = ListContainersOptions { all: true, ..Default::default() };
    let list = timed(T_QUICK, d.list_containers(Some(opts))).await?;
    Ok(list.iter().map(|c| summary_from_list(c, target.host_id())).collect())
}

pub async fn detail(id: &str) -> Result<ContainerDetail, String> {
    let id = validate::container_ref(id)?;
    let target = context::current();
    let host_id = target.host_id();
    let d = docker_for(&target).await?;
    let inspect = timed(T_QUICK, d.inspect_container(&id, None)).await?;
    // the list entry carries docker's human status ("Up 3 hours (healthy)")
    let listed = match inspect.id.clone() {
        Some(full) => {
            let opts = ListContainersOptions {
                all: true,
                filters: Some(HashMap::from([("id".to_string(), vec![full.clone()])])),
                ..Default::default()
            };
            timed(T_QUICK, d.list_containers(Some(opts)))
                .await
                .ok()
                .and_then(|l| {
                    l.iter().find(|c| c.id.as_deref() == Some(full.as_str())).map(|c| summary_from_list(c, host_id))
                })
        }
        None => None,
    };
    Ok(detail_from(listed, &inspect, host_id))
}

pub const ACTIONS: [&str; 7] = ["start", "stop", "restart", "pause", "unpause", "kill", "remove"];

/// Runs on `target`: the engine whose write permission was checked.
pub async fn action(target: &Target, id: &str, action: &str) -> ActionResult {
    let id = match validate::container_ref(id) {
        Ok(i) => i,
        Err(e) => return ActionResult::fail(e),
    };
    if !ACTIONS.contains(&action) {
        return ActionResult::fail(format!("Unknown container action: {action}"));
    }
    let d = match docker_for(target).await {
        Ok(d) => d,
        Err(e) => return ActionResult::fail(e),
    };
    let r: Result<(), String> = match action {
        "start" => timed(T_ACTION, d.start_container(&id, None::<StartContainerOptions>)).await.map(|_| ()),
        "stop" => timed(T_ACTION, d.stop_container(&id, None::<StopContainerOptions>)).await.map(|_| ()),
        "restart" => timed(T_ACTION, d.restart_container(&id, None::<RestartContainerOptions>)).await,
        "pause" => timed(T_ACTION, d.pause_container(&id)).await,
        "unpause" => timed(T_ACTION, d.unpause_container(&id)).await,
        "kill" => timed(T_ACTION, d.kill_container(&id, None::<KillContainerOptions>)).await,
        _ => {
            let opts = RemoveContainerOptions { force: false, v: false, link: false };
            timed(T_ACTION, d.remove_container(&id, Some(opts))).await
        }
    };
    ActionResult::from_result(r)
}

/// Container name for display (falls back to the short id).
pub async fn display_name(target: &Target, id: &str) -> String {
    let short: String = id.chars().take(12).collect();
    let Ok(d) = docker_for(target).await else { return short };
    match timed(Duration::from_secs(5), d.inspect_container(id, None)).await {
        Ok(c) => c.name.as_deref().map(strip_slash).filter(|n| !n.is_empty()).unwrap_or(short),
        Err(_) => short,
    }
}

/// Run a short non-interactive command in the container; `Some(exit code)`.
pub async fn exec_status(d: &Docker, id: &str, cmd: &[&str]) -> Option<i64> {
    let run = async {
        let exec = d
            .create_exec(
                id,
                CreateExecOptions::<String> {
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    cmd: Some(cmd.iter().map(|s| s.to_string()).collect()),
                    ..Default::default()
                },
            )
            .await?;
        if let StartExecResults::Attached { mut output, .. } =
            d.start_exec(&exec.id, Some(StartExecOptions { detach: false, tty: false, output_capacity: None })).await?
        {
            while let Some(chunk) = output.next().await {
                chunk?;
            }
        }
        d.inspect_exec(&exec.id).await
    };
    match tokio::time::timeout(T_PROBE, run).await {
        Ok(Ok(info)) => info.exit_code,
        _ => None,
    }
}

/// `docker:shell(id, shell?)` — an interactive shell in a running container,
/// as a PTY session of the terminal system (`term:create` custom command).
pub async fn shell(id: &str, shell: Option<String>) -> ShellResult {
    let id = match validate::container_ref(id) {
        Ok(i) => i,
        Err(e) => return ShellResult::fail(e),
    };
    let requested = match shell.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => match validate::shell(s) {
            Ok(s) => Some(s),
            Err(e) => return ShellResult::fail(e),
        },
        None => None,
    };
    let target = context::current();
    let d = match docker_for(&target).await {
        Ok(d) => d,
        Err(e) => return ShellResult::fail(e),
    };
    let c = match timed(T_QUICK, d.inspect_container(&id, None)).await {
        Ok(c) => c,
        Err(e) => return ShellResult::fail(e),
    };
    let state = c.state.as_ref();
    if state.and_then(|s| s.paused).unwrap_or(false) {
        return ShellResult::fail("Container is paused");
    }
    if !state.and_then(|s| s.running).unwrap_or(false) {
        return ShellResult::fail("Container is not running");
    }
    let full_id = c.id.clone().unwrap_or(id);
    let name = c.name.as_deref().map(strip_slash).filter(|n| !n.is_empty()).unwrap_or_else(|| full_id.chars().take(12).collect());
    let shell = match requested {
        Some(s) => s,
        None => {
            if exec_status(&d, &full_id, &["which", "bash"]).await == Some(0) {
                "bash".to_string()
            } else {
                "sh".to_string()
            }
        }
    };
    let req = match &target {
        Target::Local => shell_request(&full_id, &name, &shell),
        Target::Remote(host) => {
            // id (hex) and shell are validated: safe as words of the remote command line
            let extra = ["-t", "docker", "exec", "-it", full_id.as_str(), shell.as_str()];
            match devflow_remote::ssh_argv(host, &extra) {
                Ok(argv) => remote_shell_request(argv, &name, &context::host_name(host)),
                Err(e) => return ShellResult::fail(e),
            }
        }
    };
    match devflow_core::call("term:create", vec![req]).await {
        Ok(v) => shell_result(&v),
        Err(e) => ShellResult::fail(e),
    }
}

/// The `term:create` request for a container shell (unit-tested).
pub fn shell_request(container_id: &str, name: &str, shell: &str) -> Value {
    json!({
        "shell": "custom",
        "command": ["docker", "exec", "-it", container_id, shell],
        "title": format!("{name} ({shell})"),
    })
}

/// The `term:create` request for a shell in a container on a remote host:
/// `ssh -t … docker exec -it <id> <shell>` (unit-tested).
pub fn remote_shell_request(ssh_argv: Vec<String>, container: &str, host_name: &str) -> Value {
    json!({
        "shell": "custom",
        "command": ssh_argv,
        "title": format!("{container} @ {host_name}"),
    })
}

/// `term:create`'s `{ ok, sessionId?, error? }` → `ShellResult`.
pub fn shell_result(v: &Value) -> ShellResult {
    let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let session_id = v.get("sessionId").and_then(Value::as_str).map(str::to_string);
    let error = v.get("error").and_then(Value::as_str).map(str::to_string);
    if ok && session_id.is_some() {
        ShellResult { ok: true, session_id, error: None }
    } else {
        // passed through verbatim — e.g. "free_limit" lets the UI show the upgrade prompt
        ShellResult::fail(error.unwrap_or_else(|| "Failed to open a terminal".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_request_shape() {
        let v = shell_request("ae83861b22cd", "hosh-postgres-1", "bash");
        assert_eq!(
            v,
            json!({
                "shell": "custom",
                "command": ["docker", "exec", "-it", "ae83861b22cd", "bash"],
                "title": "hosh-postgres-1 (bash)"
            })
        );
        assert_eq!(
            shell_result(&json!({ "ok": true, "sessionId": "s1" })),
            ShellResult { ok: true, session_id: Some("s1".into()), error: None }
        );
        assert_eq!(shell_result(&json!({ "ok": false, "error": "docker was not found on PATH." })).error.as_deref(), Some("docker was not found on PATH."));
        assert_eq!(
            shell_result(&json!({ "ok": false, "error": "free_limit" })).error.as_deref(),
            Some("free_limit")
        );
        assert!(!shell_result(&json!(null)).ok);

        let argv: Vec<String> = ["ssh", "-p", "22", "deploy@10.0.0.5", "-t", "docker", "exec", "-it", "ae83861b22cd", "sh"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            remote_shell_request(argv.clone(), "pg", "prod-db"),
            json!({ "shell": "custom", "command": argv, "title": "pg @ prod-db" })
        );
    }
}
