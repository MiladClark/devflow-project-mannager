//! OAuth loopback sign-in (port of `electron/lib/oauth-loopback.ts` and
//! `oauth-callback-page.ts`): a tiny HTTP server on 127.0.0.1:<random>,
//! the browser is sent to `<server>/connect/devflow?port=…&state=…`, the
//! DevTune site redirects back to `/callback?code=…&state=…`.

use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    Success,
    Error,
    Missing,
}

/// `oauthCallbackHtml(kind)` — self-contained success/error page.
pub fn callback_html(kind: PageKind) -> String {
    let (title, body, badge) = match kind {
        PageKind::Success => (
            "You’re signed in",
            "Authorization completed successfully. You can close this tab and return to DevFlow Manager.",
            "Connected",
        ),
        PageKind::Missing => (
            "Something went wrong",
            "No authorization code was received. Close this tab and try signing in again from DevFlow Manager.",
            "Incomplete",
        ),
        PageKind::Error => (
            "Authorization failed",
            "The sign-in response could not be verified. Close this tab and try again from DevFlow Manager.",
            "Failed",
        ),
    };
    let ok = kind == PageKind::Success;
    let accent = if ok { "#0e8fd6" } else { "#e11d48" };
    let accent_soft = if ok { "rgba(14, 143, 214, 0.14)" } else { "rgba(225, 29, 72, 0.12)" };
    let path = if ok { "M20 6 9 17l-5-5" } else { "M18 6 6 18M6 6l12 12" };
    let icon = format!(
        r#"<svg width="28" height="28" viewBox="0 0 24 24" fill="none" stroke="{accent}" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="{path}"/></svg>"#
    );
    PAGE_TEMPLATE
        .replace("%BADGE%", badge)
        .replace("%ACCENT_SOFT%", accent_soft)
        .replace("%ACCENT%", accent)
        .replace("%ICON%", &icon)
        .replace("%TITLE%", title)
        .replace("%BODY%", body)
}

const PAGE_TEMPLATE: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>DevFlow — %BADGE%</title>
  <style>
    :root {
      --bg: #d9e2f0;
      --panel: rgba(255, 255, 255, 0.72);
      --edge: rgba(24, 44, 82, 0.12);
      --text: #0f172a;
      --muted: #64748b;
      --accent: %ACCENT%;
      --accent-soft: %ACCENT_SOFT%;
    }
    @media (prefers-color-scheme: dark) {
      :root {
        --bg: #070c18;
        --panel: rgba(30, 43, 71, 0.72);
        --edge: rgba(191, 213, 247, 0.16);
        --text: #f8fafc;
        --muted: #94a3b8;
      }
    }
    * { box-sizing: border-box; }
    html, body {
      height: 100%;
      margin: 0;
    }
    body {
      font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, -apple-system, sans-serif;
      color: var(--text);
      background:
        radial-gradient(900px 520px at 12% 0%, rgba(76, 201, 255, 0.22), transparent 60%),
        radial-gradient(820px 480px at 92% 8%, rgba(139, 122, 255, 0.18), transparent 58%),
        radial-gradient(700px 420px at 50% 100%, rgba(45, 212, 191, 0.12), transparent 55%),
        var(--bg);
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 24px;
      -webkit-font-smoothing: antialiased;
    }
    .card {
      width: min(100%, 420px);
      background: var(--panel);
      border: 1px solid var(--edge);
      border-radius: 20px;
      padding: 36px 32px 32px;
      text-align: center;
      box-shadow:
        0 24px 48px -20px rgba(15, 23, 42, 0.28),
        0 0 0 1px rgba(255, 255, 255, 0.35) inset;
      backdrop-filter: blur(18px);
      -webkit-backdrop-filter: blur(18px);
      animation: rise 0.45s cubic-bezier(0.33, 1, 0.68, 1) both;
    }
    @keyframes rise {
      from { opacity: 0; transform: translateY(10px) scale(0.98); }
      to { opacity: 1; transform: translateY(0) scale(1); }
    }
    .brand {
      display: flex;
      align-items: center;
      justify-content: center;
      gap: 10px;
      margin-bottom: 28px;
    }
    .brand-mark {
      width: 40px;
      height: 40px;
      border-radius: 12px;
      background: linear-gradient(165deg, #4cc9ff, #0e8fd6);
      display: grid;
      place-items: center;
      box-shadow: 0 8px 20px -8px rgba(14, 143, 214, 0.55);
    }
    .brand-mark svg { display: block; }
    .brand-name {
      font-size: 1.05rem;
      font-weight: 700;
      letter-spacing: -0.02em;
    }
    .brand-name span {
      font-weight: 500;
      color: var(--muted);
    }
    .icon-wrap {
      width: 64px;
      height: 64px;
      margin: 0 auto 18px;
      border-radius: 18px;
      background: var(--accent-soft);
      border: 1px solid color-mix(in srgb, var(--accent) 28%, transparent);
      display: grid;
      place-items: center;
    }
    h1 {
      margin: 0 0 10px;
      font-size: 1.45rem;
      font-weight: 700;
      letter-spacing: -0.03em;
      line-height: 1.25;
    }
    p {
      margin: 0 auto;
      max-width: 32ch;
      font-size: 0.95rem;
      line-height: 1.55;
      color: var(--muted);
    }
    .badge {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      margin-top: 22px;
      padding: 6px 12px;
      border-radius: 999px;
      font-size: 0.75rem;
      font-weight: 600;
      letter-spacing: 0.02em;
      color: var(--accent);
      background: var(--accent-soft);
      border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent);
    }
    .hint {
      margin-top: 20px;
      font-size: 0.8rem;
      color: var(--muted);
      opacity: 0.85;
    }
  </style>
