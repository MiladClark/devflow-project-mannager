//! Adapters view: netsys facts + counter-delta rates + reachability probes.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use devflow_netproto::{AdapterKind, AdapterStatus, AdapterTraffic, InternetState, NetAdapter};
use devflow_netsys::AdapterInfo;

use crate::state::{state, ProbeResult};

/// Samples older than this are too stale to derive a "current" rate from.
const SAMPLE_FRESH: Duration = Duration::from_secs(10);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Probe results older than this are reported as "unknown".
const PROBE_STALE: Duration = Duration::from_secs(300);

// ------------------------------------------------------------------ rates

pub type Counters = HashMap<u32, (u64, u64)>;
pub type Rates = HashMap<u32, (f64, f64)>;

/// bytes/s per interface from two counter samples `dt_secs` apart. A counter
/// that went backwards (wrap / interface reset) yields 0, never a negative rate.
pub fn compute_rates(prev: &Counters, cur: &Counters, dt_secs: f64) -> Rates {
    let mut out = Rates::new();
    if dt_secs <= 0.0 {
        return out;
    }
    for (idx, (rx, tx)) in cur {
        let (prx, ptx) = match prev.get(idx) {
            Some(p) => *p,
            None => continue,
        };
        let r = rx.checked_sub(prx).map(|d| d as f64 / dt_secs).unwrap_or(0.0);
        let t = tx.checked_sub(ptx).map(|d| d as f64 / dt_secs).unwrap_or(0.0);
        out.insert(*idx, (r, t));
    }
    out
}

/// Take a counter sample now and return the current rates (blocking).
/// Calls closer than 250 ms to the previous sample reuse its rates.
pub fn sample_now() -> Rates {
    let st = state();
    {
        let s = st.sampler.lock();
        if let Some((at, _)) = &s.prev {
            if at.elapsed() < Duration::from_millis(250) {
                return s.rates.clone();
            }
        }
    }
    let cur = devflow_netsys::interface_counters();
    let now = Instant::now();
    let mut s = st.sampler.lock();
    let rates = match &s.prev {
        Some((at, prev)) if now.duration_since(*at) <= SAMPLE_FRESH => compute_rates(prev, &cur, now.duration_since(*at).as_secs_f64()),
        _ => Rates::new(),
    };
    s.prev = Some((now, cur));
    s.rates = rates.clone();
    rates
}

fn rate_for(info: &AdapterInfo, rates: &Rates) -> (f64, f64) {
    rates
        .get(&info.index)
        .or_else(|| if info.ipv6_index != 0 { rates.get(&info.ipv6_index) } else { None })
        .copied()
        .unwrap_or((0.0, 0.0))
}

// ------------------------------------------------------------------ adapter list cache

/// Adapter list, re-read when older than `max_age` (blocking).
pub fn cached_adapters(max_age: Duration) -> Vec<AdapterInfo> {
    {
        let g = state().adapters.lock();
        if let Some((at, list)) = g.as_ref() {
            if at.elapsed() <= max_age {
                return list.clone();
            }
        }
    }
    fresh_adapters()
}

/// Re-read the adapter list now (blocking).
pub fn fresh_adapters() -> Vec<AdapterInfo> {
    match devflow_netsys::list_adapters() {
        Ok(list) => {
            *state().adapters.lock() = Some((Instant::now(), list.clone()));
            list
        }
        Err(e) => {
            log::warn!("net: list_adapters failed: {e}");
            state().adapters.lock().as_ref().map(|(_, l)| l.clone()).unwrap_or_default()
        }
    }
}

pub fn invalidate() {
    *state().adapters.lock() = None;
    devflow_netsys::invalidate_adapter_cache();
}

// ------------------------------------------------------------------ assembly

pub fn adapter_status(a: &AdapterInfo) -> AdapterStatus {
    if !a.admin_enabled {
        AdapterStatus::Disabled
    } else if a.oper_up {
        AdapterStatus::Up
    } else {
        AdapterStatus::Down
    }
}

/// Adapters whose traffic is "real" internet traffic (not a virtual switch or
/// a tunnel riding on a physical NIC) — used for the overall totals.
pub fn counts_toward_total(a: &AdapterInfo) -> bool {
    matches!(a.kind(), AdapterKind::Ethernet | AdapterKind::Wifi | AdapterKind::Cellular | AdapterKind::Other)
}

