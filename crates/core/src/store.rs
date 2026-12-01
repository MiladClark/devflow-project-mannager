//! Port of electron/lib/store.ts.
//!
//! Same file (`<data_dir>/devflow-store.json`) and JSON shape as the Electron
//! build, so existing installs keep their projects/settings. All access goes
//! through these functions; the in-memory copy is guarded by a mutex and every
//! mutation is written to disk immediately (atomic temp-file + rename).
//!
//! Entities owned by a single crate (connections, health summaries, build
//! configs) are stored as raw JSON values; the owning crate (de)serializes them
//! into its own structs.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::types::{ActivityEvent, ActivityLevel, AppSettings, Project};

const MAX_RECENT_BUILD_PATHS: usize = 10;
const MAX_ACTIVITY: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreData {
    #[serde(default)]
    projects: Vec<Project>,
    #[serde(default)]
    activity: Vec<ActivityEvent>,
    #[serde(default)]
    connections: Vec<Value>,
    #[serde(default)]
    settings: AppSettings,
    #[serde(default)]
    health_summaries: Map<String, Value>,
    #[serde(default)]
    build_configs: Map<String, Value>,
    #[serde(default)]
    recent_build_paths: Vec<String>,
    #[serde(default)]
    last_build_at: HashMap<String, u64>,
    /// Keys owned by other crates / future versions (round-tripped untouched).
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Default for StoreData {
    fn default() -> Self {
        Self {
            projects: vec![],
            activity: vec![],
            connections: vec![],
            settings: AppSettings::default(),
            health_summaries: Map::new(),
            build_configs: Map::new(),
            recent_build_paths: vec![],
            last_build_at: HashMap::new(),
            extra: Map::new(),
        }
    }
}

fn cell() -> &'static Mutex<Option<StoreData>> {
    static DATA: OnceLock<Mutex<Option<StoreData>>> = OnceLock::new();
    DATA.get_or_init(|| Mutex::new(None))
}

pub fn file_path() -> PathBuf {
    crate::host::host().data_dir().join("devflow-store.json")
}

fn load_from_disk() -> StoreData {
    let path = file_path();
    let Ok(raw) = fs::read_to_string(&path) else { return StoreData::default() };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        log::warn!("store: {} is not valid JSON — starting fresh", path.display());
        return StoreData::default();
    };
    // deep-merge settings so newly introduced keys keep their defaults
    let mut settings_value = serde_json::to_value(AppSettings::default()).unwrap_or(Value::Null);
    let had_onboarding_key = parsed
        .get("settings")
        .and_then(|s| s.as_object())
        .map(|o| o.contains_key("onboardingComplete"));
    if let (Some(base), Some(loaded)) =
        (settings_value.as_object_mut(), parsed.get("settings").and_then(|s| s.as_object()))
    {
        for (k, v) in loaded {
            base.insert(k.clone(), v.clone());
        }
    }
    let mut merged = parsed.clone();
    if let Some(o) = merged.as_object_mut() {
        o.insert("settings".into(), settings_value);
    }
    let mut data: StoreData = match serde_json::from_value(merged) {
        Ok(d) => d,
        Err(e) => {
            log::warn!("store: could not parse {}: {e} — starting fresh", path.display());
            return StoreData::default();
        }
    };
    // Existing installs predating the wizard should not be forced through onboarding
    if had_onboarding_key == Some(false) {
        data.settings.onboarding_complete = true;
    }

    let projects = std::mem::take(&mut data.projects);
    let (healed, changed) = crate::path_heal::heal_projects(projects);
    data.projects = healed;
    if !changed.is_empty() {
        for msg in &changed {
            data.activity.insert(
                0,
                ActivityEvent {
                    id: crate::new_id(),
                    ts: crate::now_ms(),
                    level: ActivityLevel::Info,
                    title: "Project Path Updated".into(),
                    message: msg.clone(),
                },
            );
        }
        data.activity.truncate(MAX_ACTIVITY);
        write_to_disk(&data);
    }
    data
}

