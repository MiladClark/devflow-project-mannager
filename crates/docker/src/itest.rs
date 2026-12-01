//! Checks against a real Docker Engine (Docker Desktop must be running).
//! Ignored by default:
//!
//! ```text
//! cargo test -p devflow-docker -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Only the local image `redis:7-alpine` is used for containers (pulled if
//! missing); `alpine:3.20` is pulled to exercise `docker:pull` and removed
//! again when it was not present before. Everything created is named
//! `devflow-test-*` and removed at the end — also when an assertion fails.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bollard::models::{ContainerCreateBody, HealthConfig, HostConfig, PortBinding, VolumeCreateRequest};
use bollard::query_parameters::{CreateContainerOptions, InspectImageOptions};
use devflow_core::{call, json, Value};
use parking_lot::Mutex;

use crate::client::{docker, NOT_RUNNING};

const REDIS: &str = "redis:7-alpine";
const ALPINE: &str = "alpine:3.20";

/// Removes every resource the test created, even after a panic.
#[derive(Default)]
struct Cleanup {
    containers: Mutex<Vec<String>>,
    volumes: Mutex<Vec<String>>,
    compose: Mutex<Option<(String, PathBuf)>>,
    images: Mutex<Vec<String>>,
    dirs: Mutex<Vec<PathBuf>>,
}

fn docker_cli(args: &[&str]) -> devflow_core::proc::Output {
    let exe = devflow_sys::env::which("docker").unwrap_or_else(|| "docker".into());
    devflow_core::proc::run_blocking(&exe, args, None, Duration::from_secs(120))
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some((project, file)) = self.compose.lock().take() {
            let f = file.to_string_lossy().into_owned();
            let out = docker_cli(&["compose", "-p", &project, "-f", &f, "down", "-v", "--remove-orphans"]);
            eprintln!("cleanup: compose down {project}: {}", if out.ok() { "ok".into() } else { out.combined() });
        }
        for c in self.containers.lock().drain(..) {
            let out = docker_cli(&["rm", "-f", "-v", &c]);
            eprintln!("cleanup: rm -f {c}: {}", if out.ok() { "ok".into() } else { out.combined() });
        }
        for v in self.volumes.lock().drain(..) {
            let out = docker_cli(&["volume", "rm", "-f", &v]);
            eprintln!("cleanup: volume rm {v}: {}", if out.ok() { "ok".into() } else { out.combined() });
        }
        for i in self.images.lock().drain(..) {
            let out = docker_cli(&["rmi", &i]);
            eprintln!("cleanup: rmi {i}: {}", if out.ok() { "ok".into() } else { out.combined() });
        }
        for d in self.dirs.lock().drain(..) {
            let _ = std::fs::remove_dir_all(d);
        }
        let left = docker_cli(&["ps", "-a", "--filter", "name=devflow-test-", "--format", "{{.Names}}"]);
        eprintln!("cleanup: remaining devflow-test-* containers: {:?}", left.stdout.trim());
    }
}

