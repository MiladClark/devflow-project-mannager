//! End-to-end checks of the registered channels through `devflow_core::call`
//! with a headless host and a private store file. Everything that touches the
//! global store/license lives in this ONE test so nothing races.

use devflow_core::host::{set_host, NullHost};
use devflow_core::license::{self, LicenseSnapshot};
use devflow_core::types::{Entitlements, UNLIMITED};
use devflow_core::{call, handle, json, store, Args, Value};

use crate::detect::tests::TempDir;

async fn c(channel: &str, args: Vec<Value>) -> Value {
    call(channel, args).await.unwrap_or_else(|e| panic!("{channel}: {e}"))
}

fn set_license(ent: Entitlements, guest: bool) {
    license::publish(LicenseSnapshot { entitlements: ent, guest, ..LicenseSnapshot::default() });
}

fn write_pkg(dir: &std::path::Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("package.json"), format!(r#"{{"name":"{name}","scripts":{{"dev":"vite"}}}}"#)).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channels_end_to_end() {
    let data = TempDir::new("store");
    set_host(Box::new(NullHost { data_dir: data.0.clone() }));
    crate::register();
    set_license(Entitlements::free(), false);

    let work = TempDir::new("work");
    let app = work.path().join("my-app");
    write_pkg(&app, "My App");
    let app_s = app.to_string_lossy().into_owned();

    // ---- import (internal channel used by the scaffolder)
    let r = c("internal:projects.importFromPath", vec![json!(app_s)]).await;
    assert_eq!(r["ok"], true);
    assert!(r.get("error").is_none());
    let id = r["project"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["project"]["localSlug"], "my-app");
    let again = c("internal:projects.importFromPath", vec![json!(app_s.to_uppercase())]).await;
    assert_eq!(again, json!({ "ok": false, "error": "This folder is already imported." }));
    assert_eq!(c("projects:list", vec![]).await.as_array().unwrap().len(), 1);
    assert_eq!(store::activity()[0].title, "Project Imported");

    // ---- update: gated autoStart, invalid slug, immutable keys stripped
    assert_eq!(c("projects:update", vec![json!(id), json!({ "autoStart": true })]).await, Value::Null);
    assert_eq!(c("projects:update", vec![json!(id), json!({ "localSlug": "Bad Slug!" })]).await, Value::Null);
    let up = c("projects:update", vec![json!(id), json!({ "path": "Z:\\nope", "id": "x", "runCommand": "npm start" })]).await;
    assert_eq!(up["runCommand"], "npm start");
    assert_eq!(up["path"], app_s.as_str());
    assert_eq!(up["id"], id.as_str());
    assert!(call("projects:update", vec![json!(id), json!(5)]).await.is_err());

    // ---- settings
    let before = c("settings:get", vec![]).await;
    assert_eq!(c("settings:update", vec![json!({ "preferredPackageManager": "foo", "closeToTray": true })]).await, before);
    assert_eq!(c("settings:update", vec![json!(null)]).await, before);
    let s = c("settings:update", vec![json!({ "preferredPackageManager": "pnpm" })]).await;
    assert_eq!(s["preferredPackageManager"], "pnpm");

    // ---- env files
    let w = c("env:write", vec![json!(id), json!(".env"), json!([{ "type": "pair", "key": "A", "value": "1", "raw": "" }])]).await;
    assert_eq!(w, json!({ "ok": true }));
    let rd = c("env:read", vec![json!(id), json!(".env")]).await;
    assert_eq!(rd["lines"][0], json!({ "type": "pair", "key": "A", "value": "1", "raw": "A=1" }));
    assert_eq!(c("env:read", vec![json!(id), json!("../.env")]).await["error"], "Invalid env file name");
    assert_eq!(c("env:read", vec![json!("missing"), json!(".env")]).await["error"], "Project not found");
    assert_eq!(c("env:write", vec![json!(id), json!(".env"), json!("x")]).await["error"], "Invalid content");
    assert_eq!(c("env:listFiles", vec![json!(id)]).await.as_array().unwrap().len(), 1);
    assert_eq!(c("env:listFiles", vec![json!("missing")]).await, json!([]));

    // ---- connections: save, apply, test
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let conn = json!({
        "id": "c1", "name": "Local PG", "projectId": id, "kind": "postgres", "host": "127.0.0.1", "port": port,
        "database": "app", "user": "u", "password": "p w", "sslMode": "prefer", "connectTimeout": 3,
        "extraParams": "", "envVarName": "DATABASE_URL", "envFile": ".env", "createdAt": 1
    });
    let list = c("connections:save", vec![conn.clone()]).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let ap = c("connections:apply", vec![conn.clone()]).await;
    assert_eq!(ap["ok"], true);
    assert!(ap.get("previous").is_none());
    let env_text = std::fs::read_to_string(app.join(".env")).unwrap();
    assert_eq!(env_text, format!("A=1\nDATABASE_URL=postgresql://u:p%20w@127.0.0.1:{port}/app?connect_timeout=3\n"));
    let ap2 = c("connections:apply", vec![conn.clone()]).await;
    assert_eq!(ap2["previous"], format!("postgresql://u:p%20w@127.0.0.1:{port}/app?connect_timeout=3").as_str());
    let detached = c("connections:apply", vec![json!({ "id": "z", "envVarName": "X" })]).await;
    assert_eq!(detached["error"], "Connection is not attached to a project.");
    let t = c("connections:test", vec![conn.clone()]).await;
    // port is listening and no Docker container can publish it (we hold it) → plain TCP success
    assert_eq!((t["ok"].clone(), t["method"].clone()), (json!(true), json!("tcp")), "{t}");
    assert!(t["message"].as_str().unwrap().starts_with("Port reachable in "));
    assert!(t["testedAt"].as_u64().unwrap() > 0);
    let saved = c("connections:list", vec![]).await;
    assert!(saved[0].get("lastTest").is_some(), "lastTest stored on the saved connection");
    drop(listener);

    // ---- backup import (post-dialog part)
    let backup = json!({
        "formatVersion": 1, "appVersion": "0.1.30", "exportedAt": "2026-01-01T00:00:00.000Z",
        "projects": [
            { "id": id, "name": "dup", "path": "x", "framework": "vite" },
            { "id": "p2", "name": "Gone", "path": "Z:\\definitely\\missing", "framework": "next" },
            { "name": "no id" }
        ],
        "connections": [{ "id": "c1" }, { "id": "c2", "kind": "mysql" }, { "nope": true }],
        "settings": { "trayProjectCount": 7, "reservedPorts": "bad" }
    });
    let denied = crate::backup::import_backup_value(&backup, "merge");
    assert_eq!(denied.error.as_deref(), Some("Cloud backup import requires a Pro plan with cloud backup enabled."));
    assert_eq!(
        crate::backup::import_backup_value(&json!({ "formatVersion": 2 }), "merge").error.as_deref(),
        Some("This file is not a DevFlow backup (unsupported format).")
    );
    set_license(Entitlements { cloud_backup: true, max_projects: UNLIMITED, ..Entitlements::free() }, false);
    let res = crate::backup::import_backup_value(&backup, "merge");
    assert!(res.ok);
    assert_eq!((res.projects_added, res.projects_skipped, res.connections_added), (1, 2, 1));
    assert_eq!(
        res.warnings,
        vec!["Project folder missing on disk: Z:\\definitely\\missing".to_string(), "Skipped an invalid project entry.".into()]
    );
    assert_eq!(store::settings().tray_project_count, 7);
    assert_eq!(store::settings().reserved_ports, vec![3000, 3001]);
    let exported = crate::backup::export_payload(false);
    assert_eq!(exported["formatVersion"], 1);
    assert_eq!(exported["connections"][0]["password"], "");
    assert_eq!(exported["projects"].as_array().unwrap().len(), 2);

    // ---- guest + limits
    set_license(Entitlements::guest(), true);
    let g = c("projects:importMany", vec![json!([app_s])]).await;
    assert_eq!(g, json!({ "ok": false, "added": 0, "errors": [license::GUEST_ACTION_ERROR] }));
    set_license(Entitlements::free(), false);
    let other = work.path().join("other");
    write_pkg(&other, "other");
    let m = c("projects:importMany", vec![json!([app_s, other.to_string_lossy(), work.path().join("nope").to_string_lossy()])]).await;
    assert_eq!(m["added"], 1);
    assert_eq!(m["errors"], json!(["Project limit reached (3)."]));

    // ---- autostart (fake runner)
    handle("runner:start", |a: Args| async move {
        let id: String = a.get(0)?;
        Ok(json!({ "ok": false, "error": format!("boom {}", id.len()) }))
    });
    store::mutate_project(&id, |p| p.auto_start = Some(true));
    crate::autostart::auto_start_projects().await;
    assert_eq!(store::activity()[0].title, "Auto-start skipped");
    set_license(Entitlements { auto_start_projects: true, ..Entitlements::free() }, false);
    crate::autostart::auto_start_projects().await;
    assert_eq!(store::activity()[0].title, "Auto-start failed");
    assert_eq!(store::activity()[0].message, format!("My App: boom {}", id.len()));

    // ---- git / docker guards, remove
    assert_eq!(c("git:status", vec![json!("missing")]).await, Value::Null);
    assert_eq!(c("git:init", vec![json!("missing")]).await, json!({ "ok": false, "error": "Project not found" }));
    let st = c("git:status", vec![json!(id), json!({ "refresh": true })]).await;
    assert_eq!(st["isRepo"], false);
    assert!(c("git:statusAll", vec![]).await.get(&id).is_some());
    assert_eq!(c("docker:containerAction", vec![json!("abc"), json!("rm")]).await["ok"], false);
    assert_eq!(
        c("projects:openInEditor", vec![json!("missing")]).await,
        json!({ "ok": false, "error": "Project not found" })
    );
    assert_eq!(c("projects:remove", vec![json!(id)]).await, json!(true));
    assert!(store::project(&id).is_none());
}
