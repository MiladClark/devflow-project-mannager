//! Integration tests: every channel through `devflow_core::call`.
//!
//! * SQLite runs always (temp files).
//! * PostgreSQL / MariaDB / Redis / MongoDB run against throw-away Docker
//!   containers (`devflow-test-*`, random host ports, removed afterwards):
//!   `cargo test -p devflow-data -- --ignored --test-threads=1`

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use devflow_core::host::{FileFilter, Host, MessageKind};
use devflow_core::{call, json, Value};
use parking_lot::Mutex;

// ------------------------------------------------------------------ harness

static SAVE_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static PICK_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static TERM_OPTS: Mutex<Option<Value>> = Mutex::new(None);

struct TestHost {
    data_dir: PathBuf,
}

impl Host for TestHost {
    fn emit(&self, _: &str, _: &[Value]) {}
    fn data_dir(&self) -> PathBuf {
        let _ = std::fs::create_dir_all(&self.data_dir);
        self.data_dir.clone()
    }
    fn resource_dir(&self) -> Option<PathBuf> {
        None
    }
    fn exe_path(&self) -> PathBuf {
        std::env::current_exe().unwrap_or_default()
    }
    fn app_version(&self) -> String {
        "0.0.0-test".into()
    }
    fn is_packaged(&self) -> bool {
        false
    }
    fn pick_folder(&self, _: &str, _: Option<&Path>) -> Option<PathBuf> {
        None
    }
    fn pick_file(&self, _: &str, _: &[FileFilter], _: Option<&Path>) -> Option<PathBuf> {
        PICK_PATH.lock().clone()
    }
    fn save_file(&self, _: &str, _: &str, _: &[FileFilter]) -> Option<PathBuf> {
        SAVE_PATH.lock().clone()
    }
    fn confirm(&self, _: MessageKind, _: &str, _: &str, _: &str, _: &str) -> bool {
        false
    }
    fn message(&self, _: MessageKind, _: &str, _: &str) {}
    fn open_path(&self, _: &Path) -> Result<(), String> {
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn reveal_path(&self, _: &Path) -> Result<(), String> {
        Ok(())
    }
    fn clipboard_write(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: Option<&str>) {}
    fn window_focused(&self) -> bool {
        false
    }
    fn show_window(&self, _: Option<&str>) {}
    fn set_login_item(&self, _: bool, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn quit(&self) {}
    fn exit_now(&self, code: i32) {
        std::process::exit(code)
    }
}

fn tmp_root() -> PathBuf {
    std::env::temp_dir().join(format!("devflow-data-it-{}", std::process::id()))
}

fn init() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let root = tmp_root();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        devflow_core::host::set_host(Box::new(TestHost { data_dir: root.join("appdata") }));
        crate::register();
        // stand-in for the runner's terminal: records the options
        devflow_core::handle("term:create", |a: devflow_core::Args| async move {
            *TERM_OPTS.lock() = Some(a.raw(0).clone());
            Ok(json!({ "ok": true, "sessionId": "test-session" }))
        });
    });
}

async fn ok(ch: &str, args: Vec<Value>) -> Value {
    match call(ch, args).await {
        Ok(v) => v,
        Err(e) => panic!("{ch} failed: {e}"),
    }
}

async fn err(ch: &str, args: Vec<Value>) -> String {
    match call(ch, args).await {
        Ok(v) => panic!("{ch} should have failed, got {v}"),
        Err(e) => e,
    }
}

fn assert_ok(v: &Value, what: &str) {
    assert_eq!(v["ok"], json!(true), "{what}: {v}");
}

fn rows_of(set: &Value) -> Vec<Value> {
    set["rows"].as_array().cloned().unwrap_or_default()
}

// ------------------------------------------------------------------ SQLite (always)