async fn wait_until<F, Fut>(what: &str, timeout: Duration, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let end = Instant::now() + timeout;
    loop {
        if f().await {
            return;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn image_present(image: &str) -> bool {
    docker().await.unwrap().inspect_image(image, None::<InspectImageOptions>).await.is_ok()
}

async fn ensure_redis_image() {
    if !image_present(REDIS).await {
        let r = call("docker:pull", vec![json!(REDIS)]).await.unwrap();
        assert_eq!(r["ok"], true, "pulling {REDIS} failed (Docker Hub reachable?): {r}");
        eprintln!("pulled {REDIS}");
    }
}

async fn create(name: &str, body: ContainerCreateBody, cleanup: &Cleanup) -> String {
    cleanup.containers.lock().push(name.to_string());
    let opts = CreateContainerOptions { name: Some(name.to_string()), platform: String::new() };
    docker().await.unwrap().create_container(Some(opts), body).await.expect("create container").id
}

/// Register a container's volumes for cleanup — images like redis declare
/// `VOLUME /data`, so containers get anonymous volumes that survive a
/// `docker:action remove` (which uses `v=false`).
async fn track_volumes(cleanup: &Cleanup, container: &str) {
    let c = docker().await.unwrap().inspect_container(container, None).await.expect("inspect for volumes");
    for m in c.mounts.unwrap_or_default() {
        if let (Some("volume"), Some(n)) = (m.typ.as_deref(), m.name.filter(|n| !n.is_empty())) {
            let mut v = cleanup.volumes.lock();
            if !v.contains(&n) {
                v.push(n);
            }
        }
    }
}

async fn c(channel: &str, args: Vec<Value>) -> Value {
    call(channel, args).await.unwrap_or_else(|e| panic!("{channel} rejected: {e}"))
}

fn find<'a>(list: &'a Value, name: &str) -> Option<&'a Value> {
    list.as_array().and_then(|a| a.iter().find(|x| x["name"] == name))
}

#[derive(Default)]
struct Seen {
    changed: usize,
    logs: Vec<(String, Value)>,
    pulls: Vec<Value>,
    term: String,
    term_exit: Vec<Value>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn engine_e2e() {
    let base = std::env::temp_dir().join(format!("devflow-docker-e2e-{}", std::process::id()));
    devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: base.join("data") }));
    crate::register();
    devflow_runner::register(); // real term:create (ConPTY) for docker:shell
    crate::events::start();

    let cleanup = Cleanup::default();
    cleanup.dirs.lock().push(base.clone());
    let seen: Arc<Mutex<Seen>> = Arc::default();
    {
        let s = seen.clone();
        devflow_core::subscribe("docker:changed", move |_| s.lock().changed += 1);
        let s = seen.clone();
        devflow_core::subscribe("docker:containerLog", move |a| {
            s.lock().logs.push((a[0].as_str().unwrap_or("").to_string(), a[1].clone()))
        });
        let s = seen.clone();
        devflow_core::subscribe("docker:pullProgress", move |a| s.lock().pulls.push(a[0].clone()));
        let s = seen.clone();
        devflow_core::subscribe("term:data", move |a| s.lock().term.push_str(a[1].as_str().unwrap_or("")));
        let s = seen.clone();
        devflow_core::subscribe("term:exit", move |a| s.lock().term_exit.push(a[1].clone()));
    }

    // ---- context: this computer; bad / unknown hosts are refused without switching
    assert_eq!(c("docker:context", vec![]).await, Value::Null);
    let unknown = c("docker:setContext", vec![json!("devflow-test-nohost")]).await;
    assert_eq!(unknown, json!({ "ok": false, "error": "Unknown remote host: devflow-test-nohost" }));
    assert_eq!(c("docker:setContext", vec![json!("../x")]).await["error"], "Invalid remote host id");
    assert_eq!(c("docker:setContext", vec![Value::Null]).await, json!({ "ok": true }));
    assert_eq!(c("docker:context", vec![]).await, Value::Null);

    // ---- overview
    let ov = c("docker:overview", vec![]).await;
    eprintln!("overview: {ov}");
    assert_eq!(ov["status"]["installed"], true);
    assert_eq!(ov["status"]["running"], true, "Docker Desktop must be running for this test");
    assert!(ov["status"]["version"].as_str().is_some_and(|v| !v.is_empty()));
    assert!(ov["networks"].as_u64().unwrap() >= 3); // bridge, host, none
    let disk = &ov["disk"];
    assert!(disk.is_object(), "system df summary missing: {ov}");
    assert!(disk["imagesBytes"].as_u64().unwrap() > 0);
    // `system df` is cached: a second overview doesn't walk the data root again
    let t = Instant::now();
    let ov2 = c("docker:overview", vec![]).await;
    eprintln!("cached overview took {:?}", t.elapsed());
    assert_eq!(ov2["disk"], ov["disk"]);
    assert!(t.elapsed() < Duration::from_secs(2));

    ensure_redis_image().await;
    let pid = std::process::id();
    let redis_name = format!("devflow-test-redis-{pid}");
    let ticker_name = format!("devflow-test-ticker-{pid}");
    let vol = format!("devflow-test-vol-{pid}");

    // ---- containers: a redis with a volume, a published port and a healthcheck
    cleanup.volumes.lock().push(vol.clone());
    docker()
        .await
        .unwrap()
        .create_volume(VolumeCreateRequest { name: Some(vol.clone()), ..Default::default() })
        .await
        .expect("create volume");
    let redis_id = create(
        &redis_name,
        ContainerCreateBody {
            image: Some(REDIS.into()),
            env: Some(vec!["REDIS_PASSWORD=secret-value".into(), "FOO=bar".into()]),
            labels: Some(HashMap::from([("devflow.test".to_string(), "1".to_string())])),
            healthcheck: Some(HealthConfig {
                test: Some(vec!["CMD".into(), "redis-cli".into(), "ping".into()]),
                interval: Some(1_000_000_000),
                timeout: Some(2_000_000_000),
                retries: Some(3),
                ..Default::default()
            }),
            host_config: Some(HostConfig {
                port_bindings: Some(HashMap::from([(
                    "6379/tcp".to_string(),
                    Some(vec![PortBinding { host_ip: Some("127.0.0.1".into()), host_port: Some(String::new()) }]),
                )])),
                binds: Some(vec![format!("{vol}:/data")]),
                ..Default::default()
            }),
            ..Default::default()
        },
        &cleanup,
    )
    .await;

    let changed_before = seen.lock().changed;
    let r = c("docker:action", vec![json!(redis_id), json!("start")]).await;
    assert_eq!(r, json!({ "ok": true }));
    wait_until("docker:changed after start", Duration::from_secs(5), || {
        let s = seen.clone();
        async move { s.lock().changed > changed_before }
    })
    .await;

    // list
    let list = c("docker:containersAll", vec![]).await;
    let me = find(&list, &redis_name).expect("test container listed").clone();
    eprintln!("summary: {me}");
    assert_eq!(me["id"], redis_id.as_str());
    assert_eq!(me["state"], "running");
    assert_eq!(me["engine"], "redis");
    assert_eq!(me["sourceId"], format!("docker:{redis_name}"));
    assert_eq!(me["image"], REDIS);
    assert_eq!(me["networks"], json!(["bridge"]));
    assert!(me["composeProject"].is_null());
    let port = &me["ports"][0];
    assert_eq!((port["containerPort"].as_u64(), port["hostIp"].as_str()), (Some(6379), Some("127.0.0.1")));
    assert!(port["hostPort"].as_u64().unwrap() > 0);
    assert!(me["createdAt"].as_u64().unwrap() > 1_700_000_000_000);
    assert!(list.as_array().unwrap().iter().any(|x| x["state"] != "running"), "stopped containers are listed too");

    // health becomes healthy
    wait_until("healthy", Duration::from_secs(20), || async {
        let list = call("docker:containersAll", vec![]).await.unwrap();
        find(&list, &redis_name).is_some_and(|x| x["health"] == "healthy")
    })
    .await;

    // detail (by name, like the UI may)
    let d = c("docker:container", vec![json!(redis_name)]).await;
    eprintln!("detail: {d}");
    assert_eq!(d["id"], redis_id.as_str());
    assert!(d["status"].as_str().unwrap().starts_with("Up"));
    let env = d["env"].as_array().unwrap();
    let pw = env.iter().find(|e| e["key"] == "REDIS_PASSWORD").unwrap();
    assert_eq!((pw["value"].as_str(), pw["secret"].as_bool()), (Some("secret-value"), Some(true)));
    assert_eq!(env.iter().find(|e| e["key"] == "FOO").unwrap()["secret"], false);
    let mount = d["mounts"].as_array().unwrap().iter().find(|m| m["destination"] == "/data").unwrap();
    assert_eq!((mount["type"].as_str(), mount["source"].as_str(), mount["rw"].as_bool()), (Some("volume"), Some(vol.as_str()), Some(true)));
    assert_eq!(d["labels"]["devflow.test"], "1");
    assert!(d["ipAddresses"]["bridge"].as_str().is_some_and(|ip| ip.contains('.')));
    assert!(d["startedAt"].as_u64().unwrap() >= d["createdAt"].as_u64().unwrap());
    assert!(d["finishedAt"].is_null() && d["exitCode"].is_null());
    assert_eq!(d["platform"], "linux");
    assert_eq!(d["restartPolicy"], "no");
    assert!(d["entrypoint"].as_str().unwrap().contains("docker-entrypoint.sh"));
    assert_eq!(d["command"], "redis-server");

    // stats
    let st = c("docker:stats", vec![]).await;
    let mine = st.as_array().unwrap().iter().find(|s| s["id"] == redis_id.as_str()).expect("stats for the test container");
    eprintln!("stats: {mine}");
    assert!(mine["memBytes"].as_u64().unwrap() > 0 && mine["memLimitBytes"].as_u64().unwrap() > 0);
    assert!(mine["pids"].as_u64().unwrap() >= 1);
    assert!(mine["cpuPercent"].as_f64().unwrap() >= 0.0);

    // logs (tail)
    let logs = c("docker:logs", vec![json!(redis_id), json!(50)]).await;
    let lines = logs.as_array().unwrap();
    assert!(!lines.is_empty() && lines.len() <= 50);
    assert!(lines.iter().any(|l| l["text"].as_str().unwrap().contains("Ready to accept connections")), "{logs}");
    assert!(lines.iter().all(|l| l["ts"].as_u64().unwrap() > 1_700_000_000_000 && l["stream"] == "out"));
    let two = c("docker:logs", vec![json!(redis_id), json!(2)]).await;
    assert_eq!(two.as_array().unwrap().len(), 2);

    // ---- follow logs: ref-counted, stops on off / container stop
    let ticker_id = create(
        &ticker_name,
        ContainerCreateBody {
            image: Some(REDIS.into()),
            entrypoint: Some(vec!["sh".into(), "-c".into()]),
            cmd: Some(vec!["trap 'exit 0' TERM; i=0; while true; do i=$((i+1)); echo tick $i; echo warn $i >&2; sleep 0.3; done".into()]),
            stop_timeout: Some(2),
            ..Default::default()
        },
        &cleanup,
    )
    .await;
    track_volumes(&cleanup, &ticker_id).await;
    assert_eq!(c("docker:action", vec![json!(ticker_id), json!("start")]).await["ok"], true);
    c("docker:followLogs", vec![json!(ticker_id), json!(true)]).await;
    c("docker:followLogs", vec![json!(ticker_id), json!(true)]).await; // second viewer
    assert_eq!(crate::logs::active_follows(), 1);
    wait_until("followed tick lines", Duration::from_secs(10), || {
        let s = seen.clone();
        let id = ticker_id.clone();
        async move {
            let s = s.lock();
            let mine: Vec<&Value> = s.logs.iter().filter(|(c, _)| *c == id).map(|(_, l)| l).collect();
            mine.iter().any(|l| l["stream"] == "out" && l["text"].as_str().unwrap().starts_with("tick "))
                && mine.iter().any(|l| l["stream"] == "err" && l["text"].as_str().unwrap().starts_with("warn "))
        }
    })
    .await;
    c("docker:followLogs", vec![json!(ticker_id), json!(false)]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(crate::logs::active_follows(), 1, "one viewer left → still streaming");
    c("docker:followLogs", vec![json!(ticker_id), json!(false)]).await;
    wait_until("follow stopped at ref-count 0", Duration::from_secs(3), || async { crate::logs::active_follows() == 0 }).await;
    let n_after_off = seen.lock().logs.len();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(seen.lock().logs.len(), n_after_off, "no lines after the last viewer left");
    // an `off` that arrives while the `on` is still checking the container
    // (quick view switches, React mount/unmount/mount) must not leak a stream
    let (on, off) = tokio::join!(crate::logs::follow(&ticker_id, true), crate::logs::follow(&ticker_id, false));
    on.unwrap();
    off.unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(crate::logs::active_follows(), 0, "on/off race leaked a follow stream");
    // the stream also ends when the container stops
    c("docker:followLogs", vec![json!(ticker_id), json!(true)]).await;
    assert_eq!(c("docker:action", vec![json!(ticker_id), json!("stop")]).await["ok"], true);
    wait_until("follow ended by container stop", Duration::from_secs(10), || async { crate::logs::active_follows() == 0 }).await;
    assert!(seen.lock().logs.iter().any(|(c, l)| *c == ticker_id && l["stream"] == "sys"));
    assert!(call("docker:followLogs", vec![json!("devflow-test-nope"), json!(true)]).await.is_err());

    // ---- shell in a real ConPTY (redis:alpine has no bash → sh)
    let sh = c("docker:shell", vec![json!(redis_id), Value::Null]).await;
    eprintln!("shell: {sh}");
    assert_eq!(sh["ok"], true, "{sh}");
    let sid = sh["sessionId"].as_str().unwrap().to_string();
    let listed = c("term:list", vec![Value::Null]).await;
    let sess = listed.as_array().unwrap().iter().find(|s| s["sessionId"] == sid.as_str()).unwrap().clone();
    assert_eq!((sess["shell"].as_str(), sess["title"].as_str()), (Some("custom"), Some(format!("{redis_name} (sh)").as_str())));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    c("term:write", vec![json!(sid), json!("echo devflow-$((6*7)) && cat /etc/alpine-release\r")]).await;
    wait_until("shell output", Duration::from_secs(15), || {
        let s = seen.clone();
        async move { s.lock().term.contains("devflow-42") }
    })
    .await;
    c("term:write", vec![json!(sid), json!("exit\r")]).await;
    wait_until("term:exit", Duration::from_secs(10), || {
        let s = seen.clone();
        async move { !s.lock().term_exit.is_empty() }
    })
    .await;
    // explicit shell + validation
    let bad = c("docker:shell", vec![json!(redis_id), json!("sh; rm -rf /")]).await;
    assert_eq!(bad, json!({ "ok": false, "error": "Invalid shell" }));
    let stopped = c("docker:shell", vec![json!(ticker_id), Value::Null]).await;
    assert_eq!(stopped, json!({ "ok": false, "error": "Container is not running" }));
    let sh2 = c("docker:shell", vec![json!(redis_id), json!("redis-cli")]).await;
    assert_eq!(sh2["ok"], true, "{sh2}");
    c("term:dispose", vec![sh2["sessionId"].clone()]).await;

    // ---- lifecycle actions
    let act = |a: &'static str| {
        let id = redis_id.clone();
        async move { c("docker:action", vec![json!(id), json!(a)]).await }
    };
    let state = || {
        let n = redis_name.clone();
        async move { find(&c("docker:containersAll", vec![]).await, &n).map(|x| x["state"].clone()) }
    };
    assert_eq!(act("pause").await["ok"], true);
    assert_eq!(state().await, Some(json!("paused")));
    let paused_shell = c("docker:shell", vec![json!(redis_id), Value::Null]).await;
    assert_eq!(paused_shell["error"], "Container is paused");
    assert_eq!(act("unpause").await["ok"], true);
    assert_eq!(state().await, Some(json!("running")));
    assert_eq!(act("restart").await["ok"], true);
    assert_eq!(state().await, Some(json!("running")));
    let busy = act("remove").await;
    eprintln!("remove running: {busy}");
    assert_eq!(busy["ok"], false);
    assert!(busy["error"].as_str().unwrap().to_lowercase().contains("running"), "{busy}");
    assert_eq!(act("kill").await["ok"], true);
    let killed = c("docker:container", vec![json!(redis_id)]).await;
    assert_eq!(killed["state"], "exited");
    assert_eq!(killed["exitCode"], 137);
    assert!(killed["finishedAt"].as_u64().is_some());
    let nope = c("docker:action", vec![json!("devflow-test-nope"), json!("start")]).await;
    eprintln!("start missing: {nope}");
    assert_eq!(nope["ok"], false);
    assert!(nope["error"].as_str().unwrap().contains("No such container"), "{nope}");
    assert_eq!(c("docker:action", vec![json!("bad id"), json!("start")]).await["error"], "Invalid container id");
    assert_eq!(c("docker:action", vec![json!(redis_id), json!("exec")]).await["error"], "Unknown container action: exec");
    assert!(call("docker:container", vec![json!("../etc")]).await.is_err());

    // ---- images / volumes / networks
    let imgs = c("docker:images", vec![]).await;
    let redis_img = imgs
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["repoTags"].as_array().unwrap().iter().any(|t| t == REDIS))
        .expect("redis image listed");
    assert!(redis_img["containers"].as_u64().unwrap() >= 2 && redis_img["sizeBytes"].as_u64().unwrap() > 0);
    assert_eq!(redis_img["dangling"], false);
    let vols = c("docker:volumes", vec![]).await;
    let v = vols.as_array().unwrap().iter().find(|v| v["name"] == vol.as_str()).expect("test volume listed").clone();
    eprintln!("volume: {v}");
    assert_eq!(v["usedBy"], json!([redis_name]));
    assert_eq!(v["driver"], "local");
    assert!(v["createdAt"].as_u64().is_some());
    let in_use = c("docker:removeVolume", vec![json!(vol)]).await;
    eprintln!("remove volume in use: {in_use}");
    assert_eq!(in_use["ok"], false);
    assert!(in_use["error"].as_str().unwrap().contains("in use"), "{in_use}");
    let nets = c("docker:networks", vec![]).await;
    let bridge = nets.as_array().unwrap().iter().find(|n| n["name"] == "bridge").unwrap();
    assert_eq!(bridge["driver"], "bridge");
    assert!(bridge["subnet"].as_str().is_some_and(|s| s.contains('/')));
    assert!(bridge["containers"].as_array().unwrap().iter().any(|c| c == redis_name.as_str()));

    // remove the containers through the API, then the volume
    assert_eq!(act("remove").await, json!({ "ok": true }));
    assert_eq!(c("docker:action", vec![json!(ticker_id), json!("remove")]).await["ok"], true);
    assert!(find(&c("docker:containersAll", vec![]).await, &redis_name).is_none());
    assert_eq!(c("docker:removeVolume", vec![json!(vol)]).await, json!({ "ok": true }));
    assert_eq!(c("docker:removeVolume", vec![json!("../x")]).await["error"], "Invalid volume name");

    // ---- compose: project created by the CLI, driven through docker:composeAction
    let proj = format!("devflow-test-compose-{pid}");
    let cdir = base.join("compose-proj");
    std::fs::create_dir_all(&cdir).unwrap();
    let cfile = cdir.join("compose.yml");
    std::fs::write(&cfile, format!("services:\n  cache:\n    image: {REDIS}\n    command: [\"redis-server\", \"--save\", \"\"]\n")).unwrap();
    *cleanup.compose.lock() = Some((proj.clone(), cfile.clone()));
    let p: devflow_core::types::Project = serde_json::from_value(json!({
        "id": "e2e-compose", "name": "E2E", "path": base.to_string_lossy(), "framework": "unknown"
    }))
    .unwrap();
    devflow_core::store::add_project(p);
    let created = docker_cli(&["compose", "-p", &proj, "-f", &cfile.to_string_lossy(), "create"]);
    assert!(created.ok(), "compose create: {}", created.combined());
    let ids = docker_cli(&["ps", "-aq", "--filter", &format!("label=com.docker.compose.project={proj}")]);
    for id in ids.stdout.split_whitespace() {
        track_volumes(&cleanup, id).await;
    }
    let projects = c("docker:composeProjects", vec![]).await;
    eprintln!("compose projects: {projects}");
    let cp = find(&projects, &proj).expect("compose project listed").clone();
    assert_eq!(cp["status"], "created(1)");
    assert_eq!(cp["projectId"], "e2e-compose");
    assert_eq!(cp["configFiles"].as_array().unwrap().len(), 1);
    let cstatus = |want: &'static str| {
        let proj = proj.clone();
        async move {
            let v = call("docker:composeProjects", vec![]).await.unwrap();
            find(&v, &proj).map(|p| p["status"].clone()) == Some(json!(want))
        }
    };
    for (action, want) in [("up", "running(1)"), ("stop", "exited(1)"), ("restart", "running(1)")] {
        let r = c("docker:composeAction", vec![json!(proj), json!(action)]).await;
        assert_eq!(r, json!({ "ok": true }), "compose {action}");
        wait_until(want, Duration::from_secs(10), || cstatus(want)).await;
    }
    let list = c("docker:containersAll", vec![]).await;
    let svc = list.as_array().unwrap().iter().find(|x| x["composeProject"] == proj.as_str()).unwrap();
    assert_eq!((svc["composeService"].as_str(), svc["engine"].as_str()), (Some("cache"), Some("redis")));
    let r = c("docker:composeAction", vec![json!(proj), json!("down")]).await;
    assert_eq!(r, json!({ "ok": true }));
    assert!(find(&c("docker:composeProjects", vec![]).await, &proj).is_none());
    let r = c("docker:composeAction", vec![json!(proj), json!("up")]).await;
    assert_eq!(r["error"], format!("Compose project not found: {proj}"));
    assert_eq!(c("docker:composeAction", vec![json!("Bad Name"), json!("up")]).await["error"], "Invalid compose project name");

    // ---- pull (alpine:3.20 only) + image removal
    let bad = c("docker:pull", vec![json!("alpine; rm -rf /")]).await;
    assert_eq!(bad["ok"], false);
    let had_alpine = image_present(ALPINE).await;
    let pulled = c("docker:pull", vec![json!(ALPINE)]).await;
    eprintln!("pull {ALPINE}: {pulled}");
    {
        let s = seen.lock();
        let mine: Vec<&Value> = s.pulls.iter().filter(|p| p["image"] == ALPINE).collect();
        eprintln!("pull progress events: {}", mine.len());
        let last = mine.last().expect("pull progress emitted");
        assert_eq!(last["done"], true);
        if pulled["ok"] == true {
            assert_eq!(last["percent"], 100.0);
            assert!(last["error"].is_null());
        } else {
            assert!(last["error"].as_str().is_some());
        }
    }
    if pulled["ok"] == true {
        if !had_alpine {
            cleanup.images.lock().push(ALPINE.to_string());
        }
        assert!(image_present(ALPINE).await);
        if !had_alpine {
            assert_eq!(c("docker:removeImage", vec![json!(ALPINE), json!(false)]).await, json!({ "ok": true }));
            cleanup.images.lock().clear();
            assert!(!image_present(ALPINE).await);
        }
    } else {
        eprintln!("NOTE: pulling {ALPINE} failed (registry unreachable?): {}", pulled["error"]);
    }
    let gone = c("docker:removeImage", vec![json!("devflow-test-nope:1"), json!(false)]).await;
    eprintln!("remove missing image: {gone}");
    assert_eq!(gone["ok"], false);
    assert!(gone["error"].as_str().unwrap().to_lowercase().contains("no such image"), "{gone}");
    assert_eq!(c("docker:prune", vec![json!("everything")]).await["error"], "Unknown prune target: everything");

    // ---- engine unreachable → friendly errors (points the client at a missing pipe)
    std::env::set_var("DOCKER_HOST", "npipe:////./pipe/devflow_test_no_such_engine");
    crate::client::reset_client();
    let ov = c("docker:overview", vec![]).await;
    assert_eq!(ov["status"]["running"], false);
    assert!(ov["disk"].is_null());
    assert_eq!(call("docker:containersAll", vec![]).await.unwrap_err(), NOT_RUNNING);
    assert_eq!(c("docker:action", vec![json!("x1"), json!("start")]).await["error"], NOT_RUNNING);
    assert_eq!(c("docker:stats", vec![]).await, json!([]));
    assert_eq!(c("docker:shell", vec![json!("x1"), Value::Null]).await["error"], NOT_RUNNING);
    std::env::remove_var("DOCKER_HOST");
    crate::client::reset_client();
    assert_eq!(c("docker:overview", vec![]).await["status"]["running"], true);

    eprintln!("docker:changed events seen: {}", seen.lock().changed);
    eprintln!("volumes to clean up: {:?}", cleanup.volumes.lock());
    crate::events::stop();
    drop(cleanup);
}

