//! SSH client (russh): handshake with host-key policy, authentication
//! (key / password + keyboard-interactive / Windows OpenSSH agent), exec
//! channels and the connect-time probe.

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{AlgorithmKind, ChannelMsg, MethodKind, MethodSet};
use tokio::sync::Notify;

use crate::hostkey::{self, KeyMatch};
use crate::store::HostRecord;
use crate::types::RemoteAuth;
use crate::ExecOutput;

pub(crate) const TCP_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
pub(crate) const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const KEEPALIVE: Duration = Duration::from_secs(30);
/// Output cap per stream for [`exec`].
pub(crate) const OUTPUT_CAP: usize = 8 * 1024 * 1024;
pub(crate) const AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

pub(crate) type SshHandle = Handle<Client>;

/// russh client handler: records the presented host key and accepts it only
/// when it matches the pin (or, for an explicit test/scan, always).
pub(crate) struct Client {
    accept_any: bool,
    pinned_key: Option<String>,
    pinned_fp: Option<String>,
    seen: Arc<Mutex<Option<PublicKey>>>,
    closed: Arc<Notify>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let pk = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(c) => PublicKey::new(c.public_key().clone(), ""),
        };
        let m = hostkey::compare(&pk, self.pinned_key.as_deref(), self.pinned_fp.as_deref());
        *self.seen.lock() = Some(pk);
        Ok(self.accept_any || m == KeyMatch::Trusted)
    }

    async fn disconnected(&mut self, reason: client::DisconnectReason<Self::Error>) -> Result<(), Self::Error> {
        self.closed.notify_one();
        match reason {
            client::DisconnectReason::ReceivedDisconnect(_) => Ok(()),
            client::DisconnectReason::Error(e) => Err(e),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub msg: String,
    /// the key the server presented, when we got that far
    pub key: Option<Box<PublicKey>>,
    /// retrying cannot help until something changes (credentials rejected,
    /// host key changed / not trusted, no common algorithm, unreadable key):
    /// the reconnect loop stops and on-demand callers back off longer
    pub permanent: bool,
}

impl Failure {
    fn new(msg: impl Into<String>, key: Option<PublicKey>) -> Self {
        Self { msg: msg.into(), key: key.map(Box::new), permanent: false }
    }
    fn permanent(msg: impl Into<String>, key: Option<PublicKey>) -> Self {
        Self { permanent: true, ..Self::new(msg, key) }
    }
}

/// Why authentication failed; `transient` = a transport problem (or a local
/// agent that is not up yet), not a rejection by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthError {
    pub msg: String,
    pub transient: bool,
}

impl AuthError {
    fn rejected(msg: impl Into<String>) -> Self {
        Self { msg: msg.into(), transient: false }
    }
    fn transient(msg: impl Into<String>) -> Self {
        Self { msg: msg.into(), transient: true }
    }
}

impl From<String> for AuthError {
    fn from(msg: String) -> Self {
        Self::rejected(msg)
    }
}

impl From<&str> for AuthError {
    fn from(msg: &str) -> Self {
        Self::rejected(msg)
    }
}

/// What is pinned for a host: the full key (`<alg> <base64>`), its
/// fingerprint and algorithm name.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Pin<'a> {
    pub key: Option<&'a str>,
    pub fingerprint: Option<&'a str>,
    pub algorithm: Option<&'a str>,
}

impl<'a> Pin<'a> {
    pub fn of(rec: &'a HostRecord) -> Self {
        let key = rec.host_key.as_deref();
        Pin {
            key,
            fingerprint: rec.host.host_key_fingerprint.as_deref(),
            algorithm: key.and_then(|k| k.split_whitespace().next()).or(rec.host.host_key_algorithm.as_deref()),
        }
    }

    pub fn is_set(&self) -> bool {
        self.key.is_some() || self.fingerprint.is_some_and(|f| !f.is_empty())
    }
}