fn make_sqlite(path: &Path) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        r#"
        CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT UNIQUE, age INTEGER, score REAL, meta JSON, avatar BLOB, created TEXT DEFAULT CURRENT_TIMESTAMP);
        CREATE TABLE posts (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER REFERENCES users(id) ON DELETE CASCADE, title TEXT);
        CREATE INDEX idx_posts_user ON posts(user_id);
        CREATE TABLE logs (msg TEXT);
        CREATE VIEW adults AS SELECT * FROM users WHERE age >= 18;
        CREATE TABLE "weird ""name""" ("col with space" TEXT PRIMARY KEY, "ü" INTEGER);
        INSERT INTO "weird ""name""" VALUES ('a', 1);
        INSERT INTO logs VALUES ('one'), ('two');
        "#,
    )
    .unwrap();
    let tx = c.unchecked_transaction().unwrap();
    for i in 1..=250i64 {
        let age: Option<i64> = if i % 10 == 0 { None } else { Some(i % 60) };
        let avatar: Option<Vec<u8>> = if i % 7 == 0 { Some(vec![0u8, 255, i as u8]) } else { None };
        tx.execute(
            "INSERT INTO users (id, name, email, age, score, meta, avatar) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![i, format!("user{i}"), format!("u{i}@x.test"), age, i as f64 * 1.5, format!("{{\"i\": {i}}}"), avatar],
        )
        .unwrap();
    }
    tx.execute("INSERT INTO users (id, name) VALUES (9007199254740993, '名前 😀 it''s')", []).unwrap();
    tx.execute("INSERT INTO posts (user_id, title) VALUES (1, 'hello'), (2, 'world')", []).unwrap();
    tx.commit().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sqlite_end_to_end() {
    init();
    let root = tmp_root();
    let proj = root.join("proj-sqlite");
    std::fs::create_dir_all(proj.join("db")).unwrap();
    let db_path = proj.join("db").join("app.sqlite");
    make_sqlite(&db_path);
    std::fs::create_dir_all(proj.join("node_modules")).unwrap();
    std::fs::copy(&db_path, proj.join("node_modules").join("ignored.db")).unwrap();
    let project: devflow_core::types::Project =
        serde_json::from_value(json!({ "id": "p-sqlite", "name": "SQLite project", "path": proj.to_string_lossy(), "framework": "node" })).unwrap();
    devflow_core::store::add_project(project);

    // ---- discovery
    let list = ok("data:rescan", vec![]).await;
    let src = list
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["filePath"].as_str().is_some_and(|p| p.ends_with("app.sqlite")))
        .cloned()
        .expect("sqlite file discovered");
    assert!(!list.as_array().unwrap().iter().any(|s| s["filePath"].as_str().is_some_and(|p| p.contains("node_modules"))));
    assert_eq!(src["engine"], "sqlite");
    assert_eq!(src["origin"], "file");
    assert_eq!(src["projectIds"], json!(["p-sqlite"]));
    assert_eq!(src["status"], "running");
    let id = src["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("file:"));
    let cached = ok("data:sources", vec![]).await;
    assert!(cached.as_array().unwrap().iter().any(|s| s["id"] == json!(id)));

    // ---- connect / info
    let c = ok("data:connect", vec![json!(id), Value::Null]).await;
    assert_ok(&c, "connect");
    assert!(c["serverVersion"].as_str().unwrap().starts_with('3'));
    let info = ok("data:serverInfo", vec![json!(id)]).await;
    assert_eq!(info["engine"], "sqlite");
    assert!(info["dataSizeBytes"].as_u64().unwrap() > 0);
    let dbs = ok("data:databases", vec![json!(id)]).await;
    assert_eq!(dbs[0]["name"], "main");
    assert_eq!(dbs[0]["tableCount"], 4);

    // ---- schema / structure
    let schema = ok("data:schema", vec![json!(id), json!("main")]).await;
    let objs = schema[0]["objects"].as_array().unwrap();
    let users = objs.iter().find(|o| o["name"] == "users").unwrap();
    assert_eq!(users["kind"], "table");
    assert_eq!(users["rowsEstimate"], 251);
    assert_eq!(objs.iter().find(|o| o["name"] == "adults").unwrap()["kind"], "view");
    assert!(objs.iter().any(|o| o["name"] == "weird \"name\""));

    let st = ok("data:structure", vec![json!(id), json!("main"), json!("main"), json!("users")]).await;
    assert_eq!(st["primaryKey"], json!(["id"]));
    let cols = st["columns"].as_array().unwrap();
    assert_eq!(cols.len(), 8);
    assert_eq!(cols[0]["isAutoIncrement"], true);
    assert_eq!(cols[1]["nullable"], false);
    assert_eq!(cols.iter().find(|c| c["name"] == "email").unwrap()["isUnique"], true);
    assert!(st["ddl"].as_str().unwrap().starts_with("CREATE TABLE users"));
    let posts = ok("data:structure", vec![json!(id), json!("main"), Value::Null, json!("posts")]).await;
    assert_eq!(posts["foreignKeys"][0]["refTable"], "users");
    assert_eq!(posts["foreignKeys"][0]["onDelete"], "CASCADE");
    assert!(posts["indexes"].as_array().unwrap().iter().any(|i| i["name"] == "idx_posts_user"));
    assert!(posts["ddl"].as_str().unwrap().contains("CREATE INDEX idx_posts_user"));
    let e = err("data:structure", vec![json!(id), json!("main"), Value::Null, json!("nope")]).await;
    assert!(e.contains("not found"), "{e}");

    // ---- rows: paging, order, filters, search, odd values
    let r = ok(
        "data:rows",
        vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 10, "limit": 25, "orderBy": "id", "orderDir": "asc" })],
    )
    .await;
    assert_eq!(r["rows"].as_array().unwrap().len(), 25);
    assert_eq!(r["rows"][0][0], 11);
    assert_eq!(r["total"], 251);
    assert_eq!(r["editable"], true);
    assert_eq!(r["columns"][5]["dataType"], "JSON");
    let r = ok(
        "data:rows",
        vec![
            json!(id),
            json!("main"),
            Value::Null,
            json!("users"),
            json!({ "offset": 0, "limit": 100, "orderBy": "age", "orderDir": "desc",
                "filters": [ { "column": "age", "op": "gte", "value": "50" }, { "column": "name", "op": "like", "value": "user1%" } ] }),
        ],
    )
    .await;
    assert!(r["rows"].as_array().unwrap().iter().all(|row| row[3].as_i64().unwrap() >= 50 && row[1].as_str().unwrap().starts_with("user1")));
    assert_eq!(r["total"].as_u64().unwrap(), r["rows"].as_array().unwrap().len() as u64);
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 0, "limit": 10, "search": "😀" })]).await;
    assert_eq!(r["total"], 1);
    let row = &r["rows"][0];
    assert_eq!(row[0], json!({ "$type": "number", "value": "9007199254740993" }));
    assert_eq!(row[1], json!("名前 😀 it's"));
    assert_eq!(row[3], Value::Null);
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 0, "limit": 1, "filters": [ { "column": "id", "op": "eq", "value": "7" } ] })]).await;
    assert_eq!(r["rows"][0][6], json!({ "$type": "binary", "value": "0x00ff07" }));
    assert_eq!(r["rows"][0][5], json!({ "$type": "json", "value": "{\"i\": 7}" }));
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "age", "op": "isNull" } ] })]).await;
    assert_eq!(r["total"], 26);
    let e = err("data:rows", vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 0, "limit": 5, "orderBy": "id; DROP TABLE users" })]).await;
    assert!(e.contains("Unknown column"));
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("logs"), json!({ "offset": 0, "limit": 5 })]).await;
    assert_eq!(r["editable"], false);
    assert!(r["reasonNotEditable"].as_str().unwrap().contains("primary key"));
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("weird \"name\""), json!({ "offset": 0, "limit": 5 })]).await;
    assert_eq!(r["rows"], json!([["a", 1]]));
    assert_eq!(r["primaryKey"], json!(["col with space"]));

    // ---- edits
    let e = ok(
        "data:edit",
        vec![json!(id), json!("main"), Value::Null, json!("users"), json!([
            { "kind": "update", "key": { "id": 2 }, "values": { "name": "Robert'); DROP TABLE users;--", "age": 41 } },
            { "kind": "insert", "values": { "id": 5000, "name": "new" } },
            { "kind": "delete", "key": { "id": 3 } }
        ])],
    )
    .await;
    assert_ok(&e, "edit");
    assert_eq!(e["affected"], 3);
    assert_eq!(e["sql"].as_array().unwrap().len(), 3);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT name, age, typeof(age) FROM users WHERE id = 2"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0], json!(["Robert'); DROP TABLE users;--", 41, "integer"]));
    let e = ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("users"), json!([{ "kind": "update", "key": { "id": 99999 }, "values": { "name": "x" } }])]).await;
    assert_eq!(e["ok"], false);
    assert!(e["error"].as_str().unwrap().contains("No row matched"));
    let e = ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("users"), json!([
        { "kind": "update", "key": { "id": 4 }, "values": { "name": "should roll back" } },
        { "kind": "update", "key": { "id": 4 }, "values": { "nope": 1 } }
    ])]).await;
    assert_eq!(e["ok"], false);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT name FROM users WHERE id = 4"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "user4", "a failed batch must not leave partial changes");
    let e = ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("logs"), json!([{ "kind": "delete", "key": { "msg": "one" } }])]).await;
    assert_eq!(e["ok"], false);
    let e = ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("adults"), json!([{ "kind": "delete", "key": { "id": 1 } }])]).await;
    assert_eq!(e["ok"], false);
    let e = ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("users"), json!([{ "kind": "update", "key": { "id": 7 }, "values": { "avatar": { "$type": "binary", "value": "0x00" } } }])]).await;
    assert_eq!(e["ok"], false);

    // ---- query: multiple statements, truncation, errors, destructive guard
    let q = ok(
        "data:query",
        vec![json!(id), json!("main"), json!("SELECT 1 AS a; -- comment; still comment\nSELECT 'x;y' AS b; UPDATE users SET age = 99 WHERE id = 1"), Value::Null],
    )
    .await;
    assert_ok(&q, "multi");
    let sets = q["sets"].as_array().unwrap();
    assert_eq!(sets.len(), 3);
    assert_eq!(sets[1]["rows"][0][0], "x;y");
    assert_eq!(sets[2]["rowsAffected"], 1);
    assert_eq!(sets[0]["rowsAffected"], Value::Null);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT * FROM users"), json!({ "maxRows": 10 })]).await;
    assert_eq!(q["sets"][0]["truncated"], true);
    assert_eq!(rows_of(&q["sets"][0]).len(), 10);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT 1;\nSELEC oops"), Value::Null]).await;
    assert_eq!(q["ok"], false);
    assert_eq!(q["sets"].as_array().unwrap().len(), 1);
    assert!(q["error"]["message"].as_str().unwrap().contains("syntax"));
    assert_eq!(q["error"]["position"], 11, "1-based offset of SELEC in the full script");
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT 1; SELECT * FROM users WHERE id = 1 AND"), Value::Null]).await;
    assert!(q["error"]["position"].as_u64().unwrap() >= 11);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT 1; INSERT INTO users (id, name) VALUES (1, 'dup')"), Value::Null]).await;
    assert_eq!(q["error"]["position"], 11, "runtime errors point at the failing statement");
    let q = ok("data:query", vec![json!(id), json!("main"), json!("DELETE FROM logs"), Value::Null]).await;
    assert_eq!(q["ok"], false);
    assert!(q["needsConfirmation"]["reason"].as_str().unwrap().contains("DELETE without WHERE"));
    assert_eq!(q["needsConfirmation"]["statements"], json!(["DELETE FROM logs"]));
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT count(*) FROM logs"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], 2, "nothing ran before confirmation");
    let q = ok("data:query", vec![json!(id), json!("main"), json!("DELETE FROM logs"), json!({ "confirmDestructive": true })]).await;
    assert_ok(&q, "confirmed delete");
    assert_eq!(q["sets"][0]["rowsAffected"], 2);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("   -- nothing\n"), Value::Null]).await;
    assert_eq!(q["ok"], false);

    // ---- read-only
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(true)]).await, "ro on");
    let list = ok("data:sources", vec![]).await;
    assert_eq!(list.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).unwrap()["readOnly"], true);
    let q = ok("data:query", vec![json!(id), json!("main"), json!("INSERT INTO logs VALUES ('x')"), Value::Null]).await;
    assert_eq!(q["ok"], false);
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"));
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT count(*) FROM users"), Value::Null]).await;
    assert_ok(&q, "read on ro");
    let e = ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("users"), json!([{ "kind": "delete", "key": { "id": 1 } }])]).await;
    assert_eq!(e["ok"], false);
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 0, "limit": 1 })]).await;
    assert_eq!(r["editable"], false);
    assert_eq!(ok("data:createDatabase", vec![json!(id), json!("x")]).await["ok"], false);
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(false)]).await, "ro off");
    let q = ok("data:query", vec![json!(id), json!("main"), json!("INSERT INTO logs VALUES ('back')"), Value::Null]).await;
    assert_ok(&q, "write after ro off");

    // ---- export
    for (fmt, check) in [("csv", "id,name,email"), ("json", "\"name\": \"user1\""), ("sql", "INSERT INTO \"users\"")] {
        let out = root.join(format!("users-export.{fmt}"));
        *SAVE_PATH.lock() = Some(out.clone());
        let x = ok("data:export", vec![json!(id), json!("main"), Value::Null, json!("users"), json!(fmt)]).await;
        assert_ok(&x, "export");
        assert_eq!(x["rows"], 251);
        let text = std::fs::read_to_string(&out).unwrap();
        let text = if fmt == "json" { serde_json::to_string_pretty(&serde_json::from_str::<Value>(&text).unwrap()).unwrap() } else { text };
        assert!(text.contains(check), "{fmt}: {}", &text[..200.min(text.len())]);
        if fmt == "sql" {
            assert!(text.contains("X'00ff07'"), "full binary in SQL export");
        }
    }
    *SAVE_PATH.lock() = None;
    let x = ok("data:export", vec![json!(id), json!("main"), Value::Null, json!("users"), json!("csv")]).await;
    assert_eq!(x["error"], "Cancelled.");

    // ---- misc channels
    assert_eq!(ok("data:users", vec![json!(id)]).await, json!([]));
    assert_eq!(ok("data:createUser", vec![json!(id), json!({ "name": "u1", "password": "p", "database": null, "access": "all" })]).await["ok"], false);
    assert_eq!(ok("data:createDatabase", vec![json!(id), json!("other")]).await["ok"], false);
    assert_eq!(ok("data:cancel", vec![json!(id)]).await["ok"], false);
    assert_ok(&ok("data:startSource", vec![json!(id)]).await, "already running");
    let sh = ok("data:openShell", vec![json!(id), Value::Null]).await;
    if sh["ok"] == true {
        let opts = TERM_OPTS.lock().clone().unwrap();
        assert_eq!(opts["shell"], "custom");
        assert!(opts["command"][1].as_str().unwrap().ends_with("app.sqlite"));
    } else {
        assert!(sh["error"].as_str().unwrap().contains("sqlite3"), "{sh}");
    }
    assert!(err("data:redisScan", vec![json!(id), json!(0), json!("*"), json!("0"), json!(10)]).await.contains("Not a Redis"));
    assert!(err("data:mongoFind", vec![json!(id), json!("main"), json!("c"), json!({ "filter": "{}", "skip": 0, "limit": 1 })]).await.contains("Not a MongoDB"));
    assert_ok(&ok("data:forgetCredentials", vec![json!(id)]).await, "forget");
    assert_eq!(ok("data:disconnect", vec![json!(id)]).await, Value::Null);
    // lazy reconnect after disconnect
    let r = ok("data:rows", vec![json!(id), json!("main"), Value::Null, json!("posts"), json!({ "offset": 0, "limit": 5 })]).await;
    assert_eq!(r["total"], 2);

    // ---- addSqlite
    let other = root.join("standalone.db");
    make_sqlite(&other);
    *PICK_PATH.lock() = Some(other.clone());
    let added = ok("data:addSqlite", vec![]).await;
    assert_eq!(added["engine"], "sqlite");
    assert_eq!(added["id"], json!(crate::discover::file_source_id(&other.to_string_lossy())));
    let list = ok("data:rescan", vec![]).await;
    assert!(list.as_array().unwrap().iter().any(|s| s["id"] == added["id"]), "added files survive a rescan");
    let not_db = root.join("plain.db");
    std::fs::write(&not_db, b"hello, not sqlite").unwrap();
    *PICK_PATH.lock() = Some(not_db);
    assert!(err("data:addSqlite", vec![]).await.contains("not a SQLite"));
    *PICK_PATH.lock() = None;
    assert_eq!(ok("data:addSqlite", vec![]).await, Value::Null);

    // ---- unknown source / bad args
    assert_eq!(ok("data:connect", vec![json!("docker:does-not-exist"), Value::Null]).await["ok"], false);
    assert!(call("data:rows", vec![json!(id)]).await.is_err());

    // ---- guest mode blocks actions
    let before = devflow_core::license::snapshot();
    devflow_core::license::publish(devflow_core::license::LicenseSnapshot { guest: true, ..before.clone() });
    let q = ok("data:query", vec![json!(id), json!("main"), json!("SELECT 1"), Value::Null]).await;
    assert_eq!(q["error"]["message"], devflow_core::license::GUEST_ACTION_ERROR);
    assert_eq!(ok("data:connect", vec![json!(id), Value::Null]).await["error"], devflow_core::license::GUEST_ACTION_ERROR);
    assert_eq!(ok("data:edit", vec![json!(id), json!("main"), Value::Null, json!("users"), json!([])]).await["ok"], false);
    devflow_core::license::publish(before);
    ok("data:disconnect", vec![json!(id)]).await;
}

