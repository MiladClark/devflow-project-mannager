//! Regression tests against an in-process SSH server (russh's server half):
//! real key exchange / authentication / channels, no Docker needed.

use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::ssh_key::private::RsaKeypair;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Preferred};

use crate::hostkey;
use crate::ssh::{self, Pin};
use crate::store::HostRecord;
use crate::types::{RemoteAuth, RemoteHost};

const PASSWORD: &str = "inproc-pw";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExecMode {
    /// print "ok", exit 0, close
    Exit0,
    /// drop the whole session once the client sent its input (EOF)
    DropOnEof,
}

struct Srv {
    password_attempts: Arc<AtomicUsize>,
    mode: ExecMode,
}

impl server::Handler for Srv {
    type Error = russh::Error;

    async fn auth_password(&mut self, _user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.password_attempts.fetch_add(1, Ordering::SeqCst);
        Ok(if password == PASSWORD {
            Auth::Accept
        } else {
            // like OpenSSH: password stays on offer after a wrong one
            Auth::Reject { proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])), partial_success: false }
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(&mut self, channel: ChannelId, _data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    /// the client sent its whole input: answer (like `sh -s` at the end of its script)
    async fn channel_eof(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        match self.mode {
            ExecMode::Exit0 => {
                session.data(channel, b"ok\n".to_vec())?;
                session.exit_status_request(channel, 0)?;
                session.eof(channel)?;
                session.close(channel)?;
            }
            ExecMode::DropOnEof => session.disconnect(russh::Disconnect::ByApplication, "going away", "en")?,
        }
        Ok(())
    }
}

struct TestServer {
    port: u16,
    password_attempts: Arc<AtomicUsize>,
}

fn ed25519() -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap()
}

fn rsa() -> PrivateKey {
    PrivateKey::from(RsaKeypair::random(&mut russh::keys::key::safe_rng(), 2048).unwrap())
}

/// Serve SSH on 127.0.0.1:<ephemeral> with these host keys; `host_algs`
/// restricts the host-key algorithms the server is willing to use.
async fn serve(keys: Vec<PrivateKey>, host_algs: Option<Vec<Algorithm>>, mode: ExecMode) -> TestServer {
    let mut preferred = Preferred::default();
    if let Some(a) = host_algs {
        preferred.key = Cow::Owned(a);
    }
    let config = Arc::new(server::Config {
        keys,
        preferred,
        methods: MethodSet::from(&[MethodKind::Password][..]),
        auth_rejection_time: Duration::from_millis(10),
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: None,
        ..Default::default()
    });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let password_attempts = Arc::new(AtomicUsize::new(0));
    let attempts = password_attempts.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let handler = Srv { password_attempts: attempts.clone(), mode };
            let cfg = config.clone();
            tokio::spawn(async move {
                if let Ok(running) = server::run_stream(cfg, sock, handler).await {
                    let _ = running.await;
                }
            });
        }
    });
    TestServer { port, password_attempts }
}

fn record(port: u16, pinned: Option<&PrivateKey>) -> HostRecord {
    let pub_key = pinned.map(|k| k.public_key().clone());
    HostRecord {
        host: RemoteHost {
            id: "inproc".into(),
            host: "127.0.0.1".into(),
            port,
            user: "u".into(),
            auth: RemoteAuth::Password,
            host_key_fingerprint: pub_key.as_ref().map(hostkey::fingerprint),
            host_key_algorithm: pub_key.as_ref().map(hostkey::algorithm),
            ..Default::default()
        },
        secret_blob: None,
        host_key: pub_key.as_ref().map(hostkey::to_openssh),
    }
}

/// Regression: `remote:test` used to log in with the password even when the
/// server's key was not trusted yet — a man-in-the-middle on first use got
/// the password in clear. Now the key is reported and nothing is sent.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_never_sends_a_password_to_an_untrusted_key() {
    let srv = serve(vec![ed25519()], None, ExecMode::Exit0).await;
    let input = serde_json::json!({
        "name": "x", "host": "127.0.0.1", "port": srv.port, "user": "u", "auth": "password",
        "secret": PASSWORD, "environment": "development", "tags": [],
    });
    let r = crate::test_host(input).await;
    assert!(!r.ok, "{r:?}");
    assert_eq!(r.error.as_deref(), Some(crate::UNTRUSTED_NO_PASSWORD));
    let key = r.host_key.expect("the presented key is reported");
    assert!(!key.known && !key.changed && key.fingerprint.starts_with("SHA256:"));
    assert_eq!(r.needs_host_key_trust, Some(true));
    assert_eq!(srv.password_attempts.load(Ordering::SeqCst), 0, "the password reached an untrusted server");
}

