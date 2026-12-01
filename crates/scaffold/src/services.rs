//! Local database services (MySQL / MariaDB / PostgreSQL Windows services) —
//! port of `electron/lib/services.ts` (Windows branch; the Homebrew branch is
//! macOS-only and not ported).
//!
//! Channels: `services:list`, `services:action`.

use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::{handle, proc, Args, Value};
use devflow_sys::tools::extract_version;
use devflow_sys::OkResult;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// `DbKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DbKind {
    Mysql,
    Postgres,
}

/// `ServiceState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceState {
    Running,
    Stopped,
    Pending,
    Unknown,
}

/// `DbService`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbService {
    /// Windows service name, e.g. MySQL80 or postgresql-x64-16
    pub name: String,
    pub display_name: String,
    pub kind: DbKind,
    pub state: ServiceState,
    pub raw_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin_path: Option<String>,
}

/// One `Win32_Service` row from `ConvertTo-Json` (fields may be null).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct PsService {
    pub name: Option<String>,
    pub display_name: Option<String>,
    pub state: Option<String>,
    pub path_name: Option<String>,
}

const LIST_SCRIPT: &str = "Get-CimInstance Win32_Service | Where-Object { ($_.Name -like 'MySQL*' -or $_.Name -like 'MariaDB*' -or $_.Name -like 'postgresql*') -and $_.Name -notlike '*router*' } | Select-Object Name,DisplayName,State,PathName | ConvertTo-Json -Compress";

/// `powershell.exe -NoProfile -NonInteractive -Command <command>`.
async fn powershell(command: &str, timeout: Duration) -> proc::Output {
    proc::run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", command], None, timeout).await
}

/// `mapState`.
pub fn map_state(s: &str) -> ServiceState {
    let v = s.to_lowercase();
    if v == "running" {
        ServiceState::Running
    } else if v == "stopped" {
        ServiceState::Stopped
    } else if v.contains("pending") {
        ServiceState::Pending
    } else {
        ServiceState::Unknown
    }
}

