//! `net:testAdapter` — latency probe + short download through one adapter.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use devflow_netproto::AdapterTestResult;

const DOWNLOAD_URL: &str = "https://speed.cloudflare.com/__down?bytes=25000000";
const DOWNLOAD_WINDOW: Duration = Duration::from_secs(5);

async fn download(ip: IpAddr) -> Result<f64, String> {
    let client = reqwest::Client::builder()
        .local_address(ip)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent("DevFlow-NetTest/1")
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client.get(DOWNLOAD_URL).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    // measure from the first response byte so TLS setup doesn't count
    let start = Instant::now();
    let mut bytes: u64 = 0;
    loop {
        let left = DOWNLOAD_WINDOW.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, resp.chunk()).await {
            Ok(Ok(Some(c))) => bytes += c.len() as u64,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                if bytes == 0 {
                    return Err(e.to_string());
                }
                break;
            }
            Err(_) => break,
        }
    }
    let secs = start.elapsed().as_secs_f64().max(0.001);
    if bytes == 0 {
        return Err("no data received".into());
    }
    Ok(bytes as f64 / secs)
}

pub async fn test_adapter(id: String) -> AdapterTestResult {
    let fail = |e: String| AdapterTestResult { ok: false, latency_ms: None, down_bps: None, error: Some(e) };
    let lookup = id.clone();
    let info = tokio::task::spawn_blocking(move || devflow_netsys::find_adapter(&lookup)).await.ok().flatten();
    let Some(info) = info else { return fail("Adapter not found.".into()) };
    if !info.admin_enabled {
        return fail(format!("{} is disabled.", info.alias));
    }
    if !info.oper_up {
        return fail(format!("{} is not connected.", info.alias));
    }
    let Some(ip) = info.probe_address() else { return fail(format!("{} has no IP address.", info.alias)) };
    let probe = tokio::task::spawn_blocking(move || devflow_netsys::probe_internet(ip, Duration::from_secs(4)))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    crate::adapters::record_probe(&info.id, &probe);
    let latency = match probe {
        Ok(d) => d.as_secs_f64() * 1000.0,
        Err(e) => return fail(format!("No internet through {}: {e}", info.alias)),
    };
    match download(ip).await {
        Ok(bps) => AdapterTestResult { ok: true, latency_ms: Some(latency), down_bps: Some(bps), error: None },
        Err(e) => AdapterTestResult {
            ok: true,
            latency_ms: Some(latency),
            down_bps: None,
            error: Some(format!("Download test failed: {e}")),
        },
    }
}
