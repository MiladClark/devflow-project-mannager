//! The Docker Engine client for the current context — this computer (bollard
//! over the Windows named pipe `npipe:////./pipe/docker_engine`) or a remote
//! host (bollard over HTTP to a local SSH forward of the server's
//! `/var/run/docker.sock`) — plus per-call timeouts and error mapping.

use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use bollard::errors::Error as BollardError;
use bollard::{Docker, API_DEFAULT_VERSION};
use parking_lot::Mutex;

use crate::context::{self, Target, DOCKER_SOCK, TUNNEL_PURPOSE};
use crate::types::DockerStatus;

pub const NOT_RUNNING: &str = "Docker Desktop is not running";
pub const NO_RESPONSE: &str = "Docker did not respond in time";

/// Quick reads (list / inspect / version).
pub const T_QUICK: Duration = Duration::from_secs(15);
/// Container lifecycle actions (stop waits up to 10 s for a graceful exit).
pub const T_ACTION: Duration = Duration::from_secs(60);
/// `system df` / prune can walk the whole data root.
pub const T_SLOW: Duration = Duration::from_secs(120);

pub const DOCKER_DESKTOP_PATHS: [&str; 2] = [
    r"C:\Program Files\Docker\Docker\Docker Desktop.exe",
    r"C:\Program Files (x86)\Docker\Docker\Docker Desktop.exe",
];

/// Opening / reusing the SSH forward (may connect the SSH session first).
const T_TUNNEL: Duration = Duration::from_secs(30);
const T_NEGOTIATE: Duration = Duration::from_secs(15);

static CLIENT: Mutex<Option<Docker>> = Mutex::new(None);
/// Remote client: (host id, local forward address, client with negotiated API version).
static REMOTE: Mutex<Option<(String, SocketAddr, Docker)>> = Mutex::new(None);

/// Client for the current context (cheap to clone — connections are pooled).
pub async fn docker() -> Result<Docker, String> {
    docker_for(&context::current()).await
}

/// Client for a given context.
pub async fn docker_for(target: &Target) -> Result<Docker, String> {
    match target {
        Target::Local => local_client(),
        Target::Remote(id) => remote_client(id).await,
    }
}

fn local_client() -> Result<Docker, String> {
    let mut g = CLIENT.lock();
    if let Some(d) = g.as_ref() {
        return Ok(d.clone());
    }
    let d = Docker::connect_with_local_defaults().map_err(|e| format!("Cannot connect to Docker: {e}"))?;
    *g = Some(d.clone());
    Ok(d)
}

/// `tunnel_unix` reuses a live forward (and reconnects the SSH session when
/// it dropped), so it is asked every time; the bollard client is rebuilt only
/// when the forward's address changes.
async fn remote_client(id: &str) -> Result<Docker, String> {
    let Some(h) = context::host(id) else {
        return Err("The remote host selected for Docker no longer exists — switch back to This computer".to_string());
    };
    let name = context::host_name(id);
    if context::docker_available(&h) == Some(false) {
        return Err(format!("Docker is not available on {name}"));
    }
    let addr = match tokio::time::timeout(T_TUNNEL, devflow_remote::tunnel_unix(id, DOCKER_SOCK, TUNNEL_PURPOSE)).await {
        Ok(Ok(a)) => a,
        Ok(Err(e)) => return Err(format!("Cannot reach Docker on {name}: {e}")),
        Err(_) => return Err(format!("Connecting to {name} timed out")),
    };
    if let Some((h, a, d)) = REMOTE.lock().as_ref() {
        if h == id && *a == addr {
            return Ok(d.clone());
        }
    }
    let d = Docker::connect_with_http(&format!("http://{addr}"), 120, API_DEFAULT_VERSION)
        .map_err(|e| format!("Cannot connect to Docker on {name}: {e}"))?;
    // the server may run an older engine: talk its API version
    let d = match tokio::time::timeout(T_NEGOTIATE, d.negotiate_version()).await {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => {
            let user = h.get("user").and_then(|u| u.as_str()).unwrap_or("the SSH user").to_string();
            return Err(format!(
                "Docker on {name} did not answer through the SSH tunnel ({}). Check that Docker is running there and that {user} may use {DOCKER_SOCK} (docker group).",
                error_chain(&e)
            ));
        }
        Err(_) => return Err(format!("Docker on {name} did not respond in time")),
    };
    *REMOTE.lock() = Some((id.to_string(), addr, d.clone()));
    Ok(d)
}

/// Drop the pooled connections (after the engine went away / restarted, or
/// the context changed).
pub fn reset_client() {
    *CLIENT.lock() = None;
    *REMOTE.lock() = None;
}

/// "Engine unreachable" text for the current context.
pub fn unreachable_text() -> String {
    match context::current() {
        Target::Local => NOT_RUNNING.to_string(),
        Target::Remote(id) => format!("Docker on {} is not reachable", context::host_name(&id)),
    }
}

/// The error and every `source()` below it, joined — hyper hides the OS error
/// (`The system cannot find the file specified. (os error 2)`) a few levels down.
pub fn error_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![e.to_string()];
    let mut cur = e.source();
    while let Some(s) = cur {
        let t = s.to_string();
        if !parts.iter().any(|p| p.contains(&t)) {
            parts.push(t);
        }
        cur = s.source();
    }
    parts.join(": ")
}

