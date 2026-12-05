//! Port of electron/ipc/projects.ts (everything except `ports:*`, which
//! devflow-sys registers): projects:*, activity:list, settings:get/update and
//! the crate-to-crate `internal:projects.importFromPath`.

use std::path::Path;

use devflow_core::host::host;
use devflow_core::types::{ActivityLevel, Project};
use devflow_core::{activity, emit, handle, handle_blocking, license, store, Args, Value};
use devflow_sys::pm_adapter::is_package_manager;
use serde::Serialize;
use serde_json::json;

use crate::{autostart, editor, scan};

pub const ERR_ALREADY_IMPORTED: &str = "This folder is already imported.";

/// Broadcast the full project list (`projects:changed`). The shell refreshes
/// the tray from this event.
pub fn notify_changed() {
    emit!("projects:changed", store::projects());
}

/// `{ ok, project?, error? }`
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ImportResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ImportResult {
    fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, project: None, error: Some(e.into()) }
    }
}

/// `importProjectFromPath(dir)` — no guest/limit checks (callers do those).
pub fn import_project_from_path(dir: &str) -> ImportResult {
    let lower = dir.to_lowercase();
    if store::projects().iter().any(|p| p.path.to_lowercase() == lower) {
        return ImportResult::fail(ERR_ALREADY_IMPORTED);
    }
    match crate::detect::detect_project(dir) {
        Err(e) => ImportResult::fail(e),
        Ok(project) => {
            store::add_project(project.clone());
            activity(ActivityLevel::Ok, "Project Imported", &project.name);
            notify_changed();
            ImportResult { ok: true, project: Some(project), error: None }
        }
    }
}

fn limit_error(max: u32) -> String {
    format!("Free plan is limited to {max} projects. Upgrade on the DevTune website to add more.")
}

/// `projects:update` — strip immutable keys, gate autoStart / localSlug.
fn update_project(id: &str, patch: &Value) -> Result<Option<Project>, String> {
    let Some(obj) = patch.as_object() else {
        // TS: destructuring a non-object patch threw
        return Err("Invalid project patch".into());
    };
    let mut safe = obj.clone();
    for k in ["id", "path", "createdAt"] {
        safe.remove(k);
    }
    // auto-start is a Pro feature: without it the flag is switched off, but the
    // rest of the patch is still saved (rejecting everything made every Settings
    // save fail silently for a project whose flag was set during a trial)
    if safe.get("autoStart") == Some(&Value::Bool(true)) && !license::entitlements().auto_start_projects {
        safe.insert("autoStart".into(), Value::Bool(false));
    }
    if let Some(slug) = safe.get("localSlug").and_then(Value::as_str) {
        if devflow_sys::slug::validate_local_slug(slug, Some(id)).is_some() {
            return Ok(None);
        }
    }
    let updated = store::update_project(id, &safe);
    notify_changed();
    Ok(updated)
}

/// `settings:update` — invalid patches return the current settings unchanged.
fn update_settings(patch: &Value) -> devflow_core::types::AppSettings {
    let Some(obj) = patch.as_object() else { return store::settings() };
    if let Some(pm) = obj.get("preferredPackageManager") {
        if !is_package_manager(pm) {
            return store::settings();
        }
    }
    let updated = store::update_settings(obj);
    autostart::apply_login_item_settings();
    updated
}

#[derive(Serialize)]
struct ImportManyResult {
    ok: bool,
    added: u32,
    errors: Vec<String>,
}

fn import_many(paths: &[String]) -> ImportManyResult {
    if license::is_guest() {
        return ImportManyResult { ok: false, added: 0, errors: vec![license::GUEST_ACTION_ERROR.to_string()] };
    }
    let limits = license::entitlements();
    let mut added = 0;
    let mut errors = Vec::new();
    for dir in paths {
        if store::projects().len() as u64 >= u64::from(limits.max_projects) {
            errors.push(format!("Project limit reached ({}).", limits.max_projects));
            break;
        }
        let res = import_project_from_path(dir);
        if res.ok {
            added += 1;
        } else if let Some(e) = res.error.filter(|e| e != ERR_ALREADY_IMPORTED) {
            errors.push(e);
        }
    }
    ImportManyResult { ok: added > 0, added, errors }
}

pub fn register() {
    handle("projects:list", |_a: Args| async move { Ok(store::projects()) });

    // native folder dialog → blocking pool
    handle_blocking("projects:import", |_a: Args| {
        if license::is_guest() {
            return Ok(ImportResult::fail(license::GUEST_ACTION_ERROR));
        }
        let limits = license::entitlements();
        if store::projects().len() as u64 >= u64::from(limits.max_projects) {
            return Ok(ImportResult::fail(limit_error(limits.max_projects)));
        }
        match host().pick_folder("Select a project folder", None) {
            None => Ok(ImportResult::fail("cancelled")),
            Some(dir) => Ok(import_project_from_path(&dir.to_string_lossy())),
        }
    });

    handle("projects:remove", |a: Args| async move {
        let id = a.str(0)?;
        let p = store::project(&id);
        store::remove_project(&id);
        if let Some(p) = p {
            activity(ActivityLevel::Info, "Project Removed", &p.name);
        }
        notify_changed();
        Ok(true)
    });

    handle("projects:update", |a: Args| async move {
        let id = a.str(0)?;
        update_project(&id, a.raw(1))
    });

    handle("projects:openInEditor", |a: Args| async move {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else {
            return Ok(json!({ "ok": false, "error": "Project not found" }));
        };
        let res = editor::open_in_editor(&p.path, a.opt_str(1).as_deref()).await?;
        serde_json::to_value(res).map_err(|e| e.to_string())
    });

    handle("projects:detectEditors", |_a: Args| async move { Ok(editor::detect_editors().await) });

    handle_blocking("projects:scan", |_a: Args| {
        let settings = store::settings();
        let default_dir = Path::new(&settings.default_projects_dir);
        let picked = host().pick_folder(
            "Scan folder for projects",
            (!settings.default_projects_dir.is_empty()).then_some(default_dir),
        );
        let Some(root) = picked else {
            return Ok(json!({ "ok": false, "cancelled": true, "candidates": [], "skipped": [] }));
        };
        let out = scan::scan_for_projects(&root.to_string_lossy());
        Ok(json!({ "ok": true, "candidates": out.candidates, "skipped": out.skipped }))
    });

    handle_blocking("projects:importMany", |a: Args| {
        let paths: Vec<String> = a.opt(0).unwrap_or_default();
        Ok(import_many(&paths))
    });

    handle_blocking("projects:openFolder", |a: Args| {
        let id = a.str(0)?;
        if let Some(p) = store::project(&id) {
            if let Err(e) = host().open_path(Path::new(&p.path)) {
                log::warn!("projects:openFolder: {e}");
            }
        }
        Ok(Value::Null)
    });

    handle_blocking("projects:openOutput", |a: Args| {
        let id = a.str(0)?;
        if let Some(p) = store::project(&id) {
            if let Err(e) = host().open_path(&Path::new(&p.path).join(&p.output_dir)) {
                log::warn!("projects:openOutput: {e}");
            }
        }
        Ok(Value::Null)
    });

    handle("activity:list", |_a: Args| async move { Ok(store::activity()) });
    handle("settings:get", |_a: Args| async move { Ok(store::settings()) });
    handle("settings:update", |a: Args| async move { Ok(update_settings(a.raw(0))) });

    // crate-to-crate (scaffolder): [dir] → { ok, project?, error? }
    handle_blocking("internal:projects.importFromPath", |a: Args| {
        let dir = a.str(0)?;
        Ok(import_project_from_path(&dir))
    });
}
