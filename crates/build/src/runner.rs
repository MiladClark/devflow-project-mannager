//! The build pipeline (port of `electron/lib/buildRunner.ts`): stage state,
//! streaming logs, cancellation, preflight.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use devflow_core::{emit, now_ms, proc};
use devflow_sys::framework::PackageJsonLike;
use devflow_sys::pkgmanager::{pm_install, pm_run};
use devflow_sys::{LogLine, LogStream};
use parking_lot::Mutex;
use regex::Regex;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::archive;
use crate::checksum::sha256_file;
use crate::electron_builder::{self, WorkerFiles, FALLBACK_BUILDER_SPEC};
use crate::manifest::{node_arch, write_manifest_files, ManifestInput};
use crate::nodepath;
use crate::types::{
    truthy, BuildConfig, BuildOutputFile, BuildPhase, BuildPreflightIssue, BuildPreflightResult, BuildRunState,
    BuildStageId, BuildStageState, BuildStageStatus, BuildTargetId,
};
use crate::version::{apply_naming_template, is_valid_version, NamingVars};

pub const STAGE_ORDER: [BuildStageId; 10] = [
    BuildStageId::Validating,
    BuildStageId::Cleaning,
    BuildStageId::Installing,
    BuildStageId::Checks,
    BuildStageId::Building,
    BuildStageId::Packaging,
    BuildStageId::Installer,
    BuildStageId::Compressing,
    BuildStageId::Manifest,
    BuildStageId::Finalizing,
];

pub fn stage_label(id: BuildStageId) -> &'static str {
    match id {
        BuildStageId::Validating => "Validating project",
        BuildStageId::Cleaning => "Cleaning previous artifacts",
        BuildStageId::Installing => "Installing dependencies",
        BuildStageId::Checks => "Running checks",
        BuildStageId::Building => "Building application",
        BuildStageId::Packaging => "Packaging application",
        BuildStageId::Installer => "Creating installer",
        BuildStageId::Compressing => "Compressing export files",
        BuildStageId::Manifest => "Writing build manifest",
        BuildStageId::Finalizing => "Finalizing output",
    }
}

const ARTIFACT_EXT: [&str; 3] = ["exe", "zip", "msi"];
const MAX_LOGS: usize = 5000;
/// After a child exits, how long to keep draining output from pipes that a
/// detached grandchild may still hold open (Node resolved on 'exit').
const DRAIN_GRACE: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------- run state

struct RunData {
    stages: Vec<BuildStageState>,
    phase: BuildPhase,
    error: Option<String>,
    logs: Vec<LogLine>,
    output_dir: Option<String>,
    files: Option<Vec<BuildOutputFile>>,
    manifest_path: Option<String>,
}

/// `RunnerState`.
pub struct Run {
    pub build_id: String,
    pub config: BuildConfig,
    /// The config exactly as the renderer sent it (persisted on success).
    pub raw_config: Value,
    cancel: AtomicBool,
    current_pid: Mutex<Option<u32>>,
    data: Mutex<RunData>,
}

fn runs() -> &'static Mutex<HashMap<String, Arc<Run>>> {
    static RUNS: OnceLock<Mutex<HashMap<String, Arc<Run>>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageOutcome {
    Ok,
    Skip,
    Warn,
}

type StageResult = Result<StageOutcome, String>;