/// Text that means "the engine is not there" (pipe missing, connection refused,
/// Docker Desktop's proxy answering for a stopped VM).
pub fn is_engine_down_text(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    [
        "os error 2)",
        "cannot find the file specified",
        "os error 231",
        "all pipe instances are busy",
        "connection refused",
        "os error 10061",
        "client error (connect)",
        "dockerdesktoplinuxengine",
        "docker_engine_linux",
        "is the docker daemon running",
        "error during connect",
        "socket not found",
        "the pipe is being closed",
        "os error 232",
        "os error 233",
    ]
    .iter()
    .any(|p| l.contains(p))
}

/// Map a bollard error to the text shown in the UI: Docker's own message for
/// API errors, a friendly sentence when the engine is unreachable.
pub fn friendly(e: &BollardError) -> String {
    match e {
        BollardError::DockerResponseServerError { status_code, message } => {
            let m = message.trim();
            let gateway_down = matches!(status_code, 502 | 503) && m.is_empty();
            if gateway_down || is_engine_down_text(m) {
                NOT_RUNNING.to_string()
            } else if m.is_empty() {
                format!("Docker responded with status {status_code}")
            } else {
                capitalize(m)
            }
        }
        BollardError::RequestTimeoutError => NO_RESPONSE.to_string(),
        BollardError::DockerStreamError { error } => capitalize(error.trim()),
        BollardError::SocketNotFoundError(_) => NOT_RUNNING.to_string(),
        other => {
            let chain = error_chain(other);
            if is_engine_down_text(&chain) {
                NOT_RUNNING.to_string()
            } else {
                chain
            }
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Run one engine call with a timeout; errors become UI text. An unreachable
/// engine also drops the pooled client so the next call reconnects cleanly.
pub async fn timed<T, F>(dur: Duration, fut: F) -> Result<T, String>
where
    F: Future<Output = Result<T, BollardError>>,
{
    match tokio::time::timeout(dur, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => {
            let m = friendly(&e);
            if m == NOT_RUNNING {
                reset_client();
                return Err(unreachable_text());
            }
            Err(m)
        }
        Err(_) => Err(NO_RESPONSE.to_string()),
    }
}

/// Docker CLI on the refreshed PATH, or Docker Desktop in its usual folder.
pub async fn installed() -> bool {
    tokio::task::spawn_blocking(|| {
        devflow_sys::env::which("docker").is_some() || DOCKER_DESKTOP_PATHS.iter().any(|p| Path::new(p).exists())
    })
    .await
    .unwrap_or(false)
}

/// Engine reachable → `Some(server version)`.
pub async fn engine_version(target: &Target) -> Result<String, String> {
    let d = docker_for(target).await?;
    let v = timed(Duration::from_secs(5), d.version()).await?;
    Ok(v.version.unwrap_or_default())
}

/// `DockerStatus`: installed = CLI / Desktop present (remote: the docker
/// socket tunnel opened), running = engine reachable.
pub async fn status() -> DockerStatus {
    let target = context::current();
    match &target {
        Target::Local => {
            let (installed, version) = tokio::join!(installed(), engine_version(&target));
            match version {
                Ok(v) => DockerStatus { installed: true, running: true, version: (!v.is_empty()).then_some(v) },
                Err(_) => DockerStatus { installed, running: false, version: None },
            }
        }
        Target::Remote(id) => match docker_for(&target).await {
            Ok(d) => match timed(Duration::from_secs(10), d.version()).await {
                Ok(v) => {
                    let v = v.version.unwrap_or_default();
                    DockerStatus { installed: true, running: true, version: (!v.is_empty()).then_some(v) }
                }
                Err(_) => DockerStatus { installed: true, running: false, version: None },
            },
            Err(_) => DockerStatus {
                installed: context::host(id).as_ref().and_then(context::docker_available).unwrap_or(false),
                running: false,
                version: None,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_mapping() {
        let e = BollardError::DockerResponseServerError {
            status_code: 404,
            message: "No such container: nope".into(),
        };
        assert_eq!(friendly(&e), "No such container: nope");
        let e = BollardError::DockerResponseServerError {
            status_code: 409,
            message: "conflict: unable to remove repository reference \"redis:7\" (must force)".into(),
        };
        assert!(friendly(&e).starts_with("Conflict: unable to remove"));
        let e = BollardError::DockerResponseServerError {
            status_code: 500,
            message: "open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified.".into(),
        };
        assert_eq!(friendly(&e), NOT_RUNNING);
        let e = BollardError::DockerResponseServerError { status_code: 503, message: String::new() };
        assert_eq!(friendly(&e), NOT_RUNNING);
        let e = BollardError::IOError {
            err: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "The system cannot find the file specified. (os error 2)",
            ),
        };
        assert_eq!(friendly(&e), NOT_RUNNING);
        assert_eq!(friendly(&BollardError::RequestTimeoutError), NO_RESPONSE);
        assert_eq!(friendly(&BollardError::SocketNotFoundError("//./pipe/docker_engine".into())), NOT_RUNNING);
        let e = BollardError::DockerStreamError { error: "manifest unknown".into() };
        assert_eq!(friendly(&e), "Manifest unknown");
        assert!(!is_engine_down_text("No such image: x"));
    }
}