</head>
<body>
  <main class="card" role="status">
    <div class="brand">
      <div class="brand-mark" aria-hidden="true">
        <svg width="22" height="22" viewBox="0 0 24 24" fill="none">
          <path d="M4 7.5 12 3l8 4.5v9L12 21l-8-4.5v-9Z" stroke="#fff" stroke-width="1.6" stroke-linejoin="round"/>
          <path d="M12 12v9M12 12 4 7.5M12 12l8-4.5" stroke="#fff" stroke-width="1.6" stroke-linecap="round"/>
        </svg>
      </div>
      <div class="brand-name">DevFlow <span>Manager</span></div>
    </div>
    <div class="icon-wrap">%ICON%</div>
    <h1>%TITLE%</h1>
    <p>%BODY%</p>
    <div class="badge">%BADGE%</div>
    <p class="hint">This window can be closed safely.</p>
  </main>
</body>
</html>"##;

/// What one callback request decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Answered, keep waiting (wrong path / missing params).
    Continue,
    Done(Result<(String, String), String>),
}

/// Route one request target (`/callback?code=…&state=…`) → (status, page, outcome).
pub fn route(target: &str, expected_state: &str) -> (u16, PageKind, Outcome) {
    let url = match reqwest::Url::parse("http://127.0.0.1").and_then(|b| b.join(target)) {
        Ok(u) => u,
        Err(e) => return (500, PageKind::Error, Outcome::Done(Err(e.to_string()))),
    };
    if url.path() != "/callback" {
        return (404, PageKind::Missing, Outcome::Continue);
    }
    let first = |name: &str| {
        url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).filter(|v| !v.is_empty())
    };
    let (Some(code), Some(state)) = (first("code"), first("state")) else {
        return (400, PageKind::Missing, Outcome::Continue);
    };
    if state != expected_state {
        return (
            400,
            PageKind::Error,
            Outcome::Done(Err("Authorization state mismatch — try again.".into())),
        );
    }
    (200, PageKind::Success, Outcome::Done(Ok((code, state))))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Internal Server Error",
    }
}

async fn serve_connection(mut sock: TcpStream, expected_state: String, tx: mpsc::UnboundedSender<Outcome>) {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let read = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let n = sock.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 32 * 1024 {
                break;
            }
        }
        Ok::<_, std::io::Error>(())
    })
    .await;
    if !matches!(read, Ok(Ok(()))) || buf.is_empty() {
        return; // idle/preconnect socket
    }
    let head = String::from_utf8_lossy(&buf);
    let target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_string();
    let (status, page, outcome) = route(&target, &expected_state);
    let html = callback_html(page);
    let resp = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        reason(status),
        html.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.flush().await;
    let _ = sock.shutdown().await;
    let _ = tx.send(outcome);
}

