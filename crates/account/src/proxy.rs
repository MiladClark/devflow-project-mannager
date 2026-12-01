//! Local HTTPS proxy (server parts of `electron/lib/proxy.ts` +
//! `electron/ipc/proxy.ts`): mkcert certificates, a hosts-file block and a
//! Caddy reverse proxy on :8443. `proxy:validateSlug` / `proxy:domain` live
//! in devflow-sys.
//!
//! Differences from the TS, all deliberate:
//! * tools run without `shell: true`, so paths with spaces work (the data
//!   dir is `%APPDATA%\DevFlow Manager`, which broke the unquoted TS command
//!   lines and Caddyfile `tls` directives — certificate paths are now quoted);
//! * the hosts file is written directly first (as the TS did) and, when that
//!   is denied, through a UAC-elevated PowerShell helper; unchanged content
//!   (or a block that already lists every needed domain) is not rewritten, and
//!   removals never prompt for elevation;
//! * Caddy liveness is checked with `try_wait` instead of `!proc.killed`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine;
use devflow_core::{handle, json, proc, store, Args, Value};
use devflow_sys::{env as sysenv, slug};
use parking_lot::Mutex;
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

pub const HOSTS_MARKER_BEGIN: &str = "# DevFlow begin";
pub const HOSTS_MARKER_END: &str = "# DevFlow end";
const RUN_TIMEOUT: Duration = Duration::from_secs(30);
/// `mkcert -install` shows the Windows "install this root certificate?"
/// dialog; give the user time to answer it.
const MKCERT_INSTALL_TIMEOUT: Duration = Duration::from_secs(120);

fn tool_paths(cmd: &str) -> &'static [&'static str] {
    match cmd {
        "mkcert" => &[
            r"%LOCALAPPDATA%\Microsoft\WinGet\Links\mkcert.exe",
            r"%ProgramFiles%\mkcert\mkcert.exe",
            r"%ChocolateyInstall%\bin\mkcert.exe",
        ],
        "caddy" => &[
            r"%LOCALAPPDATA%\Microsoft\WinGet\Links\caddy.exe",
            r"%ProgramFiles%\Caddy\caddy.exe",
            r"%ChocolateyInstall%\bin\caddy.exe",
        ],
        _ => &[],
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    project_id: String,
    port: u16,
    domain: String,
}

struct CaddyProc {
    child: tokio::process::Child,
    stderr: Arc<Mutex<String>>,
}

/// Registered projects, in insertion order (JS `Map` semantics). Proxy
/// operations are serialized by [`ops`].
fn ops() -> &'static tokio::sync::Mutex<Vec<Entry>> {
    static R: OnceLock<tokio::sync::Mutex<Vec<Entry>>> = OnceLock::new();
    R.get_or_init(|| tokio::sync::Mutex::new(Vec::new()))
}

/// Kept outside [`ops`] so `stop_proxy` never waits behind a long operation.
fn caddy_slot() -> &'static Mutex<Option<CaddyProc>> {
    static C: OnceLock<Mutex<Option<CaddyProc>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn caddy_running() -> bool {
    let mut g = caddy_slot().lock();
    match g.as_mut().map(|c| c.child.try_wait()) {
        Some(Ok(None)) => true,
        Some(_) => {
            *g = None;
            false
        }
        None => false,
    }
}

fn data_path(parts: &[&str]) -> PathBuf {
    let mut p = crate::util::data_dir();
    for part in parts {
        p.push(part);
    }
    p
}

fn certs_dir() -> PathBuf {
    let d = data_path(&["certs"]);
    let _ = std::fs::create_dir_all(&d);
    d
}

fn caddy_config_path() -> PathBuf {
    data_path(&["Caddyfile"])
}

fn hosts_path() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    Path::new(&root).join(r"System32\drivers\etc\hosts")
}

/// `publicUrl(domain)`
pub fn public_url(domain: &str) -> String {
    let port = slug::https_port();
    if port == 443 {
        format!("https://{domain}/")
    } else {
        format!("https://{domain}:{port}/")
    }
}