/// The UI fires several channels at once when a source is first opened: they
/// must share ONE session (a second connect would replace it — closing the
/// pools, and for remote sources the tunnel, under the first caller).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_first_use_shares_one_session() {
    init();
    let dir = tmp_root().join("parallel");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("par.db");
    make_sqlite(&path);
    crate::secret::add_sqlite_file(&path.to_string_lossy());
    let list = ok("data:rescan", vec![]).await;
    let id = list.as_array().unwrap().iter().find(|s| s["filePath"].as_str().is_some_and(|p| p.ends_with("par.db"))).expect("added file listed")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let all = futures::future::join_all((0..8).map(|_| crate::session::session(&id))).await;
    let first = all[0].as_ref().expect("connected").clone();
    for s in &all {
        assert!(std::sync::Arc::ptr_eq(s.as_ref().unwrap(), &first), "every caller got the same session");
    }
    assert!(std::sync::Arc::ptr_eq(&crate::session::get(&id).unwrap(), &first));
    // a malformed grid request is an error, not "no filters"
    let e = err(
        "data:rows",
        vec![json!(id), json!("main"), Value::Null, json!("users"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "age", "op": "greater", "value": "3" } ] })],
    )
    .await;
    assert!(e.contains("invalid argument"), "{e}");
    ok("data:disconnect", vec![json!(id)]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_channel_is_registered() {
    init();
    for ch in crate::CHANNELS {
        assert!(devflow_core::registry::has_handler(ch), "{ch} is not registered");
    }
}

// ------------------------------------------------------------------ Docker harness

struct Container {
    name: String,
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = devflow_core::proc::std_command("docker").args(["rm", "-f", "-v", &self.name]).output();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn docker_ok() -> bool {
    devflow_core::proc::std_command("docker").args(["version", "--format", "{{.Server.Version}}"]).output().map(|o| o.status.success()).unwrap_or(false)
}

fn image_present(image: &str) -> bool {
    devflow_core::proc::std_command("docker").args(["image", "inspect", image]).output().map(|o| o.status.success()).unwrap_or(false)
}

fn run_container(kind: &str, image: &str, container_port: u16, env: &[&str], cmd: &[&str]) -> (Container, u16) {
    let name = format!("devflow-test-{kind}-{}", std::process::id());
    let _ = devflow_core::proc::std_command("docker").args(["rm", "-f", "-v", &name]).output();
    let port = free_port();
    let mut args: Vec<String> = vec!["run".into(), "-d".into(), "--name".into(), name.clone(), "-p".into(), format!("127.0.0.1:{port}:{container_port}")];
    for e in env {
        args.push("-e".into());
        args.push(e.to_string());
    }
    args.push(image.into());
    args.extend(cmd.iter().map(|s| s.to_string()));
    let out = devflow_core::proc::std_command("docker").args(&args).output().unwrap();
    assert!(out.status.success(), "docker run failed: {}", String::from_utf8_lossy(&out.stderr));
    (Container { name }, port)
}

/// Rescan until the container shows up, then connect until the server accepts.
async fn connect_when_ready(id: &str, max: Duration) -> Value {
    let started = Instant::now();
    loop {
        let list = ok("data:rescan", vec![]).await;
        if list.as_array().unwrap().iter().any(|s| s["id"] == json!(id)) {
            let c = ok("data:connect", vec![json!(id), Value::Null]).await;
            if c["ok"] == true {
                return c;
            }
            if started.elapsed() > max {
                panic!("{id} never accepted connections: {c}");
            }
        } else if started.elapsed() > max {
            panic!("{id} was not discovered");
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
}

/// Runs the shell argv captured from `data:openShell` non-interactively.
fn run_captured_shell(extra: &[&str], stdin: &str) -> String {
    use std::io::Write;
    let opts = TERM_OPTS.lock().clone().expect("term:create was called");
    let mut argv: Vec<String> = opts["command"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    if let Some(pos) = argv.iter().position(|a| a == "-it") {
        argv[pos] = "-i".into();
    }
    argv.extend(extra.iter().map(|s| s.to_string()));
    let mut c = devflow_core::proc::std_command(&argv[0]);
    c.args(&argv[1..]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    if let Some(env) = opts["env"].as_object() {
        for (k, v) in env {
            c.env(k, v.as_str().unwrap());
        }
    }
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn assert_no_secret_in_argv(secret: &str) {
    let opts = TERM_OPTS.lock().clone().unwrap();
    for a in opts["command"].as_array().unwrap() {
        assert!(!a.as_str().unwrap().contains(secret), "password on argv: {a}");
    }
}

// ------------------------------------------------------------------ PostgreSQL

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker"]
async fn postgres_end_to_end() {
    init();
    if !docker_ok() {
        eprintln!("Docker not running — skipped");
        return;
    }
    let image = if image_present("postgres:16-alpine") { "postgres:16-alpine" } else { "postgres:17-alpine" };
    assert!(image_present(image), "no postgres image available locally");
    let pw = "pw'te\"st!";
    let (c, port) = run_container("pg", image, 5432, &[&format!("POSTGRES_PASSWORD={pw}"), "POSTGRES_DB=app"], &[]);
    let id = format!("docker:{}", c.name);
    let conn = connect_when_ready(&id, Duration::from_secs(90)).await;
    assert!(conn["latencyMs"].is_number());
    let src = ok("data:sources", vec![]).await.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).cloned().unwrap();
    assert_eq!(src["port"], port);
    assert_eq!(src["database"], "app");
    assert_eq!(src["hasPassword"], true);
    assert_eq!(src["engine"], "postgres");

    let setup = r#"
        CREATE TYPE mood AS ENUM ('sad', 'happy');
        CREATE TABLE t (
          id bigserial PRIMARY KEY, name text NOT NULL, price numeric(12,4), big int8, flag boolean, doc jsonb, raw bytea,
          uid uuid, at timestamptz, d date, iv interval, ip inet, tags text[], m mood, f float8, pt point
        );
        COMMENT ON TABLE t IS 'test table';
        COMMENT ON COLUMN t.name IS 'display name';
        CREATE TABLE child (id int PRIMARY KEY, t_id bigint REFERENCES t(id) ON DELETE CASCADE);
        CREATE INDEX t_name_idx ON t (lower(name));
        CREATE VIEW tv AS SELECT id, name FROM t;
        CREATE FUNCTION add1(i int) RETURNS int AS $$ BEGIN RETURN i + 1; END; $$ LANGUAGE plpgsql;
        INSERT INTO t (name, price, big, flag, doc, raw, uid, at, d, iv, ip, tags, m, f, pt) VALUES
          ('alpha', 12.3456, 9007199254740993, true, '{"a": 1}', '\xdeadbeef', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11',
           '2024-01-02 03:04:05+00', '2024-01-02', '1 day 02:00:00', '10.0.0.1', '{a,"b c"}', 'happy', 1.5, '(1,2)'),
          ('beta', NULL, -5, false, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 'NaN', NULL);
        INSERT INTO t (name) SELECT 'row' || g FROM generate_series(1, 300) g;
    "#;
    let q = ok("data:query", vec![json!(id), json!("app"), json!(setup), Value::Null]).await;
    assert_ok(&q, "setup");
    assert_eq!(q["sets"].as_array().unwrap().len(), 10);
    assert_eq!(q["sets"][9]["rowsAffected"], 300);

    // value decoding (ad-hoc query = binary protocol)
    let q = ok(
        "data:query",
        vec![json!(id), json!("app"), json!("SELECT price, big, flag, doc, raw, uid, at, d, iv, ip, tags, m, f, pt, add1(41) FROM t WHERE name = 'alpha'"), Value::Null],
    )
    .await;
    let row = &q["sets"][0]["rows"][0];
    assert_eq!(row[0], json!({ "$type": "number", "value": "12.3456" }));
    assert_eq!(row[1], json!({ "$type": "number", "value": "9007199254740993" }));
    assert_eq!(row[2], true);
    assert_eq!(row[3], json!({ "$type": "json", "value": "{\"a\": 1}" }));
    assert_eq!(row[4], json!({ "$type": "binary", "value": "0xdeadbeef" }));
    assert_eq!(row[5], "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11");
    assert_eq!(row[6], "2024-01-02T03:04:05Z");
    assert_eq!(row[7], "2024-01-02");
    assert_eq!(row[8], "1 day 02:00:00");
    assert_eq!(row[9], "10.0.0.1");
    assert_eq!(row[10], "{a,\"b c\"}");
    assert_eq!(row[11], "happy");
    assert_eq!(row[12], 1.5);
    assert_eq!(row[13]["$type"], "unsupported");
    assert_eq!(row[14], 42);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT f FROM t WHERE name = 'beta'"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], json!({ "$type": "number", "value": "NaN" }));

    // grid rows: typed filters, ilike, search, ordering, ::text for exotic types
    let r = ok(
        "data:rows",
        vec![json!(id), json!("app"), json!("public"), json!("t"), json!({ "offset": 0, "limit": 50, "orderBy": "id", "orderDir": "desc",
            "filters": [ { "column": "name", "op": "ilike", "value": "ROW1%" } ] })],
    )
    .await;
    assert_eq!(r["total"], 111);
    assert_eq!(r["rows"].as_array().unwrap().len(), 50);
    assert_eq!(r["editable"], true);
    assert_eq!(r["primaryKey"], json!(["id"]));
    let r = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("t"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "big", "op": "eq", "value": "9007199254740993" } ] })]).await;
    assert_eq!(r["total"], 1);
    let cols: Vec<String> = r["columns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect();
    let pt = cols.iter().position(|c| c == "pt").unwrap();
    assert_eq!(r["rows"][0][pt], "(1,2)", "point shown via ::text");
    let m = cols.iter().position(|c| c == "m").unwrap();
    assert_eq!(r["rows"][0][m], "happy");
    let r = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("t"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "at", "op": "gt", "value": "2023-12-31" } ] })]).await;
    assert_eq!(r["total"], 1);
    let r = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("t"), json!({ "offset": 0, "limit": 5, "search": "alph" })]).await;
    assert_eq!(r["total"], 1);
    let r = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("t"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "id", "op": "in", "value": "1,2,3" } ] })]).await;
    assert_eq!(r["total"], 3);
    let r = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("tv"), json!({ "offset": 0, "limit": 5 })]).await;
    assert_eq!(r["editable"], false);
    let e = err("data:rows", vec![json!(id), json!("app"), Value::Null, json!("t"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "big", "op": "eq", "value": "not a number" } ] })]).await;
    assert!(e.contains("invalid input syntax"), "{e}");

    // structure / schema / databases / server
    let st = ok("data:structure", vec![json!(id), json!("app"), json!("public"), json!("t")]).await;
    assert_eq!(st["columns"].as_array().unwrap().len(), 16);
    assert_eq!(st["columns"][0]["isAutoIncrement"], true);
    assert_eq!(st["columns"][1]["comment"], "display name");
    assert_eq!(st["object"]["comment"], "test table");
    assert!(st["indexes"].as_array().unwrap().iter().any(|i| i["name"] == "t_name_idx" && i["columns"] == json!(["lower(name)"])));
    let ddl = st["ddl"].as_str().unwrap();
    assert!(ddl.contains("CREATE TABLE \"public\".\"t\""), "{ddl}");
    assert!(ddl.contains("PRIMARY KEY (id)"), "{ddl}");
    assert!(ddl.contains("CREATE INDEX t_name_idx"), "{ddl}");
    assert!(ddl.contains("COMMENT ON TABLE"), "{ddl}");
    let ch = ok("data:structure", vec![json!(id), json!("app"), json!("public"), json!("child")]).await;
    assert_eq!(ch["foreignKeys"][0]["refTable"], "t");
    assert_eq!(ch["foreignKeys"][0]["onDelete"], "CASCADE");
    let tv = ok("data:structure", vec![json!(id), json!("app"), json!("public"), json!("tv")]).await;
    assert!(tv["ddl"].as_str().unwrap().starts_with("CREATE VIEW"));
    let schema = ok("data:schema", vec![json!(id), json!("app")]).await;
    let public = schema.as_array().unwrap().iter().find(|n| n["name"] == "public").unwrap();
    let kinds: Vec<(String, String)> =
        public["objects"].as_array().unwrap().iter().map(|o| (o["name"].as_str().unwrap().to_string(), o["kind"].as_str().unwrap().to_string())).collect();
    assert!(kinds.contains(&("t".into(), "table".into())) && kinds.contains(&("tv".into(), "view".into())));
    let dbs = ok("data:databases", vec![json!(id)]).await;
    let app = dbs.as_array().unwrap().iter().find(|d| d["name"] == "app").unwrap();
    assert_eq!(app["tableCount"], 2);
    assert!(app["sizeBytes"].as_u64().unwrap() > 0);
    assert_eq!(dbs.as_array().unwrap().iter().find(|d| d["name"] == "postgres").unwrap()["isSystem"], true);
    let info = ok("data:serverInfo", vec![json!(id)]).await;
    assert!(info["uptimeSecs"].is_number() && info["maxConnections"].as_u64().unwrap() > 0);

    // edits
    let e = ok(
        "data:edit",
        vec![json!(id), json!("app"), json!("public"), json!("t"), json!([
            { "kind": "update", "key": { "id": 1 }, "values": { "name": "alpha'2", "price": { "$type": "number", "value": "99.5000" }, "tags": "{x,y}", "m": "sad" } },
            { "kind": "insert", "values": { "name": "inserted", "doc": { "$type": "json", "value": "{\"k\": [1]}" } } },
            { "kind": "delete", "key": { "id": 2 } }
        ])],
    )
    .await;
    assert_ok(&e, "pg edit");
    assert_eq!(e["affected"], 3);
    assert!(e["sql"][0].as_str().unwrap().contains("'alpha''2'"));
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT name, price::text, tags::text, m::text FROM t WHERE id = 1"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0], json!(["alpha'2", "99.5000", "{x,y}", "sad"]));
    let e = ok("data:edit", vec![json!(id), json!("app"), json!("public"), json!("t"), json!([{ "kind": "update", "key": { "id": 424242 }, "values": { "name": "x" } }])]).await;
    assert_eq!(e["ok"], false);
    let e = ok("data:edit", vec![json!(id), json!("app"), json!("public"), json!("tv"), json!([{ "kind": "delete", "key": { "id": 1 } }])]).await;
    assert_eq!(e["ok"], false);

    // errors with position, destructive guard
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT 1;\nSELECT * FROM nope_table"), Value::Null]).await;
    assert_eq!(q["ok"], false);
    assert_eq!(q["error"]["code"], "42P01");
    assert_eq!(q["error"]["position"], 25);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT 1;