fn write_to_disk(data: &StoreData) {
    let path = file_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let Ok(json) = serde_json::to_string_pretty(data) else { return };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, json.as_bytes()).is_ok() {
        if fs::rename(&tmp, &path).is_err() {
            // rename can fail if the target is locked by an AV scanner — fall back
            let _ = fs::write(&path, json.as_bytes());
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// Run `f` with read access to the loaded store.
fn read<R>(f: impl FnOnce(&StoreData) -> R) -> R {
    let mut g = cell().lock();
    if g.is_none() {
        *g = Some(load_from_disk());
    }
    f(g.as_ref().unwrap())
}

/// Run `f` with write access, then persist.
fn write<R>(f: impl FnOnce(&mut StoreData) -> R) -> R {
    let mut g = cell().lock();
    if g.is_none() {
        *g = Some(load_from_disk());
    }
    let data = g.as_mut().unwrap();
    let r = f(data);
    write_to_disk(data);
    r
}

/// Force the store to load now (call once at startup so path healing and the
/// Electron-era file migration happen before the window shows).
pub fn init() {
    read(|_| ());
}

// ---------------------------------------------------------------- projects

pub fn projects() -> Vec<Project> {
    read(|d| d.projects.clone())
}

pub fn project(id: &str) -> Option<Project> {
    read(|d| d.projects.iter().find(|p| p.id == id).cloned())
}

pub fn add_project(p: Project) {
    write(|d| d.projects.push(p));
}

/// Shallow-merge a JSON patch (camelCase keys) into a project, like
/// `Object.assign(project, patch)`. Returns the updated project.
pub fn update_project(id: &str, patch: &Map<String, Value>) -> Option<Project> {
    write(|d| {
        let p = d.projects.iter_mut().find(|p| p.id == id)?;
        let mut v = serde_json::to_value(&*p).ok()?;
        let obj = v.as_object_mut()?;
        for (k, val) in patch {
            if val.is_null() {
                obj.remove(k);
            } else {
                obj.insert(k.clone(), val.clone());
            }
        }
        let updated: Project = serde_json::from_value(v).ok()?;
        *p = updated.clone();
        Some(updated)
    })
}

/// Typed in-place mutation of a project.
pub fn mutate_project<R>(id: &str, f: impl FnOnce(&mut Project) -> R) -> Option<R> {
    write(|d| d.projects.iter_mut().find(|p| p.id == id).map(f))
}

pub fn remove_project(id: &str) {
    write(|d| d.projects.retain(|p| p.id != id));
}

// ---------------------------------------------------------------- activity

pub fn activity() -> Vec<ActivityEvent> {
    read(|d| d.activity.clone())
}

/// Prefer [`crate::events::activity`], which also broadcasts the event.
pub fn add_activity(level: ActivityLevel, title: &str, message: &str) -> ActivityEvent {
    let ev = ActivityEvent {
        id: crate::new_id(),
        ts: crate::now_ms(),
        level,
        title: title.to_string(),
        message: message.to_string(),
    };
    let out = ev.clone();
    write(|d| {
        d.activity.insert(0, ev);
        d.activity.truncate(MAX_ACTIVITY);
    });
    out
}

// ---------------------------------------------------------------- connections (raw JSON, owned by devflow-projects)

pub fn connections() -> Vec<Value> {
    read(|d| d.connections.clone())
}

pub fn save_connection(conn: Value) {
    let id = conn.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    write(|d| {
        if let Some(slot) = d.connections.iter_mut().find(|c| c.get("id").and_then(|v| v.as_str()) == Some(&id)) {
            *slot = conn;
        } else {
            d.connections.push(conn);
        }
    });
}

pub fn remove_connection(id: &str) {
    write(|d| d.connections.retain(|c| c.get("id").and_then(|v| v.as_str()) != Some(id)));
}

// ---------------------------------------------------------------- health summaries (raw JSON)

pub fn health_summaries() -> Map<String, Value> {
    read(|d| d.health_summaries.clone())
}

pub fn set_health_summary(project_id: &str, summary: Value) {
    write(|d| {
        d.health_summaries.insert(project_id.to_string(), summary);
    });
}

// ---------------------------------------------------------------- settings

pub fn settings() -> AppSettings {
    read(|d| d.settings.clone())
}

/// Shallow-merge a JSON patch into the settings (`{ ...settings, ...patch }`).
/// Invalid patches (wrong types) are rejected and the current settings returned.
pub fn update_settings(patch: &Map<String, Value>) -> AppSettings {
    write(|d| {
        let Ok(mut v) = serde_json::to_value(&d.settings) else { return d.settings.clone() };
        if let Some(obj) = v.as_object_mut() {
            for (k, val) in patch {
                obj.insert(k.clone(), val.clone());
            }
        }
        if let Ok(next) = serde_json::from_value::<AppSettings>(v) {
            d.settings = next;
        }
        d.settings.clone()
    })
}

// ---------------------------------------------------------------- build configs (raw JSON, owned by devflow-build)

pub fn build_config(project_path: &str) -> Option<Value> {
    read(|d| d.build_configs.get(project_path).cloned())
}

pub fn save_build_config(project_path: &str, config: Value) {
    write(|d| {
        d.build_configs.insert(project_path.to_string(), config);
    });
}

pub fn reset_build_config(project_path: &str) {
    write(|d| {
        d.build_configs.remove(project_path);
    });
}

pub fn recent_build_paths() -> Vec<String> {
    read(|d| d.recent_build_paths.clone())
}

pub fn add_recent_build_path(project_path: &str) {
    write(|d| {
        d.recent_build_paths.retain(|p| p != project_path);
        d.recent_build_paths.insert(0, project_path.to_string());
        d.recent_build_paths.truncate(MAX_RECENT_BUILD_PATHS);
    });
}

pub fn last_build_at(project_path: &str) -> Option<u64> {
    read(|d| d.last_build_at.get(project_path).copied())
}

pub fn set_last_build_at(project_path: &str, ts: u64) {
    write(|d| {
        d.last_build_at.insert(project_path.to_string(), ts);
    });
}

// ---------------------------------------------------------------- extension keys

/// Read a top-level key owned by some crate (e.g. `"network"`). Stored next to
/// the Electron-era keys and round-tripped untouched by everything else.
pub fn ext_get(key: &str) -> Option<Value> {
    read(|d| d.extra.get(key).cloned())
}

pub fn ext_set(key: &str, value: Value) {
    write(|d| {
        d.extra.insert(key.to_string(), value);
    });
}

// ---------------------------------------------------------------- whole-store (backup)

/// Entire store as JSON (used by backup export).
pub fn snapshot() -> Value {
    read(|d| serde_json::to_value(d).unwrap_or(Value::Null))
}

/// Replace the entire store from JSON (used by backup import). Returns false
/// if the value does not parse as a store.
pub fn replace_all(value: Value) -> bool {
    match serde_json::from_value::<StoreData>(value) {
        Ok(next) => {
            write(|d| *d = next);
            true
        }
        Err(_) => false,
    }
}