/// `caddySiteAddress(domain)`
fn caddy_site_address(domain: &str) -> String {
    let port = slug::https_port();
    if port == 443 {
        domain.to_string()
    } else {
        format!("{domain}:{port}")
    }
}

/// `resolveTool(cmd)` — PATH (detect env) first, then well-known locations.
/// Blocking (the first PATH refresh reads the registry via PowerShell).
fn resolve_tool(cmd: &str) -> Option<String> {
    if let Some(hit) = sysenv::which(cmd) {
        return Some(hit);
    }
    let env = sysenv::detect_env();
    tool_paths(cmd)
        .iter()
        .map(|p| sysenv::expand_env(p, &env))
        .find(|p| !p.is_empty() && Path::new(p).exists())
}

async fn resolve_tools() -> (Option<String>, Option<String>) {
    tokio::task::spawn_blocking(|| (resolve_tool("mkcert"), resolve_tool("caddy"))).await.unwrap_or((None, None))
}

struct RunOut {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn tool_command(program: &str, args: &[&str]) -> tokio::process::Command {
    let lower = program.to_ascii_lowercase();
    let mut cmd = if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        let line = std::iter::once(program)
            .chain(args.iter().copied())
            .map(proc::quote_cmd_arg)
            .collect::<Vec<_>>()
            .join(" ");
        proc::shell_command(&line)
    } else {
        let mut c = proc::command(program);
        c.args(args);
        c
    };
    cmd.env_clear().envs(sysenv::detect_env());
    cmd
}

/// `run(cmd, args)` — exec with the detect env and a timeout.
async fn run(program: &str, args: &[&str], timeout: Duration) -> RunOut {
    let out = proc::output(tool_command(program, args), timeout).await;
    RunOut { ok: out.ok(), stdout: out.stdout.trim().to_string(), stderr: out.stderr.trim().to_string() }
}

fn read_hosts_blocking() -> String {
    std::fs::read_to_string(hosts_path()).unwrap_or_default()
}

async fn read_hosts() -> String {
    tokio::task::spawn_blocking(read_hosts_blocking).await.unwrap_or_default()
}

/// The hosts file with the DevFlow block replaced by `domains`
/// (`writeHostsBlock` minus the write).
pub fn render_hosts(existing: &str, domains: &[String]) -> String {
    let eol = "\r\n";
    let mut block = vec![HOSTS_MARKER_BEGIN.to_string()];
    block.extend(domains.iter().map(|d| format!("127.0.0.1 {d}")));
    block.push(HOSTS_MARKER_END.to_string());
    let block = block.join(eol);
    // /# DevFlow begin[\s\S]*?# DevFlow end\r?\n?/ — first occurrence only
    let cleaned = match existing.find(HOSTS_MARKER_BEGIN) {
        Some(start) => match existing[start..].find(HOSTS_MARKER_END) {
            Some(rel) => {
                let mut end = start + rel + HOSTS_MARKER_END.len();
                let rest = &existing[end..];
                if rest.starts_with("\r\n") {
                    end += 2;
                } else if rest.starts_with('\n') {
                    end += 1;
                }
                format!("{}{}", &existing[..start], &existing[end..])
            }
            None => existing.to_string(),
        },
        None => existing.to_string(),
    };
    let cleaned = cleaned.trim_end();
    if cleaned.is_empty() {
        format!("{block}{eol}")
    } else {
        format!("{cleaned}{eol}{eol}{block}{eol}")
    }
}

/// Domains currently listed inside the DevFlow block (None = no block).
pub fn block_domains(existing: &str) -> Option<Vec<String>> {
    let start = existing.find(HOSTS_MARKER_BEGIN)?;
    let body = &existing[start + HOSTS_MARKER_BEGIN.len()..];
    let end = body.find(HOSTS_MARKER_END)?;
    Some(
        body[..end]
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                (it.next() == Some("127.0.0.1")).then(|| it.next().map(str::to_string)).flatten()
            })
            .collect(),
    )
}

