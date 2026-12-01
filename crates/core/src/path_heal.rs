//! Port of electron/lib/pathHeal.ts — re-locate projects whose folder moved.

use std::fs;
use std::path::{Path, PathBuf};

use crate::types::Project;

fn has_package_json(dir: &Path) -> bool {
    dir.join("package.json").exists()
}

/// `X:\top\rest` → (`X:\top`, `rest`)
fn split_drive_top(stored: &Path) -> Option<(PathBuf, PathBuf)> {
    let s = stored.to_string_lossy().replace('/', "\\");
    let b = s.as_bytes();
    if b.len() < 4 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return None;
    }
    let after = &s[3..];
    let idx = after.find('\\')?;
    let top = &after[..idx];
    let rest = &after[idx + 1..];
    if top.is_empty() || rest.is_empty() {
        return None;
    }
    Some((PathBuf::from(format!("{}\\{}", &s[..2], top)), PathBuf::from(rest)))
}

/// Try F:\DEV\foo → F:\DEV\dev-projects\foo when a project folder was moved.
fn try_dev_projects_insert(stored: &Path) -> Option<PathBuf> {
    let (top, rest) = split_drive_top(stored)?;
    let candidate = top.join("dev-projects").join(rest);
    has_package_json(&candidate).then_some(candidate)
}

fn read_package_name(dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("name")?.as_str().map(|s| s.to_string())
}

fn find_by_package_name(name: &str, roots: &[PathBuf], max_depth: usize) -> Option<PathBuf> {
    fn scan(dir: &Path, depth: usize, name: &str, max_depth: usize) -> Option<PathBuf> {
        if depth > max_depth || !dir.exists() {
            return None;
        }
        if has_package_json(dir) && read_package_name(dir).as_deref() == Some(name) {
            return Some(dir.to_path_buf());
        }
        if depth == max_depth {
            return None;
        }
        let entries = fs::read_dir(dir).ok()?;
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_dir() {
                continue;
            }
            let n = e.file_name().to_string_lossy().into_owned();
            if n == "node_modules" || n.starts_with('.') {
                continue;
            }
            if let Some(found) = scan(&e.path(), depth + 1, name, max_depth) {
                return Some(found);
            }
        }
        None
    }
    roots.iter().find_map(|r| scan(r, 0, name, max_depth))
}

fn search_roots(stored: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(parent) = stored.parent() {
        roots.push(parent.to_path_buf());
    }
    if let Some((top, _)) = split_drive_top(stored) {
        let dp = top.join("dev-projects");
        if !roots.contains(&dp) {
            roots.push(dp);
        }
    }
    roots.into_iter().filter(|r| r.exists()).collect()
}

pub fn heal_project_path(project: &Project) -> String {
    let stored = Path::new(&project.path);
    if stored.exists() && has_package_json(stored) {
        return project.path.clone();
    }
    if let Some(p) = try_dev_projects_insert(stored) {
        return p.to_string_lossy().into_owned();
    }
    if let Some(p) = find_by_package_name(&project.name, &search_roots(stored), 3) {
        return p.to_string_lossy().into_owned();
    }
    project.path.clone()
}

/// Returns the healed list plus human-readable change notes.
pub fn heal_projects(projects: Vec<Project>) -> (Vec<Project>, Vec<String>) {
    let mut changed = Vec::new();
    let healed = projects
        .into_iter()
        .map(|mut p| {
            let next = heal_project_path(&p);
            if next != p.path {
                changed.push(format!("{}: {} → {}", p.name, p.path, next));
                p.path = next;
            }
            p
        })
        .collect();
    (healed, changed)
}
