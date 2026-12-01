//! Real end-to-end test against a throwaway OpenSSH server in Docker.
//!
//! ```text
//! cargo test -p devflow-remote -- --ignored --nocapture remote_e2e
//! ```
//!
//! Needs Docker (pulls `alpine:3.20` and installs openssh/socat/procps/sudo/
//! docker-cli from the Alpine mirror inside the container) and the Windows
//! OpenSSH client (`ssh-keygen.exe`, `ssh.exe`). Creates `devflow-test-net`,
//! `devflow-test-sshd` (sshd on a random 127.0.0.1 port, the engine's docker
//! socket mounted for the tunnel/probe checks) and `devflow-test-echo`, and
//! removes them afterwards. `DEVFLOW_IT_KEEP=1` leaves the containers and the
//! data dir in place (for `devflow-docker`'s `remote_engine_e2e`) and prints
//! the host id + data dir.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use devflow_core::{json, Value};
use parking_lot::Mutex;

use crate::types::HostConnState;

const NET: &str = "devflow-test-net";
const SSHD: &str = "devflow-test-sshd";
const ECHO: &str = "devflow-test-echo";
const PASSWORD: &str = "Test-Pass-123";
const PASSPHRASE: &str = "it-passphrase";

fn docker(args: &[&str]) -> (bool, String, String) {
    let out = devflow_core::proc::std_command("docker").args(args).output().expect("docker CLI");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

struct Cleanup {
    dir: PathBuf,
    keep: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.keep {
            eprintln!("DEVFLOW_IT_KEEP: leaving {SSHD}, {ECHO}, {NET} and {}", self.dir.display());
            return;
        }
        let _ = docker(&["rm", "-f", SSHD, ECHO]);
        let _ = docker(&["network", "rm", NET]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn keygen(dir: &Path, name: &str, args: &[&str]) -> PathBuf {
    let exe = Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\OpenSSH\ssh-keygen.exe");
    let path = dir.join(name);
    let out = devflow_core::proc::std_command(exe).args(args).args(["-C", "devflow-it", "-q", "-f"]).arg(&path).output().unwrap();
    assert!(out.status.success(), "ssh-keygen {name}: {}", String::from_utf8_lossy(&out.stderr));
    path
}

async fn c(ch: &str, args: Vec<Value>) -> Value {
    devflow_core::call(ch, args).await.unwrap_or_else(|e| panic!("{ch}: {e}"))
}

fn echo_through(addr: std::net::SocketAddr, msg: &str) -> String {
    let mut s = std::net::TcpStream::connect(addr).expect("connect to tunnel");
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(msg.as_bytes()).unwrap();
    let mut buf = vec![0u8; msg.len()];
    s.read_exact(&mut buf).expect("echo reply");
    String::from_utf8(buf).unwrap()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

const SETUP: &str = r#"set -e
apk add --no-cache openssh-server procps socat docker-cli sudo >/dev/null
ssh-keygen -A >/dev/null
adduser -D -s /bin/sh tester
echo "tester:$TEST_PASSWORD" | chpasswd
mkdir -p /home/tester/.ssh
printf '%s\n' "$AUTH_KEYS" > /home/tester/.ssh/authorized_keys
chown -R tester:tester /home/tester/.ssh && chmod 700 /home/tester/.ssh && chmod 600 /home/tester/.ssh/authorized_keys
g=$(stat -c %g /var/run/docker.sock 2>/dev/null || true)
if [ -n "$g" ]; then grp=$(getent group "$g" | cut -d: -f1); if [ -z "$grp" ]; then addgroup -g "$g" dockersock; grp=dockersock; fi; addgroup tester "$grp"; fi
printf '#!/bin/sh\necho "$*" >> /tmp/systemctl.log\n' > /usr/local/bin/systemctl && chmod 755 /usr/local/bin/systemctl
cat > /etc/ssh/devflow_sshd_config <<EOF
Port 22
HostKey /etc/ssh/ssh_host_ed25519_key
HostKey /etc/ssh/ssh_host_ecdsa_key
HostKey /etc/ssh/ssh_host_rsa_key
PasswordAuthentication yes
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AllowTcpForwarding yes
AllowStreamLocalForwarding yes
PermitRootLogin no
MaxAuthTries 10
Subsystem sftp internal-sftp
EOF
socat TCP-LISTEN:7000,fork,reuseaddr EXEC:cat &
socat UNIX-LISTEN:/tmp/devflow-echo.sock,fork,mode=666 EXEC:cat &
exec /usr/sbin/sshd -D -e -f /etc/ssh/devflow_sshd_config
"#;

fn accepted_logins() -> usize {
    let (_, out, err) = docker(&["logs", SSHD]);
    format!("{out}{err}").matches("Accepted ").count()
}

fn host_input(port: u16, name: &str, auth: &str, key: Option<&Path>, secret: Option<&str>, env: &str) -> Value {
    let mut v = json!({
        "name": name, "host": "127.0.0.1", "port": port, "user": "tester", "auth": auth,
        "environment": env, "tags": ["it"],
    });
    if let Some(k) = key {
        v["keyPath"] = json!(k.to_string_lossy());
    }
    if let Some(s) = secret {
        v["secret"] = json!(s);
    }
    v
}

async fn save(input: Value) -> Value {
    let r = c("remote:saveHost", vec![input]).await;
    assert_eq!(r["ok"], true, "saveHost: {r}");
    r["host"].clone()
}

async fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn remote_e2e() {
    if !docker(&["version", "--format", "{{.Server.Version}}"]).0 {
        eprintln!("skipped: Docker engine not reachable");
        return;
    }
    let keep = std::env::var("DEVFLOW_IT_KEEP").is_ok_and(|v| v == "1");
    // a path WITH a space: exercises the ssh.exe known_hosts quoting
    let dir = std::env::temp_dir().join(format!("devflow remote it {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("keys")).unwrap();
    let _cleanup = Cleanup { dir: dir.clone(), keep };
    let _ = docker(&["rm", "-f", SSHD, ECHO]);
    let _ = docker(&["network", "rm", NET]);

    // ---- keys: ed25519 (OpenSSH, passphrase), RSA (PEM), ECDSA (no passphrase)
    let kd = dir.join("keys");
    let ed = keygen(&kd, "id_ed25519", &["-t", "ed25519", "-N", PASSPHRASE]);
    let rsa = keygen(&kd, "id_rsa_pem", &["-t", "rsa", "-b", "2048", "-m", "PEM", "-N", ""]);
    let ec = keygen(&kd, "id_ecdsa", &["-t", "ecdsa", "-N", ""]);
    assert!(std::fs::read_to_string(&rsa).unwrap().starts_with("-----BEGIN RSA PRIVATE KEY-----"));
    let auth_keys: Vec<String> =
        [&ed, &rsa, &ec].iter().map(|p| std::fs::read_to_string(format!("{}.pub", p.display())).unwrap().trim().to_string()).collect();

    // ---- containers
    if !docker(&["image", "inspect", "alpine:3.20"]).0 && !docker(&["pull", "alpine:3.20"]).0 {
        eprintln!("skipped: cannot pull alpine:3.20 (Docker Hub unreachable)");
        return;
    }
    assert!(docker(&["network", "create", NET]).0);
    let port = free_port();
    let publish = format!("127.0.0.1:{port}:22");
    let auth_env = format!("AUTH_KEYS={}", auth_keys.join("\n"));
    let pw_env = format!("TEST_PASSWORD={PASSWORD}");
    let (ok, _, err) = docker(&[
        "run", "-d", "--name", SSHD, "--network", NET, "-p", &publish, "-v", "/var/run/docker.sock:/var/run/docker.sock",
        "-e", &auth_env, "-e", &pw_env, "alpine:3.20", "sh", "-c", SETUP,
    ]);
    assert!(ok, "docker run sshd: {err}");
    let (ok, _, err) = docker(&[
        "run", "-d", "--name", ECHO, "--network", NET, "--network-alias", "echo", "alpine:3.20", "sh", "-c",
        "apk add --no-cache socat >/dev/null && exec socat TCP-LISTEN:8000,fork,reuseaddr EXEC:cat",
    ]);
    assert!(ok, "docker run echo: {err}");
    let t = Instant::now();
    loop {
        let (_, out, err) = docker(&["logs", SSHD]);
        let logs = format!("{out}{err}");
        if logs.contains("Server listening") {
            break;
        }
        let running = docker(&["inspect", "-f", "{{.State.Running}}", SSHD]).1.trim() == "true";
        if !running || t.elapsed() > Duration::from_secs(180) {
            if logs.contains("unable to select packages") || logs.contains("temporary error") || logs.contains("network error") {
                eprintln!("skipped: the Alpine package mirror is unreachable:\n{logs}");
                return;
            }
            panic!("sshd container did not come up:\n{logs}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // echo container ready?
    let t = Instant::now();
    while !docker(&["exec", ECHO, "sh", "-c", "netstat -ltn 2>/dev/null | grep -q ':8000 '"]).0 {
        assert!(t.elapsed() < Duration::from_secs(120), "echo container did not come up: {:?}", docker(&["logs", ECHO]));
        std::thread::sleep(Duration::from_millis(500));
    }

    // ---- app side
    let data = dir.join("app data");
    devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: data.clone() }));
    crate::register();
    crate::start().await;
    devflow_runner::register();
    let events: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    {
        let ev = events.clone();
        devflow_core::subscribe("remote:status", move |a| {
            let s = &a[0];
            ev.lock().push((s["id"].as_str().unwrap_or("").to_string(), s["state"].as_str().unwrap_or("").to_string()));
        });
    }
    for ch in [
        "remote:hosts", "remote:saveHost", "remote:deleteHost", "remote:pickKey", "remote:test", "remote:trustHostKey",
        "remote:connect", "remote:disconnect", "remote:status", "remote:terminal", "remote:metrics", "remote:services",
        "remote:serviceAction", "remote:processes", "remote:logs",
    ] {
        assert!(devflow_core::registry::has_handler(ch), "{ch} not registered");
    }

    // ---- 1. password host (production ⇒ read-only by default)
    let h1 = save(host_input(port, "it password", "password", None, Some(PASSWORD), "production")).await;
    let id1 = h1["id"].as_str().unwrap().to_string();
    assert_eq!((h1["readOnly"].as_bool(), h1["hasSecret"].as_bool(), h1["hostKeyFingerprint"].is_null()), (Some(true), Some(true), true));
    let raw = std::fs::read_to_string(data.join("devflow-store.json")).unwrap();
    assert!(!raw.contains(PASSWORD), "password stored in clear text");
    assert!(crate::is_read_only(&id1) && crate::host(&id1).unwrap()["name"] == "it password");

    // connecting before trusting the key is refused, and says why
    let st = c("remote:connect", vec![json!(id1)]).await;
    assert_eq!(st["state"], "error", "{st}");
    assert!(st["error"].as_str().unwrap().to_lowercase().contains("host key"), "{st}");

    // test with an UNSAVED input (the UI's new-host flow): the key is reported,
    // but the password is NOT sent to a server whose key is not trusted yet
    let logins0 = accepted_logins();
    let t = c("remote:test", vec![host_input(port, "unsaved", "password", None, Some(PASSWORD), "production")]).await;
    eprintln!("test (unsaved, password): {t}");
    assert_eq!(t["ok"], false, "{t}");
    assert_eq!(t["error"], json!(crate::UNTRUSTED_NO_PASSWORD));
    assert_eq!((t["needsHostKeyTrust"].as_bool(), t["hostKey"]["known"].as_bool(), t["hostKey"]["changed"].as_bool()), (Some(true), Some(false), Some(false)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(accepted_logins(), logins0, "a password was sent to an untrusted server");
    // a key login (a signature bound to this session) still runs: full test result
    let t = c("remote:test", vec![host_input(port, "unsaved key", "key", Some(&ec), None, "development")]).await;
    eprintln!("test (unsaved, key): {t}");
    assert_eq!(t["ok"], true, "{t}");
    assert_eq!(t["needsHostKeyTrust"], true);
    assert!(t["os"].as_str().unwrap().contains("Alpine Linux"), "{t}");
    assert_eq!(t["dockerAvailable"], true);
    assert!(t["latencyMs"].as_u64().is_some());
    assert_eq!(accepted_logins(), logins0 + 1);
    // the fingerprint is exactly what OpenSSH computes for the server's key file
    let alg = t["hostKey"]["algorithm"].as_str().unwrap().to_string();
    let fp = t["hostKey"]["fingerprint"].as_str().unwrap().to_string();
    let file = match alg.as_str() {
        "ssh-ed25519" => "ed25519",
        a if a.starts_with("ecdsa") => "ecdsa",
        _ => "rsa",
    };
    let (_, kg, _) = docker(&["exec", SSHD, "ssh-keygen", "-lf", &format!("/etc/ssh/ssh_host_{file}_key.pub")]);
    assert_eq!(kg.split_whitespace().nth(1), Some(fp.as_str()), "ssh-keygen says {kg}");

    // trust (pinned from the key seen by the unsaved test) → connect
    let r = c("remote:trustHostKey", vec![json!(id1), json!(fp)]).await;
    assert_eq!(r, json!({ "ok": true }));
    let wrong = c("remote:trustHostKey", vec![json!(id1), json!("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")]).await;
    assert_eq!(wrong["ok"], false, "{wrong}");
    let st = c("remote:connect", vec![json!(id1)]).await;
    eprintln!("connect: {st}");
    assert_eq!(st["state"], "connected", "{st}");
    assert!(st["connectedAt"].as_u64().is_some() && st["latencyMs"].as_u64().is_some());
    let h = crate::host(&id1).unwrap();
    assert!(h["lastConnectedAt"].as_u64().is_some() && h["os"].as_str().unwrap().contains("Alpine"), "{h}");
    assert_eq!(h["dockerAvailable"], true);
    assert_eq!(h["hostKeyFingerprint"], json!(fp));
    assert_eq!(h["hostKeyAlgorithm"], json!(alg));
    let t = c("remote:test", vec![{
        let mut i = host_input(port, "it password", "password", None, None, "production");
        i["id"] = json!(id1);
        i
    }])
    .await;
    assert_eq!((t["ok"].as_bool(), t["needsHostKeyTrust"].as_bool(), t["hostKey"]["known"].as_bool()), (Some(true), Some(false), Some(true)), "{t}");
    assert!(t["os"].as_str().unwrap().contains("Alpine Linux") && t["dockerAvailable"] == true, "{t}");
    // wrong password against the trusted key → clear failure, key still reported
    let t = c("remote:test", vec![{
        let mut i = host_input(port, "it password", "password", None, Some("nope"), "production");
        i["id"] = json!(id1);
        i
    }])
    .await;
    assert_eq!(t["ok"], false);
    assert!(t["error"].as_str().unwrap().contains("Permission denied"), "{t}");
    assert_eq!(t["hostKey"]["fingerprint"], json!(fp));
    // the saved password was not replaced by the one only tested
    assert!(crate::store::record(&id1).unwrap().secret().unwrap().unwrap().expose() == PASSWORD);

    // ---- exec
    let o = crate::exec(&id1, "echo hello; echo oops >&2; printf '%s' \"$0\" >&2; exit 3", Duration::from_secs(10)).await.unwrap();
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (Some(3), "hello\n", "oops\nsh"));
    let o = crate::exec(&id1, "cat; echo done", Duration::from_secs(10)).await.unwrap(); // stdin is empty
    assert_eq!(o.stdout, "done\n");
    // a line that reads stdin does not swallow the next lines (BusyBox ash)
    let o = crate::exec(&id1, "read x; echo \"got:$x\"\necho second\ncat\necho third", Duration::from_secs(10)).await.unwrap();
    assert_eq!(o.stdout, "got:\nsecond\nthird\n");
    let e = crate::exec(&id1, "sleep 5", Duration::from_secs(1)).await.unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    let o = crate::exec(&id1, "head -c 9000000 /dev/zero", Duration::from_secs(30)).await.unwrap();
    assert_eq!((o.stdout.len(), o.code), (crate::ssh::OUTPUT_CAP, None));
    assert!(o.stderr.contains("truncated"));

    // ---- tunnels
    let a = crate::tunnel_tcp(&id1, "127.0.0.1", 7000, "it:echo").await.unwrap();
    assert_eq!(echo_through(a, "ping through ssh\n"), "ping through ssh\n");
    assert_eq!(crate::tunnel_tcp(&id1, "127.0.0.1", 7000, "it:echo").await.unwrap(), a, "reused");
    let b = crate::tunnel_tcp(&id1, "echo", 8000, "it:echo2").await.unwrap();
    assert_ne!(a, b);
    assert_eq!(echo_through(b, "to another container\n"), "to another container\n");
    let e = crate::tunnel_tcp(&id1, "127.0.0.1", 7999, "it:bad").await.unwrap_err();
    assert!(e.contains("not reachable"), "{e}");
    let u = crate::tunnel_unix(&id1, "/tmp/devflow-echo.sock", "it:unix").await.unwrap();
    assert_eq!(echo_through(u, "unix socket\n"), "unix socket\n");
    let e = crate::tunnel_unix(&id1, "/tmp/nope.sock", "it:bad").await.unwrap_err();
    assert!(e.contains("could not open /tmp/nope.sock"), "{e}");
    let d = crate::tunnel_unix(&id1, "/var/run/docker.sock", "it:docker").await.unwrap();
    {
        let mut s = std::net::TcpStream::connect(d).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(b"GET /_ping HTTP/1.0\r\nHost: docker\r\n\r\n").unwrap();
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        assert!(resp.starts_with("HTTP/1.0 200") && resp.ends_with("OK"), "docker /_ping: {resp}");
    }
    let st = crate::status(&id1);
    let mut tun: Vec<(String, String)> = st.tunnels.iter().map(|t| (t.remote_target.clone(), t.purpose.clone())).collect();
    tun.sort();
    assert_eq!(
        tun,
        [
            ("127.0.0.1:7000", "it:echo"),
            ("echo:8000", "it:echo2"),
            ("unix:/tmp/devflow-echo.sock", "it:unix"),
            ("unix:/var/run/docker.sock", "it:docker"),
        ]
        .map(|(a, b)| (a.to_string(), b.to_string()))
    );
    crate::close_tunnels(&id1, "it:echo").await;
    assert!(crate::status(&id1).tunnels.iter().all(|t| t.purpose != "it:echo"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(std::net::TcpStream::connect(a).is_err(), "closed tunnel still listening");

    // ---- dashboard
    let m = c("remote:metrics", vec![json!(id1)]).await;
    eprintln!("metrics: {m}");
    assert!(m["cpuCores"].as_u64().unwrap() >= 1 && m["memTotalBytes"].as_u64().unwrap() > 0);
    assert!(m["cpuPercent"].as_f64().unwrap() >= 0.0 && m["processCount"].as_u64().unwrap() >= 3);
    assert_eq!(m["disks"][0]["mount"], "/");
    let m2 = c("remote:metrics", vec![json!(id1)]).await; // single-sample path (previous kept)
    assert!(m2["ts"].as_u64() > m["ts"].as_u64() && m2["uptimeSecs"].as_u64().unwrap() > 0);
    let p = c("remote:processes", vec![json!(id1)]).await;
    let procs = p.as_array().unwrap();
    assert!(procs.iter().any(|x| x["command"].as_str().unwrap().contains("sshd")), "{p}");
    assert!(procs.iter().any(|x| x["user"] == "tester"));
    let e = devflow_core::call("remote:services", vec![json!(id1)]).await.unwrap_err();
    assert!(e.contains("systemd"), "{e}");
    let e = devflow_core::call("remote:logs", vec![json!(id1), Value::Null, json!(50)]).await.unwrap_err();
    assert!(e.contains("journal"), "{e}");
    let e = devflow_core::call("remote:logs", vec![json!(id1), json!("x;reboot"), json!(50)]).await.unwrap_err();
    assert!(e.contains("not a valid systemd unit"), "{e}");

    // service control: read-only refused; then sudo without NOPASSWD → needsSudo; then allowed
    let r = c("remote:serviceAction", vec![json!(id1), json!("nginx"), json!("restart")]).await;
    assert!(r["ok"] == false && r["error"].as_str().unwrap().contains("read-only"), "{r}");
    let mut i = host_input(port, "it password", "password", None, None, "production");
    i["id"] = json!(id1);
    i["readOnly"] = json!(false);
    let h = save(i).await;
    assert_eq!(h["readOnly"], false);
    assert_eq!(crate::status(&id1).state, HostConnState::Connected, "a metadata-only edit keeps the session");
    let r = c("remote:serviceAction", vec![json!(id1), json!("nginx; reboot"), json!("restart")]).await;
    assert_eq!(r["ok"], false, "{r}");
    let r = c("remote:serviceAction", vec![json!(id1), json!("nginx"), json!("restart")]).await;
    eprintln!("serviceAction (no sudo rule): {r}");
    assert_eq!((r["ok"].as_bool(), r["needsSudo"].as_bool()), (Some(false), Some(true)), "{r}");
    assert!(docker(&["exec", SSHD, "sh", "-c", "echo 'tester ALL=(ALL) NOPASSWD: /usr/local/bin/systemctl' > /etc/sudoers.d/tester"]).0);
    let r = c("remote:serviceAction", vec![json!(id1), json!("nginx"), json!("restart")]).await;
    assert_eq!(r, json!({ "ok": true }));
    assert_eq!(docker(&["exec", SSHD, "cat", "/tmp/systemctl.log"]).1, "restart -- nginx.service\n");

    // ---- 2. encrypted ed25519 key (passphrase) — trusted via a fresh key scan
    let bad = c("remote:saveHost", vec![host_input(port, "it ed25519", "key", Some(&ed), Some("wrong"), "staging")]).await;
    assert!(bad["ok"] == false && bad["error"].as_str().unwrap().contains("passphrase"), "{bad}");
    let none = c("remote:saveHost", vec![host_input(port, "it ed25519", "key", Some(&ed), None, "staging")]).await;
    assert!(none["error"].as_str().unwrap().contains("passphrase-protected"), "{none}");
    let pubf = c("remote:saveHost", vec![host_input(port, "x", "key", Some(&ed.with_extension("pub")), None, "staging")]).await;
    assert!(pubf["error"].as_str().unwrap().contains("PUBLIC"), "{pubf}");
    let h2 = save(host_input(port, "it ed25519", "key", Some(&ed), Some(PASSPHRASE), "staging")).await;
    let id2 = h2["id"].as_str().unwrap().to_string();
    assert_eq!(h2["readOnly"], false);
    super::PRESENTED.lock().clear();
    assert_eq!(c("remote:trustHostKey", vec![json!(id2), json!(fp)]).await, json!({ "ok": true }));
    let st = c("remote:connect", vec![json!(id2)]).await;
    assert_eq!(st["state"], "connected", "{st}");
    assert_eq!(crate::exec(&id2, "id -un", Duration::from_secs(10)).await.unwrap().stdout, "tester\n");

    // ---- 3. RSA PEM key (rsa-sha2 signatures)
    let h3 = save(host_input(port, "it rsa", "key", Some(&rsa), None, "development")).await;
    let id3 = h3["id"].as_str().unwrap().to_string();
    assert_eq!(c("remote:trustHostKey", vec![json!(id3), json!(fp)]).await["ok"], true);
    assert_eq!(c("remote:connect", vec![json!(id3)]).await["state"], "connected");

    // ---- 4. ECDSA key without passphrase: ssh.exe argv + app terminal
    let h4 = save(host_input(port, "it ecdsa", "key", Some(&ec), None, "development")).await;
    let id4 = h4["id"].as_str().unwrap().to_string();
    assert_eq!(c("remote:trustHostKey", vec![json!(id4), json!(fp)]).await["ok"], true);
    let argv = crate::ssh_argv(&id4, &["echo", "pinned-ok"]).unwrap();
    eprintln!("ssh argv: {argv:?}");
    let kh = crate::argv::known_hosts_path(&id4);
    assert!(kh.to_string_lossy().contains("app data"), "path with a space");
    assert_eq!(std::fs::read_to_string(&kh).unwrap().lines().count(), 1);
    let run_ssh = |argv: &[String]| {
        let out = devflow_core::proc::std_command(&argv[0])
            .args(["-o", "BatchMode=yes"])
            .args(&argv[1..])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let (ok, out, err) = run_ssh(&argv);
    // `-t` gets a pty even with BatchMode here → CRLF line endings
    assert!(ok && out.trim() == "pinned-ok", "ssh.exe with the pinned key failed: {out:?} {err}");
    // the docker crate's shape: leading -t hoisted, rest is the remote command
    let argv_t = crate::ssh_argv(&id4, &["-t", "docker", "version", "--format", "{{.Server.Os}}"]).unwrap();
    let (ok, out, err) = run_ssh(&argv_t);
    assert!(ok && out.trim() == "linux", "ssh docker version: {out} {err}");
    // pin a DIFFERENT key in that file → ssh.exe must refuse (StrictHostKeyChecking)
    std::fs::write(&kh, crate::hostkey::known_hosts_line("127.0.0.1", port, "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILeMcTvzl21FTXPEZf8H+d1jBONuSw0YGRRbUEosOV4j")).unwrap();
    let (ok, _, err) = run_ssh(&argv);
    assert!(!ok && err.contains("Host key verification failed"), "ssh.exe accepted an unpinned key: {err}");
    // the app terminal (ConPTY + ssh.exe) logs in with the key and runs a command
    let term: Arc<Mutex<String>> = Arc::default();
    {
        let t = term.clone();
        devflow_core::subscribe("term:data", move |a| t.lock().push_str(a.get(1).and_then(|v| v.as_str()).unwrap_or("")));
    }
    let r = c("remote:terminal", vec![json!(id4)]).await;
    eprintln!("terminal: {r}");
    assert_eq!(r["ok"], true, "{r}");
    let sid = r["sessionId"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_secs(2)).await;
    c("term:write", vec![json!(sid), json!("echo TERM-$((6*7))\r")]).await;
    wait_for("terminal output", 30, || term.lock().contains("TERM-42")).await;
    c("term:write", vec![json!(sid), json!("exit\r")]).await;
    c("term:dispose", vec![json!(sid)]).await;

    // ---- 5. agent auth: clear error when it cannot work
    let h5 = save(host_input(port, "it agent", "agent", None, None, "development")).await;
    let id5 = h5["id"].as_str().unwrap().to_string();
    assert_eq!(c("remote:trustHostKey", vec![json!(id5), json!(fp)]).await["ok"], true);
    let st = c("remote:connect", vec![json!(id5)]).await;
    eprintln!("agent connect: {st}");
    if st["state"] != "connected" {
        assert!(st["error"].as_str().unwrap().to_lowercase().contains("agent"), "{st}");
    }

    // ---- reconnect: kill the server-side sessions; the tunnel users bring it back
    let before = crate::status(&id1).connected_at;
    events.lock().clear();
    assert!(docker(&["exec", SSHD, "pkill", "-f", "sshd: tester"]).0);
    wait_for("reconnect", 40, || {
        let s = crate::status(&id1);
        s.state == HostConnState::Connected && s.connected_at != before
    })
    .await;
    {
        let ev = events.lock();
        let mine: Vec<&str> = ev.iter().filter(|(i, _)| *i == id1).map(|(_, s)| s.as_str()).collect();
        eprintln!("status events during reconnect: {mine:?}");
        assert!(mine.contains(&"connecting") && mine.last() == Some(&"connected"), "{mine:?}");
    }
    assert_eq!(echo_through(u, "after reconnect\n"), "after reconnect\n");
    assert_eq!(crate::status(&id1).tunnels.len(), 3);

    // ---- changed host key: hard error, nothing sent
    let real_pin = crate::store::record(&id1).unwrap().host_key.clone();
    crate::store::mutate(&id1, |r| {
        r.host_key = Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILeMcTvzl21FTXPEZf8H+d1jBONuSw0YGRRbUEosOV4j".into());
        r.host.host_key_fingerprint = Some("SHA256:qBN9EtuU2sBP7uOZ2Y8LJ01Lzbn2TF41MASmplICLZI".into());
    });
    let st = c("remote:disconnect", vec![json!(id1)]).await;
    assert_eq!((st["state"].as_str(), st["tunnels"].as_array().map(|t| t.len())), (Some("disconnected"), Some(0)));
    let logins = accepted_logins();
    let st = c("remote:connect", vec![json!(id1)]).await;
    eprintln!("changed key connect: {st}");
    let e = st["error"].as_str().unwrap();
    assert!(st["state"] == "error" && e.to_lowercase().contains("host key") && e.contains("man-in-the-middle"), "{st}");
    let mut i = host_input(port, "it password", "password", None, None, "production");
    i["id"] = json!(id1);
    let t = c("remote:test", vec![i]).await;
    assert_eq!((t["ok"].as_bool(), t["hostKey"]["changed"].as_bool(), t["needsHostKeyTrust"].as_bool()), (Some(false), Some(true), Some(true)), "{t}");
    assert!(t["error"].as_str().unwrap().to_lowercase().contains("host key"));
    assert_eq!(accepted_logins(), logins, "credentials were sent to a server with a changed key");
    assert!(crate::exec(&id1, "true", Duration::from_secs(5)).await.unwrap_err().to_lowercase().contains("host key"));
    crate::store::mutate(&id1, |r| {
        r.host_key = real_pin.clone();
        r.host.host_key_fingerprint = Some(fp.clone());
    });

    // ---- idle sweep: sessions without tunnels close
    wait_for("hosts 2/3 reconnected", 40, || {
        crate::status(&id2).state == HostConnState::Connected && crate::status(&id3).state == HostConnState::Connected
    })
    .await;
    // …but never under a call in flight
    let running = tokio::spawn({
        let id2 = id2.clone();
        async move { crate::exec(&id2, "sleep 2; echo survived", Duration::from_secs(20)).await }
    });
    tokio::time::sleep(Duration::from_millis(700)).await;
    crate::session::idle_sweep(Duration::ZERO).await;
    assert_eq!(crate::status(&id2).state, HostConnState::Connected, "idle sweep closed a busy session");
    assert_eq!(crate::status(&id3).state, HostConnState::Disconnected);
    assert_eq!(running.await.unwrap().unwrap().stdout, "survived\n");
    crate::session::idle_sweep(Duration::ZERO).await;
    assert_eq!(crate::status(&id2).state, HostConnState::Disconnected);
    assert_eq!(crate::status(&id3).state, HostConnState::Disconnected);

    // ---- status lists every saved host
    let all = c("remote:status", vec![]).await;
    assert_eq!(all.as_array().unwrap().len(), c("remote:hosts", vec![]).await.as_array().unwrap().len());

    // ---- guest mode blocks actions
    devflow_core::license::publish(devflow_core::license::LicenseSnapshot { guest: true, ..Default::default() });
    let g = c("remote:saveHost", vec![host_input(port, "guest", "agent", None, None, "development")]).await;
    assert_eq!(g["error"], devflow_core::license::GUEST_ACTION_ERROR);
    assert_eq!(c("remote:connect", vec![json!(id2)]).await["error"], devflow_core::license::GUEST_ACTION_ERROR);
    assert!(crate::exec(&id2, "true", Duration::from_secs(5)).await.is_err());
    assert_eq!(crate::ssh_argv(&id4, &[]).unwrap_err(), devflow_core::license::GUEST_ACTION_ERROR);
    devflow_core::license::publish(devflow_core::license::LicenseSnapshot::default());

    // ---- delete: disconnects, removes the record, pin and known_hosts file
    let kh3 = crate::argv::known_hosts_path(&id3);
    crate::ssh_argv(&id3, &[]).unwrap();
    assert!(kh3.is_file());
    assert_eq!(c("remote:deleteHost", vec![json!(id3)]).await, json!({ "ok": true }));
    assert!(crate::host(&id3).is_none() && !kh3.exists());
    assert_eq!(c("remote:deleteHost", vec![json!(id3)]).await["ok"], false);

    if keep {
        eprintln!("DEVFLOW_TEST_REMOTE_HOST={id4}");
        eprintln!("DEVFLOW_TEST_DATA_DIR={}", data.display());
    }
    c("remote:disconnect", vec![json!(id1)]).await;
    crate::shutdown().await;
}
