//! Dependency health scans & automated remediation (port of `electron/lib/health.ts` +
//! `electron/ipc/health.ts`, extended with package updates, audit fixes, and Node install).
//!
//! Channels: `health:scan|get|summaries|updatePackages|auditFix|installNode`.
//! Events: `health:status (projectId, phase)`, `health:result (projectId, HealthReport)`,
//! `health:summaries (Record<id, HealthSummary>)`, `health:actionLog (projectId, LogLine)`,
//! `health:actionState (projectId, HealthActionState)`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use devflow_core::types::ActivityLevel;
use devflow_core::{activity, emit, handle, license, proc, store, Args, Value};
use devflow_sys::node_version::{
    detect_node_environment_fresh, detect_project_node_requirement, invalidate_node_env_cache, node_install_command,
    resolve_node_env_with, semver, version_satisfies, wrap_command,
};
use devflow_sys::pkgmanager::{command_exists, resolve_package_manager};
use devflow_sys::pm_adapter::{
    audit_command, audit_fix_command, outdated_command, render_command, update_all_command, update_packages_command,
    PackageManagerCommand,
};
use devflow_sys::{LogLine, LogStream, NodeManager, PackageManager};
use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::util::{
    js_number, js_string, js_trim, parse_int_prefix, run_tracked, spawn_path, strip_ansi, track_aux, LineSplitter,
    RunOutput,
};

