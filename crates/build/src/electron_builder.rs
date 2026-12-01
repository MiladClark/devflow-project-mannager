//! electron-builder packaging (port of `electron/lib/buildElectronBuilder.ts`).
//!
//! The Electron build ran DevFlow's own bundled electron-builder in a child
//! Node process (`ELECTRON_RUN_AS_NODE`). The Tauri app ships neither Electron
//! nor electron-builder, so the same worker script now runs under the system
//! `node` and loads electron-builder from the *project* (`node_modules`,
//! walking up for hoisted monorepos). Projects that don't have it installed
//! fall back to `npx --yes --package=electron-builder@26` (the major version
//! the Electron build bundled), whose `.bin` folder the worker finds on PATH.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::types::{truthy, BuildConfig, BuildTargetId};

/// Major version the Electron build bundled (`electron-builder@^26`).
pub const FALLBACK_BUILDER_SPEC: &str = "electron-builder@26";

/// Runs `build({ projectDir, config })` and reports the produced files.
pub const WORKER_SOURCE: &str = r#"
const fs = require('fs')
const path = require('path')
const [, , builderSpec, configPath] = process.argv

function resolveBuilder(spec, projectDir) {
  if (spec !== 'electron-builder') return spec
  try {
    return require.resolve('electron-builder', { paths: [projectDir] })
  } catch {
    /* not installed in the project — look for an npx-provided copy */
  }
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!/node_modules[\\/]\.bin[\\/]?$/i.test(dir)) continue
    const candidate = path.join(dir, '..', 'electron-builder')
    if (fs.existsSync(path.join(candidate, 'package.json'))) return candidate
  }
  throw new Error('electron-builder could not be found. Add it to the project: npm install --save-dev electron-builder')
}

try {
  const raw = JSON.parse(fs.readFileSync(configPath, 'utf-8'))
  const { build } = require(resolveBuilder(builderSpec, raw.projectDir))
  build({ projectDir: raw.projectDir, config: raw.config })
    .then((files) => {
      console.log('[electron-builder] produced: ' + JSON.stringify(files))
      process.exit(0)
    })
    .catch((err) => {
      console.error('[electron-builder] failed: ' + (err && err.stack ? err.stack : String(err)))
      process.exit(1)
    })
} catch (err) {
  console.error('[electron-builder] fatal: ' + (err && err.stack ? err.stack : String(err)))
  process.exit(1)
}
"#;

/// `windowsTargetName(id)`.
pub fn windows_target_name(id: BuildTargetId) -> Option<&'static str> {
    match id {
        BuildTargetId::WinPortable => Some("portable"),
        BuildTargetId::WinNsis => Some("nsis"),
        BuildTargetId::WinZip => Some("zip"),
        _ => None,
    }
}

/// The Windows electron-builder targets selected in the config.
pub fn windows_targets(config: &BuildConfig) -> Vec<&'static str> {
    config.targets.iter().filter_map(|t| windows_target_name(*t)).collect()
}

/// The `config` object passed to `build({ projectDir, config })` — same keys
/// and order as the TS object literal.
pub fn render_builder_config(config: &BuildConfig, output_dir: &str) -> Value {
    let mut c = Map::new();
    c.insert("productName".into(), json!(config.app_name));
    if let Some(app_id) = truthy(&config.app_id) {
        c.insert("appId".into(), json!(app_id));
    }
    c.insert("directories".into(), json!({ "output": output_dir }));
    c.insert("npmRebuild".into(), json!(false));
    c.insert("publish".into(), Value::Null);
    c.insert("compression".into(), json!("maximum"));
    let mut win = Map::new();
    win.insert("target".into(), json!(windows_targets(config)));
    if let Some(icon) = truthy(&config.icon_path) {
        win.insert("icon".into(), json!(icon));
    }
    c.insert("win".into(), Value::Object(win));
    if !config.excluded_paths.is_empty() {
        let mut files = vec!["**/*".to_string()];
        for p in &config.excluded_paths {
            files.push(format!("!{p}"));
            files.push(format!("!{p}/**"));
        }
        c.insert("files".into(), json!(files));
    }
    Value::Object(c)
}

/// The job file the worker reads: `{ projectDir, config }`.
pub fn render_job(project_dir: &str, config: Value) -> Value {
    json!({ "projectDir": project_dir, "config": config })
}

/// Project-local electron-builder package folder (Node resolution: walk up
/// from the project looking in each `node_modules`).
pub fn find_project_builder(project_dir: &Path) -> Option<PathBuf> {
    let mut dir = Some(project_dir);
    while let Some(d) = dir {
        let candidate = d.join("node_modules").join("electron-builder");
        if candidate.join("package.json").is_file() {
            return Some(candidate);
        }
        dir = d.parent();
    }
    None
}

/// Temp files for one worker run.
pub struct WorkerFiles {
    pub worker_path: PathBuf,
    pub config_path: PathBuf,
}