/// Captures the stats sample used by the unit tests:
/// `DEVFLOW_CAPTURE_STATS=1 cargo test -p devflow-docker -- --ignored capture_stats_sample`
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn capture_stats_sample() {
    ensure_redis_image_no_pull().await;
    let cleanup = Cleanup::default();
    let name = format!("devflow-test-stats-{}", std::process::id());
    let id = create(&name, ContainerCreateBody { image: Some(REDIS.into()), ..Default::default() }, &cleanup).await;
    let d = docker().await.unwrap();
    d.start_container(&id, None).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    // some CPU / network / memory activity inside the container
    let bench = docker_cli(&["exec", "-d", &name, "redis-benchmark", "-q", "-n", "200000", "-c", "20"]);
    assert!(bench.ok(), "{}", bench.combined());
    tokio::time::sleep(Duration::from_secs(2)).await;
    use futures::StreamExt;
    let opts = bollard::query_parameters::StatsOptions { stream: false, one_shot: false };
    let s = d.stats(&id, Some(opts)).next().await.unwrap().unwrap();
    let st = crate::stats::compute(&id, &s);
    eprintln!("computed: {st:?}");
    let cli = docker_cli(&["stats", "--no-stream", "--format", "{{.CPUPerc}} {{.MemUsage}} {{.NetIO}} {{.BlockIO}} {{.PIDs}}", &name]);
    eprintln!("docker stats: {}", cli.stdout.trim());
    if std::env::var("DEVFLOW_CAPTURE_STATS").is_ok() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/stats_redis_cgroup2.json");
        std::fs::write(&path, serde_json::to_string_pretty(&s).unwrap()).unwrap();
        eprintln!("wrote {}", path.display());
    }
    assert!(st.mem_bytes > 0 && st.pids > 0);
    drop(cleanup);
}