fn ps_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// Write the hosts file through a UAC-elevated, hidden PowerShell.
fn write_hosts_elevated(content: &str) -> Result<(), String> {
    let tmp = data_path(&["hosts.devflow.tmp"]);
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    let script = format!(
        "$ErrorActionPreference='Stop'; [System.IO.File]::WriteAllBytes('{}', [System.IO.File]::ReadAllBytes('{}'))",
        ps_quote(&hosts_path().to_string_lossy()),
        ps_quote(&tmp.to_string_lossy()),
    );
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ps = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let params = format!("-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -EncodedCommand {encoded}");
    let res = crate::platform::run_elevated(&ps, &params, 120_000);
    let _ = std::fs::remove_file(&tmp);
    match res? {
        0 => Ok(()),
        code => Err(format!("Could not write hosts file (exit code {code}).")),
    }
}

/// Make the DevFlow hosts block list `domains`. With `allow_elevation`
/// a denied direct write falls back to a UAC prompt.
fn write_hosts_block_blocking(domains: &[String], allow_elevation: bool, skip_if_superset: bool) -> Result<(), String> {
    let existing = read_hosts_blocking();
    if skip_if_superset {
        if let Some(listed) = block_domains(&existing) {
            if domains.iter().all(|d| listed.contains(d)) {
                return Ok(());
            }
        }
    }
    let next = render_hosts(&existing, domains);
    if next == existing {
        return Ok(());
    }
    match std::fs::write(hosts_path(), &next) {
        Ok(()) => Ok(()),
        Err(e) if allow_elevation => write_hosts_elevated(&next).map_err(|elev| {
            log::warn!("proxy: hosts write failed ({e}); elevated write failed: {elev}");
            elev
        }),
        Err(e) => Err(e.to_string()),
    }
}

async fn write_hosts_block(domains: Vec<String>, allow_elevation: bool, skip_if_superset: bool) -> Result<(), String> {
    tokio::task::spawn_blocking(move || write_hosts_block_blocking(&domains, allow_elevation, skip_if_superset))
        .await
        .map_err(|e| e.to_string())?
}

/// `ensureCert(domain, mkcert)` → (cert, key)
async fn ensure_cert(domain: &str, mkcert: &str) -> Option<(PathBuf, PathBuf)> {
    let dir = tokio::task::spawn_blocking(certs_dir).await.ok()?;
    let cert = dir.join(format!("{domain}.pem"));
    let key = dir.join(format!("{domain}-key.pem"));
    if cert.exists() && key.exists() {
        return Some((cert, key));
    }
    let (c, k) = (cert.to_string_lossy().into_owned(), key.to_string_lossy().into_owned());
    let r = run(mkcert, &["-cert-file", &c, "-key-file", &k, domain], RUN_TIMEOUT).await;
    r.ok.then_some((cert, key))
}

fn caddy_quote(p: &Path) -> String {
    format!("\"{}\"", p.to_string_lossy().replace('\\', "/").replace('"', "\\\""))
}

/// Caddyfile text for `(domain, port, cert, key)` sites.
pub fn render_caddyfile(sites: &[(String, u16, PathBuf, PathBuf)]) -> String {
    let blocks: Vec<String> = sites
        .iter()
        .map(|(domain, port, cert, key)| {
            format!(
                "{} {{\n  reverse_proxy 127.0.0.1:{port}\n  tls {} {}\n}}",
                caddy_site_address(domain),
                caddy_quote(cert),
                caddy_quote(key)
            )
        })
        .collect();
    if blocks.is_empty() {
        "# DevFlow — no active projects\n".into()
    } else {
        blocks.join("\n\n")
    }
}

/// `writeCaddyfile(mkcert)` → error message on failure.
async fn write_caddyfile(registry: &[Entry], mkcert: &str) -> Option<String> {
    let mut sites = Vec::new();
    for e in registry {
        match ensure_cert(&e.domain, mkcert).await {
            Some((c, k)) => sites.push((e.domain.clone(), e.port, c, k)),
            None => {
                return Some(format!(
                    "Could not create certificate for {}. Run Local HTTPS setup in Settings.",
                    e.domain
                ))
            }
        }
    }
    let text = render_caddyfile(&sites);
    if let Err(e) = tokio::fs::write(caddy_config_path(), text).await {
        return Some(e.to_string());
    }
    None
}

