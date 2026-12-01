//! Port of electron/lib/scanProjects.ts — find importable projects under a folder.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use devflow_core::types::Project;
use serde::Serialize;

use crate::detect::detect_project;

const SKIP_DIRS: [&str; 9] = ["node_modules", ".git", "dist", ".next", "out", "coverage", ".turbo", "build", ".cache"];

pub const DEFAULT_MAX_DEPTH: usize = 4;
pub const DEFAULT_MAX_RESULTS: usize = 100;

/// `ScanCandidate`
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScanCandidate {
    pub project: Project,
    pub already_imported: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScanOutcome {
    pub candidates: Vec<ScanCandidate>,
    pub skipped: Vec<String>,
}

/// `scanForProjects(root)` against the projects currently in the store.
pub fn scan_for_projects(root: &str) -> ScanOutcome {
    let imported: HashSet<String> = devflow_core::store::projects().iter().map(|p| p.path.to_lowercase()).collect();
    scan_with(root, &imported, DEFAULT_MAX_DEPTH, DEFAULT_MAX_RESULTS)
}

/// Pure scan: `imported` holds the lower-cased paths of already imported projects.
pub fn scan_with(root: &str, imported: &HashSet<String>, max_depth: usize, max_results: usize) -> ScanOutcome {
    let mut st = Walk { imported, max_depth, max_results, out: ScanOutcome::default(), seen: HashSet::new() };
    if Path::new(root).exists() {
        st.walk(PathBuf::from(root), 0);
    } else {
        st.out.skipped.push(root.to_string());
    }
    st.out
}

struct Walk<'a> {
    imported: &'a HashSet<String>,
    max_depth: usize,
    max_results: usize,
    out: ScanOutcome,
    seen: HashSet<String>,
}

impl Walk<'_> {
    fn walk(&mut self, dir: PathBuf, depth: usize) {
        if self.out.candidates.len() >= self.max_results || depth > self.max_depth {
            return;
        }
        let dir_str = dir.to_string_lossy().into_owned();
        let entries: Vec<std::fs::DirEntry> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd.flatten().collect(),
            Err(_) => {
                self.out.skipped.push(dir_str);
                return;
            }
        };

        if dir.join("package.json").exists() {
            let norm = dir_str.to_lowercase();
            if self.seen.insert(norm.clone()) {
                if let Ok(project) = detect_project(&dir_str) {
                    self.out
                        .candidates
                        .push(ScanCandidate { project, already_imported: self.imported.contains(&norm) });
                }
            }
            return;
        }

        for entry in entries {
            // Dirent.isDirectory(): symlinks/junctions are not followed
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            self.walk(dir.join(&name), depth + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::tests::TempDir;
    use std::fs;

    fn pkg(dir: &Path, name: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("package.json"), format!(r#"{{"name":"{name}","scripts":{{"dev":"vite"}}}}"#)).unwrap();
    }

    #[test]
    fn finds_projects_and_skips_ignored_dirs() {
        let t = TempDir::new("scan");
        let root = t.path();
        pkg(&root.join("a"), "a");
        pkg(&root.join("group").join("b"), "b");
        pkg(&root.join("a").join("nested"), "nested-inside-project"); // not visited: walk stops at a project
        pkg(&root.join("node_modules").join("x"), "x");
        pkg(&root.join(".hidden").join("y"), "y");
        pkg(&root.join("1").join("2").join("3").join("4").join("5").join("deep"), "deep"); // depth 6 > 4
        fs::create_dir_all(root.join("broken")).unwrap();
        fs::write(root.join("broken").join("package.json"), "nope").unwrap();

        let imported: HashSet<String> = [root.join("a").to_string_lossy().to_lowercase()].into_iter().collect();
        let out = scan_with(&t.str(), &imported, DEFAULT_MAX_DEPTH, DEFAULT_MAX_RESULTS);
        let mut names: Vec<(String, bool)> =
            out.candidates.iter().map(|c| (c.project.name.clone(), c.already_imported)).collect();
        names.sort();
        assert_eq!(names, vec![("a".to_string(), true), ("b".to_string(), false)]);
        assert!(out.skipped.is_empty());
    }

    #[test]
    fn max_results_and_missing_root() {
        let t = TempDir::new("scan-max");
        for i in 0..5 {
            pkg(&t.path().join(format!("p{i}")), &format!("p{i}"));
        }
        let out = scan_with(&t.str(), &HashSet::new(), 4, 2);
        assert_eq!(out.candidates.len(), 2);

        let missing = t.path().join("does-not-exist").to_string_lossy().into_owned();
        let out = scan_with(&missing, &HashSet::new(), 4, 100);
        assert_eq!(out.skipped, vec![missing]);
        assert!(out.candidates.is_empty());
    }

    #[test]
    fn root_itself_can_be_a_project() {
        let t = TempDir::new("scan-root");
        pkg(t.path(), "rooty");
        let out = scan_with(&t.str(), &HashSet::new(), 4, 100);
        assert_eq!(out.candidates.len(), 1);
        assert_eq!(out.candidates[0].project.path, t.str());
    }
}
