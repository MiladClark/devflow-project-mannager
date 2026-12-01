//! devflow-runner — dev servers / builds / scripts (`runner:*`), system stats
//! and dev processes (`system:stats`, `system:devProcesses|killProcess`),
//! Docker Compose (`compose:*`), PTY terminals (`term:*`) and dependency
//! health scans (`health:*`). Port of `electron/ipc/{runner,system,compose,
//! terminal,health}.ts` and the matching `electron/lib` modules.
//!
//! Internal channel: `internal:runner.stopAllForQuit` (`[]` → `null`) stops
//! every child this crate owns (dev servers, builds, PTY sessions, compose and
//! health processes) and returns once they are gone (bounded, ~5 s). The
//! updater calls it right before exiting.

mod compose;
mod health;
mod runner;
mod system;
mod terminal;
mod util;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use devflow_core::{handle, Args, Value};

pub use runner::{runtime_snapshot, RuntimeInfo};

/// Synchronous `term:write` (queues the bytes for the session's writer
/// thread; never blocks). The registry path works too, but `ipc_send` spawns
/// one task per call, so consecutive keystrokes can be reordered across
/// worker threads; calling this directly from the shell keeps their order.
pub fn write_terminal(session_id: &str, data: String) {
    terminal::write_session(session_id, data);
}

/// Time budget for stopping every child on quit.
const STOP_BUDGET: Duration = Duration::from_secs(5);

/// Register IPC handlers / event subscriptions. Called once before the window opens.
pub fn register() {
    runner::register();
    system::register();
    compose::register();
    terminal::register();
    health::register();
    handle("internal:runner.stopAllForQuit", |_a: Args| async move {
        stop_everything(STOP_BUDGET).await;
        Ok(Value::Null)
    });
}

/// Start background work (pollers, servers). Called once after the window exists.
pub async fn start() {
    system::start_polling();
    // warm the refreshed-PATH cache (registry read via PowerShell) so the first
    // dev-server / terminal spawn doesn't wait for it
    drop(tokio::task::spawn_blocking(devflow_sys::env::refreshed_path));
}

/// Stop background work / child processes. Called once on quit.
pub async fn shutdown() {
    stop_everything(STOP_BUDGET).await;
}

/// Stop the stats poller, drop queued health scans, then kill every child
/// (dev servers / builds / scripts, PTY sessions, compose + health commands)
/// concurrently and wait until they are gone or the budget runs out.
async fn stop_everything(budget: Duration) {
    util::QUITTING.store(true, Ordering::SeqCst);
    system::stop_polling();
    health::cancel_queue();
    let deadline = Instant::now() + budget;
    let all = async {
        tokio::join!(
            runner::stop_all_children(deadline),
            terminal::dispose_all(deadline),
            util::kill_all_aux(deadline),
        );
    };
    // hard cap in case a kill itself hangs
    let _ = tokio::time::timeout(budget + Duration::from_millis(500), all).await;
}

/// End-to-end checks against real processes (node + ConPTY). Ignored by
/// default: `cargo test -p devflow-runner -- --ignored e2e --nocapture`.
#[cfg(test)]
mod e2e {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use devflow_core::types::Project;
    use devflow_core::{call, json, store, Value};
    use parking_lot::Mutex;
    use serde_json::Map;

    use crate::runner::{get_logs, runtime_snapshot, Status};

    fn temp_project(root: &Path) -> Project {
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::create_dir_all(root.join("dist")).unwrap();
        let pkg = json!({ "name": "e2e", "scripts": { "dev": "node server.js", "hello": "node -e \"console.log('hello from script')\"" } });
        std::fs::write(root.join("package.json"), pkg.to_string()).unwrap();
        std::fs::write(
            root.join("server.js"),
            "const http=require('http');const s=http.createServer((q,r)=>r.end('ok'));\
             s.listen(0,'127.0.0.1',()=>{console.log('ready - Local: http://localhost:'+s.address().port+'/')});",
        )
        .unwrap();
        Project {
            id: "e2e-project".into(),
            name: "E2E".into(),
            path: root.to_string_lossy().into_owned(),
            framework: "node".into(),
            frameworks: vec![],
            run_command: "node server.js".into(),
            build_command: "node -e \"console.log('built')\"".into(),
            output_dir: "dist".into(),
            preferred_port: None,
            default_port: 0,
            env: Map::new(),
            created_at: 0,
            package_manager: None,
            auto_start: None,
            pinned_scripts: None,
            node_version: None,
            node_manager: None,
            compose_file: None,
            compose_profile: None,
            compose_auto_start: None,
            local_slug: None,
            extra: Map::new(),
        }
    }

    fn log_texts(id: &str) -> Vec<String> {
        get_logs(id).into_iter().map(|l| l.text).collect()
    }

    async fn wait_for(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + timeout;
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn id(v: &str) -> Vec<Value> {
        vec![Value::from(v)]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn e2e_runner_and_terminal() {
        let base = std::env::temp_dir().join(format!("devflow-runner-e2e-{}", std::process::id()));
        devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: base.join("data") }));
        let p = temp_project(&base.join("proj"));
        store::add_project(p.clone());
        super::register();