async fn ensure_redis_image_no_pull() {
    assert!(image_present(REDIS).await, "{REDIS} must be present locally");
}

/// The Containers workspace against a REMOTE engine (crates/remote tunnel).
///
/// ```text
/// set DEVFLOW_TEST_REMOTE_HOST=<saved host id>
/// set DEVFLOW_TEST_DATA_DIR=%APPDATA%\DevFlow Manager   (saved hosts, pinned keys, secrets)
/// rem optional, only on a NON-read-only host: create / start / stop / remove a devflow-test-remote-* container
/// set DEVFLOW_TEST_REMOTE_WRITE=1
/// set DEVFLOW_TEST_REMOTE_IMAGE=redis:7-alpine
/// cargo test -p devflow-docker -- --ignored --nocapture remote_engine_e2e
/// ```
///
/// The top-level files of the data dir are COPIED into a temp folder, so the
/// real store (incl. its `dockerContext`) is never modified. Read-only checks
/// run everywhere; writes only with `DEVFLOW_TEST_REMOTE_WRITE=1`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn remote_engine_e2e() {
    let Ok(host_id) = std::env::var("DEVFLOW_TEST_REMOTE_HOST") else {
        eprintln!("skipped: set DEVFLOW_TEST_REMOTE_HOST (and DEVFLOW_TEST_DATA_DIR)");
        return;
    };
    let base = std::env::temp_dir().join(format!("devflow-docker-remote-{}", std::process::id()));
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    if let Ok(src) = std::env::var("DEVFLOW_TEST_DATA_DIR") {
        for e in std::fs::read_dir(&src).expect("DEVFLOW_TEST_DATA_DIR").flatten() {
            if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                std::fs::copy(e.path(), data.join(e.file_name())).unwrap();
            }
        }
    }
    devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: data }));
    devflow_remote::register();
    devflow_remote::start().await;
    crate::register();
    devflow_runner::register();
    crate::events::start();
    let cleanup = Cleanup::default();
    cleanup.dirs.lock().push(base.clone());

    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    for ch in ["docker:contextChanged", "docker:changed"] {
        let s = seen.clone();
        devflow_core::subscribe(ch, move |a| s.lock().push((ch.to_string(), a.first().cloned().unwrap_or(Value::Null))));
    }
    let term: Arc<Mutex<String>> = Arc::default();
    {
        let t = term.clone();
        devflow_core::subscribe("term:data", move |a| t.lock().push_str(a[1].as_str().unwrap_or("")));
    }

    // ---- switch to the server
    assert!(devflow_remote::host(&host_id).is_some(), "host {host_id} not found in the copied store");
    assert_eq!(c("docker:context", vec![]).await, Value::Null);
    let r = c("docker:setContext", vec![json!(host_id)]).await;
    eprintln!("setContext: {r}");
    assert_eq!(r, json!({ "ok": true }), "switching to {host_id} failed");
    assert_eq!(c("docker:context", vec![]).await, json!(host_id));
    {
        let s = seen.lock();
        let i = s.iter().position(|(ch, v)| ch == "docker:contextChanged" && *v == json!(host_id)).expect("contextChanged");
        assert!(s[i + 1..].iter().any(|(ch, _)| ch == "docker:changed"), "docker:changed after contextChanged");
    }

    // ---- reads
    let ov = c("docker:overview", vec![]).await;
    eprintln!("remote overview: {ov}");
    assert_eq!((ov["status"]["installed"].as_bool(), ov["status"]["running"].as_bool()), (Some(true), Some(true)));
    let list = c("docker:containersAll", vec![]).await;
    let prefix = format!("remote:{host_id}:docker:");
    for x in list.as_array().unwrap() {
        if x["engine"].is_null() {
            assert!(x["sourceId"].is_null());
        } else {
            assert_eq!(x["sourceId"], format!("{prefix}{}", x["name"].as_str().unwrap()), "{x}");
        }
    }
    eprintln!("remote containers: {}", list.as_array().unwrap().len());
    for ch in ["docker:images", "docker:volumes", "docker:networks", "docker:stats"] {
        assert!(c(ch, vec![]).await.is_array(), "{ch}");
    }
    let projects = c("docker:composeProjects", vec![]).await;
    eprintln!("remote compose projects: {projects}");
    assert!(projects.as_array().unwrap().iter().all(|p| p["projectId"].is_null()));

    let read_only = devflow_remote::is_read_only(&host_id);
    if read_only {
        for (ch, args) in [
            ("docker:action", vec![json!("devflow-test-x"), json!("restart")]),
            ("docker:prune", vec![json!("images")]),
            ("docker:pull", vec![json!("alpine:3.20")]),
            ("docker:removeVolume", vec![json!("devflow-test-x")]),
            ("docker:removeImage", vec![json!("devflow-test-x:1"), json!(false)]),
            ("docker:composeAction", vec![json!("devflow-test-x"), json!("up")]),
        ] {
            let r = c(ch, args).await;
            assert_eq!(r["ok"], false, "{ch}");
            assert!(r["error"].as_str().unwrap().contains("read-only"), "{ch}: {r}");
        }
    }

    // ---- logs / follow / shell on a running container (ssh -t … docker exec -it)
    let running = list.as_array().unwrap().iter().find(|x| x["state"] == "running").cloned();
    let write = std::env::var("DEVFLOW_TEST_REMOTE_WRITE").is_ok() && !read_only;
    let test_name = format!("devflow-test-remote-{}", std::process::id());
    let target = if write {
        let image = std::env::var("DEVFLOW_TEST_REMOTE_IMAGE").unwrap_or_else(|_| REDIS.to_string());
        let pulled = c("docker:pull", vec![json!(image)]).await;
        assert_eq!(pulled["ok"], true, "remote pull: {pulled}");
        let d = docker().await.unwrap();
        let opts = CreateContainerOptions { name: Some(test_name.clone()), platform: String::new() };
        let body = ContainerCreateBody { image: Some(image), ..Default::default() };
        let id = d.create_container(Some(opts), body).await.expect("remote create").id;
        assert_eq!(c("docker:action", vec![json!(id), json!("start")]).await, json!({ "ok": true }));
        Some(json!({ "id": id, "name": test_name }))
    } else {
        running
    };
    let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async {
        if let Some(t) = &target {
            let id = t["id"].as_str().unwrap().to_string();
            let d = c("docker:container", vec![json!(id)]).await;
            assert_eq!(d["id"], id.as_str());
            assert!(c("docker:logs", vec![json!(id), json!(20)]).await.is_array());
            c("docker:followLogs", vec![json!(id), json!(true)]).await;
            assert_eq!(crate::logs::active_follows(), 1);
            c("docker:followLogs", vec![json!(id), json!(false)]).await;
            let sh = c("docker:shell", vec![json!(id), Value::Null]).await;
            eprintln!("remote shell: {sh}");
            assert_eq!(sh["ok"], true, "{sh}");
            let sid = sh["sessionId"].as_str().unwrap().to_string();
            let listed = c("term:list", vec![Value::Null]).await;
            let s = listed.as_array().unwrap().iter().find(|s| s["sessionId"] == sid.as_str()).unwrap().clone();
            assert_eq!(s["title"], format!("{} @ {}", t["name"].as_str().unwrap(), crate::context::host_name(&host_id)));
            tokio::time::sleep(Duration::from_secs(3)).await;
            c("term:write", vec![json!(sid), json!("echo devflow-$((6*7))\r")]).await;
            wait_until("remote shell output", Duration::from_secs(20), || {
                let t = term.clone();
                async move { t.lock().contains("devflow-42") }
            })
            .await;
            c("term:dispose", vec![json!(sid)]).await;
            if write {
                assert_eq!(c("docker:action", vec![json!(id), json!("stop")]).await["ok"], true);
                assert_eq!(c("docker:action", vec![json!(id), json!("remove")]).await, json!({ "ok": true }));
            }
        } else {
            eprintln!("no running container on the server: logs/shell checks skipped");
        }
    }))
    .await;
    if write {
        // best effort, also after a failed assertion (anonymous volumes included)
        let _ = devflow_remote::exec(&host_id, &format!("docker rm -f -v {test_name}"), Duration::from_secs(60)).await;
    }

    // ---- back to this computer
    assert_eq!(c("docker:setContext", vec![Value::Null]).await, json!({ "ok": true }));
    assert_eq!(c("docker:context", vec![]).await, Value::Null);
    assert!(seen.lock().iter().any(|(ch, v)| ch == "docker:contextChanged" && v.is_null()));
    crate::events::stop();
    drop(cleanup);
    if let Err(p) = outcome {
        std::panic::resume_unwind(p);
    }
}