fn err_msg(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Run {
    fn new(config: BuildConfig, raw_config: Value) -> Self {
        let stages = STAGE_ORDER
            .iter()
            .map(|&id| BuildStageState {
                id,
                label: stage_label(id).into(),
                status: BuildStageStatus::Pending,
                started_at: None,
                finished_at: None,
                command: None,
                duration_ms: None,
            })
            .collect();
        Self {
            build_id: devflow_core::new_id(),
            config,
            raw_config,
            cancel: AtomicBool::new(false),
            current_pid: Mutex::new(None),
            data: Mutex::new(RunData {
                stages,
                phase: BuildPhase::Running,
                error: None,
                logs: vec![],
                output_dir: None,
                files: None,
                manifest_path: None,
            }),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn public_state_locked(&self, d: &RunData) -> BuildRunState {
        BuildRunState {
            build_id: self.build_id.clone(),
            project_path: self.config.project_path.clone(),
            stages: d.stages.clone(),
            phase: d.phase,
            error: d.error.clone(),
            output_dir: d.output_dir.clone(),
            files: d.files.clone(),
            manifest_path: d.manifest_path.clone(),
        }
    }

    /// `toPublicState(state)`.
    pub fn public_state(&self) -> BuildRunState {
        let d = self.data.lock();
        self.public_state_locked(&d)
    }

    fn broadcast_state(&self) {
        emit!("build:state", self.public_state());
    }

    /// `log(state, text, stream)`.
    fn log(&self, text: impl Into<String>, stream: LogStream) {
        let line = LogLine { ts: now_ms(), stream, text: text.into() };
        {
            let mut d = self.data.lock();
            d.logs.push(line.clone());
            if d.logs.len() > MAX_LOGS {
                let excess = d.logs.len() - MAX_LOGS;
                d.logs.drain(..excess);
            }
        }
        emit!("build:log", self.build_id, line);
    }

    fn logs(&self) -> Vec<LogLine> {
        self.data.lock().logs.clone()
    }

    /// `setStage(state, id, patch)` — `command` is `Some(..)` when the patch
    /// carries a `command` key (even an undefined one).
    fn set_stage(&self, id: BuildStageId, status: BuildStageStatus, command: Option<Option<String>>) {
        let (stage, state) = {
            let mut d = self.data.lock();
            let Some(stage) = d.stages.iter_mut().find(|s| s.id == id) else { return };
            let now = now_ms();
            if status == BuildStageStatus::Running {
                stage.started_at = Some(now);
            }
            stage.status = status;
            if let Some(c) = command {
                stage.command = c;
            }
            if !matches!(status, BuildStageStatus::Running | BuildStageStatus::Pending) {
                if let Some(started) = stage.started_at {
                    stage.finished_at = Some(now);
                    stage.duration_ms = Some(now.saturating_sub(started));
                }
            }
            let stage = stage.clone();
            (stage, self.public_state_locked(&d))
        };
        emit!("build:stage", self.build_id, stage);
        emit!("build:state", state);
    }

    fn set_status(&self, id: BuildStageId, status: BuildStageStatus) {
        self.set_stage(id, status, None);
    }

    /// `finish(state, phase)`.
    fn finish(&self, phase: BuildPhase) {
        self.data.lock().phase = phase;
        self.broadcast_state();
    }

    fn set_error(&self, msg: String) {
        self.data.lock().error = Some(msg);
    }

    fn output_dir(&self) -> String {
        self.data.lock().output_dir.clone().unwrap_or_default()
    }

    /// Kill the running child (if any) and its descendants.
    fn kill_current(&self) {
        let pid = *self.current_pid.lock();
        if let Some(pid) = pid {
            proc::kill_tree(pid);
        }
    }
}

// ---------------------------------------------------------------- child processes

/// PATH for build commands: the refreshed user+machine PATH (+ global npm
/// shims), the same one the health check probes tools with, so a tool
/// installed after DevFlow started is found by the build as well.
fn spawn_path() -> String {
    devflow_sys::env::detect_path()
}

/// Read a pipe and log each chunk (`chunk.toString().trimEnd()`), keeping
/// incomplete UTF-8 sequences for the next chunk.
async fn pump<R: AsyncRead + Unpin>(run: Arc<Run>, mut reader: R, stream: LogStream) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        let valid_up_to = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => pending.len(),
        };
        if valid_up_to == 0 {
            continue;
        }
        let chunk: Vec<u8> = pending.drain(..valid_up_to).collect();
        run.log(proc::decode(&chunk).trim_end(), stream);
    }
    if !pending.is_empty() {
        run.log(proc::decode(&pending).trim_end(), stream);
    }
}

/// Spawn `line` through cmd.exe in `cwd`, stream its output into the run's
/// log, and resolve with the exit code (1 when it could not start / was killed).
async fn spawn_streaming(run: &Arc<Run>, line: &str, cwd: &Path) -> i32 {
    let path = tokio::task::spawn_blocking(spawn_path).await.unwrap_or_default();
    let mut cmd = proc::shell_command(line);
    cmd.current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .env("CI", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    if !path.is_empty() {
        cmd.env("PATH", path);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            run.log(e.to_string(), LogStream::Err);
            return 1;
        }
    };
    let pid = child.id();
    *run.current_pid.lock() = pid;
    if run.cancelled() {
        // cancel arrived between the check and the spawn
        if let Some(pid) = pid {
            let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
        }
    }
    let out = child.stdout.take().map(|s| tokio::spawn(pump(run.clone(), s, LogStream::Out)));
    let err = child.stderr.take().map(|s| tokio::spawn(pump(run.clone(), s, LogStream::Err)));
    let status = child.wait().await;
    for task in [out, err].into_iter().flatten() {
        let abort = task.abort_handle();
        if tokio::time::timeout(DRAIN_GRACE, task).await.is_err() {
            abort.abort();
        }
    }
    *run.current_pid.lock() = None;
    match status {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            run.log(e.to_string(), LogStream::Err);
            1
        }
    }
}

/// `spawnCmd(state, cmd, cwd)`.
async fn spawn_cmd(run: &Arc<Run>, cmd: &str, cwd: &str) -> i32 {
    if run.cancelled() {
        return 1;
    }
    run.log(format!("$ {cmd}"), LogStream::Sys);
    spawn_streaming(run, cmd, Path::new(cwd)).await
}

// ---------------------------------------------------------------- stages