pub fn traffic(infos: &[AdapterInfo], rates: &Rates) -> Vec<AdapterTraffic> {
    infos
        .iter()
        .map(|a| {
            let (rx, tx) = rate_for(a, rates);
            AdapterTraffic { id: a.id.clone(), rx_rate: rx, tx_rate: tx, rx_bytes: a.rx_bytes, tx_bytes: a.tx_bytes, status: adapter_status(a) }
        })
        .collect()
}

pub fn totals(infos: &[AdapterInfo], rates: &Rates) -> (f64, f64) {
    infos.iter().filter(|a| a.oper_up && counts_toward_total(a)).fold((0.0, 0.0), |(d, u), a| {
        let (rx, tx) = rate_for(a, rates);
        (d + rx, u + tx)
    })
}

/// Build the renderer's `NetAdapter` list.
pub fn build(
    infos: &[AdapterInfo],
    wifi: &HashMap<String, (String, u32)>,
    rates: &Rates,
    probes: &HashMap<String, ProbeResult>,
) -> Vec<NetAdapter> {
    infos
        .iter()
        .map(|a| {
            let status = adapter_status(a);
            let (rx_rate, tx_rate) = rate_for(a, rates);
            let has_gateway = a.has_gateway();
            let probe = probes.get(&a.id);
            let (internet, latency_ms) = if status != AdapterStatus::Up || !has_gateway {
                (InternetState::None, None)
            } else {
                match probe {
                    Some(p) if p.at.elapsed() <= PROBE_STALE => (p.internet, p.latency_ms),
                    _ => (InternetState::Unknown, None),
                }
            };
            let (ssid, signal) = match wifi.get(&a.id) {
                Some((s, sig)) => (Some(s.clone()), Some(*sig)),
                None => (None, None),
            };
            let mut gateways: Vec<String> = a.gateways_v4.iter().map(|g| g.to_string()).collect();
            gateways.extend(a.gateways_v6.iter().map(|g| g.to_string()));
            NetAdapter {
                id: a.id.clone(),
                index: a.index,
                alias: a.alias.clone(),
                description: a.description.clone(),
                kind: a.kind(),
                status,
                enabled: a.admin_enabled,
                mac: a.mac.clone(),
                ipv4: a.ipv4.iter().map(|i| i.to_string()).collect(),
                ipv6: a.ipv6.iter().map(|i| i.to_string()).collect(),
                gateways,
                dns: a.dns.iter().map(|d| d.to_string()).collect(),
                link_speed_bps: a.link_speed_bps,
                mtu: a.mtu,
                metric: a.metric_v4,
                auto_metric: a.auto_metric,
                is_default_route: a.is_default_route,
                has_gateway,
                ssid,
                signal,
                rx_bytes: a.rx_bytes,
                tx_bytes: a.tx_bytes,
                rx_rate,
                tx_rate,
                internet,
                latency_ms,
            }
        })
        .collect()
}

/// Full `net:adapters` result (blocking).
pub fn list() -> Vec<NetAdapter> {
    let infos = fresh_adapters();
    let rates = sample_now();
    let wifi = devflow_netsys::wifi_info();
    let probes = state().probes.lock().clone();
    // periodic probes run while the page is watched; a one-off call only
    // kicks the very first round so the list isn't stuck on "unknown"
    if crate::state::watched() || probes.is_empty() {
        maybe_probe(&infos, false);
    }
    build(&infos, &wifi, &rates, &probes)
}

// ------------------------------------------------------------------ probes

pub fn record_probe(id: &str, result: &Result<Duration, String>) {
    let p = match result {
        Ok(d) => ProbeResult { internet: InternetState::Ok, latency_ms: Some(d.as_secs_f64() * 1000.0), at: Instant::now() },
        Err(_) => ProbeResult { internet: InternetState::None, latency_ms: None, at: Instant::now() },
    };
    state().probes.lock().insert(id.to_string(), p);
}

