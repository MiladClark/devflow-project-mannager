//! "Usually not shipped" files/folders scan (port of `electron/lib/buildExclusions.ts`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::types::BuildExclusionCandidate;

struct Known {
    name: &'static str,
    reason: &'static str,
    recommended: bool,
}

const KNOWN_DIRS: [Known; 10] = [
    Known { name: "node_modules", reason: "Installed dependencies — rebuilt from package.json, never shipped in an installer.", recommended: true },
    Known { name: ".git", reason: "Git history and metadata, not needed at runtime.", recommended: true },
    Known { name: ".github", reason: "CI workflow configuration, not needed at runtime.", recommended: true },
    Known { name: ".vscode", reason: "Editor configuration.", recommended: true },
    Known { name: ".idea", reason: "Editor configuration.", recommended: true },
    Known { name: "coverage", reason: "Test coverage reports.", recommended: true },
    Known { name: "logs", reason: "Local log files.", recommended: true },
    Known { name: "tests", reason: "Test source files, not needed in a production build.", recommended: true },
    Known { name: "__tests__", reason: "Test source files, not needed in a production build.", recommended: true },
    Known { name: "docs", reason: "Documentation, not needed at runtime.", recommended: false },
];

const KNOWN_FILES: [Known; 4] = [
    Known { name: ".env", reason: "Local secrets/environment values should not ship in a build.", recommended: true },
    Known { name: ".env.local", reason: "Local secrets/environment values should not ship in a build.", recommended: true },
    Known { name: ".env.development", reason: "Local secrets/environment values should not ship in a build.", recommended: true },
    Known { name: "README.md", reason: "Documentation, not needed at runtime.", recommended: false },
];

const STAT_CAP: u64 = 20_000;
const TIME_CAP: Duration = Duration::from_millis(3000);
const TEST_SKIP_DIRS: [&str; 7] = ["node_modules", ".git", "dist", "build", "out", "release", ".next"];

/// Shared stat/time budget for one walk.
struct Budget {
    calls: u64,
    start: Instant,
    stat_cap: u64,
    time_cap: Duration,
}

impl Budget {
    fn new() -> Self {
        Self { calls: 0, start: Instant::now(), stat_cap: STAT_CAP, time_cap: TIME_CAP }
    }
    fn exhausted(&self) -> bool {
        self.calls > self.stat_cap || self.start.elapsed() > self.time_cap
    }
}

/// One `readdirSync(dir, { withFileTypes: true })` entry. `is_dir`/`is_file`
/// do not follow symlinks/junctions (Dirent semantics).
struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    is_file: bool,
}

fn read_dir(dir: &Path) -> Option<Vec<Entry>> {
    let rd = fs::read_dir(dir).ok()?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let ft = e.file_type().ok();
        out.push(Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            path: e.path(),
            is_dir: ft.is_some_and(|t| t.is_dir()),
            is_file: ft.is_some_and(|t| t.is_file()),
        });
    }
    Some(out)
}

fn dir_size(dir: &Path, budget: &mut Budget) -> (u64, bool) {
    let mut bytes = 0u64;
    let mut capped = false;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if budget.exhausted() {
            capped = true;
            break;
        }
        let Some(entries) = read_dir(&current) else { continue };
        for entry in entries {
            budget.calls += 1;
            if entry.is_dir {
                stack.push(entry.path);
            } else if let Ok(md) = fs::metadata(&entry.path) {
                // statSync follows links; a removed/inaccessible file is skipped
                bytes += md.len();
            }
        }
    }
    (bytes, capped)
}

fn test_file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(test|spec)\.[a-z0-9]+$").expect("valid regex"))
}

fn find_test_files(dir: &Path, budget: &mut Budget, out: &mut Vec<PathBuf>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if budget.exhausted() {
            return;
        }
        let Some(entries) = read_dir(&current) else { continue };
        for entry in entries {
            budget.calls += 1;
            if entry.is_dir {
                if !TEST_SKIP_DIRS.contains(&entry.name.as_str()) {
                    stack.push(entry.path);
                }
                continue;
            }
            if test_file_re().is_match(&entry.name) {
                out.push(entry.path);
            }
        }
    }
}

/// `path.relative(dir, full)` for a path found by walking `dir`.
fn relative(dir: &Path, full: &Path) -> String {
    let rel = full.strip_prefix(dir).unwrap_or(full);
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.join(if cfg!(windows) { "\\" } else { "/" })
}

/// `scanExclusions(dir)` — known dirs (with approximate sizes), known files,
/// root `*.log` files, then `*.test.*` / `*.spec.*` source files.
pub fn scan_exclusions(dir: &str) -> Vec<BuildExclusionCandidate> {
    scan_with_caps(Path::new(dir), STAT_CAP, TIME_CAP)
}