/// `exePathOf` — the executable of a service command line (quoted or first token).
pub fn exe_path_of(path_name: &str) -> Option<String> {
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    if path_name.is_empty() {
        return None;
    }
    let quoted = QUOTED.get_or_init(|| Regex::new(r#"^"([^"]+)""#).expect("static regex"));
    let bare = BARE.get_or_init(|| Regex::new(r"^(\S+)").expect("static regex"));
    quoted.captures(path_name).or_else(|| bare.captures(path_name)).map(|c| c[1].to_string())
}

/// `versionFromPath` — version from the install folder or the service name.
pub fn version_from_path(name: &str, path_name: &str) -> Option<String> {
    static MYSQL_DIR: OnceLock<Regex> = OnceLock::new();
    static PG_DIR: OnceLock<Regex> = OnceLock::new();
    static PG_NAME: OnceLock<Regex> = OnceLock::new();
    static MY_NAME: OnceLock<Regex> = OnceLock::new();
    let re = |cell: &'static OnceLock<Regex>, p: &str| cell.get_or_init(|| Regex::new(p).expect("static regex"));
    // "C:\Program Files\MySQL\MySQL Server 8.0\bin\mysqld.exe" … → 8.0
    let dir_hit = re(&MYSQL_DIR, r"(?i)MySQL Server ([0-9]+\.[0-9]+)")
        .captures(path_name)
        .or_else(|| re(&PG_DIR, r"(?i)PostgreSQL\\([0-9]+(?:\.[0-9]+)?)").captures(path_name));
    if let Some(c) = dir_hit {
        return Some(c[1].to_string());
    }
    // postgresql-x64-16 → 16, MySQL80 → 8.0
    if let Some(c) = re(&PG_NAME, r"(?i)postgresql(?:-x64)?-([0-9]+)").captures(name) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re(&MY_NAME, r"(?i)^MySQL([0-9])([0-9])$").captures(name) {
        return Some(format!("{}.{}", &c[1], &c[2]));
    }
    None
}

/// Parse the `ConvertTo-Json` output (one object or an array of them).
pub fn parse_service_list(stdout: &str) -> Vec<PsService> {
    match serde_json::from_str::<Value>(stdout) {
        Ok(Value::Array(items)) => items.into_iter().map(|v| serde_json::from_value(v).unwrap_or_default()).collect(),
        Ok(v @ Value::Object(_)) => vec![serde_json::from_value(v).unwrap_or_default()],
        _ => Vec::new(),
    }
}

/// The static part of a [`DbService`] (no version probe).
pub fn describe(s: &PsService) -> DbService {
    static PG: OnceLock<Regex> = OnceLock::new();
    let pg = PG.get_or_init(|| Regex::new(r"(?i)postgres").expect("static regex"));
    let name = s.name.clone().unwrap_or_default();
    let path_name = s.path_name.clone().unwrap_or_default();
    let kind = if pg.is_match(&name) || pg.is_match(&path_name) { DbKind::Postgres } else { DbKind::Mysql };
    DbService {
        display_name: s.display_name.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| name.clone()),
        kind,
        state: map_state(s.state.as_deref().unwrap_or("")),
        raw_state: s.state.clone().unwrap_or_else(|| "Unknown".into()),
        version: None,
        bin_path: exe_path_of(&path_name),
        name,
    }
}

/// `versionFromBinary` — `mysqld|postgres --version` (pg_ctl → postgres.exe), 5 s.
async fn version_from_binary(exe: Option<&str>) -> Option<String> {
    static DB_BIN: OnceLock<Regex> = OnceLock::new();
    static PG_CTL: OnceLock<Regex> = OnceLock::new();
    let exe = exe?;
    if !DB_BIN.get_or_init(|| Regex::new(r"(?i)mysqld|postgres|pg_ctl").expect("static regex")).is_match(exe) {
        return None;
    }
    let target = PG_CTL
        .get_or_init(|| Regex::new(r"(?i)pg_ctl\.exe$").expect("static regex"))
        .replace(exe, "postgres.exe")
        .into_owned();
    let out = proc::run(&target, &["--version"], None, Duration::from_secs(5)).await;
    if !out.ok() {
        return None;
    }
    extract_version(&format!("{}{}", out.stdout, out.stderr))
}

/// `listDbServices()`.
pub async fn list_db_services() -> Vec<DbService> {
    let res = powershell(LIST_SCRIPT, Duration::from_secs(15)).await;
    if !res.ok() || res.stdout.trim().is_empty() {
        return Vec::new();
    }
    let list = parse_service_list(&res.stdout);
    futures::future::join_all(list.iter().map(|s| async move {
        let mut svc = describe(s);
        svc.version = match version_from_binary(svc.bin_path.as_deref()).await {
            Some(v) => Some(v),
            None => version_from_path(&svc.name, s.path_name.as_deref().unwrap_or("")),
        };
        svc
    }))
    .await
}

/// `/^[A-Za-z0-9_.-]{1,80}$/`.
pub fn is_valid_service_name(name: &str) -> bool {
    (1..=80).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Error for a failed Start-/Stop-Service from its stderr.
pub fn action_error(verb: &str, stderr: &str) -> String {
    static DENIED: OnceLock<Regex> = OnceLock::new();
    let first = stderr.trim().split('\n').next().map(|l| l.strip_suffix('\r').unwrap_or(l)).unwrap_or("");
    let msg = if first.is_empty() { format!("{verb} failed") } else { first.to_string() };
    let denied = DENIED.get_or_init(|| Regex::new(r"(?i)denied|access|elevat|privilege|permission").expect("static regex"));
    if denied.is_match(&msg) {
        "Access denied — run DevFlow Manager as Administrator to control Windows services.".into()
    } else {
        msg
    }
}

/// `serviceAction(name, action)` — anything but "start" stops (as in TS).
pub async fn service_action(name: &str, action: &str) -> OkResult {
    // service names come from list_db_services, but validate anyway since this crosses IPC
    if !is_valid_service_name(name) {
        return OkResult::fail("Invalid service name");
    }
    let verb = if action == "start" { "Start-Service" } else { "Stop-Service" };
    let res = powershell(&format!("{verb} -Name '{name}' -ErrorAction Stop"), Duration::from_secs(30)).await;
    if res.ok() {
        return OkResult::success();
    }
    OkResult::fail(action_error(verb, &res.stderr))
}

pub fn register() {
    handle("services:list", |_a: Args| async move { Ok(list_db_services().await) });
    handle("services:action", |a: Args| async move {
        let name = a.raw(0).as_str().unwrap_or_default().to_string();
        let action = a.raw(1).as_str().unwrap_or_default().to_string();
        Ok(service_action(&name, &action).await)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_powershell_output() {
        let one = r#"{"Name":"MySQL80","DisplayName":"MySQL80","State":"Running","PathName":"\"C:\\Program Files\\MySQL\\MySQL Server 8.0\\bin\\mysqld.exe\" --defaults-file=\"C:\\ProgramData\\MySQL\\MySQL Server 8.0\\my.ini\" MySQL80"}"#;
        let list = parse_service_list(one);
        assert_eq!(list.len(), 1);
        let svc = describe(&list[0]);
        assert_eq!(svc.kind, DbKind::Mysql);
        assert_eq!(svc.state, ServiceState::Running);
        assert_eq!(svc.bin_path.as_deref(), Some("C:\\Program Files\\MySQL\\MySQL Server 8.0\\bin\\mysqld.exe"));
        assert_eq!(version_from_path(&svc.name, list[0].path_name.as_deref().unwrap()).as_deref(), Some("8.0"));

        let many = r#"[{"Name":"postgresql-x64-16","DisplayName":"postgresql-x64-16 - PostgreSQL Server 16","State":"Stop Pending","PathName":"\"C:\\Program Files\\PostgreSQL\\16\\bin\\pg_ctl.exe\" runservice -N \"postgresql-x64-16\""},{"Name":"MariaDB","DisplayName":"","State":null,"PathName":null}]"#;
        let list = parse_service_list(many);
        assert_eq!(list.len(), 2);
        let pg = describe(&list[0]);
        assert_eq!(pg.kind, DbKind::Postgres);
        assert_eq!(pg.state, ServiceState::Pending);
        assert_eq!(pg.raw_state, "Stop Pending");
        assert_eq!(pg.bin_path.as_deref(), Some("C:\\Program Files\\PostgreSQL\\16\\bin\\pg_ctl.exe"));
        // an unquoted path with spaces is cut at the first space (as in TS)
        assert_eq!(exe_path_of("C:/Program Files/x.exe -k").as_deref(), Some("C:/Program"));
        assert_eq!(version_from_path(&pg.name, list[0].path_name.as_deref().unwrap()).as_deref(), Some("16"));
        let maria = describe(&list[1]);
        assert_eq!(maria.display_name, "MariaDB");
        assert_eq!(maria.state, ServiceState::Unknown);
        assert_eq!(maria.raw_state, "Unknown");
        assert_eq!(maria.bin_path, None);
        assert_eq!(
            serde_json::to_value(&maria).unwrap(),
            json!({ "name": "MariaDB", "displayName": "MariaDB", "kind": "mysql", "state": "unknown", "rawState": "Unknown" })
        );
        assert!(parse_service_list("not json").is_empty());
        assert!(parse_service_list("42").is_empty());
    }

    #[test]
    fn version_heuristics() {
        assert_eq!(version_from_path("MySQL57", "").as_deref(), Some("5.7"));
        assert_eq!(version_from_path("postgresql-13", "").as_deref(), Some("13"));
        assert_eq!(version_from_path("x", "D:\\PostgreSQL\\15.2\\bin\\pg_ctl.exe").as_deref(), Some("15.2"));
        assert_eq!(version_from_path("MariaDB", "C:\\MariaDB\\bin\\mysqld.exe"), None);
        assert_eq!(exe_path_of(""), None);
        assert_eq!(exe_path_of("C:\\mysql\\bin\\mysqld.exe --x").as_deref(), Some("C:\\mysql\\bin\\mysqld.exe"));
    }

    #[test]
    fn states_and_actions() {
        assert_eq!(map_state("Running"), ServiceState::Running);
        assert_eq!(map_state("STOPPED"), ServiceState::Stopped);
        assert_eq!(map_state("Start Pending"), ServiceState::Pending);
        assert_eq!(map_state("Paused"), ServiceState::Unknown);
        assert!(is_valid_service_name("postgresql-x64-16"));
        assert!(!is_valid_service_name("x'; Stop-Computer"));
        assert!(!is_valid_service_name(""));
        assert!(!is_valid_service_name(&"a".repeat(81)));
        assert_eq!(
            action_error("Start-Service", "Start-Service : Service 'MySQL80 (MySQL80)' cannot be started due to the following error: Cannot open MySQL80 service on computer '.'.\r\nAt line:1"),
            "Start-Service : Service 'MySQL80 (MySQL80)' cannot be started due to the following error: Cannot open MySQL80 service on computer '.'."
        );
        assert_eq!(
            action_error("Stop-Service", "Stop-Service : Access is denied\r\n"),
            "Access denied — run DevFlow Manager as Administrator to control Windows services."
        );
        assert_eq!(action_error("Stop-Service", "  "), "Stop-Service failed");
    }

    #[tokio::test]
    async fn rejects_bad_names_without_running_anything() {
        assert_eq!(service_action("a b", "start").await, OkResult::fail("Invalid service name"));
    }
}