impl WorkerFiles {
    /// Writes `devflow-eb-worker-<runId>.cjs` and `devflow-eb-config-<runId>.json`
    /// into the temp folder.
    pub fn write(job: &Value) -> std::io::Result<Self> {
        let tmp = std::env::temp_dir();
        let run_id = format!("{}-{}", devflow_core::now_ms(), random_base36(6));
        let worker_path = tmp.join(format!("devflow-eb-worker-{run_id}.cjs"));
        let config_path = tmp.join(format!("devflow-eb-config-{run_id}.json"));
        std::fs::write(&worker_path, WORKER_SOURCE)?;
        std::fs::write(&config_path, serde_json::to_string(job).map_err(std::io::Error::other)?)?;
        Ok(Self { worker_path, config_path })
    }

    /// Best-effort temp cleanup.
    pub fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.worker_path);
        let _ = std::fs::remove_file(&self.config_path);
    }
}

/// `Math.random().toString(36).slice(2, 2 + n)` stand-in.
fn random_base36(n: usize) -> String {
    let id = devflow_core::new_id().replace('-', "");
    let mut v = u128::from_str_radix(&id, 16).unwrap_or(0);
    let mut out = String::new();
    for _ in 0..n {
        let d = (v % 36) as u32;
        v /= 36;
        out.push(std::char::from_digit(d, 36).unwrap_or('0'));
    }
    out
}

/// The cmd.exe line that runs the worker: project-local electron-builder via
/// `node`, else through `npx` with the fallback package.
pub fn worker_command_line(files: &WorkerFiles, project_builder: Option<&Path>) -> String {
    let q = |p: &Path| devflow_core::proc::quote_cmd_arg(&p.to_string_lossy());
    match project_builder {
        Some(builder) => format!("node {} {} {}", q(&files.worker_path), q(builder), q(&files.config_path)),
        None => format!(
            "npx --yes --package={FALLBACK_BUILDER_SPEC} -- node {} electron-builder {}",
            q(&files.worker_path),
            q(&files.config_path)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use BuildTargetId::*;

    fn config() -> BuildConfig {
        BuildConfig {
            project_path: "D:\\apps\\demo".into(),
            app_name: "Demo App".into(),
            is_electron: true,
            targets: vec![WinPortable, StaticBuild, WinNsis, WinZip],
            ..Default::default()
        }
    }

    #[test]
    fn target_names() {
        assert_eq!(windows_targets(&config()), vec!["portable", "nsis", "zip"]);
        assert_eq!(windows_target_name(ZipArchive), None);
    }

    #[test]
    fn minimal_config_rendering() {
        let mut c = config();
        c.app_id = Some(String::new());
        c.icon_path = Some(String::new());
        let v = render_builder_config(&c, "D:\\out");
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"productName":"Demo App","directories":{"output":"D:\\out"},"npmRebuild":false,"publish":null,"compression":"maximum","win":{"target":["portable","nsis","zip"]}}"#
        );
    }

    #[test]
    fn full_config_rendering() {
        let mut c = config();
        c.app_id = Some("com.devflow.demo".into());
        c.icon_path = Some("D:\\apps\\demo\\build\\icon.ico".into());
        c.targets = vec![WinNsis];
        c.excluded_paths = vec!["node_modules".into(), "src\\a.test.ts".into()];
        let v = render_builder_config(&c, "D:\\out");
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"productName":"Demo App","appId":"com.devflow.demo","directories":{"output":"D:\\out"},"npmRebuild":false,"publish":null,"compression":"maximum","win":{"target":["nsis"],"icon":"D:\\apps\\demo\\build\\icon.ico"},"files":["**/*","!node_modules","!node_modules/**","!src\\a.test.ts","!src\\a.test.ts/**"]}"#
        );
        let job = render_job(&c.project_path, v);
        assert_eq!(job["projectDir"], "D:\\apps\\demo");
        assert_eq!(job["config"]["win"]["target"][0], "nsis");
    }

    #[test]
    fn finds_project_and_hoisted_builder() {
        let t = TempDir::new("eb-resolve");
        let app = t.mkdir("packages/app");
        assert_eq!(find_project_builder(&app), None);
        t.write("node_modules/electron-builder/package.json", "{}");
        assert_eq!(find_project_builder(&app), Some(t.path().join("node_modules").join("electron-builder")));
        t.write("packages/app/node_modules/electron-builder/package.json", "{}");
        assert_eq!(find_project_builder(&app), Some(app.join("node_modules").join("electron-builder")));
    }

    #[test]
    fn worker_files_and_command_lines() {
        let job = render_job("D:\\x", json!({}));
        let files = WorkerFiles::write(&job).unwrap();
        let name = files.worker_path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("devflow-eb-worker-") && name.ends_with(".cjs"));
        assert_eq!(std::fs::read_to_string(&files.worker_path).unwrap(), WORKER_SOURCE);
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&files.config_path).unwrap()).unwrap();
        assert_eq!(written, job);

        let local = worker_command_line(&files, Some(Path::new("D:\\my proj\\node_modules\\electron-builder")));
        assert!(local.starts_with("node "));
        assert!(local.contains("\"D:\\my proj\\node_modules\\electron-builder\""));
        let fallback = worker_command_line(&files, None);
        assert!(fallback.starts_with("npx --yes --package=electron-builder@26 -- node "));
        assert!(fallback.contains(" electron-builder "));

        files.cleanup();
        assert!(!files.worker_path.exists() && !files.config_path.exists());
        assert_eq!(random_base36(6).len(), 6);
    }
}