/// Host-key algorithms offered in the key exchange: the pinned key's type
/// first (so a server that also has other key types presents the pinned one
/// instead of tripping a false "host key changed"), then the rest. SHA-2
/// only — `ssh-rsa` (SHA-1) host-key signatures are never accepted, the same
/// policy as the ssh.exe argv (`HostKeyAlgorithms`).
pub(crate) fn host_key_preference(pinned_alg: Option<&str>) -> Vec<Algorithm> {
    let all = [
        Algorithm::Ed25519,
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
        Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
        Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
    ];
    let mut out: Vec<Algorithm> = match pinned_alg {
        Some("ssh-rsa") => all.iter().filter(|a| matches!(a, Algorithm::Rsa { .. })).cloned().collect(),
        Some(p) => all.iter().filter(|a| a.as_str() == p).cloned().collect(),
        None => Vec::new(),
    };
    for a in all {
        if !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// A completed handshake (not yet authenticated).
pub(crate) struct Handshake {
    pub handle: SshHandle,
    pub key: PublicKey,
    pub closed: Arc<Notify>,
}

fn config(pinned_alg: Option<&str>) -> Arc<client::Config> {
    let preferred = russh::Preferred { key: host_key_preference(pinned_alg).into(), ..Default::default() };
    Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(KEEPALIVE),
        keepalive_max: 3,
        nodelay: true,
        preferred,
        ..Default::default()
    })
}

fn endpoint(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// TCP connect + SSH key exchange. With `accept_any` every host key is
/// accepted (explicit test / key scan) — the caller decides what to do with
/// [`Handshake::key`]. Otherwise only the pinned key is accepted. The pinned
/// key's algorithm is negotiated first in both cases.
pub(crate) async fn handshake(host: &str, port: u16, accept_any: bool, pin: Pin<'_>) -> Result<Handshake, Failure> {
    let (pinned_key, pinned_fp) = (pin.key, pin.fingerprint);
    let ep = endpoint(host, port);
    let tcp = match tokio::time::timeout(TCP_TIMEOUT, tokio::net::TcpStream::connect((host, port))).await {
        Err(_) => return Err(Failure::new(format!("Timed out connecting to {ep}."), None)),
        Ok(Err(e)) => {
            let msg = match e.kind() {
                std::io::ErrorKind::ConnectionRefused => format!("Connection refused by {ep} — is the SSH server running on that port?"),
                std::io::ErrorKind::TimedOut => format!("Timed out connecting to {ep}."),
                _ => format!("Could not connect to {ep}: {e}"),
            };
            return Err(Failure::new(msg, None));
        }
        Ok(Ok(s)) => s,
    };
    let _ = tcp.set_nodelay(true);
    let seen = Arc::new(Mutex::new(None));
    let closed = Arc::new(Notify::new());
    let handler = Client {
        accept_any,
        pinned_key: pinned_key.map(str::to_string),
        pinned_fp: pinned_fp.map(str::to_string),
        seen: seen.clone(),
        closed: closed.clone(),
    };
    let res = tokio::time::timeout(HANDSHAKE_TIMEOUT, client::connect_stream(config(pin.algorithm), tcp, handler)).await;
    let key = seen.lock().clone();
    match res {
        Ok(Ok(handle)) => match key {
            Some(key) => Ok(Handshake { handle, key, closed }),
            None => Err(Failure::new(format!("{ep}: the server presented no host key."), None)),
        },
        Ok(Err(e)) => {
            if let (Some(k), russh::Error::UnknownKey) = (&key, &e) {
                let fp = hostkey::fingerprint(k);
                return Err(match hostkey::compare(k, pinned_key, pinned_fp) {
                    KeyMatch::Changed => Failure::permanent(
                        hostkey::changed_key_error(host, port, &fp, pinned_fp.unwrap_or("the pinned key")),
                        key.clone(),
                    ),
                    _ => Failure::permanent(
                        format!("The host key of {ep} ({fp}) is not trusted yet — test the connection and trust the key first."),
                        key.clone(),
                    ),
                });
            }
            if let russh::Error::NoCommonAlgo { kind: AlgorithmKind::Key, theirs, .. } = &e {
                return Err(Failure::permanent(
                    format!(
                        "{ep} offers no host-key algorithm DevFlow accepts (it offers: {}). \
                         SHA-1 `ssh-rsa` host keys are refused — update the server's OpenSSH (7.2 or newer signs with rsa-sha2).",
                        if theirs.is_empty() { "none".to_string() } else { theirs.join(", ") }
                    ),
                    key,
                ));
            }
            let permanent = matches!(e, russh::Error::NoCommonAlgo { .. });
            Err(Failure { permanent, ..Failure::new(format!("SSH handshake with {ep} failed: {e}"), key) })
        }
        Err(_) => Err(Failure::new(format!("Timed out during the SSH handshake with {ep}."), key)),
    }
}

/// Connect for real use: pinned key enforced, then authenticate.
pub(crate) async fn connect(rec: &HostRecord, secret: Option<&str>) -> Result<(Handshake, u64), Failure> {
    let pin = Pin::of(rec);
    if !pin.is_set() {
        return Err(Failure::permanent(
            format!(
                "{} has no trusted host key yet — test the connection and trust the server's key first.",
                endpoint(&rec.host.host, rec.host.port)
            ),
            None,
        ));
    }
    let mut hs = handshake(&rec.host.host, rec.host.port, false, pin).await?;
    let key = hs.key.clone();
    match tokio::time::timeout(AUTH_TIMEOUT, authenticate(&mut hs.handle, rec, secret)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            close(&hs.handle).await;
            return Err(Failure { permanent: !e.transient, ..Failure::new(e.msg, Some(key)) });
        }
        Err(_) => {
            close(&hs.handle).await;
            return Err(Failure::new("Timed out while authenticating.", Some(key)));
        }
    }
    let latency = ping(&hs.handle).await.unwrap_or(0);
    Ok((hs, latency))
}