const SCAN_TIMEOUT: Duration = Duration::from_millis(120_000);
const ACTION_TIMEOUT: Duration = Duration::from_millis(300_000);
const PROBE_TIMEOUT: Duration = Duration::from_millis(10_000);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutdatedDep {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub wanted: String,
    pub latest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dep_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_type: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub installed: String,
    /// `boolean | null`
    pub satisfied: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_versions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manager_available: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthChecks {
    pub score: u8,
    pub node_modules_installed: bool,
    pub lockfile_present: bool,
    pub pm_available: bool,
    pub env_example_missing_env: bool,
    pub total_deps: usize,
    pub dev_deps: usize,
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
    pub checks: Option<HealthChecks>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl HealthActionResult {
    fn success(cmd: impl Into<String>) -> Self {
        Self { ok: true, error: None, command: Some(cmd.into()) }
    }
    fn fail(err: impl Into<String>) -> Self {
        Self { ok: false, error: Some(err.into()), command: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthActionState {
    pub running: bool,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePkgSpec {
    pub name: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub dev: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePackagesOpts {
    /// `"wanted"` | `"latest"` | `"selected-wanted"` | `"selected-latest"`
    #[serde(default = "default_update_mode")]
    pub mode: String,
    #[serde(default)]
    pub packages: Vec<UpdatePkgSpec>,
}

fn default_update_mode() -> String {
    "wanted".into()
}

#[derive(Default)]
struct Queue {
    items: VecDeque<String>,
    scanning: bool,
}

static REPORTS: LazyLock<Mutex<HashMap<String, HealthReport>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static QUEUE: LazyLock<Mutex<Queue>> = LazyLock::new(|| Mutex::new(Queue::default()));
static ACTIVE_ACTIONS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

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
        dep_type: None,
        update_type: None,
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
                    dep_type: None,
                    update_type: None,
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
                    dep_type: None,
                    update_type: None,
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
                dep_type: None,
                update_type: None,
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
        score: r.checks.as_ref().map(|c| c.score),
    }
}

/// `semver.satisfies(semver.coerce(installed), required)`; `None` when the
/// installed version cannot be coerced.
#[allow(dead_code)]
pub fn engines_satisfied(installed: &str, required: &str) -> Option<bool> {
    let v = semver::coerce(installed)?;
    Some(semver::satisfies(&format!("{}.{}.{}", v.major, v.minor, v.patch), required))
}

/// Classify a version bump (`"major"` | `"minor"` | `"patch"`).
pub fn classify_update(current: Option<&str>, latest: &str) -> Option<String> {
    let cur = semver::coerce(current?)?;
    let lat = semver::coerce(latest)?;
    if lat.major > cur.major {
        Some("major".into())
    } else if lat.minor > cur.minor {
        Some("minor".into())
    } else if lat.patch > cur.patch {
        Some("patch".into())
    } else {
        None
    }
}

/// Compute a 0–100 health score from structural checks, audit findings, engines, and outdated deps.
pub fn compute_health_score(report: &HealthReport, checks: &HealthChecks) -> u8 {
    let mut score: i32 = 100;
    if !checks.node_modules_installed {
        score -= 25;
    }
    if !checks.pm_available {
        score -= 25;
    }
    if !checks.lockfile_present {
        score -= 10;
    }
    if report.engines.satisfied == Some(false) {
        score -= 15;
    }
    if let Some(a) = &report.audit {
        score -= (a.critical as i32 * 25).min(50);
        score -= (a.high as i32 * 12).min(36);
        score -= (a.moderate as i32 * 4).min(16);
        score -= (a.low as i32).min(5);
    }
    let majors = report.outdated.iter().filter(|d| d.update_type.as_deref() == Some("major")).count() as i32;
    let others = report.outdated.len() as i32 - majors;
    score -= (majors * 3).min(18);
    score -= others.min(10);
    score.clamp(0, 100) as u8
}

fn enrich_outdated(outdated: &mut [OutdatedDep], pkg: Option<&Value>) {
    let deps = pkg.and_then(|p| p.get("dependencies")).and_then(Value::as_object);
    let dev_deps = pkg.and_then(|p| p.get("devDependencies")).and_then(Value::as_object);
    let opt_deps = pkg.and_then(|p| p.get("optionalDependencies")).and_then(Value::as_object);
    for d in outdated.iter_mut() {
        if d.dep_type.is_none() {
            d.dep_type = if deps.is_some_and(|m| m.contains_key(&d.name)) {
                Some("dependencies".into())
            } else if dev_deps.is_some_and(|m| m.contains_key(&d.name)) {
                Some("devDependencies".into())
            } else if opt_deps.is_some_and(|m| m.contains_key(&d.name)) {
                Some("optionalDependencies".into())
            } else {
                None
            };
        }
        if d.update_type.is_none() {
            d.update_type = classify_update(d.current.as_deref(), &d.latest);
        }
    }
}

async fn scan(project_id: &str) {
    let Some(project) = store::project(project_id) else { return };
    let path = Path::new(&project.path).to_path_buf();

    let package_manager = resolve_package_manager(&path);
    let yarn = if package_manager == PackageManager::Yarn { yarn_major(&path).await } else { None };
    let node_env = detect_node_environment_fresh().await;
    let installed_ver = node_env.system_version.clone().unwrap_or_else(|| "unknown".into());
    let manager_available = [NodeManager::Fnm, NodeManager::Nvm, NodeManager::Volta]
        .into_iter()
        .find(|m| node_env.managers.has(*m))
        .map(|m| m.as_str().to_string());

    let mut report = HealthReport {
        project_id: project_id.to_string(),
        scanned_at: devflow_core::now_ms(),
        package_manager,
        outdated: Vec::new(),
        outdated_error: None,
        audit: None,
        audit_error: None,
        engines: EnginesCheck {
            required: None,
            source: None,
            installed: installed_ver,
            satisfied: None,
            available_versions: node_env.available_versions.clone(),
            resolved_version: None,
            manager_available,
        },
        checks: None,
        error: None,
    };

    // the TS wrapped the phases in try/catch → report.error + 'error' phase
    let steps = std::panic::AssertUnwindSafe(scan_steps(
        project_id,
        &project,
        &path,
        package_manager,
        yarn,
        &node_env,
        &mut report,
    ));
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
    project: &devflow_core::types::Project,
    path: &Path,
    package_manager: PackageManager,
    yarn: Option<u32>,
    node_env: &devflow_sys::node_version::NodeEnvironment,
    report: &mut HealthReport,
) {
    let pkg = std::fs::read_to_string(path.join("package.json")).ok().and_then(|s| parse_json(&s));

    // Package managers commonly exit non-zero when updates exist, so parse
    // stdout regardless of the exit code.
    phase(project_id, HealthPhase::Outdated);
    match outdated_command(package_manager, yarn) {
        None => {
            report.outdated_error = Some(
                "Modern Yarn does not expose a stable outdated command. Use \"Update all\" below to upgrade packages."
                    .into(),
            );
        }
        Some(spec) => {
            let out = run_spec(&spec, path, SCAN_TIMEOUT).await;
            report.outdated = parse_outdated_output(&out.stdout);
            enrich_outdated(&mut report.outdated, pkg.as_ref());
            let stderr = js_trim(&out.stderr);
            if exit_code(&out) != 0 && report.outdated.is_empty() && !stderr.is_empty() {
                report.outdated_error = stderr.split('\n').next().map(|l| l.trim_end_matches('\r').to_string());
            }
        }
    }

    // audit is Pro-gated and needs a lockfile + network
    phase(project_id, HealthPhase::Audit);
    let pm = package_manager.as_str();
    let lockfile_present = has_manager_lockfile(path, package_manager);
    if license::entitlements().health_audit {
        if !lockfile_present {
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

    // engines & runtime check (uses full project requirement + smart resolution)
    phase(project_id, HealthPhase::Engines);
    let proj_req = detect_project_node_requirement(path);
    let preferred = store::settings().preferred_node_manager;
    let resolved = resolve_node_env_with(project, proj_req.as_ref(), node_env, &preferred);
    report.engines.resolved_version = resolved.resolved_version.clone();

    if let Some(req) = &proj_req {
        report.engines.required = Some(req.raw.clone());
        report.engines.source = Some(req.source.clone());
        let check_ver = resolved.resolved_version.as_deref().unwrap_or(&report.engines.installed);
        report.engines.satisfied = if check_ver == "unknown" || check_ver.is_empty() {
            None
        } else {
            Some(version_satisfies(check_ver, &req.raw))
        };
    }

    // Structural project checks & overall score
    let pm_available = command_exists(package_manager.as_str()).await;
    let node_modules_installed = path.join("node_modules").is_dir();
    let has_env_example = path.join(".env.example").is_file();
    let has_any_env = [".env", ".env.local", ".env.development", ".env.development.local"]
        .iter()
        .any(|f| path.join(f).is_file());
    let total_deps = pkg
        .as_ref()
        .and_then(|p| p.get("dependencies"))
        .and_then(Value::as_object)
        .map_or(0, Map::len);
    let dev_deps = pkg
        .as_ref()
        .and_then(|p| p.get("devDependencies"))
        .and_then(Value::as_object)
        .map_or(0, Map::len);
    let mut checks = HealthChecks {
        score: 100,
        node_modules_installed,
        lockfile_present,
        pm_available,
        env_example_missing_env: has_env_example && !has_any_env,
        total_deps,
        dev_deps,
    };
    checks.score = compute_health_score(report, &checks);
    report.checks = Some(checks);

    phase(project_id, HealthPhase::Done);
}

// ---------------------------------------------------------------------------
// executable health actions (update packages, audit fix, install Node)

fn is_safe_pkg_name(name: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*$").expect("static regex")
    });
    !name.is_empty() && name.len() <= 214 && RE.is_match(name)
}

fn is_safe_target(target: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$").expect("static regex"));
    RE.is_match(target)
}

struct ActionGuard(String);
impl Drop for ActionGuard {
    fn drop(&mut self) {
        ACTIVE_ACTIONS.lock().remove(&self.0);
    }
}

fn try_lock_action(project_id: &str) -> Option<ActionGuard> {
    let mut g = ACTIVE_ACTIONS.lock();
    if g.contains(project_id) {
        return None;
    }
    g.insert(project_id.to_string());
    Some(ActionGuard(project_id.to_string()))
}

fn emit_action_log(project_id: &str, stream: LogStream, text: &str) {
    let clean = strip_ansi(text);
    for line in clean.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !js_trim(l).is_empty()) {
        emit!("health:actionLog", project_id, LogLine::now(stream, line));
    }
}

fn emit_action_state(project_id: &str, running: bool, action: &str, ok: Option<bool>, error: Option<String>) {
    emit!(
        "health:actionState",
        project_id,
        HealthActionState { running, action: action.to_string(), ok, error }
    );
}

async fn pump_action_stream<R: AsyncRead + Unpin>(mut r: R, project_id: String, stream: LogStream) {
    let mut buf = vec![0u8; 8 * 1024];
    let mut splitter = LineSplitter::default();
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        for line in splitter.feed(&buf[..n]) {
            emit_action_log(&project_id, stream, &line);
        }
    }
    if let Some(rest) = splitter.take_partial() {
        emit_action_log(&project_id, stream, &rest);
    }
}

/// Run a shell command for a project inside its resolved Node env, streaming logs to `health:actionLog`.
async fn run_streaming_action(
    project: &devflow_core::types::Project,
    shell_line: &str,
    use_project_node: bool,
) -> Result<(), String> {
    if crate::util::quitting() {
        return Err("DevFlow is quitting".into());
    }
    let mut path_val = spawn_path().await;
    let mut extra_env: Vec<(String, String)> = Vec::new();
    let full_cmd = if use_project_node {
        let node = devflow_sys::node_version::resolve_node_env(project).await;
        if let Some(dir) = &node.path_prepend {
            let sep = if cfg!(windows) { ";" } else { ":" };
            path_val = format!("{dir}{sep}{path_val}");
        }
        extra_env.extend(node.env);
        wrap_command(&node.prefix, shell_line)
    } else {
        shell_line.to_string()
    };

    emit_action_log(&project.id, LogStream::Sys, &format!("$ {full_cmd}"));

    let mut c = proc::shell_command(&full_cmd);
    c.current_dir(&project.path)
        .env("PATH", path_val)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &extra_env {
        c.env(k, v);
    }

    let mut child = c.spawn().map_err(|e| format!("Failed to start command: {e}"))?;
    let pid = child.id();
    let _aux = pid.map(track_aux);

    let out_task = child
        .stdout
        .take()
        .map(|o| tokio::spawn(pump_action_stream(o, project.id.clone(), LogStream::Out)));
    let err_task = child
        .stderr
        .take()
        .map(|e| tokio::spawn(pump_action_stream(e, project.id.clone(), LogStream::Err)));

    let status = match tokio::time::timeout(ACTION_TIMEOUT, child.wait()).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => {
            if let Some(pid) = pid {
                let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
            }
            return Err("Command timed out after 5 minutes.".into());
        }
    };

    let readers: Vec<_> = [out_task, err_task].into_iter().flatten().collect();
    let _ = tokio::time::timeout(Duration::from_millis(1500), futures::future::join_all(readers)).await;

    if status.code() == Some(0) {
        Ok(())
    } else {
        let code = status.code().map_or_else(|| "null".into(), |c| c.to_string());
        Err(format!("Command exited with code {code}"))
    }
}

pub async fn update_packages(project_id: &str, opts: UpdatePackagesOpts) -> HealthActionResult {
    if license::is_guest() {
        return HealthActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(project) = store::project(project_id) else {
        return HealthActionResult::fail("Project not found");
    };
    let Some(_guard) = try_lock_action(project_id) else {
        return HealthActionResult::fail("Another health action is already running for this project.");
    };

    let path = Path::new(&project.path);
    let pm = resolve_package_manager(path);
    let yarn = if pm == PackageManager::Yarn { yarn_major(path).await } else { None };
    let pkg_json = std::fs::read_to_string(path.join("package.json")).ok().and_then(|s| parse_json(&s));
    let is_dev_pkg = |name: &str, explicit: Option<bool>| -> bool {
        if let Some(d) = explicit {
            return d;
        }
        pkg_json
            .as_ref()
            .and_then(|p| p.get("devDependencies"))
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(name))
    };

    // Resolve command list to execute
    let mut commands: Vec<String> = Vec::new();
    match opts.mode.as_str() {
        "wanted" => {
            commands.push(render_command(&update_all_command(pm, yarn)));
        }
        "selected-wanted" => {
            let names: Vec<String> = opts.packages.iter().map(|p| p.name.trim().to_string()).collect();
            if names.is_empty() {
                return HealthActionResult::fail("No packages selected.");
            }
            if let Some(bad) = names.iter().find(|n| !is_safe_pkg_name(n)) {
                return HealthActionResult::fail(format!("Invalid package name: {bad}"));
            }
            commands.push(render_command(&update_packages_command(pm, &names, false, false, yarn)));
        }
        "latest" | "selected-latest" => {
            let items: Vec<UpdatePkgSpec> = if opts.mode == "latest" && opts.packages.is_empty() {
                REPORTS
                    .lock()
                    .get(project_id)
                    .map(|r| {
                        r.outdated
                            .iter()
                            .map(|d| UpdatePkgSpec {
                                name: d.name.clone(),
                                target: Some(d.latest.clone()),
                                dev: Some(d.dep_type.as_deref() == Some("devDependencies")),
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                opts.packages.clone()
            };
            if items.is_empty() {
                return HealthActionResult::fail("No outdated packages to update.");
            }
            let mut prod_specs = Vec::new();
            let mut dev_specs = Vec::new();
            for item in &items {
                let name = item.name.trim();
                if !is_safe_pkg_name(name) {
                    return HealthActionResult::fail(format!("Invalid package name: {name}"));
                }
                let target = item.target.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "?");
                let spec = match target {
                    Some(t) if is_safe_target(t) => format!("{name}@{t}"),
                    Some(t) => return HealthActionResult::fail(format!("Invalid target version: {t}")),
                    None => format!("{name}@latest"),
                };
                if is_dev_pkg(name, item.dev) {
                    dev_specs.push(spec);
                } else {
                    prod_specs.push(spec);
                }
            }
            if !prod_specs.is_empty() {
                commands.push(render_command(&update_packages_command(pm, &prod_specs, false, true, yarn)));
            }
            if !dev_specs.is_empty() {
                commands.push(render_command(&update_packages_command(pm, &dev_specs, true, true, yarn)));
            }
        }
        other => return HealthActionResult::fail(format!("Unknown update mode: {other}")),
    }

    let summary_cmd = commands.join(" && ");
    emit_action_state(project_id, true, "update", None, None);
    for cmd in &commands {
        if let Err(err) = run_streaming_action(&project, cmd, true).await {
            emit_action_log(project_id, LogStream::Err, &err);
            emit_action_state(project_id, false, "update", Some(false), Some(err.clone()));
            activity(ActivityLevel::Err, "Dependency update failed", &format!("{} — {err}", project.name));
            return HealthActionResult::fail(err);
        }
    }

    emit_action_log(project_id, LogStream::Sys, "Dependencies updated. Re-scanning project health...");
    emit_action_state(project_id, false, "update", Some(true), None);
    activity(ActivityLevel::Ok, "Dependencies updated", &project.name);
    queue_scan(project_id);
    HealthActionResult::success(summary_cmd)
}

pub async fn audit_fix(project_id: &str, force: bool) -> HealthActionResult {
    if license::is_guest() {
        return HealthActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(project) = store::project(project_id) else {
        return HealthActionResult::fail("Project not found");
    };
    let Some(_guard) = try_lock_action(project_id) else {
        return HealthActionResult::fail("Another health action is already running for this project.");
    };

    let pm = resolve_package_manager(Path::new(&project.path));
    let Some(spec) = audit_fix_command(pm, force) else {
        return HealthActionResult::fail(format!(
            "{} does not support automated audit fix. Update vulnerable packages directly instead.",
            pm.as_str()
        ));
    };
    let cmd = render_command(&spec);
    emit_action_state(project_id, true, "audit-fix", None, None);
    match run_streaming_action(&project, &cmd, true).await {
        Ok(()) => {
            emit_action_log(project_id, LogStream::Sys, "Security audit fix complete. Re-scanning project health...");
            emit_action_state(project_id, false, "audit-fix", Some(true), None);
            activity(ActivityLevel::Ok, "Audit fix complete", &project.name);
            queue_scan(project_id);
            HealthActionResult::success(cmd)
        }
        Err(err) => {
            emit_action_log(project_id, LogStream::Err, &err);
            emit_action_state(project_id, false, "audit-fix", Some(false), Some(err.clone()));
            activity(ActivityLevel::Err, "Audit fix failed", &format!("{} — {err}", project.name));
            HealthActionResult::fail(err)
        }
    }
}

pub async fn install_node_version(project_id: &str, version: &str, manager_hint: Option<&str>) -> HealthActionResult {
    if license::is_guest() {
        return HealthActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(project) = store::project(project_id) else {
        return HealthActionResult::fail("Project not found");
    };
    let Some(_guard) = try_lock_action(project_id) else {
        return HealthActionResult::fail("Another health action is already running for this project.");
    };

    let node_env = detect_node_environment_fresh().await;
    let chosen_mgr = manager_hint
        .and_then(NodeManager::parse)
        .filter(|m| *m != NodeManager::System && node_env.managers.has(*m))
        .or_else(|| {
            [NodeManager::Fnm, NodeManager::Nvm, NodeManager::Volta]
                .into_iter()
                .find(|m| node_env.managers.has(*m))
        });

    let Some(mgr) = chosen_mgr else {
        return HealthActionResult::fail("No Node version manager (fnm, nvm, or volta) is installed on this machine.");
    };
    let Some((exe, args)) = node_install_command(mgr, version) else {
        return HealthActionResult::fail(format!("Invalid Node version: {version}"));
    };
    let cmd = render_command(&PackageManagerCommand { executable: exe, args });

    emit_action_state(project_id, true, "install-node", None, None);
    match run_streaming_action(&project, &cmd, false).await {
        Ok(()) => {
            invalidate_node_env_cache();
            emit_action_log(project_id, LogStream::Sys, &format!("Installed Node {version} via {}.", mgr.as_str()));
            emit_action_state(project_id, false, "install-node", Some(true), None);
            activity(ActivityLevel::Ok, "Node installed", &format!("Node {version} ({})", mgr.as_str()));
            queue_scan(project_id);
            HealthActionResult::success(cmd)
        }
        Err(err) => {
            emit_action_log(project_id, LogStream::Err, &err);
            emit_action_state(project_id, false, "install-node", Some(false), Some(err.clone()));
            activity(ActivityLevel::Err, "Node install failed", &err);
            HealthActionResult::fail(err)
        }
    }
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
    handle("health:updatePackages", |a: Args| async move {
        let id = a.opt_str(0).unwrap_or_default();
        let opts: UpdatePackagesOpts = a.opt(1).unwrap_or_default();
        Ok(update_packages(&id, opts).await)
    });
    handle("health:auditFix", |a: Args| async move {
        let id = a.opt_str(0).unwrap_or_default();
        let force = a.raw(1).get("force").and_then(Value::as_bool).unwrap_or(false);
        Ok(audit_fix(&id, force).await)
    });
    handle("health:installNode", |a: Args| async move {
        let id = a.opt_str(0).unwrap_or_default();
        let version = a.opt_str(1).unwrap_or_default();
        let manager = a.opt_str(2);
        Ok(install_node_version(&id, &version, manager.as_deref()).await)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dep(name: &str, current: Option<&str>, wanted: &str, latest: &str) -> OutdatedDep {
        OutdatedDep {
            name: name.into(),
            current: current.map(String::from),
            wanted: wanted.into(),
            latest: latest.into(),
            dep_type: None,
            update_type: None,
        }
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
            engines: EnginesCheck {
                required: None,
                source: None,
                installed: "20.1.0".into(),
                satisfied: None,
                available_versions: vec![],
                resolved_version: None,
                manager_available: None,
            },
            checks: None,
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

    #[test]
    fn update_classification_and_safety() {
        assert_eq!(classify_update(Some("18.2.0"), "19.0.0").as_deref(), Some("major"));
        assert_eq!(classify_update(Some("18.2.0"), "18.3.0").as_deref(), Some("minor"));
        assert_eq!(classify_update(Some("18.2.0"), "18.2.5").as_deref(), Some("patch"));
        assert_eq!(classify_update(Some("18.2.0"), "18.2.0"), None);
        assert!(is_safe_pkg_name("react"));
        assert!(is_safe_pkg_name("@payloadcms/next"));
        assert!(is_safe_pkg_name("next-auth_2.0"));
        assert!(!is_safe_pkg_name("react; rm -rf /"));
        assert!(!is_safe_pkg_name(""));
        assert!(is_safe_target("19.1.0"));
        assert!(is_safe_target("latest"));
        assert!(!is_safe_target("1.0.0 && whoami"));
    }
}
