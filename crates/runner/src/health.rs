//! Dependency health scans (port of `electron/lib/health.ts` +
//! `electron/ipc/health.ts`).
//!
//! Channels: `health:scan|get|summaries`. Events: `health:status (projectId, phase)`,
//! `health:result (projectId, HealthReport)`, `health:summaries (Record<id, HealthSummary>)`.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use devflow_core::{emit, handle, license, proc, store, Args, Value};
use devflow_sys::node_version::semver;
use devflow_sys::pkgmanager::resolve_package_manager;
use devflow_sys::pm_adapter::{audit_command, outdated_command, PackageManagerCommand};
use devflow_sys::PackageManager;
use parking_lot::Mutex;
use regex::Regex;
use serde::Serialize;
use serde_json::Map;

use crate::util::{js_number, js_string, js_trim, parse_int_prefix, run_tracked, spawn_path, RunOutput};

const SCAN_TIMEOUT: Duration = Duration::from_millis(120_000);
const PROBE_TIMEOUT: Duration = Duration::from_millis(10_000);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutdatedDep {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub wanted: String,
    pub latest: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct AuditCounts {
    pub critical: u64,
    pub high: u64,
    pub moderate: u64,
    pub low: u64,
    pub info: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnginesCheck {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
    pub installed: String,
    /// `boolean | null`
    pub satisfied: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthReport {
    pub project_id: String,
    pub scanned_at: u64,
    pub package_manager: PackageManager,
    pub outdated: Vec<OutdatedDep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outdated_error: Option<String>,
    /// `AuditCounts | null`
    pub audit: Option<AuditCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit_error: Option<String>,
    pub engines: EnginesCheck,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthSummary {
    pub scanned_at: u64,
    pub outdated_count: usize,
    pub vuln_high_plus: u64,
    pub vuln_total: u64,
    pub engines_ok: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthPhase {
    Queued,
    Outdated,
    Audit,
    Engines,
    Done,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct QueueResult {
    pub queued: bool,
    pub position: usize,
}

#[derive(Default)]
struct Queue {
    items: VecDeque<String>,
    scanning: bool,
}

static REPORTS: LazyLock<Mutex<HashMap<String, HealthReport>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static QUEUE: LazyLock<Mutex<Queue>> = LazyLock::new(|| Mutex::new(Queue::default()));
static INSTALLED_NODE: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

// ---------------------------------------------------------------------------
// parsing

fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// JS truthiness of a parsed JSON value (`if (parsed)`).
fn truthy(v: &Value) -> bool {
    devflow_sys::framework::js_truthy(v)
}

/// `row.key ?? fallback` (null and missing both fall through).
fn get_nn<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    row.get(key).filter(|v| !v.is_null())
}

/// JS `typeof v === 'object' && v !== null` — arrays included.
fn is_js_object(v: &Value) -> bool {
    v.is_object() || v.is_array()
}

/// Property access on a JS object value (arrays have no named props here).
fn as_props(v: &Value) -> Option<&Map<String, Value>> {
    v.as_object()
}

fn dep_from_row(name: String, row: Option<&Map<String, Value>>) -> OutdatedDep {
    let get = |k: &str| row.and_then(|r| get_nn(r, k));
    OutdatedDep {
        name,
        current: get("current").map(js_string),
        wanted: get("wanted").or_else(|| get("current")).map(js_string).unwrap_or_else(|| "?".into()),
        latest: get("latest").or_else(|| get("wanted")).map(js_string).unwrap_or_else(|| "?".into()),
    }
}

fn normalize_outdated_object(parsed: &Value) -> Vec<OutdatedDep> {
    if let Value::Array(items) = parsed {
        return items
            .iter()
            .filter(|item| truthy(item) && is_js_object(item))
            .filter_map(|item| {
                let row = as_props(item);
                let name = row
                    .and_then(|r| get_nn(r, "name").or_else(|| get_nn(r, "package")))
                    .map(js_string)
                    .unwrap_or_default();
                (!name.is_empty()).then(|| dep_from_row(name, row))
            })
            .collect();
    }
    let Some(obj) = parsed.as_object() else { return Vec::new() };
    obj.iter()
        .filter(|(_, v)| truthy(v) && is_js_object(v))
        .map(|(name, v)| dep_from_row(name.clone(), as_props(v)))
        .collect()
}

/// Bun prints a box-drawing table (`│ name │ current │ update │ latest │`);
/// returns the trimmed, non-empty cells of such a row.
fn table_cells(line: &str) -> Option<Vec<String>> {
    if !line.contains('│') && !line.contains('|') {
        return None;
    }
    Some(
        line.split(['│', '|'])
            .map(|c| js_trim(c).to_string())
            .filter(|c| !c.is_empty())
            .collect(),
    )
}

/// Parse npm/pnpm JSON, Yarn Classic JSON-lines, and Bun's text table.
pub fn parse_outdated_output(text: &str) -> Vec<OutdatedDep> {
    static SKIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(package|current|latest|outdated|─|┌|└)").expect("static regex"));
    static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").expect("static regex"));
    static DEP_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+\((?:dev|peer|optional)\)$").expect("static regex"));
    let has_digit = |s: &str| s.bytes().any(|b| b.is_ascii_digit());

    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(whole) = parse_json(trimmed) {
        let normalized = normalize_outdated_object(&whole);
        if !normalized.is_empty() {
            return normalized;
        }
    }

    // Yarn Classic: {"type":"table","data":{"head":[…],"body":[[name,current,wanted,latest,…]]}}
    for line in trimmed.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(event) = parse_json(line) else { continue };
        if event.get("type").and_then(Value::as_str) != Some("table") {
            continue;
        }
        let Some(body) = event.get("data").and_then(|d| d.get("body")).and_then(Value::as_array) else { continue };
        return body
            .iter()
            .filter_map(|row| {
                let row = row.as_array().filter(|r| r.len() >= 4)?;
                Some(OutdatedDep {
                    name: js_string(&row[0]),
                    current: Some(js_string(&row[1])),
                    wanted: js_string(&row[2]),
                    latest: js_string(&row[3]),
                })
            })
            .collect();
    }

    // text tables (bun outdated)
    let clean = ANSI.replace_all(trimmed, "");
    clean
        .split('\n')
        .filter_map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if let Some(cells) = table_cells(line) {
                // `│ Package │ Current │ Update │ Latest │` rows (not in the TS
                // version, which only split on whitespace and missed them)
                if cells.len() < 4 || SKIP.is_match(&cells[0]) {
                    return None;
                }
                if !has_digit(&cells[1]) || !has_digit(&cells[3]) {
                    return None;
                }
                let name = DEP_SUFFIX.replace(&cells[0], "").into_owned();
                return Some(OutdatedDep {
                    name,
                    current: Some(cells[1].clone()),
                    wanted: cells[2].clone(),
                    latest: cells[3].clone(),
                });
            }
            let parts: Vec<&str> = js_trim(line).split_whitespace().collect();
            if parts.len() < 4 || SKIP.is_match(parts[0]) {
                return None;
            }
            if !has_digit(parts[1]) || !has_digit(parts[parts.len() - 1]) {
                return None;
            }
            Some(OutdatedDep {
                name: parts[0].to_string(),
                current: Some(parts[1].to_string()),
                wanted: parts[2].to_string(),
                latest: parts[3].to_string(),
            })
        })
        .collect()
}

const SEVERITIES: [&str; 5] = ["critical", "high", "moderate", "low", "info"];

fn to_count(f: f64) -> u64 {
    if f.is_finite() && f > 0.0 {
        f as u64
    } else {
        0
    }
}

fn add_severity(counts: &mut AuditCounts, severity: &str) -> bool {
    let slot = match severity {
        "critical" => &mut counts.critical,
        "high" => &mut counts.high,
        "moderate" => &mut counts.moderate,
        "low" => &mut counts.low,
        "info" => &mut counts.info,
        _ => return false,
    };
    *slot += 1;
    counts.total += 1;
    true
}

fn counts_from_value(value: Option<&Value>) -> Option<AuditCounts> {
    let row = value.filter(|v| truthy(v))?.as_object()?;
    if !SEVERITIES.iter().any(|k| row.get(*k).is_some_and(Value::is_number)) {
        return None;
    }
    let n = |k: &str| get_nn(row, k).map(js_number).unwrap_or(0.0);
    let mut c = AuditCounts {
        critical: to_count(n("critical")),
        high: to_count(n("high")),
        moderate: to_count(n("moderate")),
        low: to_count(n("low")),
        info: to_count(n("info")),
        total: 0,
    };
    c.total = match get_nn(row, "total") {
        Some(t) => to_count(js_number(t)),
        None => c.critical + c.high + c.moderate + c.low + c.info,
    };
    Some(c)
}

fn counts_from_advisories(value: Option<&Value>) -> Option<AuditCounts> {
    let value = value.filter(|v| truthy(v) && is_js_object(v))?;
    let items: Vec<&Value> = match value {
        Value::Object(o) => o.values().collect(),
        Value::Array(a) => a.iter().collect(),
        _ => return None,
    };
    let mut counts = AuditCounts::default();
    let mut found = false;
    for item in items {
        let Some(item) = item.as_object() else { continue };
        let severity = get_nn(item, "severity").map(js_string).unwrap_or_default().to_lowercase();
        found |= add_severity(&mut counts, &severity);
    }
    found.then_some(counts)
}

/// Yarn ≥ 4 `yarn npm audit --json`: one `{"value":…,"children":{"Severity":…}}`
/// line per advisory (not handled by the TS version).
fn counts_from_yarn_berry_lines(candidates: &[Value]) -> Option<AuditCounts> {
    let mut counts = AuditCounts::default();
    let mut found = false;
    for c in candidates {
        let Some(sev) = c.get("children").and_then(|ch| ch.get("Severity")).and_then(Value::as_str) else { continue };
        found |= add_severity(&mut counts, &sev.to_lowercase());
    }
    found.then_some(counts)
}

/// `bun audit --json`: the npm bulk-advisory response `{ "<pkg>": [{ severity, … }] }`
/// (`{}` when clean). Not handled by the TS version.
fn counts_from_bulk_advisories(candidate: &Value) -> Option<AuditCounts> {
    let obj = candidate.as_object()?;
    if !obj.values().all(|v| v.as_array().is_some_and(|a| a.iter().all(Value::is_object))) {
        return None;
    }
    let mut counts = AuditCounts::default();
    for advisory in obj.values().flat_map(|v| v.as_array().into_iter().flatten()) {
        let sev = advisory.get("severity").map(js_string).unwrap_or_default().to_lowercase();
        add_severity(&mut counts, &sev);
    }
    Some(counts)
}

pub fn parse_audit_output(text: &str) -> Option<AuditCounts> {
    let mut candidates: Vec<Value> = Vec::new();
    if let Some(whole) = parse_json(js_trim(text)).filter(truthy) {
        candidates.push(whole);
    }
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(parsed) = parse_json(line).filter(truthy) {
            candidates.push(parsed);
        }
    }

    for candidate in &candidates {
        if !is_js_object(candidate) {
            continue;
        }
        let vulns = candidate
            .get("metadata")
            .and_then(|m| m.get("vulnerabilities"))
            .filter(|v| !v.is_null())
            .or_else(|| candidate.get("data").and_then(|d| d.get("vulnerabilities")));
        if let Some(direct) = counts_from_value(vulns) {
            return Some(direct);
        }
        if let Some(adv) = counts_from_advisories(candidate.get("advisories")) {
            return Some(adv);
        }
        if let Some(v) = candidate.get("vulnerabilities").filter(|v| truthy(v) && is_js_object(v)) {
            if let Some(by_severity) = counts_from_advisories(Some(v)) {
                return Some(by_severity);
            }
        }
    }
    counts_from_yarn_berry_lines(&candidates).or_else(|| candidates.first().and_then(counts_from_bulk_advisories))
}

// ---------------------------------------------------------------------------
// scanning

/// `execFile(cmd, args, { cwd, shell: true, timeout })` — `code` is the exit
/// code, 1 when killed by the timeout or not spawnable.
async fn run(cmd: &str, args: &[&str], cwd: &Path, timeout: Duration) -> RunOutput {
    let line = std::iter::once(cmd).chain(args.iter().copied()).collect::<Vec<_>>().join(" ");
    let mut c = proc::shell_command(&line);
    c.current_dir(cwd).env("PATH", spawn_path().await);
    run_tracked(c, timeout).await
}

async fn run_spec(spec: &PackageManagerCommand, cwd: &Path, timeout: Duration) -> RunOutput {
    run(&spec.executable, &spec.arg_refs(), cwd, timeout).await
}

fn exit_code(out: &RunOutput) -> i32 {
    out.code.unwrap_or(1)
}

async fn yarn_major(project_path: &Path) -> Option<u32> {
    let res = run("yarn", &["--version"], project_path, PROBE_TIMEOUT).await;
    let first = js_trim(&res.stdout).split('.').next().unwrap_or("").to_string();
    parse_int_prefix(&first).and_then(|n| u32::try_from(n).ok())
}

fn has_manager_lockfile(project_path: &Path, pm: PackageManager) -> bool {
    let files: &[&str] = match pm {
        PackageManager::Npm => &["package-lock.json", "npm-shrinkwrap.json"],
        PackageManager::Pnpm => &["pnpm-lock.yaml"],
        PackageManager::Yarn => &["yarn.lock"],
        PackageManager::Bun => &["bun.lock", "bun.lockb"],
    };
    files.iter().any(|f| project_path.join(f).exists())
}

fn phase(project_id: &str, p: HealthPhase) {
    emit!("health:status", project_id, p);
}

fn summarize(r: &HealthReport) -> HealthSummary {
    HealthSummary {
        scanned_at: r.scanned_at,
        outdated_count: r.outdated.len(),
        vuln_high_plus: r.audit.map_or(0, |a| a.high + a.critical),
        vuln_total: r.audit.map_or(0, |a| a.total),
        engines_ok: r.engines.satisfied,
    }
}

/// `node --version` without the leading `v` (cached once found). The TS
/// fell back to Electron's bundled Node version; there is none here.
async fn installed_node() -> String {
    if let Some(v) = INSTALLED_NODE.lock().clone() {
        return v;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    let res = run("node", &["--version"], &cwd, PROBE_TIMEOUT).await;
    let v = js_trim(&res.stdout);
    let v = v.strip_prefix('v').unwrap_or(v).to_string();
    if v.is_empty() {
        return "unknown".into();
    }
    *INSTALLED_NODE.lock() = Some(v.clone());
    v
}

/// `semver.satisfies(semver.coerce(installed), required)`; `None` when the
/// installed version cannot be coerced.
pub fn engines_satisfied(installed: &str, required: &str) -> Option<bool> {
    let v = semver::coerce(installed)?;
    Some(semver::satisfies(&format!("{}.{}.{}", v.major, v.minor, v.patch), required))
}

async fn scan(project_id: &str) {
    let Some(project) = store::project(project_id) else { return };
    let path = Path::new(&project.path).to_path_buf();

    let package_manager = resolve_package_manager(&path);
    let yarn = if package_manager == PackageManager::Yarn { yarn_major(&path).await } else { None };

    let mut report = HealthReport {
        project_id: project_id.to_string(),
        scanned_at: devflow_core::now_ms(),
        package_manager,
        outdated: Vec::new(),
        outdated_error: None,
        audit: None,
        audit_error: None,
        engines: EnginesCheck { required: None, installed: installed_node().await, satisfied: None },
        error: None,
    };

    // the TS wrapped the phases in try/catch → report.error + 'error' phase
    let steps = std::panic::AssertUnwindSafe(scan_steps(project_id, &path, package_manager, yarn, &mut report));
    if let Err(panic) = futures::FutureExt::catch_unwind(steps).await {
        let msg = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "Health scan failed".into());
        report.error = Some(msg);
        phase(project_id, HealthPhase::Error);
    }

    report.scanned_at = devflow_core::now_ms();
    REPORTS.lock().insert(project_id.to_string(), report.clone());
    store::set_health_summary(project_id, serde_json::to_value(summarize(&report)).unwrap_or(Value::Null));
    emit!("health:result", project_id, report);
    emit!("health:summaries", store::health_summaries());
}

async fn scan_steps(
    project_id: &str,
    path: &Path,
    package_manager: PackageManager,
    yarn: Option<u32>,
    report: &mut HealthReport,
) {
    // Package managers commonly exit non-zero when updates exist, so parse
    // stdout regardless of the exit code.
    phase(project_id, HealthPhase::Outdated);
    match outdated_command(package_manager, yarn) {
        None => {
            report.outdated_error = Some(
                "Modern Yarn does not expose a stable outdated command. Use \"yarn up -i\" for an interactive upgrade review."
                    .into(),
            );
        }
        Some(spec) => {
            let out = run_spec(&spec, path, SCAN_TIMEOUT).await;
            report.outdated = parse_outdated_output(&out.stdout);
            let stderr = js_trim(&out.stderr);
            if exit_code(&out) != 0 && report.outdated.is_empty() && !stderr.is_empty() {
                report.outdated_error = stderr.split('\n').next().map(|l| l.trim_end_matches('\r').to_string());
            }
        }
    }

    // audit is Pro-gated and needs a lockfile + network
    phase(project_id, HealthPhase::Audit);
    let pm = package_manager.as_str();
    if license::entitlements().health_audit {
        if !has_manager_lockfile(path, package_manager) {
            report.audit_error = Some(format!("No {pm} lockfile found — dependency audit needs a lockfile."));
        } else {
            let audit = run_spec(&audit_command(package_manager, yarn), path, SCAN_TIMEOUT).await;
            if !js_trim(&audit.stdout).is_empty() {
                report.audit = parse_audit_output(&audit.stdout);
                if report.audit.is_none() {
                    report.audit_error = Some(format!("Could not parse {pm} audit output."));
                }
            } else {
                let first = js_trim(&audit.stderr).split('\n').next().unwrap_or("").trim_end_matches('\r').to_string();
                report.audit_error = Some(if first.is_empty() { format!("{pm} audit produced no output.") } else { first });
            }
        }
    } else {
        report.audit_error = Some("pro_required".into());
    }

    // engines check
    phase(project_id, HealthPhase::Engines);
    if let Some(pkg) = std::fs::read_to_string(path.join("package.json")).ok().and_then(|s| parse_json(&s)) {
        if let Some(required) = pkg.get("engines").and_then(|e| e.get("node")).filter(|v| truthy(v)) {
            let required = js_string(required);
            report.engines.satisfied = engines_satisfied(&report.engines.installed, &required);
            report.engines.required = Some(required);
        }
    }

    phase(project_id, HealthPhase::Done);
}

async fn drain_queue() {
    {
        let mut q = QUEUE.lock();
        if q.scanning {
            return;
        }
        q.scanning = true;
    }
    loop {
        let next = {
            let mut q = QUEUE.lock();
            match q.items.pop_front().filter(|_| !crate::util::quitting()) {
                Some(id) => id,
                None => {
                    q.scanning = false;
                    break;
                }
            }
        };
        scan(&next).await;
    }
}

pub fn queue_scan(project_id: &str) -> QueueResult {
    let position = {
        let mut q = QUEUE.lock();
        if let Some(i) = q.items.iter().position(|x| x == project_id) {
            return QueueResult { queued: true, position: i + 1 };
        }
        q.items.push_back(project_id.to_string());
        q.items.len()
    };
    phase(project_id, HealthPhase::Queued);
    tokio::spawn(drain_queue());
    QueueResult { queued: true, position }
}

/// Drop queued scans (quitting); a running scan's child is killed through
/// the auxiliary-children registry.
pub fn cancel_queue() {
    QUEUE.lock().items.clear();
}

pub fn get_report(project_id: &str) -> Option<HealthReport> {
    REPORTS.lock().get(project_id).cloned()
}

pub fn register() {
    handle("health:scan", |a: Args| async move { Ok(queue_scan(&a.opt_str(0).unwrap_or_default())) });
    handle("health:get", |a: Args| async move { Ok(get_report(&a.opt_str(0).unwrap_or_default())) });
    handle("health:summaries", |_a: Args| async move { Ok(store::health_summaries()) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dep(name: &str, current: Option<&str>, wanted: &str, latest: &str) -> OutdatedDep {
        OutdatedDep { name: name.into(), current: current.map(String::from), wanted: wanted.into(), latest: latest.into() }
    }

    #[test]
    fn npm_outdated_json() {
        let out = r#"{
  "react": {
    "current": "18.2.0",
    "wanted": "18.3.1",
    "latest": "19.0.0",
    "dependent": "my-app",
    "location": "C:\\dev\\my-app\\node_modules\\react"
  },
  "typescript": {
    "wanted": "5.6.3",
    "latest": "5.7.2",
    "dependent": "my-app",
    "location": ""
  }
}"#;
        assert_eq!(
            parse_outdated_output(out),
            vec![dep("react", Some("18.2.0"), "18.3.1", "19.0.0"), dep("typescript", None, "5.6.3", "5.7.2")]
        );
        // up to date → `{}` / empty output
        assert!(parse_outdated_output("{}\n").is_empty());
        assert!(parse_outdated_output("").is_empty());
    }

    #[test]
    fn pnpm_outdated_json() {
        let out = r#"{
  "vite": {
    "current": "5.4.10",
    "latest": "6.0.1",
    "wanted": "5.4.11",
    "isDeprecated": false,
    "dependencyType": "devDependencies"
  }
}"#;
        assert_eq!(parse_outdated_output(out), vec![dep("vite", Some("5.4.10"), "5.4.11", "6.0.1")]);
        // array form (pnpm -r / other tools)
        let arr = r#"[{"package":"lodash","current":"4.17.20","latest":"4.17.21"},{"name":""},null]"#;
        assert_eq!(parse_outdated_output(arr), vec![dep("lodash", Some("4.17.20"), "4.17.20", "4.17.21")]);
    }

    #[test]
    fn yarn_classic_outdated_json_lines() {
        let out = concat!(
            r#"{"type":"info","data":"Color legend : \n \"<red>\"    : Major Update backward-incompatible updates \n"}"#,
            "\n",
            r#"{"type":"table","data":{"head":["Package","Current","Wanted","Latest","Package Type","URL"],"body":[["react","17.0.1","17.0.2","18.3.1","dependencies","https://reactjs.org/"],["jest","29.0.0","29.7.0","29.7.0","devDependencies","https://jestjs.io/"]]}}"#,
            "\n"
        );
        assert_eq!(
            parse_outdated_output(out),
            vec![dep("react", Some("17.0.1"), "17.0.2", "18.3.1"), dep("jest", Some("29.0.0"), "29.7.0", "29.7.0")]
        );
    }

    #[test]
    fn bun_outdated_table() {
        let out = "bun outdated v1.1.38 (bf2f153f)\n\
┌──────────────────────┬─────────┬────────┬────────┐\n\
│ Package              │ Current │ Update │ Latest │\n\
├──────────────────────┼─────────┼────────┼────────┤\n\
│ @types/bun (dev)     │ 1.1.10  │ 1.1.14 │ 1.1.14 │\n\
├──────────────────────┼─────────┼────────┼────────┤\n\
│ react                │ 18.2.0  │ 18.3.1 │ 19.0.0 │\n\
└──────────────────────┴─────────┴────────┴────────┘\n";
        assert_eq!(
            parse_outdated_output(out),
            vec![dep("@types/bun", Some("1.1.10"), "1.1.14", "1.1.14"), dep("react", Some("18.2.0"), "18.3.1", "19.0.0")]
        );
        // plain whitespace table (the TS fallback path)
        let plain = "Package Current Wanted Latest\nchalk 4.1.2 4.1.2 5.3.0\n";
        assert_eq!(parse_outdated_output(plain), vec![dep("chalk", Some("4.1.2"), "4.1.2", "5.3.0")]);
    }

    #[test]
    fn npm_audit_v7_json() {
        let out = r#"{
  "auditReportVersion": 2,
  "vulnerabilities": {
    "nth-check": { "name": "nth-check", "severity": "high", "isDirect": false, "via": [], "effects": [], "range": "<2.0.1", "nodes": [], "fixAvailable": true }
  },
  "metadata": {
    "vulnerabilities": { "info": 0, "low": 1, "moderate": 2, "high": 6, "critical": 1, "total": 10 },
    "dependencies": { "prod": 50, "dev": 1200, "optional": 30, "peer": 0, "peerOptional": 0, "total": 1279 }
  }
}"#;
        assert_eq!(
            parse_audit_output(out),
            Some(AuditCounts { critical: 1, high: 6, moderate: 2, low: 1, info: 0, total: 10 })
        );
    }

    #[test]
    fn pnpm_audit_json() {
        let out = r#"{"actions":[],"advisories":{"1096366":{"module_name":"semver","severity":"moderate","title":"semver vulnerable to ReDoS"}},"muted":[],"metadata":{"vulnerabilities":{"info":0,"low":0,"moderate":1,"high":0,"critical":0},"dependencies":420,"devDependencies":0,"optionalDependencies":0,"totalDependencies":420}}"#;
        assert_eq!(
            parse_audit_output(out),
            Some(AuditCounts { critical: 0, high: 0, moderate: 1, low: 0, info: 0, total: 1 })
        );
        // advisories only
        let adv = r#"{"advisories":{"1":{"severity":"high"},"2":{"severity":"Critical"},"3":{"severity":"weird"}}}"#;
        assert_eq!(
            parse_audit_output(adv),
            Some(AuditCounts { critical: 1, high: 1, moderate: 0, low: 0, info: 0, total: 2 })
        );
    }

    #[test]
    fn yarn_classic_audit_json_lines() {
        let out = concat!(
            r#"{"type":"auditAdvisory","data":{"resolution":{"id":1179,"path":"minimist","dev":false},"advisory":{"severity":"low","module_name":"minimist"}}}"#,
            "\n",
            r#"{"type":"auditSummary","data":{"vulnerabilities":{"info":0,"low":1,"moderate":0,"high":2,"critical":0},"dependencies":312,"devDependencies":0,"optionalDependencies":0,"totalDependencies":312}}"#,
            "\n"
        );
        assert_eq!(
            parse_audit_output(out),
            Some(AuditCounts { critical: 0, high: 2, moderate: 0, low: 1, info: 0, total: 3 })
        );
    }

    #[test]
    fn yarn_berry_and_bun_audit() {
        let berry = concat!(
            r#"{"value":"nanoid","children":{"ID":1101163,"Issue":"Predictable results in nanoid","URL":"https://github.com/advisories/GHSA-mwcw-c2x4-8c55","Severity":"moderate","Vulnerable Versions":"<3.3.8","Tree Versions":["3.3.7"],"Dependents":["postcss@npm:8.4.47"]}}"#,
            "\n",
            r#"{"value":"cross-spawn","children":{"ID":1100563,"Issue":"ReDoS","Severity":"high","Vulnerable Versions":">=7.0.0 <7.0.5"}}"#,
            "\n"
        );
        assert_eq!(
            parse_audit_output(berry),
            Some(AuditCounts { critical: 0, high: 1, moderate: 1, low: 0, info: 0, total: 2 })
        );
        let bun = r#"{"cookie":[{"id":1099846,"url":"https://github.com/advisories/GHSA-pxg6-pf52-xh8x","title":"cookie accepts cookie name, path, and domain with out of bounds characters","severity":"low","vulnerable_versions":"<0.7.0","cwe":["CWE-74"],"cvss":{"score":0,"vectorString":null}}],"path-to-regexp":[{"id":1101081,"severity":"high"},{"id":1101082,"severity":"moderate"}]}"#;
        assert_eq!(
            parse_audit_output(bun),
            Some(AuditCounts { critical: 0, high: 1, moderate: 1, low: 1, info: 0, total: 3 })
        );
        assert_eq!(parse_audit_output("{}"), Some(AuditCounts::default()));
    }

    #[test]
    fn unparseable_audit() {
        assert_eq!(parse_audit_output("npm ERR! code ENOLOCK"), None);
        assert_eq!(parse_audit_output(r#"{"error":{"code":"ENOAUDIT","summary":"no audit endpoint"}}"#), None);
        assert_eq!(parse_audit_output(""), None);
    }

    #[test]
    fn engines_check() {
        assert_eq!(engines_satisfied("20.11.1", ">=18"), Some(true));
        assert_eq!(engines_satisfied("16.20.0", ">=18.0.0"), Some(false));
        assert_eq!(engines_satisfied("22.1.0", "^18 || ^20"), Some(false));
        assert_eq!(engines_satisfied("unknown", ">=18"), None);
    }

    #[test]
    fn report_serializes_like_ts() {
        let r = HealthReport {
            project_id: "p".into(),
            scanned_at: 5,
            package_manager: PackageManager::Pnpm,
            outdated: vec![],
            outdated_error: None,
            audit: None,
            audit_error: Some("pro_required".into()),
            engines: EnginesCheck { required: None, installed: "20.1.0".into(), satisfied: None },
            error: None,
        };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({
                "projectId": "p", "scannedAt": 5, "packageManager": "pnpm", "outdated": [],
                "audit": null, "auditError": "pro_required",
                "engines": { "installed": "20.1.0", "satisfied": null }
            })
        );
        let s = summarize(&r);
        assert_eq!(
            serde_json::to_value(s).unwrap(),
            json!({ "scannedAt": 5, "outdatedCount": 0, "vulnHighPlus": 0, "vulnTotal": 0, "enginesOk": null })
        );
    }
}