/// `reloadCaddy(mkcert, caddy)`
async fn reload_caddy(registry: &[Entry], mkcert: &str, caddy: &str) -> Result<(), String> {
    if let Some(err) = write_caddyfile(registry, mkcert).await {
        return Err(err);
    }
    let cfg = caddy_config_path();
    if !cfg.exists() {
        return Err("Caddy config was not created.".into());
    }
    let cfg_s = cfg.to_string_lossy().into_owned();

    if caddy_running() {
        let r = run(caddy, &["reload", "--config", &cfg_s], RUN_TIMEOUT).await;
        if r.ok {
            return Ok(());
        }
        return Err(if r.stderr.is_empty() { "Caddy reload failed.".into() } else { r.stderr });
    }

    if !store::settings().proxy_auto_start && registry.is_empty() {
        return Ok(());
    }

    let mut cmd = tool_command(caddy, &["run", "--config", &cfg_s]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    if let Some(err) = child.stderr.take() {
        let buf = stderr_buf.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut b = buf.lock();
                b.push_str(&line);
                b.push('\n');
                if b.len() > 16 * 1024 {
                    let cut = b.len() - 8 * 1024;
                    let cut = (cut..b.len()).find(|&i| b.is_char_boundary(i)).unwrap_or(0);
                    b.drain(..cut);
                }
            }
        });
    }
    if let Some(mut out) = child.stdout.take() {
        // never let an undrained pipe block Caddy
        tokio::spawn(async move {
            let mut sink = [0u8; 4096];
            while matches!(out.read(&mut sink).await, Ok(n) if n > 0) {}
        });
    }
    *caddy_slot().lock() = Some(CaddyProc { child, stderr: stderr_buf.clone() });

    // TS: resolve ok if still alive after 800 ms, else report stderr
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    loop {
        let exited = {
            let mut g = caddy_slot().lock();
            match g.as_mut().map(|c| c.child.try_wait()) {
                Some(Ok(None)) => None,
                Some(Ok(Some(status))) => {
                    *g = None;
                    Some(status.code())
                }
                Some(Err(_)) | None => {
                    *g = None;
                    Some(None)
                }
            }
        };
        if let Some(code) = exited {
            tokio::time::sleep(Duration::from_millis(50)).await; // let stderr drain
            let stderr = stderr_buf.lock().trim().to_string();
            return Err(match (stderr.is_empty(), code) {
                (false, _) => stderr,
                (true, Some(c)) if c != 0 => format!("Caddy exited with code {c}"),
                _ => "Caddy failed to start.".into(),
            });
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProxySetupStatus {
    pub mkcert_installed: bool,
    pub mkcert_trusted: bool,
    pub caddy_installed: bool,
    pub caddy_running: bool,
    pub hosts_configured: bool,
    pub ready: bool,
    pub https_port: u16,
}

/// `getProxySetupStatus()` (callers hold [`ops`]).
async fn status_inner() -> ProxySetupStatus {
    let (mkcert, caddy) = resolve_tools().await;
    let mut mkcert_trusted = false;
    if let Some(m) = &mkcert {
        let r = run(m, &["-CAROOT"], RUN_TIMEOUT).await;
        mkcert_trusted = r.ok && Path::new(&r.stdout).join("rootCA.pem").exists();
    }
    let hosts_configured = read_hosts().await.contains(HOSTS_MARKER_BEGIN);
    ProxySetupStatus {
        mkcert_installed: mkcert.is_some(),
        mkcert_trusted,
        caddy_installed: caddy.is_some(),
        caddy_running: caddy_running(),
        hosts_configured,
        ready: mkcert.is_some() && caddy.is_some() && hosts_configured && mkcert_trusted,
        https_port: slug::https_port(),
    }
}

pub async fn get_proxy_setup_status() -> ProxySetupStatus {
    let _g = ops().lock().await;
    status_inner().await
}

/// `setupProxy()` (callers hold [`ops`]).
async fn setup_inner(registry: &[Entry]) -> Result<(), String> {
    let (mkcert, caddy) = resolve_tools().await;
    let mkcert = mkcert.ok_or("mkcert is not installed. Install it from Apps & Tools.")?;
    let caddy = caddy.ok_or("Caddy is not installed. Install it from Apps & Tools.")?;

    let install = run(&mkcert, &["-install"], MKCERT_INSTALL_TIMEOUT).await;
    if !install.ok {
        return Err(if install.stderr.is_empty() {
            "mkcert -install failed. Run DevFlow as Administrator once, then retry setup.".into()
        } else {
            install.stderr
        });
    }

    let domains: Vec<String> = registry.iter().map(|e| e.domain.clone()).collect();
    write_hosts_block(domains, true, true).await.map_err(|e| {
        if e.is_empty() {
            "Could not write hosts file. Run DevFlow as Administrator once.".to_string()
        } else {
            e
        }
    })?;

    reload_caddy(registry, &mkcert, &caddy).await
}

pub async fn setup_proxy() -> Value {
    let registry = ops().lock().await;
    match setup_inner(&registry).await {
        Ok(()) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// `registerProxy(projectId, port)` → (url, error)
pub async fn register_proxy(project_id: &str, port: u16) -> (Option<String>, Option<String>) {
    let settings = store::settings();
    if !settings.local_domains_enabled {
        return (None, Some("Enable “Local HTTPS domains” in Settings, then restart the dev server.".into()));
    }
    let Some(domain) = slug::project_domain(project_id) else {
        return (None, Some("Could not resolve local domain for this project.".into()));
    };

    let mut registry = ops().lock().await;
    let (mkcert, caddy) = resolve_tools().await;
    let (Some(mkcert), Some(caddy)) = (mkcert, caddy) else {
        return (
            None,
            Some("Install mkcert and Caddy from Apps & Tools, then run Local HTTPS setup in Settings.".into()),
        );
    };

    let entry = Entry { project_id: project_id.to_string(), port, domain: domain.clone() };
    let mut next = registry.clone();
    match next.iter_mut().find(|e| e.project_id == project_id) {
        Some(e) => *e = entry,
        None => next.push(entry),
    }

    if !status_inner().await.ready {
        // set up with the new project already included so the hosts file is
        // written (and elevation requested) once, not twice
        if let Err(e) = setup_inner(&next).await {
            let e = if e.is_empty() {
                "Local HTTPS setup failed. Run setup in Settings as Administrator.".into()
            } else {
                e
            };
            return (None, Some(e));
        }
    }
    *registry = next;

    let domains: Vec<String> = registry.iter().map(|e| e.domain.clone()).collect();
    if write_hosts_block(domains, true, true).await.is_err() {
        return (None, Some("Could not update hosts file. Run DevFlow as Administrator once.".into()));
    }

    if let Err(e) = reload_caddy(&registry, &mkcert, &caddy).await {
        registry.retain(|e| e.project_id != project_id);
        let e = if e.is_empty() { "Caddy failed to start reverse proxy.".into() } else { e };
        return (None, Some(e));
    }
    (Some(public_url(&domain)), None)
}

/// `unregisterProxy(projectId)`
pub async fn unregister_proxy(project_id: &str) {
    let mut registry = ops().lock().await;
    if !registry.iter().any(|e| e.project_id == project_id) {
        return;
    }
    registry.retain(|e| e.project_id != project_id);
    let (Some(mkcert), Some(caddy)) = resolve_tools().await else { return };
    // removals never prompt for elevation; a stale 127.0.0.1 line is harmless
    let domains: Vec<String> = registry.iter().map(|e| e.domain.clone()).collect();
    let _ = write_hosts_block(domains, false, false).await;
    let _ = reload_caddy(&registry, &mkcert, &caddy).await;
}

/// `stopProxy()` — kill the Caddy child.
pub async fn stop_proxy() {
    let taken = caddy_slot().lock().take();
    if let Some(mut c) = taken {
        let _ = c.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), c.child.wait()).await;
        let tail = c.stderr.lock().len();
        log::debug!("proxy: caddy stopped ({tail} bytes of stderr captured)");
    }
}

pub fn register() {
    handle("proxy:status", |_a: Args| async move { Ok(get_proxy_setup_status().await) });
    handle("proxy:setup", |_a: Args| async move { Ok(setup_proxy().await) });
    handle("internal:proxy.register", |a: Args| async move {
        let id = a.str(0)?;
        let port: u16 = a.get(1)?;
        let (url, error) = register_proxy(&id, port).await;
        let mut m = serde_json::Map::new();
        m.insert("ok".into(), json!(url.is_some()));
        m.insert("url".into(), json!(url));
        if let Some(e) = error {
            m.insert("error".into(), json!(e));
        }
        Ok(Value::Object(m))
    });
    handle("internal:proxy.unregister", |a: Args| async move {
        let id = a.str(0)?;
        unregister_proxy(&id).await;
        Ok(Value::Null)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_block_rendering() {
        let d = vec!["app.test".to_string(), "api.test".to_string()];
        assert_eq!(
            render_hosts("", &d),
            "# DevFlow begin\r\n127.0.0.1 app.test\r\n127.0.0.1 api.test\r\n# DevFlow end\r\n"
        );
        let existing = "127.0.0.1 localhost\r\n\r\n# DevFlow begin\r\n127.0.0.1 old.test\r\n# DevFlow end\r\n# tail\r\n";
        assert_eq!(
            render_hosts(existing, &d[..1]),
            "127.0.0.1 localhost\r\n\r\n# tail\r\n\r\n# DevFlow begin\r\n127.0.0.1 app.test\r\n# DevFlow end\r\n"
        );
        // idempotent
        let once = render_hosts("127.0.0.1 localhost\n", &d);
        assert_eq!(render_hosts(&once, &d), once);
        // empty block keeps the markers (hostsConfigured)
        assert!(render_hosts("x\n", &[]).ends_with("x\r\n\r\n# DevFlow begin\r\n# DevFlow end\r\n"));
    }

    #[test]
    fn block_domain_listing() {
        let h = render_hosts("127.0.0.1 localhost\r\n", &["a.test".into(), "b.test".into()]);
        assert_eq!(block_domains(&h), Some(vec!["a.test".to_string(), "b.test".to_string()]));
        assert_eq!(block_domains("127.0.0.1 localhost"), None);
    }

    #[test]
    fn caddyfile_rendering() {
        assert_eq!(render_caddyfile(&[]), "# DevFlow — no active projects\n");
        let sites = vec![
            (
                "app.test".to_string(),
                5173u16,
                PathBuf::from(r"C:\Users\A B\AppData\Roaming\DevFlow Manager\certs\app.test.pem"),
                PathBuf::from(r"C:\Users\A B\AppData\Roaming\DevFlow Manager\certs\app.test-key.pem"),
            ),
            ("api.test".to_string(), 3000u16, PathBuf::from("c.pem"), PathBuf::from("k.pem")),
        ];
        let port = slug::https_port();
        let expected = format!(
            "app.test:{port} {{\n  reverse_proxy 127.0.0.1:5173\n  tls \"C:/Users/A B/AppData/Roaming/DevFlow Manager/certs/app.test.pem\" \"C:/Users/A B/AppData/Roaming/DevFlow Manager/certs/app.test-key.pem\"\n}}\n\napi.test:{port} {{\n  reverse_proxy 127.0.0.1:3000\n  tls \"c.pem\" \"k.pem\"\n}}"
        );
        assert_eq!(render_caddyfile(&sites), expected);
    }

    #[test]
    fn urls() {
        assert_eq!(public_url("app.test"), format!("https://app.test:{}/", slug::https_port()));
    }

    #[test]
    fn status_serializes() {
        let s = ProxySetupStatus {
            mkcert_installed: true,
            mkcert_trusted: false,
            caddy_installed: true,
            caddy_running: false,
            hosts_configured: true,
            ready: false,
            https_port: 8443,
        };
        assert_eq!(
            serde_json::to_value(s).unwrap(),
            json!({ "mkcertInstalled": true, "mkcertTrusted": false, "caddyInstalled": true, "caddyRunning": false, "hostsConfigured": true, "ready": false, "httpsPort": 8443 })
        );
    }
}