SELECT 1/0"), Value::Null]).await;
    assert_eq!(q["error"]["code"], "22012");
    assert_eq!(q["error"]["position"], 11);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("UPDATE t SET flag = true; DROP TABLE child"), Value::Null]).await;
    assert_eq!(q["needsConfirmation"]["statements"].as_array().unwrap().len(), 2);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("DROP TABLE child"), json!({ "confirmDestructive": true })]).await;
    assert_ok(&q, "drop confirmed");
    // a data-modifying CTE / EXPLAIN ANALYZE without WHERE is held back too (both really run)
    for sql in ["WITH d AS (DELETE FROM t RETURNING *) SELECT count(*) FROM d", "EXPLAIN ANALYZE UPDATE t SET flag = true"] {
        let q = ok("data:query", vec![json!(id), json!("app"), json!(sql), Value::Null]).await;
        assert!(q["needsConfirmation"].is_object(), "{sql}: {q}");
    }
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT count(*) FROM t"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], 302, "nothing was deleted");

    // truncation keeps the connection usable
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT g FROM generate_series(1, 200000) g"), json!({ "maxRows": 100 })]).await;
    assert_eq!(q["sets"][0]["truncated"], true);
    assert_eq!(rows_of(&q["sets"][0]).len(), 100);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT 42"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], 42);

    // cancel a running query
    let idc = id.clone();
    let running = tokio::spawn(async move { ok("data:query", vec![json!(idc), json!("app"), json!("SELECT pg_sleep(30)"), Value::Null]).await });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let t0 = Instant::now();
    assert_ok(&ok("data:cancel", vec![json!(id)]).await, "cancel");
    let q = running.await.unwrap();
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(q["error"]["code"], "57014", "{q}");
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT 'still alive'"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "still alive");

    // read-only: classifier + server-side read-only transactions
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(true)]).await, "ro");
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT nextval('t_id_seq')"), Value::Null]).await;
    assert_eq!(q["ok"], false);
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"), "{q}");
    let q = ok("data:query", vec![json!(id), json!("app"), json!("INSERT INTO t (name) VALUES ('x')"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"));
    assert_eq!(ok("data:edit", vec![json!(id), json!("app"), json!("public"), json!("t"), json!([{ "kind": "delete", "key": { "id": 1 } }])]).await["ok"], false);
    assert_eq!(ok("data:createUser", vec![json!(id), json!({ "name": "x1", "password": "p", "database": null, "access": "all" })]).await["ok"], false);
    // set_config written as a quoted identifier can't switch the session back to read-write
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT \"set_config\"('default_transaction_read_only', 'off', false)"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap_or("").contains("read-only"), "{q}");
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT nextval('t_id_seq')"), Value::Null]).await;
    assert!(q["ok"] == false && q["error"]["message"].as_str().unwrap_or("").contains("read-only"), "still read-only: {q}");
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(false)]).await, "rw");

    // export
    let out = tmp_root().join("pg-t.csv");
    *SAVE_PATH.lock() = Some(out.clone());
    let x = ok("data:export", vec![json!(id), json!("app"), json!("public"), json!("t"), json!("csv")]).await;
    assert_ok(&x, "export");
    assert_eq!(x["rows"], 302);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("0xdeadbeef") || text.contains("12.3456") || text.contains("alpha'2"));
    let outs = tmp_root().join("pg-t.sql");
    *SAVE_PATH.lock() = Some(outs.clone());
    assert_ok(&ok("data:export", vec![json!(id), json!("app"), json!("public"), json!("t"), json!("sql")]).await, "export sql");
    assert!(std::fs::read_to_string(&outs).unwrap().contains("INSERT INTO \"public\".\"t\""));

    // databases + users
    assert_ok(&ok("data:createDatabase", vec![json!(id), json!("devflow_it_db")]).await, "create db");
    assert!(ok("data:databases", vec![json!(id)]).await.as_array().unwrap().iter().any(|d| d["name"] == "devflow_it_db"));
    let s2 = ok("data:schema", vec![json!(id), json!("devflow_it_db")]).await;
    assert!(s2.as_array().unwrap().iter().any(|n| n["name"] == "public"));
    assert_ok(&ok("data:dropDatabase", vec![json!(id), json!("devflow_it_db")]).await, "drop db");
    assert_eq!(ok("data:dropDatabase", vec![json!(id), json!("bad;name")]).await["ok"], false);
    assert_eq!(ok("data:dropDatabase", vec![json!(id), json!("postgres")]).await["ok"], false);
    let upw = "r'e\"a\\d;--";
    assert_ok(&ok("data:createUser", vec![json!(id), json!({ "name": "it_reader", "password": upw, "database": "app", "access": "readonly" })]).await, "create user");
    let users = ok("data:users", vec![json!(id)]).await;
    let reader = users.as_array().unwrap().iter().find(|u| u["name"] == "it_reader").unwrap();
    assert_eq!(reader["superuser"], false);
    assert!(reader["privileges"].as_array().unwrap().iter().any(|p| p.as_str().unwrap().contains("SELECT")), "{reader}");
    assert_eq!(users.as_array().unwrap().iter().find(|u| u["name"] == "postgres").unwrap()["superuser"], true);
    // the new user can log in with the exotic password and only read
    let b = crate::pg::PgBackend::new(
        crate::conn::ConnParams {
            source_id: "x".into(),
            engine: crate::model::DbEngine::Postgres,
            host: "127.0.0.1".into(),
            port,
            user: Some("it_reader".into()),
            password: Some(upw.into()),
            database: Some("app".into()),
            file_path: None,
            ssl: crate::conn::SslPref::Disable,
            connect_timeout: Duration::from_secs(10),
        },
        false,
    );
    b.connect().await.expect("new role logs in");
    let stmts = crate::sqltext::split_statements("SELECT count(*) FROM t", crate::ident::Dialect::Pg);
    assert_eq!(b.query("app", "SELECT count(*) FROM t", &stmts, 10).await.ok, true);
    let stmts = crate::sqltext::split_statements("DELETE FROM t WHERE id = 5", crate::ident::Dialect::Pg);
    let r = b.query("app", "DELETE FROM t WHERE id = 5", &stmts, 10).await;
    assert!(r.error.unwrap().message.contains("permission denied"));
    b.close();

    // credentials: wrong password → needsCredentials; remember (DPAPI) → reconnect without creds
    let bad = ok("data:connect", vec![json!(id), json!({ "user": "postgres", "password": "wrong" })]).await;
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["needsCredentials"], true);
    let good = ok("data:connect", vec![json!(id), json!({ "user": "it_reader", "password": upw, "remember": true })]).await;
    assert_ok(&good, "remember");
    let stored = devflow_core::store::ext_get("data").unwrap();
    let blob = stored["creds"][&id]["password"].as_str().unwrap().to_string();
    assert!(!blob.contains(upw) && !stored.to_string().contains("r'e"), "password stored encrypted");
    ok("data:disconnect", vec![json!(id)]).await;
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT current_user"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "it_reader", "remembered credentials are used");
    assert_ok(&ok("data:forgetCredentials", vec![json!(id)]).await, "forget");
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT current_user"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "postgres", "back to the container's credentials");

    // shell: argv without secrets, really works
    let sh = ok("data:openShell", vec![json!(id), json!("app")]).await;
    assert_ok(&sh, "shell");
    assert_no_secret_in_argv(pw);
    let out = run_captured_shell(&["-tAc", "SELECT 6*7"], "");
    assert!(out.contains("42"), "{out}");

    // stop / start
    let _ = devflow_core::proc::std_command("docker").args(["stop", &c.name]).output();
    let list = ok("data:rescan", vec![]).await;
    let s = list.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).unwrap().clone();
    assert_eq!(s["status"], "stopped");
    assert_eq!(s["canStart"], true);
    assert_eq!(ok("data:connect", vec![json!(id), Value::Null]).await["ok"], false);
    assert_ok(&ok("data:startSource", vec![json!(id)]).await, "start");
    connect_when_ready(&id, Duration::from_secs(60)).await;
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT count(*) FROM t"), Value::Null]).await;
    assert_ok(&q, "after restart");
    ok("data:disconnect", vec![json!(id)]).await;
    drop(c);
}