        let statuses: Arc<Mutex<Vec<Value>>> = Arc::default();
        let term_data: Arc<Mutex<String>> = Arc::default();
        let term_exit: Arc<Mutex<Vec<Value>>> = Arc::default();
        {
            let s = statuses.clone();
            devflow_core::subscribe("runner:status", move |a| s.lock().push(a[1].clone()));
            let d = term_data.clone();
            devflow_core::subscribe("term:data", move |a| d.lock().push_str(a[1].as_str().unwrap_or("")));
            let e = term_exit.clone();
            devflow_core::subscribe("term:exit", move |a| e.lock().push(a[1].clone()));
        }

        // ---- dev server: start → running (URL detected) → stop
        let res = call("runner:start", id(&p.id)).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        let again = call("runner:start", id(&p.id)).await.unwrap();
        assert_eq!(again["error"], "Project is already running");
        wait_for("running", Duration::from_secs(20), || statuses.lock().iter().any(|s| s["status"] == "running")).await;
        let rt = call("runner:getRuntime", vec![]).await.unwrap();
        let info = &rt[&p.id];
        let port = info["port"].as_u64().unwrap();
        assert_eq!(info["url"], format!("http://localhost:{port}/"));
        assert!(devflow_core::runtime::running_dev_pids().contains_key(&p.id));
        let texts = log_texts(&p.id);
        assert!(texts.iter().any(|t| t == "$ node server.js"), "{texts:?}");
        assert!(texts.iter().any(|t| t.starts_with("ready - Local: http://localhost:")), "{texts:?}");

        let procs = call("system:devProcesses", vec![]).await.unwrap();
        assert!(
            procs["processes"].as_array().unwrap().iter().any(|d| d["managedProjectId"] == p.id.as_str()),
            "managed dev server missing from system:devProcesses"
        );

        let res = call("runner:stop", id(&p.id)).await.unwrap();
        assert_eq!(res["ok"], true);
        let rt = call("runner:getRuntime", vec![]).await.unwrap();
        assert_eq!(rt[&p.id]["status"], "stopped", "{rt}");
        assert!(rt[&p.id].get("port").is_none());
        assert!(!devflow_core::runtime::running_dev_pids().contains_key(&p.id));
        assert!(log_texts(&p.id).iter().any(|t| t.starts_with("Process exited with code")));

        // ---- build + script
        let res = call("runner:build", id(&p.id)).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        wait_for("build done", Duration::from_secs(20), || {
            runtime_snapshot().get(&p.id).is_some_and(|r| r.status == Status::Stopped && r.exit_code == Some(Some(0)))
        })
        .await;
        let res = call("runner:runScript", vec![Value::from(p.id.clone()), Value::from("hello")]).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        wait_for("script done", Duration::from_secs(20), || {
            log_texts(&p.id).iter().any(|t| t.starts_with("Script \"hello\" finished with code 0"))
        })
        .await;
        let texts = log_texts(&p.id);
        assert!(texts.iter().any(|t| t == "built"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "hello from script"), "{texts:?}");
        assert!(texts.iter().any(|t| t.starts_with("Build output: ")), "{texts:?}");

        // ---- terminal session (free plan: 1 session)
        let opts = json!({ "projectId": p.id, "cwd": p.path, "shell": "cmd", "cols": 100, "rows": 30 });
        let res = call("term:create", vec![opts]).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        let sid = res["sessionId"].as_str().unwrap().to_string();
        let second = call("term:create", vec![json!({ "cwd": "", "shell": "cmd" })]).await.unwrap();
        assert_eq!(second["error"], "free_limit");
        let listed = call("term:list", id(&p.id)).await.unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["title"], "cmd");
        wait_for("prompt", Duration::from_secs(10), || term_data.lock().contains('>')).await;
        call("term:write", vec![Value::from(sid.clone()), Value::from("echo hi\r")]).await.unwrap();
        call("term:resize", vec![Value::from(sid.clone()), Value::from(120), Value::from(40)]).await.unwrap();
        wait_for("echo output", Duration::from_secs(10), || {
            let d = term_data.lock();
            d.find("echo").is_some_and(|i| d[i + 4..].matches("hi").count() >= 2)
        })
        .await;
        let buf = call("term:getBuffer", id(&sid)).await.unwrap();
        assert!(buf.as_str().unwrap().contains("echo"));
        assert!(!buf.as_str().unwrap().contains("\x1b[6n"), "initial DSR must be answered in the backend");
        call("term:dispose", id(&sid)).await.unwrap();
        wait_for("term:exit", Duration::from_secs(10), || !term_exit.lock().is_empty()).await;
        assert!(call("term:list", vec![Value::Null]).await.unwrap().as_array().unwrap().is_empty());

        // ---- quit path: a dev server + a terminal, all gone within the budget
        let res = call("runner:start", id(&p.id)).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        let res = call("term:create", vec![json!({ "shell": "powershell" })]).await.unwrap();
        assert_eq!(res["ok"], true, "{res}");
        tokio::time::sleep(Duration::from_millis(800)).await;
        let t0 = Instant::now();
        call("internal:runner.stopAllForQuit", vec![]).await.unwrap();
        eprintln!("stopAllForQuit took {:?}", t0.elapsed());
        assert!(t0.elapsed() < Duration::from_secs(6));
        assert!(devflow_core::runtime::running_dev_pids().is_empty());
        assert!(call("term:list", vec![Value::Null]).await.unwrap().as_array().unwrap().is_empty());
        assert_eq!(term_exit.lock().len(), 2);
        assert_eq!(runtime_snapshot()[&p.id].status, Status::Stopped);

        let _ = std::fs::remove_dir_all(&base);
    }
}