/// Start a background probe round when the configured interval elapsed (or
/// `force`). Never blocks; at most one round runs at a time.
pub fn maybe_probe(infos: &[AdapterInfo], force: bool) {
    let interval = crate::config::load().settings.probe_interval_secs;
    if interval == 0 && !force {
        return;
    }
    let st = state();
    {
        let last = st.last_probe_round.lock();
        if !force {
            if let Some(at) = *last {
                if at.elapsed() < Duration::from_secs(interval as u64) {
                    return;
                }
            }
        }
    }
    if st.probing.swap(true, Ordering::SeqCst) {
        return;
    }
    *st.last_probe_round.lock() = Some(Instant::now());
    let targets: Vec<(String, std::net::IpAddr)> = infos
        .iter()
        .filter(|a| a.oper_up && a.admin_enabled && a.has_gateway())
        .filter_map(|a| a.probe_address().map(|ip| (a.id.clone(), ip)))
        .collect();
    std::thread::spawn(move || {
        std::thread::scope(|s| {
            for (id, ip) in &targets {
                s.spawn(move || {
                    let r = devflow_netsys::probe_internet(*ip, PROBE_TIMEOUT);
                    record_probe(id, &r);
                });
            }
        });
        state().probing.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn rate_math() {
        let prev: Counters = [(1, (1_000, 500)), (2, (10, 10)), (3, (5, 5))].into_iter().collect();
        let cur: Counters = [(1, (3_000, 1_500)), (2, (5, 20)), (4, (99, 99))].into_iter().collect();
        let r = compute_rates(&prev, &cur, 2.0);
        assert_eq!(r[&1], (1_000.0, 500.0));
        // counter went backwards → 0, the other direction still counts
        assert_eq!(r[&2], (0.0, 5.0));
        // interface only in one sample → no rate
        assert!(!r.contains_key(&3) && !r.contains_key(&4));
        assert!(compute_rates(&prev, &cur, 0.0).is_empty());
    }

    fn info(id: &str, idx: u32, kind: AdapterKind, up: bool, enabled: bool) -> AdapterInfo {
        AdapterInfo {
            id: id.into(),
            index: idx,
            alias: id.into(),
            kind: Some(kind),
            oper_up: up,
            admin_enabled: enabled,
            ipv4: vec![Ipv4Addr::new(192, 168, 1, idx as u8)],
            gateways_v4: if kind == AdapterKind::Virtual { vec![] } else { vec![Ipv4Addr::new(192, 168, 1, 1)] },
            ..Default::default()
        }
    }

    #[test]
    fn adapter_assembly() {
        let infos = vec![
            info("{E}", 10, AdapterKind::Ethernet, true, true),
            info("{W}", 11, AdapterKind::Wifi, true, true),
            info("{V}", 12, AdapterKind::Virtual, true, true),
            info("{D}", 0, AdapterKind::Wifi, false, false),
            info("{X}", 13, AdapterKind::Vpn, false, true),
        ];
        let rates: Rates = [(10, (100.0, 10.0)), (11, (50.0, 5.0)), (12, (1000.0, 1000.0))].into_iter().collect();
        let wifi: HashMap<String, (String, u32)> = [("{W}".to_string(), ("Home".to_string(), 80))].into_iter().collect();
        let probes: HashMap<String, ProbeResult> = [(
            "{E}".to_string(),
            ProbeResult { internet: InternetState::Ok, latency_ms: Some(12.5), at: Instant::now() },
        )]
        .into_iter()
        .collect();
        let v = build(&infos, &wifi, &rates, &probes);
        assert_eq!(v[0].status, AdapterStatus::Up);
        assert_eq!((v[0].internet, v[0].latency_ms), (InternetState::Ok, Some(12.5)));
        assert_eq!(v[0].rx_rate, 100.0);
        assert_eq!((v[1].ssid.as_deref(), v[1].signal), (Some("Home"), Some(80)));
        assert_eq!(v[1].internet, InternetState::Unknown); // not probed yet
        assert_eq!(v[2].internet, InternetState::None); // no gateway
        assert_eq!((v[3].status, v[3].enabled), (AdapterStatus::Disabled, false));
        assert_eq!(v[4].status, AdapterStatus::Down);
        // totals skip virtual adapters
        assert_eq!(totals(&infos, &rates), (150.0, 15.0));
        let t = traffic(&infos, &rates);
        assert_eq!(t.len(), 5);
        assert_eq!(t[3].status, AdapterStatus::Disabled);
        assert_eq!(t[3].rx_rate, 0.0);
        let json = serde_json::to_value(&v[0]).unwrap();
        assert!(json.get("isDefaultRoute").is_some() && json.get("linkSpeedBps").is_some());
    }
}