/// Round-trip time of a keepalive request in ms (`None` = no reply).
pub(crate) async fn ping(h: &SshHandle) -> Option<u64> {
    let t = Instant::now();
    match tokio::time::timeout(Duration::from_secs(15), h.send_ping()).await {
        Ok(Ok(())) => Some(t.elapsed().as_millis() as u64),
        _ => None,
    }
}

pub(crate) async fn close(h: &SshHandle) {
    let _ = tokio::time::timeout(Duration::from_secs(2), h.disconnect(russh::Disconnect::ByApplication, "", "en")).await;
}

/// Load a private key (OpenSSH / PEM / PKCS#8 / PuTTY; ed25519, RSA, ECDSA),
/// decrypting it with `passphrase` when it is protected.
pub(crate) fn load_private_key(path: &str, passphrase: Option<&str>) -> Result<PrivateKey, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Cannot read the private key {path}: {e}"))?;
    let pass = passphrase.filter(|p| !p.is_empty());
    match russh::keys::decode_secret_key(&text, pass) {
        Ok(k) => Ok(k),
        Err(russh::keys::Error::KeyIsEncrypted) => {
            Err(format!("The private key {path} is passphrase-protected — enter its passphrase."))
        }
        Err(e) if pass.is_some() => Err(format!("Could not decrypt the private key {path} — is the passphrase right? ({e})")),
        Err(e) if text.contains("ENCRYPTED") => {
            Err(format!("The private key {path} is passphrase-protected — enter its passphrase. ({e})"))
        }
        Err(e) => Err(format!("Could not read the private key {path}: {e}")),
    }
}

fn methods(m: &MethodSet) -> String {
    let v: Vec<&str> = m.iter().map(<&str>::from).collect();
    if v.is_empty() {
        "none".into()
    } else {
        v.join(", ")
    }
}

async fn rsa_hash(h: &SshHandle) -> Option<HashAlg> {
    match h.best_supported_rsa_hash().await {
        Ok(Some(alg)) => alg,
        // no server-sig-algs extension: every OpenSSH ≥ 7.2 does SHA-256
        _ => Some(HashAlg::Sha256),
    }
}

fn russh_err(e: russh::Error) -> AuthError {
    AuthError::transient(format!("SSH error: {e}"))
}

pub(crate) async fn authenticate(h: &mut SshHandle, rec: &HostRecord, secret: Option<&str>) -> Result<(), AuthError> {
    let user = rec.host.user.clone();
    match rec.host.auth {
        RemoteAuth::Key => {
            let path = rec.host.key_path.as_deref().ok_or("No private key file is set for this host.")?;
            let key = load_private_key(path, secret)?;
            let hash = if key.algorithm().is_rsa() { rsa_hash(h).await } else { None };
            match h.authenticate_publickey(&user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await.map_err(russh_err)? {
                AuthResult::Success => Ok(()),
                AuthResult::Failure { remaining_methods, .. } => Err(AuthError::rejected(format!(
                    "Permission denied — the server did not accept the key {path} for \"{user}\" (it accepts: {}).",
                    methods(&remaining_methods)
                ))),
            }
        }
        RemoteAuth::Password => {
            let pw = secret.filter(|s| !s.is_empty()).ok_or("No password is stored for this host.")?;
            let remaining = match h.authenticate_password(&user, pw).await.map_err(russh_err)? {
                AuthResult::Success => return Ok(()),
                AuthResult::Failure { remaining_methods, .. } => remaining_methods,
            };
            // PAM setups often allow only keyboard-interactive: answer its password prompts
            if remaining.contains(&MethodKind::KeyboardInteractive) {
                let mut resp = h.authenticate_keyboard_interactive_start(&user, None).await.map_err(russh_err)?;
                for _ in 0..4 {
                    match resp {
                        KeyboardInteractiveAuthResponse::Success => return Ok(()),
                        KeyboardInteractiveAuthResponse::Failure { .. } => break,
                        KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                            let answers = prompts.iter().map(|p| if p.echo { String::new() } else { pw.to_string() }).collect();
                            resp = h.authenticate_keyboard_interactive_respond(answers).await.map_err(russh_err)?;
                        }
                    }
                }
            }
            if !remaining.contains(&MethodKind::Password) && !remaining.contains(&MethodKind::KeyboardInteractive) {
                return Err(AuthError::rejected(format!(
                    "The server does not accept password logins for \"{user}\" (it accepts: {}).",
                    methods(&remaining)
                )));
            }
            Err(AuthError::rejected(format!("Permission denied — wrong password for \"{user}\"?")))
        }
        RemoteAuth::Agent => agent_auth(h, &user).await,
    }
}