/// `runStage(state, id, command, fn)`.
async fn run_stage<F, Fut>(run: &Arc<Run>, id: BuildStageId, command: Option<String>, f: F) -> bool
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = StageResult>,
{
    if run.cancelled() {
        run.set_status(id, BuildStageStatus::Skipped);
        return false;
    }
    run.set_stage(id, BuildStageStatus::Running, Some(command));
    match f().await {
        Ok(outcome) => {
            if run.cancelled() {
                run.set_status(id, BuildStageStatus::Skipped);
                return false;
            }
            let status = match outcome {
                StageOutcome::Skip => BuildStageStatus::Skipped,
                StageOutcome::Warn => BuildStageStatus::Warning,
                StageOutcome::Ok => BuildStageStatus::Complete,
            };
            run.set_status(id, status);
            true
        }
        Err(msg) => {
            run.log(msg.clone(), LogStream::Err);
            run.set_status(id, BuildStageStatus::Failed);
            run.set_error(msg);
            false
        }
    }
}

/// `{appName}-{version}-{platform}-{arch}` with this host's values.
fn export_name(config: &BuildConfig) -> String {
    apply_naming_template(
        &config.naming_template,
        &NamingVars { app_name: &config.app_name, version: &config.version, platform: host_platform_token(), arch: node_arch() },
    )
}

/// `hostPlatformToken()`.
pub fn host_platform_token() -> &'static str {
    match std::env::consts::OS {
        "macos" => "mac",
        "linux" => "linux",
        _ => "win",
    }
}

/// Run the electron-builder worker; resolves with its exit code.
async fn run_builder_worker(run: &Arc<Run>, job: &Value) -> Result<i32, String> {
    let job = job.clone();
    let files = tokio::task::spawn_blocking(move || WorkerFiles::write(&job))
        .await
        .map_err(err_msg)?
        .map_err(err_msg)?;
    let project = PathBuf::from(&run.config.project_path);
    let local = {
        let project = project.clone();
        tokio::task::spawn_blocking(move || electron_builder::find_project_builder(&project)).await.unwrap_or(None)
    };
    if local.is_none() {
        run.log(
            format!("electron-builder is not installed in this project — running it via npx ({FALLBACK_BUILDER_SPEC})."),
            LogStream::Sys,
        );
    }
    let line = electron_builder::worker_command_line(&files, local.as_deref());
    let code = spawn_streaming(run, &line, &project).await;
    files.cleanup();
    Ok(code)
}

/// `runElectronAdapter(state)`.
async fn run_electron_adapter(run: &Arc<Run>) -> bool {
    let config = &run.config;
    let ok_pack = run_stage(run, BuildStageId::Packaging, Some("electron-builder".into()), || async {
        if electron_builder::windows_targets(config).is_empty() {
            return Err("No Windows build target selected.".into());
        }
        let output_dir = run.output_dir();
        fs::create_dir_all(&output_dir).map_err(err_msg)?;
        let builder_config = electron_builder::render_builder_config(config, &output_dir);
        let job = electron_builder::render_job(&config.project_path, builder_config);
        let code = run_builder_worker(run, &job).await?;
        if code != 0 {
            return Err(format!("electron-builder exited with code {code}"));
        }
        Ok(StageOutcome::Ok)
    })
    .await;
    if !ok_pack {
        return false;
    }

    let installer = if config.targets.contains(&BuildTargetId::WinNsis) {
        BuildStageStatus::Complete
    } else {
        BuildStageStatus::Skipped
    };
    run.set_status(BuildStageId::Installer, installer);
    run.set_status(BuildStageId::Compressing, BuildStageStatus::Skipped);
    true
}

/// `compressStaticOutput(state, zipPath)` — zips with the `zip` crate instead
/// of shelling out to PowerShell `Compress-Archive`.
async fn compress_static_output(run: &Arc<Run>, zip_path: String) -> Result<(), String> {
    let config = &run.config;
    let source = nodepath::join(&config.project_path, &config.output_dir);
    if !Path::new(&source).exists() {
        return Err(format!("Build output directory not found: {}", config.output_dir));
    }
    run.log(format!("$ zip {} → {zip_path}", nodepath::join(&source, "*")), LogStream::Sys);
    let r = run.clone();
    let result = tokio::task::spawn_blocking(move || {
        archive::zip_dir_contents(Path::new(&source), Path::new(&zip_path), &r.cancel)
    })
    .await
    .map_err(err_msg)?;
    match result {
        Ok(count) => {
            run.log(format!("Compressed {count} file(s)."), LogStream::Out);
            Ok(())
        }
        Err(e) => Err(format!("Compression failed: {e}")),
    }
}

