//! Port of electron/ipc/backup.ts — export/import a JSON backup of projects,
//! settings and connections (same file format: `formatVersion: 1`).

use devflow_core::host::{host, FileFilter};
use devflow_core::types::{ActivityLevel, Project};
use devflow_core::{activity, emit, handle_blocking, license, store, Args, Value};
use devflow_sys::framework::js_truthy;
use serde::Serialize;
use serde_json::{json, Map};

/// `BackupImportResult`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupImportResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub projects_added: u32,
    pub projects_skipped: u32,
    pub connections_added: u32,
    pub warnings: Vec<String>,
}

impl BackupImportResult {
    fn fail(error: &str) -> Self {
        Self {
            ok: false,
            error: Some(error.to_string()),
            projects_added: 0,
            projects_skipped: 0,
            connections_added: 0,
            warnings: vec![],
        }
    }
}

/// `new Date().toISOString().slice(0, 10)`
fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// `new Date().toISOString()`
fn iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Connections as exported: passwords blanked unless `include_passwords`.
pub fn export_connections(conns: Vec<Value>, include_passwords: bool) -> Vec<Value> {
    conns
        .into_iter()
        .map(|mut c| {
            if !include_passwords {
                if let Some(o) = c.as_object_mut() {
                    o.insert("password".into(), Value::String(String::new()));
                }
            }
            c
        })
        .collect()
}

/// The `BackupFile` written by `backup:export`.
pub fn export_payload(include_passwords: bool) -> Value {
    json!({
        "formatVersion": 1,
        "appVersion": host().app_version(),
        "exportedAt": iso_now(),
        "projects": store::projects(),
        "settings": store::settings(),
        "connections": export_connections(store::connections(), include_passwords),
    })
}

