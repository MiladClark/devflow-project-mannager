//! End-to-end tests: real cmd.exe children, cancellation, IPC handlers.
//! Windows-only (build commands are cmd.exe lines).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use devflow_core::license::{self, LicenseSnapshot};
use devflow_core::{call, json, store, Value};
use parking_lot::Mutex;

use crate::checksum::sha256_file;
use crate::runner::{self, cancel_build, get_run_logs, get_run_state, start_build};
use crate::testutil::{ensure_host, TempDir};
use crate::types::{BuildConfig, BuildPhase, BuildRunState, BuildStageId, BuildStageStatus, BuildTargetId};

/// The runner state is process-global (and `shutdown()` cancels every run),
/// so the end-to-end tests run one at a time.
async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

fn static_config(t: &TempDir, build_command: &str) -> BuildConfig {
    BuildConfig {
        project_path: t.path_str(),
        framework: "vite".into(),
        app_name: "My App".into(),
        package_name: "my-app".into(),
        version: "1.0.0".into(),
        build_command: build_command.into(),
        output_dir: "dist".into(),
        targets: vec![BuildTargetId::StaticBuild, BuildTargetId::ZipArchive],
        export_dir: t.path_str() + "\\export",
        naming_template: crate::version::DEFAULT_NAMING_TEMPLATE.into(),
        ..Default::default()
    }
}