/// `runStaticAdapter(state)`.
async fn run_static_adapter(run: &Arc<Run>) -> bool {
    run.set_status(BuildStageId::Packaging, BuildStageStatus::Skipped);
    run.set_status(BuildStageId::Installer, BuildStageStatus::Skipped);

    run_stage(run, BuildStageId::Compressing, None, || async {
        if !run.config.targets.contains(&BuildTargetId::ZipArchive) {
            return Ok(StageOutcome::Skip);
        }
        let name = export_name(&run.config);
        let output_dir = run.output_dir();
        fs::create_dir_all(&output_dir).map_err(err_msg)?;
        compress_static_output(run, nodepath::join(&output_dir, &format!("{name}.zip"))).await?;
        Ok(StageOutcome::Ok)
    })
    .await
}

/// `copyStaticFolder(state)` — the "Static Build" target.
fn copy_static_folder(config: &BuildConfig, output_dir: &str) -> Result<(), String> {
    let source = nodepath::join(&config.project_path, &config.output_dir);
    if !Path::new(&source).exists() {
        return Err(format!("Build output directory not found: {}", config.output_dir));
    }
    let dest = nodepath::join(output_dir, &export_name(config));
    archive::replace_dir_copy(Path::new(&source), Path::new(&dest)).map_err(err_msg)
}

fn electron_extra_dir_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^win-(unpacked|ia32-unpacked|arm64-unpacked)$").expect("valid regex"))
}

fn ignore_not_found(r: std::io::Result<()>) -> std::io::Result<()> {
    match r {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// `cleanupElectronExtras(dir)` — removes the unpacked app dir, blockmaps and
/// the effective-config dump electron-builder leaves next to the artifacts.
pub fn cleanup_electron_extras(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let ft = entry.file_type()?;
        if ft.is_dir() && electron_extra_dir_re().is_match(&name) {
            ignore_not_found(fs::remove_dir_all(entry.path()))?;
        } else if ft.is_file() && (name.ends_with(".blockmap") || name == "builder-effective-config.yaml") {
            ignore_not_found(fs::remove_file(entry.path()))?;
        }
    }
    Ok(())
}

/// `collectArtifacts(dir)` — top-level .exe/.zip/.msi files with size + SHA-256.
pub fn collect_artifacts(dir: &str) -> std::io::Result<Vec<BuildOutputFile>> {
    if !Path::new(dir).exists() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // path.extname: a leading dot alone is not an extension
        let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase());
        if !ext.is_some_and(|e| ARTIFACT_EXT.contains(&e.as_str())) {
            continue;
        }
        let full = nodepath::join(dir, &name);
        let size_bytes = fs::metadata(&full)?.len();
        let sha256 = sha256_file(Path::new(&full))?;
        out.push(BuildOutputFile { name, path: full, size_bytes, sha256 });
    }
    Ok(out)
}

/// The folder the "cleaning" stage removes, or an error when `outputDir`
/// does not point inside the project (an empty or `..` output dir would
/// otherwise delete the project itself or something outside it).
fn clean_target(project_path: &str, output_dir: &str) -> Result<String, String> {
    let abs = nodepath::join(project_path, output_dir);
    let root = nodepath::join(project_path, ".");
    let root_prefix = format!("{}\\", root.trim_end_matches('\\'));
    let inside = abs.len() > root_prefix.len() && abs.to_lowercase().starts_with(&root_prefix.to_lowercase());
    if inside {
        Ok(abs)
    } else {
        Err(format!("Refusing to clean \"{output_dir}\": the output directory must be a folder inside the project."))
    }
}

/// The manifest stage body (blocking): copy/collect artifacts, then write the
/// manifest files.
fn manifest_stage(run: &Arc<Run>) -> StageResult {
    let config = &run.config;
    let output_dir = run.output_dir();
    fs::create_dir_all(&output_dir).map_err(err_msg)?;
    if !config.is_electron && config.targets.contains(&BuildTargetId::StaticBuild) {
        copy_static_folder(config, &output_dir)?;
    }
    if config.is_electron {
        cleanup_electron_extras(Path::new(&output_dir)).map_err(err_msg)?;
    }
    let files = collect_artifacts(&output_dir).map_err(err_msg)?;
    run.data.lock().files = Some(files.clone());
    let installer_type: Vec<String> = if config.is_electron {
        config.targets.iter().map(|t| t.as_str()).filter(|t| t.starts_with("win-")).map(String::from).collect()
    } else {
        config.targets.iter().map(|t| t.as_str().to_string()).collect()
    };
    let logs = run.logs();
    let paths = write_manifest_files(&ManifestInput {
        export_dir: &output_dir,
        app_name: &config.app_name,
        package_name: &config.package_name,
        version: &config.version,
        framework: &config.framework,
        build_command: &config.build_command,
        installer_type,
        output_files: &files,
        logs: &logs,
    })
    .map_err(err_msg)?;
    run.data.lock().manifest_path = Some(paths.manifest_path);
    Ok(StageOutcome::Ok)
}