fn random_state() -> String {
    // 16 random bytes, base64url without padding (Node `toString('base64url')`)
    let bytes = uuid::Uuid::new_v4().into_bytes();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `runOAuthLoopback(serverUrl)` → `(code, state)`; errors carry the same
/// messages as the TS implementation.
pub async fn run_oauth_loopback(server_url: &str) -> Result<(String, String), String> {
    let expected_state = random_state();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| e.to_string())?;
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    if port == 0 {
        return Err("Could not start local authorization server.".into());
    }
    let mut connect = reqwest::Url::parse(server_url)
        .and_then(|b| b.join("/connect/devflow"))
        .map_err(|e| e.to_string())?;
    // sha256 of the device fingerprint (the machine id itself never goes in a
    // URL): the connect page can tell this computer already holds a seat, and
    // offers to swap one out when every seat is taken.
    let device = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(crate::platform::fingerprint().as_bytes()))
    };
    connect
        .query_pairs_mut()
        .append_pair("port", &port.to_string())
        .append_pair("state", &expected_state)
        .append_pair("device", &device);
    if let Some(h) = devflow_core::host::try_host() {
        // TS: `void shell.openExternal(...)` — failures are not reported
        if let Err(e) = h.open_url(connect.as_str()) {
            log::warn!("oauth: could not open browser: {e}");
        }
    }

    wait_for_callback(listener, expected_state, CALLBACK_TIMEOUT).await
}

/// Serve callback requests until one settles the flow or `timeout` elapses.
async fn wait_for_callback(
    listener: TcpListener,
    expected_state: String,
    timeout: Duration,
) -> Result<(String, String), String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Outcome>();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => {
                return Err("Authorization timed out. Close the browser tab and try again.".into());
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((sock, _)) => {
                        tokio::spawn(serve_connection(sock, expected_state.clone(), tx.clone()));
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
            Some(outcome) = rx.recv() => {
                if let Outcome::Done(r) = outcome {
                    // dropping the listener == server.close()
                    return r;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        let (s, p, o) = route("/favicon.ico", "abc");
        assert_eq!((s, p, o), (404, PageKind::Missing, Outcome::Continue));
        let (s, p, o) = route("/callback?code=&state=abc", "abc");
        assert_eq!((s, p, o), (400, PageKind::Missing, Outcome::Continue));
        let (s, p, o) = route("/callback?code=x&state=nope", "abc");
        assert_eq!((s, p), (400, PageKind::Error));
        assert_eq!(o, Outcome::Done(Err("Authorization state mismatch — try again.".into())));
        let (s, p, o) = route("/callback?code=a%2Bb+c&state=abc&code=second", "abc");
        assert_eq!((s, p), (200, PageKind::Success));
        assert_eq!(o, Outcome::Done(Ok(("a+b c".into(), "abc".into()))));
    }

    #[test]
    fn pages() {
        let ok = callback_html(PageKind::Success);
        assert!(ok.contains("<title>DevFlow — Connected</title>"));
        assert!(ok.contains("--accent: #0e8fd6;"));
        assert!(ok.contains("You’re signed in"));
        let err = callback_html(PageKind::Error);
        assert!(err.contains("Authorization failed") && err.contains("#e11d48"));
        assert!(!err.contains("%TITLE%") && !err.contains("%ICON%") && !err.contains("%ACCENT"));
        assert!(callback_html(PageKind::Missing).contains("Incomplete"));
    }

    #[test]
    fn state_is_base64url() {
        let s = random_state();
        assert_eq!(s.len(), 22);
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    const CRLF: &str = "\r\n";

    async fn get(port: u16, target: &str) -> String {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!("GET {target} HTTP/1.1{CRLF}Host: 127.0.0.1{CRLF}{CRLF}");
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        sock.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn loopback_roundtrip() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(wait_for_callback(listener, "st8".into(), Duration::from_secs(10)));
        let r = get(port, "/favicon.ico").await;
        assert!(r.starts_with("HTTP/1.1 404"), "{r}");
        assert!(r.contains("Content-Type: text/html; charset=utf-8") && r.contains("Cache-Control: no-store"));
        let r = get(port, "/callback?code=c0de&state=st8").await;
        assert!(r.starts_with("HTTP/1.1 200") && r.contains("Connected"), "{r}");
        assert_eq!(task.await.unwrap(), Ok(("c0de".to_string(), "st8".to_string())));
    }

    #[tokio::test]
    async fn loopback_times_out() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let r = wait_for_callback(listener, "x".into(), Duration::from_millis(50)).await;
        assert_eq!(r, Err("Authorization timed out. Close the browser tab and try again.".to_string()));
    }
}