async fn wait_until(build_id: &str, timeout: Duration, pred: impl Fn(&BuildRunState) -> bool) -> BuildRunState {
    let start = Instant::now();
    loop {
        let st = get_run_state(build_id).expect("run exists");
        if pred(&st) {
            return st;
        }
        assert!(start.elapsed() < timeout, "timed out; last state: {st:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn stage(st: &BuildRunState, id: BuildStageId) -> BuildStageStatus {
    st.stages.iter().find(|s| s.id == id).unwrap().status
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_build_pipeline_end_to_end() {
    let _serial = serial().await;
    ensure_host();
    let t = TempDir::new("e2e-static");
    t.write("package.json", r#"{ "name": "my-app", "scripts": { "build": "x" } }"#);
    t.write("dist/stale.txt", "old build output");
    let mut config = static_config(&t, r"mkdir dist\assets && echo hello> dist\index.html && echo js> dist\assets\app.js");
    config.clean_output_dir = true;
    config.run_lint = true; // no "lint" script → stage warning
    config.pre_build_command = Some("echo pre-step".into());
    config.post_build_command = Some("echo post-step".into());
    let raw = serde_json::to_value(&config).unwrap();

    let events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let sink = events.clone();
    let sub = devflow_core::subscribe("build:state", move |args| sink.lock().push(args[0].clone()));

    let id = start_build(config.clone(), raw.clone());
    let st = wait_until(&id, Duration::from_secs(60), |s| s.phase != BuildPhase::Running).await;
    devflow_core::events::unsubscribe(sub);
    assert_eq!(st.phase, BuildPhase::Done, "error: {:?}\nlogs: {:#?}", st.error, get_run_logs(&id));

    use BuildStageId::*;
    use BuildStageStatus::*;
    let statuses: Vec<_> = st.stages.iter().map(|s| (s.id, s.status)).collect();
    assert_eq!(
        statuses,
        vec![
            (Validating, Complete),
            (Cleaning, Complete),
            (Installing, Skipped),
            (Checks, Warning),
            (Building, Complete),
            (Packaging, Skipped),
            (Installer, Skipped),
            (Compressing, Complete),
            (Manifest, Complete),
            (Finalizing, Complete),
        ]
    );
    assert_eq!(st.stages[2].command.as_deref(), Some("npm install"));
    assert_eq!(st.stages[4].command.as_deref(), Some(config.build_command.as_str()));
    assert!(st.stages[4].duration_ms.is_some());

    let export = Path::new(&config.export_dir);
    let name = crate::version::apply_naming_template(
        &config.naming_template,
        &crate::version::NamingVars {
            app_name: "My App",
            version: "1.0.0",
            platform: runner::host_platform_token(),
            arch: crate::manifest::node_arch(),
        },
    );
    let folder = export.join(&name);
    assert_eq!(fs::read_to_string(folder.join("index.html")).unwrap().trim(), "hello");
    assert!(folder.join("assets").join("app.js").exists());
    assert!(!folder.join("stale.txt").exists(), "cleaning removed the previous output");

    let files = st.files.clone().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, format!("{name}.zip"));
    assert_eq!(files[0].sha256, sha256_file(Path::new(&files[0].path)).unwrap());
    let manifest_path = st.manifest_path.clone().unwrap();
    let manifest: Value = serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["installerType"], json!(["static-build", "zip-archive"]));
    assert_eq!(manifest["checksums"]["sha256"][&files[0].name], files[0].sha256.as_str());
    let checksums = fs::read_to_string(export.join("checksums.txt")).unwrap();
    assert_eq!(checksums, format!("{}  {}", files[0].sha256, files[0].name));
    let log_txt = fs::read_to_string(export.join("build-log.txt")).unwrap();
    assert!(log_txt.contains("[sys] $ echo pre-step"));
    assert!(log_txt.contains("[out] post-step"));
    assert!(log_txt.contains("No \"lint\" script found in package.json — skipping."));

    // finalizing persisted the raw config + recents
    assert_eq!(store::build_config(&config.project_path), Some(raw));
    assert_eq!(store::recent_build_paths().first(), Some(&config.project_path));
    assert!(store::last_build_at(&config.project_path).is_some());

    // events: stage transitions were broadcast, the last one is the final state
    let events = events.lock();
    let mine: Vec<&Value> = events.iter().filter(|e| e["buildId"] == id.as_str()).collect();
    assert!(mine.len() > 10);
    assert_eq!(mine.last().unwrap()["phase"], "done");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failing_build_reports_exit_code() {
    let _serial = serial().await;
    ensure_host();
    let t = TempDir::new("e2e-fail");
    let config = static_config(&t, "echo boom 1>&2 && exit 3");
    let id = start_build(config, Value::Null);
    let st = wait_until(&id, Duration::from_secs(30), |s| s.phase != BuildPhase::Running).await;
    assert_eq!(st.phase, BuildPhase::Error);
    assert_eq!(st.error.as_deref(), Some("Build failed with exit code 3"));
    assert_eq!(stage(&st, BuildStageId::Building), BuildStageStatus::Failed);
    assert_eq!(stage(&st, BuildStageId::Packaging), BuildStageStatus::Pending);
    let logs = get_run_logs(&id);
    assert!(logs.iter().any(|l| l.stream == devflow_sys::LogStream::Err && l.text.contains("boom")));
    assert_eq!(logs.last().unwrap().text, "Build failed with exit code 3");

    // retry starts a fresh run with the same config
    let retry = runner::retry_build(&id).unwrap();
    assert_ne!(retry, id);
    let st = wait_until(&retry, Duration::from_secs(30), |s| s.phase != BuildPhase::Running).await;
    assert_eq!(st.error.as_deref(), Some("Build failed with exit code 3"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_kills_the_process_tree() {
    let _serial = serial().await;
    ensure_host();
    let t = TempDir::new("e2e-cancel");
    let config = static_config(&t, "ping -n 60 127.0.0.1 >nul");
    let id = start_build(config, Value::Null);
    wait_until(&id, Duration::from_secs(30), |s| stage(s, BuildStageId::Building) == BuildStageStatus::Running).await;
    // let cmd.exe start ping
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    assert!(cancel_build(&id));
    let st = wait_until(&id, Duration::from_secs(20), |s| s.phase != BuildPhase::Running).await;
    assert!(started.elapsed() < Duration::from_secs(15), "cancel took {:?}", started.elapsed());
    // same as the TS runner: a killed command fails its stage and the run ends in "error"
    assert_eq!(st.phase, BuildPhase::Error);
    assert_eq!(stage(&st, BuildStageId::Building), BuildStageStatus::Failed);
    assert_eq!(stage(&st, BuildStageId::Packaging), BuildStageStatus::Pending);
}

/// Fake electron-builder: records the config it got and writes the artifacts
/// (plus the extras the manifest stage must clean up) into directories.output.
const FAKE_BUILDER: &str = r#"
const fs = require('fs')
const path = require('path')
exports.build = async ({ projectDir, config }) => {
  const out = config.directories.output
  fs.mkdirSync(path.join(out, 'win-unpacked'), { recursive: true })
  fs.writeFileSync(path.join(out, 'win-unpacked', 'app.exe'), 'inner')
  fs.writeFileSync(path.join(out, config.productName + ' Setup 1.0.0.exe'), 'installer')
  fs.writeFileSync(path.join(out, config.productName + ' Setup 1.0.0.exe.blockmap'), 'map')
  fs.writeFileSync(path.join(out, 'builder-effective-config.yaml'), 'cfg')
  fs.writeFileSync(path.join(projectDir, 'received.json'), JSON.stringify(config))
  return [path.join(out, config.productName + ' Setup 1.0.0.exe')]
}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn electron_pipeline_with_project_builder() {
    let _serial = serial().await;
    ensure_host();
    if !devflow_sys::pkgmanager::command_exists("node").await {
        eprintln!("node not installed — skipping electron pipeline test");
        return;
    }
    let t = TempDir::new("e2e-electron");
    t.write("package.json", r#"{ "name": "desk", "devDependencies": { "electron": "31.0.0" } }"#);
    t.write("node_modules/electron-builder/package.json", r#"{ "name": "electron-builder", "main": "index.js" }"#);
    t.write("node_modules/electron-builder/index.js", FAKE_BUILDER);
    let config = BuildConfig {
        is_electron: true,
        framework: "electron".into(),
        app_name: "Desk App".into(),
        package_name: "desk".into(),
        app_id: Some("com.devflow.desk".into()),
        electron_version: Some("31.0.0".into()),
        targets: vec![BuildTargetId::WinNsis, BuildTargetId::WinPortable],
        excluded_paths: vec!["node_modules".into()],
        export_dir: t.path_str() + "\\release out",
        ..static_config(&t, "echo compiled")
    };
    let id = start_build(config.clone(), Value::Null);
    let st = wait_until(&id, Duration::from_secs(60), |s| s.phase != BuildPhase::Running).await;
    assert_eq!(st.phase, BuildPhase::Done, "error: {:?}\nlogs: {:#?}", st.error, get_run_logs(&id));
    assert_eq!(stage(&st, BuildStageId::Packaging), BuildStageStatus::Complete);
    assert_eq!(st.stages[5].command.as_deref(), Some("electron-builder"));
    assert_eq!(stage(&st, BuildStageId::Installer), BuildStageStatus::Complete);
    assert_eq!(stage(&st, BuildStageId::Compressing), BuildStageStatus::Skipped);

    let received: Value = serde_json::from_str(&fs::read_to_string(t.path().join("received.json")).unwrap()).unwrap();
    assert_eq!(received["productName"], "Desk App");
    assert_eq!(received["appId"], "com.devflow.desk");
    assert_eq!(received["directories"]["output"], config.export_dir.as_str());
    assert_eq!(received["win"]["target"], json!(["nsis", "portable"]));
    assert_eq!(received["files"], json!(["**/*", "!node_modules", "!node_modules/**"]));
    assert!(get_run_logs(&id).iter().any(|l| l.text.starts_with("[electron-builder] produced: ")));

    let export = Path::new(&config.export_dir);
    assert!(!export.join("win-unpacked").exists());
    assert!(!export.join("Desk App Setup 1.0.0.exe.blockmap").exists());
    assert!(!export.join("builder-effective-config.yaml").exists());
    let files = st.files.unwrap();
    assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Desk App Setup 1.0.0.exe"]);
    let manifest: Value = serde_json::from_str(&fs::read_to_string(st.manifest_path.unwrap()).unwrap()).unwrap();
    assert_eq!(manifest["installerType"], json!(["win-nsis", "win-portable"]));
    assert_eq!(manifest["framework"], "electron");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_handlers() {
    let _serial = serial().await;
    ensure_host();
    crate::register();
    let t = TempDir::new("e2e-ipc");
    t.write(
        "package.json",
        r#"{ "name": "site", "version": "3.1.0", "scripts": { "build": "vite build" }, "devDependencies": { "vite": "5" } }"#,
    );

    // gated on the license (default snapshot = free plan)
    let denied = "Build & Setup requires a Pro license. Upgrade on the DevTune website to unlock it.";
    assert_eq!(call("build:detect", vec![json!(t.path_str())]).await.unwrap(), json!({ "error": denied }));
    let config = serde_json::to_value(static_config(&t, "echo x")).unwrap();
    assert_eq!(call("build:start", vec![config.clone()]).await.unwrap(), json!({ "ok": false, "error": denied }));
    assert_eq!(
        call("build:retryStage", vec![json!("nope"), Value::Null]).await.unwrap(),
        json!({ "ok": false, "error": denied })
    );

    // not gated
    let pf = call("build:preflight", vec![config.clone()]).await.unwrap();
    assert_eq!(pf["ok"], true);
    assert_eq!(call("build:getState", vec![json!("nope")]).await.unwrap(), Value::Null);
    assert_eq!(call("build:cancel", vec![json!("nope")]).await.unwrap(), json!(false));
    let many = call("build:eligibilityMany", vec![json!([t.path_str(), t.path_str() + "\\missing"])]).await.unwrap();
    let keys: Vec<&String> = many.as_object().unwrap().keys().collect();
    assert_eq!(keys, vec![&t.path_str(), &(t.path_str() + "\\missing")]);
    assert_eq!(many[t.path_str()]["status"], "needs-attention");
    assert_eq!(many[t.path_str() + "\\missing"]["status"], "not-buildable");
    let one = call("build:eligibility", vec![json!(t.path_str())]).await.unwrap();
    assert_eq!(one["version"], "3.1.0");

    let excl = call("build:computeExclusions", vec![json!(t.path_str())]).await.unwrap();
    assert!(excl.as_array().unwrap().is_empty());

    // config persistence
    assert_eq!(call("build:getConfig", vec![json!(t.path_str())]).await.unwrap(), Value::Null);
    assert_eq!(call("build:saveConfig", vec![config.clone()]).await.unwrap(), json!(true));
    assert_eq!(call("build:getConfig", vec![json!(t.path_str())]).await.unwrap(), config);
    assert_eq!(call("build:resetConfig", vec![json!(t.path_str())]).await.unwrap(), json!(true));
    assert_eq!(call("build:getConfig", vec![json!(t.path_str())]).await.unwrap(), Value::Null);
    assert!(call("build:recentPaths", vec![]).await.unwrap().is_array());
    assert_eq!(call("build:copySummary", vec![json!("summary")]).await.unwrap(), json!(true));
    assert_eq!(call("build:openOutput", vec![json!(t.path_str())]).await.unwrap(), json!(""));

    // with Build & Setup unlocked
    let mut snap = LicenseSnapshot::default();
    snap.entitlements.build_and_setup = true;
    license::publish(snap);
    let d = call("build:detect", vec![json!(t.path_str())]).await.unwrap();
    assert_eq!(d["projectPath"], t.path_str());
    assert_eq!(d["appName"], "site");
    assert_eq!(d["buildCommand"], "npm run build");
    assert_eq!(d["existingBuilderConfig"], Value::Null);
    assert_eq!(d["supportedTargets"], json!(["static-build", "zip-archive"]));
    assert_eq!(d["disabledTargets"].as_array().unwrap().len(), 3);
    let health_ids: Vec<&str> = d["health"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap()).collect();
    assert!(health_ids.contains(&"deps-missing"));
    assert!(health_ids.contains(&"no-icon"));
    let missing = call("build:detect", vec![json!(t.path_str() + "\\gone")]).await.unwrap();
    assert_eq!(missing, json!({ "error": format!("Folder not found: {}\\gone", t.path_str()) }));

    let mut bad = config.clone();
    bad["version"] = json!("x");
    let r = call("build:start", vec![bad]).await.unwrap();
    assert_eq!(r, json!({ "ok": false, "error": "\"x\" is not a valid version." }));
    let r = call("build:start", vec![config]).await.unwrap();
    assert_eq!(r["ok"], true);
    let build_id = r["buildId"].as_str().unwrap().to_string();
    wait_until(&build_id, Duration::from_secs(30), |s| s.phase != BuildPhase::Running).await;
    let st = call("build:getState", vec![json!(build_id)]).await.unwrap();
    // "echo x" produces no dist folder → the zip step fails
    assert_eq!(st["phase"], "error");
    assert_eq!(st["error"], "Build output directory not found: dist");
    let retried = call("build:retryStage", vec![json!(build_id), json!("compressing")]).await.unwrap();
    assert_eq!(retried["ok"], true);
    let retried_id = retried["buildId"].as_str().unwrap().to_string();
    wait_until(&retried_id, Duration::from_secs(30), |s| s.phase != BuildPhase::Running).await;
    license::publish(LicenseSnapshot::default());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_cancels_running_builds() {
    let _serial = serial().await;
    ensure_host();
    let t = TempDir::new("e2e-shutdown");
    let id = start_build(static_config(&t, "ping -n 60 127.0.0.1 >nul"), Value::Null);
    wait_until(&id, Duration::from_secs(30), |s| stage(s, BuildStageId::Building) == BuildStageStatus::Running).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    crate::shutdown().await;
    let st = wait_until(&id, Duration::from_secs(15), |s| s.phase != BuildPhase::Running).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(st.phase, BuildPhase::Error);
    // nothing left to cancel: returns immediately
    crate::shutdown().await;
}