async fn blocking_stage(run: &Arc<Run>, f: fn(&Arc<Run>) -> StageResult) -> StageResult {
    let r = run.clone();
    tokio::task::spawn_blocking(move || f(&r)).await.map_err(err_msg)?
}

/// `runPipeline(state)`.
async fn run_pipeline(run: Arc<Run>) {
    let config = &run.config;
    run.data.lock().output_dir = Some(config.export_dir.clone());

    let ok = run_stage(&run, BuildStageId::Validating, None, || async {
        if !Path::new(&config.project_path).exists() {
            return Err(format!("Project folder not found: {}", config.project_path));
        }
        if config.build_command.is_empty() {
            return Err("No build command configured.".into());
        }
        Ok(StageOutcome::Ok)
    })
    .await;
    if !ok {
        return run.finish(BuildPhase::Error);
    }

    let ok = run_stage(&run, BuildStageId::Cleaning, None, || {
        blocking_stage(&run, |run| {
            let config = &run.config;
            if !config.clean_output_dir {
                return Ok(StageOutcome::Skip);
            }
            let abs = clean_target(&config.project_path, &config.output_dir)?;
            if Path::new(&abs).exists() {
                ignore_not_found(fs::remove_dir_all(&abs)).map_err(err_msg)?;
            }
            Ok(StageOutcome::Ok)
        })
    })
    .await;
    if !ok {
        return run.finish(BuildPhase::Error);
    }

    let install = pm_install(config.package_manager);
    let ok = run_stage(&run, BuildStageId::Installing, Some(install.clone()), || async {
        if !config.install_deps_before_build {
            return Ok(StageOutcome::Skip);
        }
        let code = spawn_cmd(&run, &install, &config.project_path).await;
        if code != 0 {
            return Err(format!("Dependency install failed with exit code {code}"));
        }
        Ok(StageOutcome::Ok)
    })
    .await;
    if !ok {
        return run.finish(BuildPhase::Error);
    }

    let ok = run_stage(&run, BuildStageId::Checks, None, || async {
        let pkg = PackageJsonLike::read(Path::new(&config.project_path)).unwrap_or_default();
        let requested = [(config.run_type_check, "typecheck"), (config.run_lint, "lint"), (config.run_tests, "test")];
        let mut ran = false;
        let mut warned = false;
        for (enabled, script) in requested {
            if !enabled {
                continue;
            }
            if !pkg.has_script(script) {
                run.log(format!("No \"{script}\" script found in package.json — skipping."), LogStream::Sys);
                warned = true;
                continue;
            }
            ran = true;
            let code = spawn_cmd(&run, &pm_run(config.package_manager, script), &config.project_path).await;
            if code != 0 {
                return Err(format!("\"{script}\" failed with exit code {code}"));
            }
        }
        if !ran {
            return Ok(if warned { StageOutcome::Warn } else { StageOutcome::Skip });
        }
        Ok(if warned { StageOutcome::Warn } else { StageOutcome::Ok })
    })
    .await;
    if !ok {
        return run.finish(BuildPhase::Error);
    }

    let ok = run_stage(&run, BuildStageId::Building, Some(config.build_command.clone()), || async {
        if let Some(pre) = truthy(&config.pre_build_command) {
            let code = spawn_cmd(&run, pre, &config.project_path).await;
            if code != 0 {
                return Err(format!("Pre-build command failed with exit code {code}"));
            }
        }
        let code = spawn_cmd(&run, &config.build_command, &config.project_path).await;
        if code != 0 {
            return Err(format!("Build failed with exit code {code}"));
        }
        if let Some(post) = truthy(&config.post_build_command) {
            let code = spawn_cmd(&run, post, &config.project_path).await;
            if code != 0 {
                return Err(format!("Post-build command failed with exit code {code}"));
            }
        }
        Ok(StageOutcome::Ok)
    })
    .await;
    if !ok {
        return run.finish(BuildPhase::Error);
    }

    let adapter_ok = if config.is_electron { run_electron_adapter(&run).await } else { run_static_adapter(&run).await };
    if !adapter_ok {
        return run.finish(BuildPhase::Error);
    }

    // "manifest" runs the artifact copy/collection first — files must exist on
    // disk before they can be checksummed and listed, even though the spec
    // lists this stage before "finalizing".
    let ok = run_stage(&run, BuildStageId::Manifest, None, || blocking_stage(&run, manifest_stage)).await;
    if !ok {
        return run.finish(BuildPhase::Error);
    }

    let ok = run_stage(&run, BuildStageId::Finalizing, None, || {
        blocking_stage(&run, |run| {
            let path = &run.config.project_path;
            devflow_core::store::save_build_config(path, run.raw_config.clone());
            devflow_core::store::add_recent_build_path(path);
            devflow_core::store::set_last_build_at(path, now_ms());
            Ok(StageOutcome::Ok)
        })
    })
    .await;
    run.finish(if ok { BuildPhase::Done } else { BuildPhase::Error });
}