fn export_backup(opts: &Value) -> Value {
    let include = opts.get("includePasswords").is_some_and(js_truthy);
    let Some(file) = host().save_file(
        "Export DevFlow backup",
        &format!("devflow-backup-{}.json", today()),
        &[FileFilter::new("JSON", &["json"])],
    ) else {
        return json!({ "ok": false, "error": "cancelled" });
    };
    let payload = export_payload(include);
    let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
    match std::fs::write(&file, text) {
        Ok(()) => {
            let f = file.to_string_lossy().into_owned();
            activity(ActivityLevel::Ok, "Backup Exported", &f);
            json!({ "ok": true, "file": f })
        }
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

/// `validProject(p)`: id, name and path are strings.
fn valid_project(p: &Value) -> bool {
    ["id", "name", "path"].iter().all(|k| p.get(*k).is_some_and(Value::is_string))
}

/// Deserialize a backed-up project. Older/hand-edited entries may lack fields
/// the typed store requires (the TS store accepted anything), so fill those.
pub fn project_from_backup(p: &Value) -> Option<Project> {
    if let Ok(project) = serde_json::from_value::<Project>(p.clone()) {
        return Some(project);
    }
    let mut v = p.clone();
    let o = v.as_object_mut()?;
    if !o.get("framework").is_some_and(Value::is_string) {
        o.insert("framework".into(), json!("unknown"));
    }
    serde_json::from_value(v).ok()
}

/// Settings patch from a backup: everything, except `reservedPorts` when it is
/// not an array and `defaultProjectsDir` when it is not a string.
pub fn settings_patch(settings: &Value) -> Option<Map<String, Value>> {
    let o = settings.as_object()?;
    let mut patch = o.clone();
    if !o.get("reservedPorts").is_some_and(Value::is_array) {
        patch.remove("reservedPorts");
    }
    if !o.get("defaultProjectsDir").is_some_and(Value::is_string) {
        patch.remove("defaultProjectsDir");
    }
    Some(patch)
}

/// `importBackup` after the file has been picked and parsed.
pub fn import_backup_value(parsed: &Value, mode: &str) -> BackupImportResult {
    let projects = parsed.get("projects").and_then(Value::as_array);
    let connections = parsed.get("connections").and_then(Value::as_array);
    let format_ok = parsed.get("formatVersion").and_then(Value::as_f64) == Some(1.0);
    let (Some(projects), Some(connections), true) = (projects, connections, format_ok) else {
        return BackupImportResult::fail("This file is not a DevFlow backup (unsupported format).");
    };

    let limits = license::entitlements();
    if !limits.cloud_backup {
        return BackupImportResult::fail("Cloud backup import requires a Pro plan with cloud backup enabled.");
    }

    let mut warnings: Vec<String> = Vec::new();

    if mode == "replace" {
        for p in store::projects() {
            store::remove_project(&p.id);
        }
        for c in store::connections() {
            if let Some(id) = c.get("id").and_then(Value::as_str) {
                store::remove_connection(id);
            }
        }
    }

    let existing = store::projects();
    let mut existing_ids: std::collections::HashSet<String> = existing.iter().map(|p| p.id.clone()).collect();
    let mut existing_paths: std::collections::HashSet<String> =
        existing.iter().map(|p| p.path.to_lowercase()).collect();

    let mut projects_added = 0;
    let mut projects_skipped = 0;
    for p in projects {
        let parsed_project = if valid_project(p) { project_from_backup(p) } else { None };
        let Some(project) = parsed_project else {
            projects_skipped += 1;
            warnings.push("Skipped an invalid project entry.".into());
            continue;
        };
        if existing_ids.contains(&project.id) || existing_paths.contains(&project.path.to_lowercase()) {
            projects_skipped += 1;
            continue;
        }
        if store::projects().len() as u64 >= u64::from(limits.max_projects) {
            warnings.push(format!(
                "Free plan limit of {} projects reached — remaining projects were skipped.",
                limits.max_projects
            ));
            projects_skipped += 1;
            continue;
        }
        if !std::path::Path::new(&project.path).exists() {
            warnings.push(format!("Project folder missing on disk: {}", project.path));
        }
        existing_ids.insert(project.id.clone());
        existing_paths.insert(project.path.to_lowercase());
        store::add_project(project);
        projects_added += 1;
    }

    let existing_conn_ids: std::collections::HashSet<String> = store::connections()
        .iter()
        .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut connections_added = 0;
    for c in connections {
        let Some(id) = c.get("id").and_then(Value::as_str) else { continue };
        if existing_conn_ids.contains(id) {
            continue;
        }
        store::save_connection(c.clone());
        connections_added += 1;
    }

    if let Some(patch) = parsed.get("settings").and_then(settings_patch) {
        store::update_settings(&patch);
    }

    crate::projects::notify_changed();
    emit!("connections:changed", store::connections());
    activity(
        ActivityLevel::Ok,
        "Backup Imported",
        &format!("{projects_added} projects, {connections_added} connections"),
    );
    BackupImportResult { ok: true, error: None, projects_added, projects_skipped, connections_added, warnings }
}

fn import_backup(opts: &Value) -> BackupImportResult {
    let mode = opts.get("mode").and_then(Value::as_str).unwrap_or("merge").to_string();
    let Some(file) =
        host().pick_file("Import DevFlow backup", &[FileFilter::new("JSON", &["json"])], None)
    else {
        return BackupImportResult::fail("cancelled");
    };
    let parsed: Option<Value> = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok());
    match parsed {
        Some(v) => import_backup_value(&v, &mode),
        None => BackupImportResult::fail("The selected file is not valid JSON."),
    }
}

pub fn register() {
    // both open native dialogs → blocking pool
    handle_blocking("backup:export", |a: Args| Ok(export_backup(a.raw(0))));
    handle_blocking("backup:import", |a: Args| Ok(import_backup(a.raw(0))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_blanked_unless_requested() {
        let conns = vec![json!({ "id": "a", "password": "pw", "host": "h" }), json!({ "id": "b" })];
        let blank = export_connections(conns.clone(), false);
        assert_eq!(blank[0], json!({ "id": "a", "password": "", "host": "h" }));
        assert_eq!(blank[1], json!({ "id": "b", "password": "" }));
        // key order is preserved (password stays in place)
        assert_eq!(blank[0].as_object().unwrap().keys().collect::<Vec<_>>(), vec!["id", "password", "host"]);
        assert_eq!(export_connections(conns.clone(), true), conns);
    }

    #[test]
    fn project_entries() {
        assert!(valid_project(&json!({ "id": "1", "name": "n", "path": "p" })));
        assert!(!valid_project(&json!({ "id": 1, "name": "n", "path": "p" })));
        assert!(!valid_project(&json!(null)));
        let p = project_from_backup(&json!({ "id": "1", "name": "n", "path": "C:\\p" })).unwrap();
        assert_eq!(p.framework, "unknown");
        let full = project_from_backup(&json!({
            "id": "1", "name": "n", "path": "p", "framework": "vite", "defaultPort": 5173, "custom": true
        }))
        .unwrap();
        assert_eq!(full.framework, "vite");
        assert_eq!(full.extra.get("custom"), Some(&json!(true)));
    }

    #[test]
    fn settings_patch_filters_bad_types() {
        let p = settings_patch(&json!({ "reservedPorts": "x", "defaultProjectsDir": 5, "closeToTray": true })).unwrap();
        assert_eq!(Value::Object(p), json!({ "closeToTray": true }));
        let p = settings_patch(&json!({ "reservedPorts": [3000], "defaultProjectsDir": "D:\\dev" })).unwrap();
        assert_eq!(p.len(), 2);
        assert!(settings_patch(&json!([1, 2])).is_none());
    }
}