// ------------------------------------------------------------------ MariaDB

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker"]
async fn mariadb_end_to_end() {
    init();
    if !docker_ok() || !image_present("mariadb:11") {
        eprintln!("Docker or mariadb:11 not available — skipped");
        return;
    }
    let pw = "ro'ot\\pw";
    let (c, _port) = run_container("maria", "mariadb:11", 3306, &[&format!("MARIADB_ROOT_PASSWORD={pw}"), "MARIADB_DATABASE=shop"], &[]);
    let id = format!("docker:{}", c.name);
    connect_when_ready(&id, Duration::from_secs(120)).await;
    let src = ok("data:sources", vec![]).await.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).cloned().unwrap();
    assert_eq!(src["engine"], "mariadb");
    assert_eq!(src["user"], "root");
    assert_eq!(src["database"], "shop");

    let setup = r#"
        CREATE TABLE products (
          id INT UNSIGNED AUTO_INCREMENT PRIMARY KEY, name VARCHAR(100) NOT NULL COMMENT 'product name', price DECIMAL(10,2),
          big BIGINT UNSIGNED, flag TINYINT(1), doc JSON, raw VARBINARY(16), at DATETIME(3), d DATE, t TIME, bits BIT(8),
          kind ENUM('a','b'), UNIQUE KEY uq_name (name)
        ) COMMENT 'products table';
        CREATE TABLE orders (id INT PRIMARY KEY, product_id INT UNSIGNED, FOREIGN KEY fk_p (product_id) REFERENCES products(id) ON DELETE CASCADE);
        CREATE VIEW pv AS SELECT id, name FROM products;
        INSERT INTO products (name, price, big, flag, doc, raw, at, d, t, bits, kind) VALUES
          ('alpha', 12.50, 18446744073709551615, 1, '{"a": 1}', X'DEADBEEF', '2024-01-02 03:04:05.120', '2024-01-02', '-01:02:03', b'00000101', 'a');
        INSERT INTO products (name) SELECT CONCAT('row', seq) FROM seq_1_to_300;
    "#;
    let q = ok("data:query", vec![json!(id), json!("shop"), json!(setup), Value::Null]).await;
    assert_ok(&q, "maria setup");
    assert_eq!(q["sets"].as_array().unwrap().len(), 5);
    assert_eq!(q["sets"][4]["rowsAffected"], 300);

    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT price, big, flag, doc, raw, at, d, t, bits, kind, NULL FROM products WHERE name = 'alpha'"), Value::Null]).await;
    let row = &q["sets"][0]["rows"][0];
    assert_eq!(row[0], json!({ "$type": "number", "value": "12.50" }));
    assert_eq!(row[1], json!({ "$type": "number", "value": "18446744073709551615" }));
    assert_eq!(row[2], 1);
    // MariaDB's JSON is LONGTEXT on the wire (MySQL sends a real JSON type)
    assert!(row[3]["$type"] == "json" || row[3] == "{\"a\": 1}", "{}", row[3]);
    assert_eq!(row[4], json!({ "$type": "binary", "value": "0xdeadbeef" }));
    assert_eq!(row[5], "2024-01-02T03:04:05.12");
    assert_eq!(row[6], "2024-01-02");
    assert_eq!(row[7], "-01:02:03");
    assert_eq!(row[8], 5);
    assert_eq!(row[9], "a");
    assert_eq!(row[10], Value::Null);

    // grid (binary protocol)
    let r = ok(
        "data:rows",
        vec![json!(id), json!("shop"), Value::Null, json!("products"), json!({ "offset": 0, "limit": 20, "orderBy": "id", "orderDir": "desc",
            "filters": [ { "column": "name", "op": "like", "value": "row1%" } ] })],
    )
    .await;
    assert_eq!(r["total"], 111);
    assert_eq!(r["rows"].as_array().unwrap().len(), 20);
    assert_eq!(r["editable"], true);
    let r = ok("data:rows", vec![json!(id), json!("shop"), Value::Null, json!("products"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "id", "op": "lte", "value": "3" } ], "search": "alp" })]).await;
    assert_eq!(r["total"], 1);
    assert_eq!(r["rows"][0][2], json!({ "$type": "number", "value": "12.50" }));
    assert_eq!(r["rows"][0][7], "2024-01-02T03:04:05.12");
    let r = ok("data:rows", vec![json!(id), json!("shop"), Value::Null, json!("pv"), json!({ "offset": 0, "limit": 5 })]).await;
    assert_eq!(r["editable"], false);

    // structure
    let st = ok("data:structure", vec![json!(id), json!("shop"), Value::Null, json!("products")]).await;
    assert_eq!(st["primaryKey"], json!(["id"]));
    assert_eq!(st["columns"][0]["isAutoIncrement"], true);
    assert_eq!(st["columns"][1]["comment"], "product name");
    assert_eq!(st["columns"][1]["isUnique"], true);
    assert_eq!(st["object"]["comment"], "products table");
    assert!(st["ddl"].as_str().unwrap().starts_with("CREATE TABLE `products`"));
    let o = ok("data:structure", vec![json!(id), json!("shop"), Value::Null, json!("orders")]).await;
    assert_eq!(o["foreignKeys"][0]["refTable"], "products");
    assert_eq!(o["foreignKeys"][0]["onDelete"], "CASCADE");
    let schema = ok("data:schema", vec![json!(id), json!("shop")]).await;
    assert_eq!(schema[0]["name"], "");
    assert!(schema[0]["objects"].as_array().unwrap().iter().any(|o| o["name"] == "pv" && o["kind"] == "view"));
    let dbs = ok("data:databases", vec![json!(id)]).await;
    assert_eq!(dbs.as_array().unwrap().iter().find(|d| d["name"] == "shop").unwrap()["tableCount"], 2);
    assert_eq!(dbs.as_array().unwrap().iter().find(|d| d["name"] == "mysql").unwrap()["isSystem"], true);
    let info = ok("data:serverInfo", vec![json!(id)]).await;
    assert_eq!(info["engine"], "mariadb");
    assert!(info["version"].as_str().unwrap().contains("MariaDB"));

    // edits (affected rows, rollback, booleans)
    let e = ok(
        "data:edit",
        vec![json!(id), json!("shop"), Value::Null, json!("products"), json!([
            { "kind": "update", "key": { "id": 1 }, "values": { "name": "al'pha\\2", "flag": false, "price": { "$type": "number", "value": "1.25" } } },
            { "kind": "insert", "values": { "name": "ins" } },
            { "kind": "delete", "key": { "id": 2 } }
        ])],
    )
    .await;
    assert_ok(&e, "maria edit");
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT name, flag, price FROM products WHERE id = 1"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0], json!(["al'pha\\2", 0, { "$type": "number", "value": "1.25" }]));
    // writing the value a cell already holds matches the row (0 rows CHANGED is fine)
    let e = ok("data:edit", vec![json!(id), json!("shop"), Value::Null, json!("products"), json!([
        { "kind": "update", "key": { "id": 1 }, "values": { "flag": 0, "price": { "$type": "number", "value": "1.250" } } }
    ])]).await;
    assert_ok(&e, "same-value edit");
    // BIT columns show as numbers; a number written back must stay that number
    let e = ok("data:edit", vec![json!(id), json!("shop"), Value::Null, json!("products"), json!([
        { "kind": "update", "key": { "id": 1 }, "values": { "bits": 6 } }
    ])]).await;
    assert_ok(&e, "bit edit");
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT bits + 0 FROM products WHERE id = 1"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], 6, "{q}");
    let r = ok("data:rows", vec![json!(id), json!("shop"), Value::Null, json!("products"), json!({ "offset": 0, "limit": 5, "filters": [ { "column": "bits", "op": "eq", "value": "6" } ] })]).await;
    assert_eq!(r["total"], 1, "a BIT filter compares numbers: {r}");
    let e = ok("data:edit", vec![json!(id), json!("shop"), Value::Null, json!("products"), json!([
        { "kind": "update", "key": { "id": 3 }, "values": { "name": "should roll back" } },
        { "kind": "update", "key": { "id": 999999 }, "values": { "name": "x" } }
    ])]).await;
    assert_eq!(e["ok"], false);
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT name FROM products WHERE id = 3"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "row2");

    // errors, destructive, truncation, cancel
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT 1;\nSELEC * FROM products"), Value::Null]).await;
    assert_eq!(q["ok"], false);
    assert_eq!(q["error"]["position"], 11);
    assert!(q["error"]["code"].as_str().unwrap().starts_with("1064"));
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT nope FROM products"), Value::Null]).await;
    assert_eq!(q["error"]["position"], Value::Null, "no position for a lone statement without one");
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("TRUNCATE orders"), Value::Null]).await;
    assert!(q["needsConfirmation"].is_object());
    // `/*! … */` is executed by the server: a statement hidden in one is still guarded …
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT 1 /*!; DROP TABLE orders */"), Value::Null]).await;
    assert!(q["needsConfirmation"].is_object(), "{q}");
    let st = ok("data:structure", vec![json!(id), json!("shop"), Value::Null, json!("orders")]).await;
    assert_eq!(st["object"]["name"], "orders", "still there");
    // … and runs (mysqldump headers used to be dropped as comment-only statements)
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("/*!40101 SET @devflow_x = 41 + 1 */;\nSELECT @devflow_x"), Value::Null]).await;
    assert_ok(&q, "executable comment");
    assert_eq!(q["sets"].as_array().unwrap().last().unwrap()["rows"][0][0], 42, "{q}");
    // `USE other` in one query must not move later queries on `shop` (shared lane) to `other`
    assert_ok(&ok("data:query", vec![json!(id), json!("shop"), json!("USE mysql"), Value::Null]).await, "use");
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT DATABASE()"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "shop", "{q}");
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT * FROM seq_1_to_100000"), json!({ "maxRows": 50 })]).await;
    assert_eq!(q["sets"][0]["truncated"], true);
    assert_eq!(rows_of(&q["sets"][0]).len(), 50);
    let idc = id.clone();
    let running = tokio::spawn(async move { ok("data:query", vec![json!(idc), json!("shop"), json!("SELECT SLEEP(30)"), Value::Null]).await });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let t0 = Instant::now();
    assert_ok(&ok("data:cancel", vec![json!(id)]).await, "kill query");
    let _ = running.await.unwrap();
    assert!(t0.elapsed() < Duration::from_secs(10));
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("SELECT 7"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], 7);
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("DELIMITER //\nCREATE PROCEDURE two() BEGIN SELECT 1; SELECT 2; END//\nDELIMITER ;\nCALL two()"), Value::Null]).await;
    assert_ok(&q, "procedure");
    assert!(q["sets"].as_array().unwrap().len() >= 3);

    // read-only
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(true)]).await, "ro");
    let q = ok("data:query", vec![json!(id), json!("shop"), json!("UPDATE products SET flag = 1 WHERE id = 1"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"));
    assert_eq!(ok("data:createDatabase", vec![json!(id), json!("zz")]).await["ok"], false);
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(false)]).await, "rw");

    // export / databases / users
    let out = tmp_root().join("maria.json");
    *SAVE_PATH.lock() = Some(out.clone());
    let x = ok("data:export", vec![json!(id), json!("shop"), Value::Null, json!("products"), json!("json")]).await;
    assert_ok(&x, "export");
    let arr: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(arr.as_array().unwrap().len() as u64, x["rows"].as_u64().unwrap());
    assert_ok(&ok("data:createDatabase", vec![json!(id), json!("devflow_it")]).await, "create db");
    assert_ok(&ok("data:dropDatabase", vec![json!(id), json!("devflow_it")]).await, "drop db");
    assert_eq!(ok("data:dropDatabase", vec![json!(id), json!("mysql")]).await["ok"], false);
    let upw = "it'pw\\\"x";
    assert_ok(&ok("data:createUser", vec![json!(id), json!({ "name": "it_rw", "password": upw, "database": "shop", "access": "readwrite" })]).await, "user");
    let users = ok("data:users", vec![json!(id)]).await;
    let u = users.as_array().unwrap().iter().find(|u| u["name"] == "it_rw").unwrap();
    assert!(u["privileges"].as_array().unwrap().iter().any(|p| p.as_str().unwrap().contains("`shop`")), "{u}");
    let good = ok("data:connect", vec![json!(id), json!({ "user": "it_rw", "password": upw, "database": "shop" })]).await;
    assert_ok(&good, "login as new user with escaped password");
    assert_eq!(ok("data:connect", vec![json!(id), json!({ "user": "root", "password": "nope" })]).await["needsCredentials"], true);
    ok("data:connect", vec![json!(id), Value::Null]).await;

    // shell
    assert_ok(&ok("data:openShell", vec![json!(id), json!("shop")]).await, "shell");
    assert_no_secret_in_argv(pw);
    let out = run_captured_shell(&["-N", "-e", "SELECT 6*7"], "");
    assert!(out.contains("42"), "{out}");
    ok("data:disconnect", vec![json!(id)]).await;
    drop(c);
}