fn panic_message(e: tokio::task::JoinError) -> String {
    if e.is_panic() {
        let p = e.into_panic();
        if let Some(s) = p.downcast_ref::<&str>() {
            return (*s).to_string();
        }
        if let Some(s) = p.downcast_ref::<String>() {
            return s.clone();
        }
        return "Build pipeline crashed.".into();
    }
    e.to_string()
}

// ---------------------------------------------------------------- public API

/// `startBuild(config)` → buildId. `raw_config` is what gets persisted.
pub fn start_build(config: BuildConfig, raw_config: Value) -> String {
    let run = Arc::new(Run::new(config, raw_config));
    let build_id = run.build_id.clone();
    runs().lock().insert(build_id.clone(), run.clone());
    let handle = tokio::spawn(run_pipeline(run.clone()));
    tokio::spawn(async move {
        if let Err(e) = handle.await {
            run.set_error(panic_message(e));
            run.finish(BuildPhase::Error);
        }
    });
    build_id
}

/// `cancelBuild(buildId)` — flags the run and kills the current child tree
/// (taskkill runs in the background, like the TS `spawn('taskkill', …)`).
pub fn cancel_build(build_id: &str) -> bool {
    let Some(run) = runs().lock().get(build_id).cloned() else { return false };
    run.cancel.store(true, Ordering::SeqCst);
    if run.current_pid.lock().is_some() {
        std::thread::spawn(move || run.kill_current());
    }
    true
}

/// `retryBuild(buildId)` — restarts the whole build with the same config.
pub fn retry_build(build_id: &str) -> Option<String> {
    let run = runs().lock().get(build_id).cloned()?;
    Some(start_build(run.config.clone(), run.raw_config.clone()))
}

/// `getRunState(buildId)`.
pub fn get_run_state(build_id: &str) -> Option<BuildRunState> {
    runs().lock().get(build_id).map(|r| r.public_state())
}

/// `getRunLogs(buildId)`.
pub fn get_run_logs(build_id: &str) -> Vec<LogLine> {
    runs().lock().get(build_id).map(|r| r.logs()).unwrap_or_default()
}

/// Cancel every running build and kill its child processes (app quit).
/// Returns once the kills were issued (bounded by `timeout`).
pub async fn cancel_all(timeout: Duration) {
    let running: Vec<Arc<Run>> =
        runs().lock().values().filter(|r| r.data.lock().phase == BuildPhase::Running).cloned().collect();
    if running.is_empty() {
        return;
    }
    let kills = tokio::task::spawn_blocking(move || {
        for run in &running {
            run.cancel.store(true, Ordering::SeqCst);
            run.kill_current();
        }
    });
    let _ = tokio::time::timeout(timeout, kills).await;
}

fn pf(id: &str, message: String, why: Option<&str>, fix: Option<&str>) -> BuildPreflightIssue {
    BuildPreflightIssue { id: id.into(), message, why: why.map(Into::into), fix: fix.map(Into::into) }
}