/// Regression: russh's default host-key list includes `ssh-rsa` (SHA-1
/// signatures) — the ssh.exe argv refuses it, the russh side accepted it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sha1_rsa_host_keys_are_refused_rsa_sha2_works() {
    let key = rsa();
    let sha1_only = serve(vec![key.clone()], Some(vec![Algorithm::Rsa { hash: None }]), ExecMode::Exit0).await;
    let f = ssh::handshake("127.0.0.1", sha1_only.port, true, Pin::default()).await.err().expect("SHA-1 host key accepted");
    assert!(f.msg.contains("SHA-1") && f.permanent, "{}", f.msg);

    let sha2 = serve(vec![key.clone()], None, ExecMode::Exit0).await;
    let hs = ssh::handshake("127.0.0.1", sha2.port, true, Pin::default()).await.map_err(|f| f.msg).unwrap();
    assert_eq!(hostkey::to_openssh(&hs.key), hostkey::to_openssh(key.public_key()));
    ssh::close(&hs.handle).await;
}

/// Regression: a server with several host keys presented its preferred type
/// (ed25519) even when the RSA key was the pinned one → false "HOST KEY
/// CHANGED". The pinned type is now negotiated first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pinned_key_type_is_negotiated_first() {
    let (ed, rsa) = (ed25519(), rsa());
    let srv = serve(vec![ed.clone(), rsa.clone()], None, ExecMode::Exit0).await;
    // unpinned scan: the server's ed25519 key
    let hs = ssh::handshake("127.0.0.1", srv.port, true, Pin::default()).await.map_err(|f| f.msg).unwrap();
    assert_eq!(hostkey::algorithm(&hs.key), "ssh-ed25519");
    ssh::close(&hs.handle).await;
    // RSA pinned: strict handshake succeeds with exactly that key
    let rec = record(srv.port, Some(&rsa));
    let hs = ssh::handshake("127.0.0.1", srv.port, false, Pin::of(&rec)).await.map_err(|f| f.msg).unwrap();
    assert_eq!(hostkey::to_openssh(&hs.key), rec.host_key.clone().unwrap());
    ssh::close(&hs.handle).await;
    // a different pinned key is still a hard, permanent error
    let other = record(srv.port, Some(&ed25519()));
    let f = ssh::handshake("127.0.0.1", srv.port, false, Pin::of(&other)).await.err().expect("wrong key accepted");
    assert!(f.msg.contains("HOST KEY CHANGED") && f.permanent, "{}", f.msg);
}

/// Regression: a session that died mid-command made `exec` return Ok with
/// no exit code and empty output instead of an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_reports_a_session_lost_mid_command() {
    let key = ed25519();
    for (mode, expect_ok) in [(ExecMode::Exit0, true), (ExecMode::DropOnEof, false)] {
        let srv = serve(vec![key.clone()], None, mode).await;
        let rec = record(srv.port, Some(&key));
        let (hs, _) = ssh::connect(&rec, Some(PASSWORD)).await.map_err(|f| f.msg).unwrap();
        let r = ssh::exec(&hs.handle, "sh -s", Some(b"true\n"), Duration::from_secs(10), ssh::OUTPUT_CAP).await;
        if expect_ok {
            let o = r.unwrap();
            assert_eq!((o.code, o.stdout.as_str()), (Some(0), "ok\n"));
        } else {
            let e = r.unwrap_err();
            assert!(e.contains("connection was lost"), "{e}");
        }
        ssh::close(&hs.handle).await;
    }
}

/// Rejected logins are permanent (no reconnect loop / fast retries that lock
/// accounts); an unreachable server is transient.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failure_permanence() {
    let key = ed25519();
    let srv = serve(vec![key.clone()], None, ExecMode::Exit0).await;
    let rec = record(srv.port, Some(&key));
    let f = ssh::connect(&rec, Some("wrong")).await.err().expect("wrong password accepted");
    assert!(f.permanent && f.msg.contains("Permission denied"), "{}", f.msg);
    assert!(srv.password_attempts.load(Ordering::SeqCst) >= 1);

    let unpinned = record(srv.port, None);
    let f = ssh::connect(&unpinned, Some(PASSWORD)).await.err().expect("connected without a pin");
    assert!(f.permanent && f.msg.contains("no trusted host key"), "{}", f.msg);

    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let f = ssh::connect(&record(closed, Some(&key)), Some(PASSWORD)).await.err().expect("connected to a closed port");
    assert!(!f.permanent, "{}", f.msg);
}