// ------------------------------------------------------------------ Redis

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker"]
async fn redis_end_to_end() {
    init();
    if !docker_ok() || !image_present("redis:7-alpine") {
        eprintln!("Docker or redis:7-alpine not available — skipped");
        return;
    }
    let pw = "red is'pw";
    let (c, _port) = run_container("redis", "redis:7-alpine", 6379, &[], &["redis-server", "--requirepass", pw]);
    let id = format!("docker:{}", c.name);
    connect_when_ready(&id, Duration::from_secs(60)).await;
    let src = ok("data:sources", vec![]).await.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).cloned().unwrap();
    assert_eq!(src["engine"], "redis");
    assert_eq!(src["hasPassword"], true);

    let script = "SET user:1 alice\nHSET h f1 v1 f2 \"v 2\"\nRPUSH l a b c\nSADD s x y\nZADD z 1 a 2.5 b\nXADD st * k v\nEXPIRE user:1 1000\nSET bin \"\\xff\"\nSELECT 1";
    let q = ok("data:query", vec![json!(id), json!("db0"), json!(script), Value::Null]).await;
    assert_eq!(q["ok"], false, "SELECT is refused before anything runs");
    let script = script.trim_end_matches("\nSELECT 1");
    let q = ok("data:query", vec![json!(id), json!("db0"), json!(script), Value::Null]).await;
    assert_ok(&q, "redis console");
    assert_eq!(q["sets"].as_array().unwrap().len(), 8);
    let q = ok("data:query", vec![json!(id), json!("db0"), json!("LRANGE l 0 -1"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"], json!([["a"], ["b"], ["c"]]));
    for i in 0..300 {
        ok("data:query", vec![json!(id), json!("db2"), json!(format!("SET k:{i} {i}")), Value::Null]).await;
    }

    // scan + types + ttl
    let mut all = Vec::new();
    let mut cursor = "0".to_string();
    loop {
        let r = ok("data:redisScan", vec![json!(id), json!(0), json!("*"), json!(cursor), json!(100)]).await;
        all.extend(r["keys"].as_array().unwrap().clone());
        cursor = r["cursor"].as_str().unwrap().to_string();
        if r["done"] == true {
            break;
        }
    }
    let ty = |k: &str| all.iter().find(|x| x["key"] == k).map(|x| x["type"].as_str().unwrap().to_string());
    assert_eq!(ty("user:1").as_deref(), Some("string"));
    assert_eq!(ty("h").as_deref(), Some("hash"));
    assert_eq!(ty("z").as_deref(), Some("zset"));
    assert_eq!(ty("st").as_deref(), Some("stream"));
    let ttl = all.iter().find(|x| x["key"] == "user:1").unwrap()["ttl"].as_i64().unwrap();
    assert!(ttl > 900 && ttl <= 1000);
    assert_eq!(all.iter().find(|x| x["key"] == "h").unwrap()["ttl"], Value::Null);
    let r = ok("data:redisScan", vec![json!(id), json!(2), json!("k:1*"), json!("0"), json!(1000)]).await;
    assert!(r["keys"].as_array().unwrap().iter().all(|k| k["key"].as_str().unwrap().starts_with("k:1")));

    // values
    assert_eq!(ok("data:redisGet", vec![json!(id), json!(0), json!("user:1")]).await["value"], "alice");
    assert_eq!(ok("data:redisGet", vec![json!(id), json!(0), json!("h")]).await["value"], json!({ "f1": "v1", "f2": "v 2" }));
    assert_eq!(ok("data:redisGet", vec![json!(id), json!(0), json!("s")]).await["value"], json!(["x", "y"]));
    assert_eq!(ok("data:redisGet", vec![json!(id), json!(0), json!("z")]).await["value"], json!([{ "member": "a", "score": 1.0 }, { "member": "b", "score": 2.5 }]));
    let st = ok("data:redisGet", vec![json!(id), json!(0), json!("st")]).await;
    assert_eq!(st["value"][0]["fields"], json!({ "k": "v" }));
    assert!(err("data:redisGet", vec![json!(id), json!(0), json!("missing")]).await.contains("does not exist"));
    let big: String = "x".repeat(2 * 1024 * 1024);
    let mut con = redis::Client::open(format!("redis://:{}@127.0.0.1:{}/0", "red%20is'pw", _port)).unwrap().get_multiplexed_async_connection().await.unwrap();
    let _: () = redis::cmd("SET").arg("big").arg(&big).query_async(&mut con).await.unwrap();
    let mut pipe = redis::pipe();
    for i in 0..1500 {
        pipe.cmd("RPUSH").arg("biglist").arg(i);
    }
    let _: () = pipe.query_async(&mut con).await.unwrap();
    let b = ok("data:redisGet", vec![json!(id), json!(0), json!("big")]).await;
    assert_eq!(b["truncated"], true);
    assert_eq!(b["value"].as_str().unwrap().len(), 1024 * 1024);
    let bl = ok("data:redisGet", vec![json!(id), json!(0), json!("biglist")]).await;
    assert_eq!(bl["truncated"], true);
    assert_eq!(bl["value"].as_array().unwrap().len(), 1000);

    // structure-ish channels
    let schema = ok("data:schema", vec![json!(id), json!("")]).await;
    let objs = schema[0]["objects"].as_array().unwrap();
    assert_eq!(objs.len(), 16);
    assert_eq!(objs[2]["rowsEstimate"], 300);
    assert_eq!(objs[0]["kind"], "keyspace");
    let dbs = ok("data:databases", vec![json!(id)]).await;
    let names: Vec<&str> = dbs.as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["db0", "db2"], "db0 plus non-empty keyspaces");
    assert_eq!(dbs[1]["tableCount"], 300);
    // the database argument accepts `db2` and `2`
    let q = ok("data:query", vec![json!(id), json!("2"), json!("DBSIZE"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], 300);
    let info = ok("data:serverInfo", vec![json!(id)]).await;
    assert!(info["version"].as_str().unwrap().starts_with('7'));
    let users = ok("data:users", vec![json!(id)]).await;
    assert_eq!(users[0]["name"], "default");
    assert!(err("data:rows", vec![json!(id), json!("db0"), Value::Null, json!("db0"), json!({ "offset": 0, "limit": 5 })]).await.contains("key browser"));

    // guards
    let q = ok("data:query", vec![json!(id), json!("db2"), json!("FLUSHDB"), Value::Null]).await;
    assert!(q["needsConfirmation"].is_object());
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(true)]).await, "ro");
    let q = ok("data:query", vec![json!(id), json!("db0"), json!("SET a b"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"));
    let q = ok("data:query", vec![json!(id), json!("db0"), json!("GET user:1"), Value::Null]).await;
    assert_eq!(q["sets"][0]["rows"][0][0], "alice");
    assert_eq!(ok("data:redisDelete", vec![json!(id), json!(0), json!(["user:1"])]).await["ok"], false);
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(false)]).await, "rw");
    // a flag that changes behind the live session (e.g. its server switched to
    // read-only) reaches the console guard, and back
    crate::secret::set_read_only(&id, true);
    let q = ok("data:query", vec![json!(id), json!("db0"), json!("SET a b"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap_or("").contains("read-only"), "{q}");
    crate::secret::set_read_only(&id, false);
    assert_ok(&ok("data:query", vec![json!(id), json!("db0"), json!("SET devflow:rw 1"), Value::Null]).await, "rw again");
    // console state stays in the console: MULTI must not wedge the key browser's connection
    assert_ok(&ok("data:query", vec![json!(id), json!("db0"), json!("MULTI"), Value::Null]).await, "multi");
    assert_eq!(ok("data:redisGet", vec![json!(id), json!(0), json!("user:1")]).await["value"], "alice");
    let t0 = Instant::now();
    let q = ok("data:query", vec![json!(id), json!("db0"), json!("BLPOP devflow:never 1"), Value::Null]).await;
    assert_ok(&q, "blocking command");
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(ok("data:redisGet", vec![json!(id), json!(0), json!("user:1")]).await["value"], "alice");
    let d = ok("data:redisDelete", vec![json!(id), json!(0), json!(["user:1", "h", "nope"])]).await;
    assert_ok(&d, "delete");
    assert_eq!(d["deleted"], 2);
    let q = ok("data:query", vec![json!(id), json!("db2"), json!("FLUSHDB"), json!({ "confirmDestructive": true })]).await;
    assert_ok(&q, "flushdb");
    assert_ok(&ok("data:createUser", vec![json!(id), json!({ "name": "it_ro", "password": "p w>x", "database": null, "access": "readonly" })]).await, "acl user");
    let users = ok("data:users", vec![json!(id)]).await;
    assert!(users.as_array().unwrap().iter().any(|u| u["name"] == "it_ro" && u["superuser"] == false));
    // creating an existing user must not silently reset it (password + rights) — `default` included
    for name in ["it_ro", "default"] {
        let dup = ok("data:createUser", vec![json!(id), json!({ "name": name, "password": "other", "database": null, "access": "readonly" })]).await;
        assert_eq!(dup["ok"], false, "{name}: {dup}");
        assert!(dup["error"].as_str().unwrap().contains("already exists"), "{dup}");
    }
    let ro = ok("data:connect", vec![json!(id), json!({ "user": "it_ro", "password": "p w>x" })]).await;
    assert_ok(&ro, "login as ACL user");
    let q = ok("data:query", vec![json!(id), json!("db0"), json!("SET nope 1"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap().to_uppercase().contains("NOPERM"), "{q}");
    assert_eq!(ok("data:connect", vec![json!(id), json!({ "password": "wrong" })]).await["needsCredentials"], true);
    ok("data:connect", vec![json!(id), Value::Null]).await;

    // shell
    assert_ok(&ok("data:openShell", vec![json!(id), json!("db0")]).await, "shell");
    assert_no_secret_in_argv(pw);
    let out = run_captured_shell(&["PING"], "");
    assert!(out.contains("PONG"), "{out}");
    ok("data:disconnect", vec![json!(id)]).await;
    drop(c);
}

// ------------------------------------------------------------------ MongoDB

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker"]
async fn mongo_end_to_end() {
    init();
    if !docker_ok() || !image_present("mongo:7") {
        eprintln!("Docker or mongo:7 not available — skipped");
        return;
    }
    let pw = "mo'ngo pw@/";
    let (c, _port) = run_container("mongo", "mongo:7", 27017, &["MONGO_INITDB_ROOT_USERNAME=admin", &format!("MONGO_INITDB_ROOT_PASSWORD={pw}")], &[]);
    let id = format!("docker:{}", c.name);
    connect_when_ready(&id, Duration::from_secs(120)).await;
    let src = ok("data:sources", vec![]).await.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).cloned().unwrap();
    assert_eq!(src["engine"], "mongodb");
    assert_eq!(src["user"], "admin");

    let docs: Vec<Value> = (0..120)
        .map(|i| json!({ "name": format!("p{i}"), "age": i % 70, "tags": ["a", "b"], "nested": { "x": i }, "at": { "$date": "2024-01-02T03:04:05Z" } }))
        .collect();
    let cmd = json!({ "insert": "people", "documents": docs }).to_string();
    let q = ok("data:query", vec![json!(id), json!("app"), json!(cmd), Value::Null]).await;
    assert_ok(&q, "insert");
    assert_eq!(q["sets"][0]["rowsAffected"], 120);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("{ create: 'empty' }"), Value::Null]).await;
    assert_ok(&q, "create");

    // find with mongosh syntax
    let f = ok(
        "data:mongoFind",
        vec![json!(id), json!("app"), json!("people"), json!({ "filter": "{ age: { $gte: 30 }, name: /^p1/ }", "sort": "{ age: -1 }", "projection": "{ _id: 0, name: 1, age: 1 }", "skip": 0, "limit": 5 })],
    )
    .await;
    let docs = f["docs"].as_array().unwrap();
    assert!(!docs.is_empty());
    let first: Value = serde_json::from_str(docs[0].as_str().unwrap()).unwrap();
    assert!(first["age"].as_i64().unwrap() >= 30 && first.get("_id").is_none());
    assert_eq!(f["total"], 20);
    assert!(f["total"].as_u64().unwrap() >= docs.len() as u64);
    assert!(err("data:mongoFind", vec![json!(id), json!("app"), json!("people"), json!({ "filter": "{ age: ", "skip": 0, "limit": 5 })]).await.contains("Invalid filter"));

    // grid
    let r = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("people"), json!({ "offset": 0, "limit": 10, "orderBy": "age", "orderDir": "desc", "filters": [ { "column": "age", "op": "gte", "value": "65" } ] })]).await;
    assert_eq!(r["columns"][0]["name"], "_id");
    assert_eq!(r["total"], 5);
    assert_eq!(r["rows"][0][0]["$type"], "objectId");
    let cols: Vec<String> = r["columns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect();
    let at = cols.iter().position(|c| c == "at").unwrap();
    assert_eq!(r["rows"][0][at], "2024-01-02T03:04:05Z");
    let nested = cols.iter().position(|c| c == "nested").unwrap();
    assert_eq!(r["rows"][0][nested]["$type"], "json");
    let r2 = ok("data:rows", vec![json!(id), json!("app"), Value::Null, json!("people"), json!({ "offset": 0, "limit": 10, "search": "p11" })]).await;
    assert!(r2["total"].as_u64().unwrap() >= 1);

    // edit keeps BSON types
    let oid = r["rows"][0][0].clone();
    let e = ok(
        "data:edit",
        vec![json!(id), json!("app"), Value::Null, json!("people"), json!([
            { "kind": "update", "key": { "_id": oid }, "values": { "at": "2025-05-05T00:00:00Z", "age": 1, "name": "renamed" } },
            { "kind": "insert", "values": { "name": "new", "nested": { "$type": "json", "value": "{\"y\": 2}" } } }
        ])],
    )
    .await;
    assert_ok(&e, "mongo edit");
    let q = ok("data:query", vec![json!(id), json!("app"), json!(format!("{{ find: 'people', filter: {{ name: 'renamed', at: {{ $type: 'date' }}, age: {{ $type: 'int' }} }} }}")), Value::Null]).await;
    assert_eq!(rows_of(&q["sets"][0]).len(), 1, "types preserved: {q}");
    let e = ok("data:edit", vec![json!(id), json!("app"), Value::Null, json!("people"), json!([{ "kind": "delete", "key": { "_id": oid } }])]).await;
    assert_ok(&e, "mongo delete");

    // structure / schema / databases / server
    let st = ok("data:structure", vec![json!(id), json!("app"), Value::Null, json!("people")]).await;
    assert_eq!(st["primaryKey"], json!(["_id"]));
    assert!(st["columns"].as_array().unwrap().iter().any(|c| c["name"] == "nested" && c["dataType"] == "object"));
    assert!(st["indexes"].as_array().unwrap().iter().any(|i| i["name"] == "_id_" && i["primary"] == true));
    let schema = ok("data:schema", vec![json!(id), json!("app")]).await;
    let people = schema[0]["objects"].as_array().unwrap().iter().find(|o| o["name"] == "people").unwrap().clone();
    assert_eq!(people["kind"], "collection");
    assert_eq!(people["rowsEstimate"], 120);
    let dbs = ok("data:databases", vec![json!(id)]).await;
    assert!(dbs.as_array().unwrap().iter().any(|d| d["name"] == "admin" && d["isSystem"] == true));
    assert_eq!(dbs.as_array().unwrap().iter().find(|d| d["name"] == "app").unwrap()["tableCount"], 2);
    let info = ok("data:serverInfo", vec![json!(id)]).await;
    assert!(info["version"].as_str().unwrap().starts_with('7'));

    // guards
    let q = ok("data:query", vec![json!(id), json!("app"), json!("{ drop: 'empty' }"), Value::Null]).await;
    assert!(q["needsConfirmation"].is_object());
    assert_ok(&ok("data:query", vec![json!(id), json!("app"), json!("{ drop: 'empty' }"), json!({ "confirmDestructive": true })]).await, "drop");
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(true)]).await, "ro");
    let q = ok("data:query", vec![json!(id), json!("app"), json!("{ insert: 'people', documents: [{}] }"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"));
    assert_eq!(ok("data:edit", vec![json!(id), json!("app"), Value::Null, json!("people"), json!([{ "kind": "insert", "values": {} }])]).await["ok"], false);
    assert_ok(&ok("data:setReadOnly", vec![json!(id), json!(false)]).await, "rw");

    // export
    let out = tmp_root().join("people.json");
    *SAVE_PATH.lock() = Some(out.clone());
    let x = ok("data:export", vec![json!(id), json!("app"), Value::Null, json!("people"), json!("json")]).await;
    assert_ok(&x, "mongo export");
    let arr: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(arr.as_array().unwrap().len(), 120);
    assert!(arr[0]["_id"]["$oid"].is_string());
    assert_eq!(ok("data:export", vec![json!(id), json!("app"), Value::Null, json!("people"), json!("sql")]).await["ok"], false);

    // users
    assert_ok(&ok("data:createUser", vec![json!(id), json!({ "name": "it_app", "password": "x'y\"z", "database": "app", "access": "readwrite" })]).await, "mongo user");
    let users = ok("data:users", vec![json!(id)]).await;
    assert!(users.as_array().unwrap().iter().any(|u| u["name"] == "admin" && u["superuser"] == true));
    assert!(users.as_array().unwrap().iter().any(|u| u["name"] == "it_app" && u["privileges"] == json!(["readWrite on app"])));
    let login = ok("data:connect", vec![json!(id), json!({ "user": "it_app", "password": "x'y\"z", "database": "app" })]).await;
    assert_ok(&login, "login as db user (authSource fallback)");
    assert_eq!(ok("data:connect", vec![json!(id), json!({ "user": "admin", "password": "bad" })]).await["needsCredentials"], true);
    ok("data:connect", vec![json!(id), Value::Null]).await;
    assert_ok(&ok("data:dropDatabase", vec![json!(id), json!("app")]).await, "drop db");
    assert_eq!(ok("data:dropDatabase", vec![json!(id), json!("admin")]).await["ok"], false);

    // shell: URI only in env, mongosh really connects
    assert_ok(&ok("data:openShell", vec![json!(id), json!("admin")]).await, "shell");
    assert_no_secret_in_argv("ngo pw");
    let out = run_captured_shell(&[], "print('db=' + db.getName() + ' ok=' + db.runCommand({ connectionStatus: 1 }).authInfo.authenticatedUsers.length)\nexit\n");
    assert!(out.contains("db=admin ok=1"), "{out}");
    ok("data:disconnect", vec![json!(id)]).await;
    drop(c);
}

// ------------------------------------------------------------------ remote (SSH tunnel → driver)

struct NetGuard(String);
impl Drop for NetGuard {
    fn drop(&mut self) {
        let _ = devflow_core::proc::std_command("docker").args(["network", "rm", &self.0]).output();
    }
}

struct HostGuard(String);
impl Drop for HostGuard {
    fn drop(&mut self) {
        let id = self.0.clone();
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let _ = call("remote:disconnect", vec![json!(id)]).await;
                let _ = call("remote:deleteHost", vec![json!(id)]).await;
            });
        })
        .join();
    }
}