/// `runPreflight(config)` (blocking: creates the export folder).
pub fn run_preflight(config: &BuildConfig) -> BuildPreflightResult {
    static APP_NAME: OnceLock<Regex> = OnceLock::new();
    static PKG_NAME: OnceLock<Regex> = OnceLock::new();
    let app_name_re = APP_NAME.get_or_init(|| Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9 ._-]*$").expect("valid regex"));
    let pkg_name_re = PKG_NAME.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9._-]*$").expect("valid regex"));
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if !Path::new(&config.project_path).exists() {
        errors.push(pf("path-missing", format!("Project folder not found: {}", config.project_path), None, None));
    }
    if config.build_command.is_empty() {
        errors.push(pf(
            "no-build-command",
            "No build command is configured.".into(),
            None,
            Some("Set a build command in Build Configuration."),
        ));
    }
    if !is_valid_version(&config.version) {
        errors.push(pf(
            "invalid-version",
            format!("\"{}\" is not a valid version.", config.version),
            None,
            Some("Use a semantic version like 1.0.0."),
        ));
    }
    if !app_name_re.is_match(&config.app_name) {
        errors.push(pf("invalid-app-name", "Application name contains unsupported characters.".into(), None, None));
    }
    if !pkg_name_re.is_match(&config.package_name) {
        errors.push(pf(
            "invalid-package-name",
            "Package name must be lowercase letters, numbers, dots, dashes and underscores.".into(),
            None,
            None,
        ));
    }
    if config.targets.is_empty() {
        errors.push(pf("no-targets", "Select at least one build target.".into(), None, None));
    }
    if config.is_electron && truthy(&config.electron_version).is_none() {
        warnings.push(pf(
            "electron-version-unknown",
            "Could not determine the Electron version from package.json.".into(),
            Some("electron-builder downloads prebuilt binaries matching the project's own Electron version."),
            None,
        ));
    }
    if truthy(&config.icon_path).is_none() {
        warnings.push(pf(
            "no-icon",
            "No custom app icon was found; a default icon will be used.".into(),
            Some("A distinct icon helps users recognize the installed app."),
            Some("Add build/icon.ico, public/icon.png, or assets/icon.png to the project."),
        ));
    }
    warnings.push(pf(
        "no-code-signing",
        "No code-signing certificate configured. Windows SmartScreen warnings may appear.".into(),
        Some("Unsigned executables trigger a SmartScreen warning on first run."),
        Some("Code-signing configuration is not yet available in Build & Setup."),
    ));

    let export = Path::new(&config.export_dir);
    if !config.export_dir.is_empty() && export.exists() {
        // unreadable — surfaced by the writable check below
        if let Ok(mut rd) = fs::read_dir(export) {
            if rd.next().is_some() {
                warnings.push(pf(
                    "export-dir-not-empty",
                    format!("Export folder already has content: {}", config.export_dir),
                    Some("Files with the same name will be overwritten."),
                    None,
                ));
            }
        }
    }
    // mkdirSync(recursive) + accessSync(W_OK): on Windows libuv only checks the
    // read-only attribute, which it ignores for directories — so this is
    // "the folder exists (or could be created) and is a directory".
    let writable = !config.export_dir.is_empty() && fs::create_dir_all(export).is_ok() && export.is_dir();
    if !writable {
        errors.push(pf("export-dir-not-writable", format!("Export folder is not writable: {}", config.export_dir), None, None));
    }

    BuildPreflightResult { ok: errors.is_empty(), errors, warnings }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn valid_config(t: &TempDir) -> BuildConfig {
        BuildConfig {
            project_path: t.path_str(),
            framework: "vite".into(),
            app_name: "My App".into(),
            package_name: "my-app".into(),
            version: "1.0.0".into(),
            build_command: "npm run build".into(),
            output_dir: "dist".into(),
            targets: vec![BuildTargetId::StaticBuild],
            export_dir: t.path_str() + "\\release\\My App\\1.0.0",
            naming_template: crate::version::DEFAULT_NAMING_TEMPLATE.into(),
            icon_path: Some("x.ico".into()),
            ..Default::default()
        }
    }

    #[test]
    fn stage_order_and_labels() {
        let run = Run::new(BuildConfig::default(), Value::Null);
        let st = run.public_state();
        let ids: Vec<String> = st.stages.iter().map(|s| serde_json::to_value(s.id).unwrap().as_str().unwrap().to_string()).collect();
        assert_eq!(
            ids,
            ["validating", "cleaning", "installing", "checks", "building", "packaging", "installer", "compressing", "manifest", "finalizing"]
        );
        assert_eq!(st.stages[7].label, "Compressing export files");
        assert!(st.stages.iter().all(|s| s.status == BuildStageStatus::Pending));
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(v["phase"], "running");
        assert!(v.get("error").is_none() && v.get("files").is_none());
        assert_eq!(v["stages"][0], serde_json::json!({ "id": "validating", "label": "Validating project", "status": "pending" }));
    }

    #[test]
    fn set_stage_timing_semantics() {
        let run = Run::new(BuildConfig::default(), Value::Null);
        run.set_stage(BuildStageId::Building, BuildStageStatus::Running, Some(Some("npm run build".into())));
        run.set_status(BuildStageId::Building, BuildStageStatus::Complete);
        // never ran → no timing
        run.set_status(BuildStageId::Packaging, BuildStageStatus::Skipped);
        run.set_stage(BuildStageId::Validating, BuildStageStatus::Running, Some(None));
        let st = run.public_state();
        let b = &st.stages[4];
        assert_eq!(b.command.as_deref(), Some("npm run build"));
        assert!(b.started_at.is_some() && b.finished_at.is_some() && b.duration_ms.is_some());
        let p = &st.stages[5];
        assert_eq!(p.status, BuildStageStatus::Skipped);
        assert!(p.started_at.is_none() && p.finished_at.is_none() && p.duration_ms.is_none());
        let v = &st.stages[0];
        assert!(v.started_at.is_some() && v.finished_at.is_none() && v.command.is_none());
    }

    #[test]
    fn logs_are_capped() {
        let run = Run::new(BuildConfig::default(), Value::Null);
        for i in 0..(MAX_LOGS + 10) {
            run.log(format!("line {i}"), LogStream::Out);
        }
        let logs = run.logs();
        assert_eq!(logs.len(), MAX_LOGS);
        assert_eq!(logs[0].text, "line 10");
    }

    #[test]
    fn preflight_ok_with_standard_warnings() {
        let t = TempDir::new("pf-ok");
        let c = valid_config(&t);
        let r = run_preflight(&c);
        assert!(r.ok, "{:?}", r.errors);
        assert_eq!(r.warnings.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["no-code-signing"]);
        assert!(Path::new(&c.export_dir).is_dir(), "export folder is created");
        // now non-empty
        fs::write(Path::new(&c.export_dir).join("old.zip"), "x").unwrap();
        let r = run_preflight(&c);
        assert_eq!(r.warnings.last().unwrap().id, "export-dir-not-empty");
        assert_eq!(r.warnings.last().unwrap().message, format!("Export folder already has content: {}", c.export_dir));
    }

    #[test]
    fn preflight_errors_and_warnings() {
        let t = TempDir::new("pf-bad");
        let mut c = valid_config(&t);
        c.project_path = t.path_str() + "\\missing";
        c.build_command.clear();
        c.version = "1.0".into();
        c.app_name = " bad".into();
        c.package_name = "Bad".into();
        c.targets.clear();
        c.is_electron = true;
        c.icon_path = None;
        let file = t.write("blocker", "file");
        c.export_dir = file.join("sub").to_string_lossy().into_owned();
        let r = run_preflight(&c);
        assert!(!r.ok);
        let ids: Vec<&str> = r.errors.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "path-missing",
                "no-build-command",
                "invalid-version",
                "invalid-app-name",
                "invalid-package-name",
                "no-targets",
                "export-dir-not-writable"
            ]
        );
        assert_eq!(r.errors[2].message, "\"1.0\" is not a valid version.");
        assert_eq!(r.errors[2].fix.as_deref(), Some("Use a semantic version like 1.0.0."));
        let wids: Vec<&str> = r.warnings.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(wids, ["electron-version-unknown", "no-icon", "no-code-signing"]);
        let v = serde_json::to_value(&r).unwrap();
        assert!(v["errors"][0].get("why").is_none());
        assert_eq!(v["warnings"][0]["why"], "electron-builder downloads prebuilt binaries matching the project's own Electron version.");
    }

    #[test]
    fn preflight_empty_export_dir_is_not_writable() {
        let t = TempDir::new("pf-empty");
        let mut c = valid_config(&t);
        c.export_dir.clear();
        let r = run_preflight(&c);
        assert_eq!(r.errors.last().unwrap().message, "Export folder is not writable: ");
    }

    #[test]
    fn clean_target_stays_inside_project() {
        assert_eq!(clean_target("D:\\p", "dist").unwrap(), "D:\\p\\dist");
        assert_eq!(clean_target("D:\\p\\", "out/win").unwrap(), "D:\\p\\out\\win");
        assert!(clean_target("D:\\p", "").is_err());
        assert!(clean_target("D:\\p", ".").is_err());
        assert!(clean_target("D:\\p", "..\\other").is_err());
        assert!(clean_target("D:\\p", "..\\p2\\dist").is_err());
        assert_eq!(
            clean_target("D:\\p", "").unwrap_err(),
            "Refusing to clean \"\": the output directory must be a folder inside the project."
        );
    }

    #[test]
    fn electron_extras_and_artifacts() {
        let t = TempDir::new("artifacts");
        t.write("win-unpacked/App.exe", "inner");
        t.write("win-arm64-unpacked/x.dll", "x");
        t.write("win-x64-unpacked/keep.txt", "kept: not a known name");
        t.write("App Setup 1.0.0.exe", "setup");
        t.write("App Setup 1.0.0.exe.blockmap", "map");
        t.write("builder-effective-config.yaml", "cfg");
        t.write("App-1.0.0-win.ZIP", "zip");
        t.write("notes.txt", "n");
        t.write(".exe", "dotfile");
        cleanup_electron_extras(t.path()).unwrap();
        assert!(!t.path().join("win-unpacked").exists());
        assert!(!t.path().join("win-arm64-unpacked").exists());
        assert!(t.path().join("win-x64-unpacked").exists());
        assert!(!t.path().join("App Setup 1.0.0.exe.blockmap").exists());
        assert!(!t.path().join("builder-effective-config.yaml").exists());

        let mut files = collect_artifacts(&t.path_str()).unwrap();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["App Setup 1.0.0.exe", "App-1.0.0-win.ZIP"]);
        assert_eq!(files[0].size_bytes, 5);
        assert_eq!(files[0].path, nodepath::join(&t.path_str(), "App Setup 1.0.0.exe"));
        assert_eq!(files[0].sha256.len(), 64);
        assert!(collect_artifacts(&(t.path_str() + "\\nope")).unwrap().is_empty());
    }

    #[test]
    fn unknown_build_ids() {
        assert!(!cancel_build("nope"));
        assert_eq!(retry_build("nope"), None);
        assert_eq!(get_run_state("nope"), None);
        assert!(get_run_logs("nope").is_empty());
    }

    #[test]
    fn export_names_use_host_tokens() {
        let t = TempDir::new("names");
        let c = valid_config(&t);
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(export_name(&c), "My App-1.0.0-win-x64");
        }
    }
}