fn scan_with_caps(dir: &Path, stat_cap: u64, time_cap: Duration) -> Vec<BuildExclusionCandidate> {
    let budget = || Budget { stat_cap, time_cap, ..Budget::new() };
    let mut out = Vec::new();
    let Some(root_entries) = read_dir(dir) else { return out };
    let has = |name: &str| root_entries.iter().any(|e| e.name == name);

    for known in &KNOWN_DIRS {
        if !has(known.name) {
            continue;
        }
        let full = dir.join(known.name);
        if !fs::metadata(&full).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let mut b = budget();
        let (bytes, capped) = dir_size(&full, &mut b);
        out.push(BuildExclusionCandidate {
            path: known.name.into(),
            reason: known.reason.into(),
            approx_bytes: bytes,
            approx_size: capped,
            is_dir: true,
            recommended: known.recommended,
        });
    }

    for known in &KNOWN_FILES {
        if !has(known.name) {
            continue;
        }
        let Ok(md) = fs::metadata(dir.join(known.name)) else { continue };
        if !md.is_file() {
            continue;
        }
        out.push(BuildExclusionCandidate {
            path: known.name.into(),
            reason: known.reason.into(),
            approx_bytes: md.len(),
            approx_size: false,
            is_dir: false,
            recommended: known.recommended,
        });
    }

    for entry in &root_entries {
        if entry.is_file && entry.name.ends_with(".log") {
            if let Ok(md) = fs::metadata(&entry.path) {
                out.push(BuildExclusionCandidate {
                    path: entry.name.clone(),
                    reason: "Local log file.".into(),
                    approx_bytes: md.len(),
                    approx_size: false,
                    is_dir: false,
                    recommended: true,
                });
            }
        }
    }

    let mut b = budget();
    let mut test_files = Vec::new();
    find_test_files(dir, &mut b, &mut test_files);
    for full in test_files {
        if let Ok(md) = fs::metadata(&full) {
            out.push(BuildExclusionCandidate {
                path: relative(dir, &full),
                reason: "Test source file, not needed in a production build.".into(),
                approx_bytes: md.len(),
                approx_size: false,
                is_dir: false,
                recommended: true,
            });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn sep() -> &'static str {
        if cfg!(windows) {
            "\\"
        } else {
            "/"
        }
    }

    #[test]
    fn missing_dir_is_empty() {
        let t = TempDir::new("excl-missing");
        assert!(scan_exclusions(&(t.path_str() + "/nope")).is_empty());
    }

    #[test]
    fn scans_known_entries_in_order() {
        let t = TempDir::new("excl-known");
        t.write("node_modules/a/index.js", "12345");
        t.write("node_modules/b.js", "123");
        t.write(".git/HEAD", "ref");
        t.write("docs/guide.md", "hello");
        t.write(".env", "SECRET=1");
        t.write("README.md", "# hi");
        t.write("npm-debug.log", "oops!");
        t.write("src/app.test.ts", "t");
        t.write("src/deep/Thing.SPEC.jsx", "tt");
        t.write("src/app.ts", "x");
        t.write("dist/skip.test.js", "skipped");
        t.write("node_modules/pkg/x.test.js", "skipped");
        // a *file* named like a known dir is ignored
        t.write("logs", "not a dir");

        let out = scan_exclusions(&t.path_str());
        let paths: Vec<&str> = out.iter().map(|c| c.path.as_str()).collect();
        let test1 = format!("src{}app.test.ts", sep());
        let test2 = format!("src{}deep{}Thing.SPEC.jsx", sep(), sep());
        assert_eq!(&paths[..6], &["node_modules", ".git", "docs", ".env", "README.md", "npm-debug.log"]);
        let mut tests: Vec<&str> = paths[6..].to_vec();
        tests.sort();
        let mut expected = vec![test1.as_str(), test2.as_str()];
        expected.sort();
        assert_eq!(tests, expected);

        let nm = &out[0];
        // a/index.js (5) + b.js (3) + pkg/x.test.js (7)
        assert_eq!(nm.approx_bytes, 15);
        assert!(!nm.approx_size);
        assert!(nm.is_dir && nm.recommended);
        assert_eq!(out[2].path, "docs");
        assert!(!out[2].recommended);
        assert_eq!(out[3].approx_bytes, 8);
        assert!(!out[3].is_dir);
        assert!(!out[4].recommended);
        assert_eq!(out[5].reason, "Local log file.");
        assert_eq!(out[5].approx_bytes, 5);
        assert!(out[6..].iter().all(|c| c.reason == "Test source file, not needed in a production build."));

        let v = serde_json::to_value(&out[0]).unwrap();
        assert_eq!(v["approxBytes"], 15);
        assert_eq!(v["approxSize"], false);
        assert_eq!(v["isDir"], true);
    }

    #[test]
    fn stat_cap_marks_size_approximate() {
        let t = TempDir::new("excl-cap");
        for i in 0..5 {
            t.write(&format!("coverage/d{i}/f.txt"), "abc");
        }
        let out = scan_with_caps(t.path(), 2, TIME_CAP);
        assert_eq!(out[0].path, "coverage");
        assert!(out[0].approx_size);
        assert!(out[0].approx_bytes < 15);
        let full = scan_exclusions(&t.path_str());
        assert!(!full[0].approx_size);
        assert_eq!(full[0].approx_bytes, 15);
    }
}