fn docker_must(args: &[&str]) -> String {
    let o = devflow_core::proc::std_command("docker").args(args).output().unwrap();
    assert!(o.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Remote sources end to end: an Alpine sshd container (with the docker CLI
/// and the Docker socket, so it "sees" containers) and a Postgres reachable
/// only on a private Docker network — discovered over SSH exec, connected
/// through the SSH tunnel to its bridge IP.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Docker, alpine:3.20 and the devflow-remote implementation"]
async fn remote_ssh_end_to_end() {
    init();
    if let Err(e) = devflow_remote::tunnel_tcp("probe", "127.0.0.1", 1, "probe").await {
        if e.contains("not implemented") {
            eprintln!("devflow-remote is not implemented yet ({e}) — skipped");
            return;
        }
    }
    if !docker_ok() || !image_present("alpine:3.20") || !image_present("postgres:17-alpine") {
        eprintln!("Docker / alpine:3.20 / postgres:17-alpine not available — skipped");
        return;
    }
    devflow_remote::register();
    let pid = std::process::id();
    let net = format!("devflow-test-net-{pid}");
    let _ = devflow_core::proc::std_command("docker").args(["network", "rm", &net]).output();
    docker_must(&["network", "create", &net]);
    // dropped last (after the containers)
    let _net = NetGuard(net.clone());
    let pg_name = format!("devflow-test-rpg-{pid}");
    let _ = devflow_core::proc::std_command("docker").args(["rm", "-f", "-v", &pg_name]).output();
    docker_must(&["run", "-d", "--name", &pg_name, "--network", &net, "-e", "POSTGRES_PASSWORD=remote-pw", "-e", "POSTGRES_DB=app", "postgres:17-alpine"]);
    let _pg = Container { name: pg_name.clone() };
    let ssh_name = format!("devflow-test-sshd-{pid}");
    let _ = devflow_core::proc::std_command("docker").args(["rm", "-f", "-v", &ssh_name]).output();
    let ssh_port = free_port();
    let ssh_pw = "ssh-test-pw";
    let script = format!(
        "apk add --no-cache openssh docker-cli >/dev/null && ssh-keygen -A >/dev/null && echo 'root:{ssh_pw}' | chpasswd && \
         sed -i 's/^#*PermitRootLogin.*/PermitRootLogin yes/; s/^#*PasswordAuthentication.*/PasswordAuthentication yes/; s/^#*AllowTcpForwarding.*/AllowTcpForwarding yes/' /etc/ssh/sshd_config && \
         exec /usr/sbin/sshd -D -e"
    );
    let publish = format!("127.0.0.1:{ssh_port}:22");
    docker_must(&[
        "run", "-d", "--name", &ssh_name, "--network", &net, "-p", &publish,
        "-v", "/var/run/docker.sock:/var/run/docker.sock", "alpine:3.20", "sh", "-c", &script,
    ]);
    let _sshd = Container { name: ssh_name.clone() };

    // save + trust + connect the host (retries while apk/sshd come up)
    let input = json!({ "name": "devflow-test", "host": "127.0.0.1", "port": ssh_port, "user": "root", "auth": "password",
        "secret": ssh_pw, "environment": "development", "readOnly": false, "tags": [] });
    let saved = ok("remote:saveHost", vec![input.clone()]).await;
    assert_ok(&saved, "save host");
    let host_id = saved["host"]["id"].as_str().unwrap().to_string();
    let _host = HostGuard(host_id.clone());
    let mut with_id = input.clone();
    with_id["id"] = json!(host_id);
    let started = Instant::now();
    let test = loop {
        let t = ok("remote:test", vec![with_id.clone()]).await;
        if t["hostKey"].is_object() || started.elapsed() > Duration::from_secs(180) {
            break t;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    };
    let fp = test["hostKey"]["fingerprint"].as_str().unwrap_or_else(|| panic!("no host key: {test}")).to_string();
    assert_ok(&ok("remote:trustHostKey", vec![json!(host_id), json!(fp)]).await, "trust");
    let st = ok("remote:connect", vec![json!(host_id)]).await;
    assert_eq!(st["state"], "connected", "{st}");

    // discovery over SSH exec: the private Postgres shows up with its bridge address
    let id = format!("remote:{host_id}:docker:{pg_name}");
    let started = Instant::now();
    let src = loop {
        let list = ok("data:rescan", vec![]).await;
        if let Some(s) = list.as_array().unwrap().iter().find(|s| s["id"] == json!(id)) {
            break s.clone();
        }
        assert!(started.elapsed() < Duration::from_secs(60), "remote container not discovered");
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    assert_eq!(src["origin"], "remote");
    assert_eq!(src["hostId"], json!(host_id));
    assert_eq!(src["port"], 5432);
    assert_eq!(src["hasPassword"], true);
    assert_eq!(src["readOnly"], false);

    // tunnel → driver
    let started = Instant::now();
    loop {
        let c = ok("data:connect", vec![json!(id), Value::Null]).await;
        if c["ok"] == true {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(90), "never connected through the tunnel: {c}");
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let q = ok(
        "data:query",
        vec![json!(id), json!("app"), json!("CREATE TABLE t (id int PRIMARY KEY, v text); INSERT INTO t VALUES (1, 'over ssh'); SELECT v FROM t"), Value::Null],
    )
    .await;
    assert_ok(&q, "query through tunnel");
    assert_eq!(q["sets"][2]["rows"][0][0], "over ssh");
    let r = ok("data:rows", vec![json!(id), json!("app"), json!("public"), json!("t"), json!({ "offset": 0, "limit": 10 })]).await;
    assert_eq!(r["total"], 1);
    let status = ok("remote:status", vec![]).await;
    let mine = status.as_array().unwrap().iter().find(|s| s["id"] == json!(host_id)).unwrap().clone();
    assert!(mine["tunnels"].as_array().unwrap().iter().any(|t| t["purpose"] == json!(format!("data:{id}"))), "{mine}");

    // shell: ssh -t … docker exec -it …, no password anywhere
    assert_ok(&ok("data:openShell", vec![json!(id), json!("app")]).await, "remote shell");
    let opts = TERM_OPTS.lock().clone().unwrap();
    let argv: Vec<String> = opts["command"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert!(argv[0].to_lowercase().contains("ssh"), "{argv:?}");
    assert!(argv.iter().any(|a| a.contains("docker exec -it")), "{argv:?}");
    assert!(!argv.iter().any(|a| a.contains("remote-pw") || a.contains(ssh_pw)), "{argv:?}");

    // a read-only server refuses every write path
    let mut ro = with_id.clone();
    ro["readOnly"] = json!(true);
    ro.as_object_mut().unwrap().remove("secret");
    assert_ok(&ok("remote:saveHost", vec![ro]).await, "host ro");
    let list = ok("data:sources", vec![]).await;
    assert_eq!(list.as_array().unwrap().iter().find(|s| s["id"] == json!(id)).unwrap()["readOnly"], true);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("INSERT INTO t VALUES (2, 'x')"), Value::Null]).await;
    assert!(q["error"]["message"].as_str().unwrap().contains("read-only"), "{q}");
    assert_eq!(ok("data:edit", vec![json!(id), json!("app"), json!("public"), json!("t"), json!([{ "kind": "delete", "key": { "id": 1 } }])]).await["ok"], false);
    assert_eq!(ok("data:createDatabase", vec![json!(id), json!("nope")]).await["ok"], false);
    let q = ok("data:query", vec![json!(id), json!("app"), json!("SELECT count(*) FROM t"), Value::Null]).await;
    assert_ok(&q, "reads still work");

    // disconnect closes the tunnel
    ok("data:disconnect", vec![json!(id)]).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let status = ok("remote:status", vec![]).await;
    let mine = status.as_array().unwrap().iter().find(|s| s["id"] == json!(host_id)).unwrap().clone();
    assert!(!mine["tunnels"].as_array().unwrap().iter().any(|t| t["purpose"] == json!(format!("data:{id}"))), "{mine}");
}

/// The discovery scripts are valid POSIX shell on real Linux images (busybox
/// and dash/bash) and their output parses: the MariaDB image's my.cnf files
/// are found; without systemd the unit script is silently empty.
#[test]
#[ignore = "needs Docker"]
fn remote_discovery_scripts_run_on_linux() {
    if !docker_ok() {
        return;
    }
    let run = |image: &str, script: &str| -> (bool, String, String) {
        let o = devflow_core::proc::std_command("docker").args(["run", "--rm", "--entrypoint", "sh", image, "-c", script]).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    for image in ["mariadb:11", "redis:7-alpine", "postgres:17-alpine"] {
        if !image_present(image) {
            continue;
        }
        let (ok_c, out, err) = run(image, crate::remote::CONFIG_SCRIPT);
        assert!(ok_c, "{image} config script: {err}");
        let files = crate::remote::parse_config_dump(&out);
        if image == "mariadb:11" {
            assert!(files.iter().any(|(p, _)| p == "/etc/mysql/my.cnf"), "{files:?}");
            assert!(files.iter().all(|(p, _)| p.starts_with("/etc/")));
        }
        let (_, out, err) = run(image, crate::remote::UNITS_SCRIPT);
        assert!(!err.to_lowercase().contains("syntax"), "{image} units script: {err}");
        assert!(crate::remote::parse_systemctl_show(&out).is_empty());
    }
}