#[cfg(windows)]
async fn agent_auth(h: &mut SshHandle, user: &str) -> Result<(), AuthError> {
    use russh::keys::agent::client::AgentClient;
    use russh::keys::agent::AgentIdentity;
    // a missing / empty agent is local and may be fixed any moment (service
    // started, `ssh-add`): transient. A rejection by the server is not.
    let mut agent = match tokio::time::timeout(Duration::from_secs(5), AgentClient::connect_named_pipe(AGENT_PIPE)).await {
        Ok(Ok(a)) => a,
        Ok(Err(e)) => {
            return Err(AuthError::transient(format!(
                "The Windows OpenSSH agent is not running ({AGENT_PIPE}: {e}). Start the \"OpenSSH Authentication Agent\" \
                 service and add your key with `ssh-add`, or use key authentication."
            )))
        }
        Err(_) => return Err(AuthError::transient(format!("The SSH agent ({AGENT_PIPE}) did not answer."))),
    };
    let ids = tokio::time::timeout(Duration::from_secs(5), agent.request_identities())
        .await
        .map_err(|_| AuthError::transient("The SSH agent did not answer."))?
        .map_err(|e| AuthError::transient(format!("Could not list the SSH agent's keys: {e}")))?;
    let keys: Vec<PublicKey> = ids
        .into_iter()
        .filter_map(|i| match i {
            AgentIdentity::PublicKey { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    if keys.is_empty() {
        return Err(AuthError::transient("The SSH agent holds no keys — add one with `ssh-add <key file>`."));
    }
    let n = keys.len();
    let mut last = None;
    for key in keys {
        let hash = if key.algorithm().is_rsa() { rsa_hash(h).await } else { None };
        match h.authenticate_publickey_with(user, key, hash, &mut agent).await {
            Ok(AuthResult::Success) => return Ok(()),
            Ok(AuthResult::Failure { remaining_methods, .. }) => {
                if !remaining_methods.contains(&MethodKind::PublicKey) {
                    last = Some(format!("the server accepts: {}", methods(&remaining_methods)));
                    break;
                }
            }
            Err(e) => last = Some(e.to_string()),
        }
    }
    Err(AuthError::rejected(format!(
        "Permission denied — none of the SSH agent's {n} key(s) was accepted for \"{user}\"{}.",
        last.map(|l| format!(" ({l})")).unwrap_or_default()
    )))
}

#[cfg(not(windows))]
async fn agent_auth(_h: &mut SshHandle, _user: &str) -> Result<(), AuthError> {
    Err("SSH agent authentication is only supported on Windows (OpenSSH agent pipe).".into())
}

// ---------------------------------------------------------------- exec

fn push_capped(buf: &mut Vec<u8>, data: &[u8], cap: usize) -> bool {
    let room = cap.saturating_sub(buf.len());
    buf.extend_from_slice(&data[..data.len().min(room)]);
    data.len() > room
}

/// Run `command` on an exec channel; `stdin` (if any) is sent, then EOF.
/// Output per stream is capped at `cap` bytes (the channel is closed and a
/// note appended to stderr when hit).
pub(crate) async fn exec(h: &SshHandle, command: &str, stdin: Option<&[u8]>, timeout: Duration, cap: usize) -> Result<ExecOutput, String> {
    let deadline = Instant::now() + timeout;
    let mut ch = tokio::time::timeout(timeout, h.channel_open_session())
        .await
        .map_err(|_| "Timed out opening an SSH channel.".to_string())?
        .map_err(|e| format!("Could not open an SSH channel: {e}"))?;
    let run = async {
        ch.exec(true, command.as_bytes()).await.map_err(|e| format!("exec failed: {e}"))?;
        if let Some(data) = stdin {
            ch.data_bytes(data.to_vec()).await.map_err(|e| format!("exec: sending input failed: {e}"))?;
        }
        ch.eof().await.map_err(|e| format!("exec failed: {e}"))?;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut code = None;
        let mut truncated = false;
        let mut signal = None;
        let mut closed = false;
        while let Some(msg) = ch.wait().await {
            match msg {
                ChannelMsg::Data { data } => truncated |= push_capped(&mut out, &data, cap),
                ChannelMsg::ExtendedData { data, ext: 1 } => truncated |= push_capped(&mut err, &data, cap),
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status as i32),
                ChannelMsg::ExitSignal { signal_name, error_message, .. } => {
                    signal = Some(format!("killed by signal {signal_name:?} {error_message}"));
                }
                ChannelMsg::Failure => return Err("The server refused to run the command.".to_string()),
                ChannelMsg::Close => {
                    closed = true;
                    break;
                }
                _ => {}
            }
            if truncated {
                break;
            }
        }
        if !closed && !truncated && code.is_none() && signal.is_none() {
            // the channel vanished without an exit status or a close: the
            // session dropped mid-command — never report that as a result
            return Err("The SSH connection was lost while the command was running.".to_string());
        }
        let mut stderr = String::from_utf8_lossy(&err).into_owned();
        if truncated {
            stderr.push_str(&format!("\n[devflow: output truncated at {} MB]", cap / (1024 * 1024)));
        }
        if let Some(s) = signal {
            stderr.push_str(&format!("\n[{}]", s.trim()));
        }
        Ok(ExecOutput { code: if truncated { None } else { code }, stdout: String::from_utf8_lossy(&out).into_owned(), stderr })
    };
    let left = deadline.saturating_duration_since(Instant::now());
    let res = tokio::time::timeout(left, run).await;
    match res {
        Ok(r) => {
            let _ = ch.close().await;
            r
        }
        Err(_) => {
            let _ = ch.close().await;
            Err(format!("The remote command timed out after {} s.", timeout.as_secs()))
        }
    }
}

/// Wrap a script for `sh -s`: one `{ … }` group the shell parses completely
/// before running anything, with its stdin from /dev/null. Without it the
/// commands inherit the script stream itself as stdin, so a command that
/// reads stdin (`cat`, `read`, `docker … -i`) would swallow — and skip — the
/// script lines after it. The blank line keeps a trailing `\` continuation
/// from eating the closing brace.
pub(crate) fn sh_script(script: &str) -> String {
    format!("{{\n{script}\n\n}} </dev/null\n")
}

/// Run a POSIX `sh` script fed on stdin (`sh -s`) — independent of the
/// user's login shell; nothing is parsed by it.
pub(crate) async fn run_script(h: &SshHandle, script: &str, timeout: Duration) -> Result<ExecOutput, String> {
    exec(h, "sh -s", Some(sh_script(script).as_bytes()), timeout, OUTPUT_CAP).await
}

// ---------------------------------------------------------------- connect-time probe

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Probe {
    pub os: Option<String>,
    pub docker: bool,
}

pub(crate) const PROBE_SCRIPT: &str = "export LC_ALL=C\n\
uname -sr 2>/dev/null\n\
echo @@\n\
( . /etc/os-release 2>/dev/null && printf '%s\\n' \"${PRETTY_NAME:-}\" )\n\
echo @@\n\
if command -v docker >/dev/null 2>&1; then \
if [ -S /var/run/docker.sock ] && [ -r /var/run/docker.sock ] && [ -w /var/run/docker.sock ]; then echo yes; else echo nosock; fi; \
else echo nocli; fi\n";

/// `uname -sr`, PRETTY_NAME, docker → `os` = "PRETTY (uname)" and docker access.
pub(crate) fn parse_probe(out: &ExecOutput) -> Probe {
    let parts: Vec<&str> = out.stdout.split("@@\n").collect();
    if parts.len() < 3 {
        let e = out.stderr.to_ascii_lowercase();
        let windows = e.contains("is not recognized") || e.contains("commandnotfoundexception");
        return Probe { os: windows.then(|| "Windows".to_string()), docker: false };
    }
    let uname = parts[0].trim();
    let pretty = parts[1].trim();
    let os = match (pretty.is_empty(), uname.is_empty()) {
        (false, false) => Some(format!("{pretty} ({uname})")),
        (false, true) => Some(pretty.to_string()),
        (true, false) => Some(uname.to_string()),
        (true, true) => None,
    };
    Probe { os, docker: parts[2].trim() == "yes" }
}

pub(crate) async fn probe(h: &SshHandle) -> Option<Probe> {
    run_script(h, PROBE_SCRIPT, Duration::from_secs(10)).await.ok().map(|o| parse_probe(&o))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(stdout: &str, stderr: &str) -> ExecOutput {
        ExecOutput { code: Some(0), stdout: stdout.into(), stderr: stderr.into() }
    }

    #[test]
    fn probe_parsing() {
        let p = parse_probe(&out("Linux 6.8.0-45-generic\n@@\nUbuntu 24.04.1 LTS\n@@\nyes\n", ""));
        assert_eq!(p.os.as_deref(), Some("Ubuntu 24.04.1 LTS (Linux 6.8.0-45-generic)"));
        assert!(p.docker);
        let p = parse_probe(&out("Linux 6.6\n@@\n\n@@\nnosock\n", ""));
        assert_eq!(p.os.as_deref(), Some("Linux 6.6"));
        assert!(!p.docker);
        let p = parse_probe(&out("", "'sh' is not recognized as an internal or external command,"));
        assert_eq!(p.os.as_deref(), Some("Windows"));
    }

    #[test]
    fn capped_output() {
        let mut b = Vec::new();
        assert!(!push_capped(&mut b, b"abc", 5));
        assert!(push_capped(&mut b, b"defg", 5));
        assert_eq!(b, b"abcde");
    }

    #[test]
    fn key_loading_errors() {
        assert!(load_private_key("C:\\definitely\\missing\\key", None).unwrap_err().contains("Cannot read"));
    }

    #[test]
    fn endpoints() {
        assert_eq!(endpoint("h", 22), "h:22");
        assert_eq!(endpoint("::1", 2222), "[::1]:2222");
    }

    #[test]
    fn host_key_preference_is_sha2_only_and_pinned_first() {
        let names = |p: Option<&str>| host_key_preference(p).iter().map(|a| a.as_str().to_string()).collect::<Vec<_>>();
        for p in [None, Some("ssh-rsa"), Some("ssh-ed25519"), Some("ecdsa-sha2-nistp384"), Some("unknown")] {
            let n = names(p);
            assert!(!n.iter().any(|a| a == "ssh-rsa"), "SHA-1 ssh-rsa offered for {p:?}: {n:?}");
            assert_eq!(n.len(), 6, "{n:?}");
        }
        assert_eq!(names(None)[0], "ssh-ed25519");
        assert_eq!(names(Some("ssh-rsa"))[..2], ["rsa-sha2-512", "rsa-sha2-256"]);
        assert_eq!(names(Some("ecdsa-sha2-nistp384"))[0], "ecdsa-sha2-nistp384");
    }

    #[test]
    fn auth_error_kinds() {
        let e: AuthError = "No password is stored for this host.".into();
        assert!(!e.transient);
        assert!(russh_err(russh::Error::Disconnect).transient);
    }

    /// Regression: commands inherited the script stream as stdin, so a line
    /// that reads stdin swallowed — and skipped — the lines after it. Run
    /// through a real POSIX shell when one is around (Git Bash).
    #[test]
    fn sh_script_isolates_stdin_from_the_script() {
        let sh = ["C:\\Program Files\\Git\\bin\\sh.exe", "/bin/sh"].into_iter().find(|p| std::path::Path::new(p).is_file());
        let Some(sh) = sh else { return };
        let run = |stdin: String| {
            use std::io::Write;
            let mut child = devflow_core::proc::std_command(sh)
                .arg("-s")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
            String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).replace("\r\n", "\n")
        };
        let script = "read x; echo \"got:$x\"\necho second\ncat\necho third";
        // unwrapped (the old behaviour): `read` / `cat` eat the following lines
        assert_eq!(run(format!("{script}\n")), "got:echo second\necho third\n");
        assert_eq!(run(sh_script(script)), "got:\nsecond\nthird\n");
        // exit codes, trailing backslash continuation and here-docs survive the wrapping
        assert_eq!(run(sh_script("echo a \\")), "a\n");
        assert_eq!(run(sh_script("cat <<EOF\nhere\nEOF")), "here\n");
        assert_eq!(run(sh_script("echo before; exit 3; echo after")), "before\n");
    }
}
