//! Bandwidth priority ("who gets served first when the line is busy").
//!
//! Dynamic headroom: while a HIGH-priority app is active (> [`HIGH_ACTIVE_RATE`]
//! in either direction for two consecutive 1 s samples ≈ 2 s of traffic), every
//! adapter it uses is "contended". On a contended adapter all LOW-priority apps
//! together get at most [`LOW_SHARE`] of the adapter's reference peak per
//! direction, split evenly between them. Contention ends [`RELEASE_MS`] after
//! the last active sample of the last high app on that adapter.
//!
//! The reference peak is the rolling [`PEAK_WINDOW_MS`] maximum of the
//! adapter's measured throughput, but while the adapter is contended it never
//! goes DOWN — otherwise capping the low apps would shrink the observed peak,
//! which would shrink the caps, and so on (a downward spiral).
//!
//! Caps are stabilized (kept unless they move by more than [`CAP_HYSTERESIS`])
//! so the shaper/QoS policies are not rewritten every second. Pure logic,
//! driven by the daemon tick.

use std::collections::{HashMap, HashSet, VecDeque};

use devflow_netproto::{EffectivePolicy, Priority};

/// bytes/s a high-priority app must exceed (either direction) to count as active.
pub const HIGH_ACTIVE_RATE: f64 = 64.0 * 1024.0;
/// Time above the threshold before it counts: two consecutive 1 s samples.
pub const HIGH_SUSTAIN_MS: u64 = 1_000;
/// Contention is released this long after the last active high-priority sample.
pub const RELEASE_MS: u64 = 5_000;
pub const PEAK_WINDOW_MS: u64 = 30_000;
/// Combined share of the reference peak left to LOW-priority apps.
pub const LOW_SHARE: f64 = 0.30;
/// Never cap below this (bytes/s) — keeps low apps alive.
pub const MIN_CAP: u64 = 16 * 1024;
/// A recomputed cap replaces the previous one only if it differs by more than this.
pub const CAP_HYSTERESIS: f64 = 0.25;
/// An app "uses" an adapter if it moved bytes through it this recently.
pub const ADAPTER_RECENT_MS: u64 = 10_000;

/// One app as seen this tick.
#[derive(Debug, Clone, PartialEq)]
pub struct AppSample {
    pub id: String,
    pub priority: Priority,
    /// bytes/s over the last second.
    pub down: f64,
    pub up: f64,
    /// Adapter GUIDs used recently; empty = unknown (treated as "all contended").
    pub adapters: Vec<String>,
}

/// Per-direction caps for one app (bytes/s).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps {
    pub down: Option<u64>,
    pub up: Option<u64>,
}

impl Caps {
    pub fn is_empty(&self) -> bool {
        self.down.is_none() && self.up.is_none()
    }
}

#[derive(Debug, Default)]
struct Peak {
    samples: VecDeque<(u64, f64, f64)>,
}

impl Peak {
    fn push(&mut self, now: u64, rx: f64, tx: f64) {
        self.samples.push_back((now, rx, tx));
        while self.samples.front().map(|s| now.saturating_sub(s.0) > PEAK_WINDOW_MS).unwrap_or(false) {
            self.samples.pop_front();
        }
    }
    fn max(&self) -> (f64, f64) {
        self.samples.iter().fold((0.0, 0.0), |(a, b), s| (a.max(s.1), b.max(s.2)))
    }
}

#[derive(Debug, Clone, Copy)]
struct Contention {
    last_high_ms: u64,
    ref_down: f64,
    ref_up: f64,
}

#[derive(Debug, Default)]
pub struct Headroom {
    high_since: HashMap<String, u64>,
    peaks: HashMap<String, Peak>,
    contended: HashMap<String, Contention>,
    caps: HashMap<String, Caps>,
}

fn stabilize(prev: Option<u64>, new: Option<u64>) -> Option<u64> {
    match (prev, new) {
        (Some(p), Some(n)) if (n as f64 - p as f64).abs() <= p as f64 * CAP_HYSTERESIS => Some(p),
        (_, n) => n,
    }
}

impl Headroom {
    /// Contended adapters right now (for logging/tests).
    pub fn contended(&self) -> Vec<String> {
        let mut v: Vec<String> = self.contended.keys().cloned().collect();
        v.sort();
        v
    }

    /// Advance one tick. `adapter_rates`: GUID → (rx, tx) bytes/s measured on
    /// the interface. Returns caps for LOW-priority apps that must be limited.
    pub fn update(&mut self, now: u64, apps: &[AppSample], adapter_rates: &HashMap<String, (f64, f64)>) -> HashMap<String, Caps> {
        for (id, &(rx, tx)) in adapter_rates {
            self.peaks.entry(id.clone()).or_default().push(now, rx, tx);
        }
        self.peaks.retain(|id, _| adapter_rates.contains_key(id));

        // 1. Which high-priority apps are active (sustained)?
        let mut active_high: Vec<&AppSample> = Vec::new();
        let mut seen_high = HashSet::new();
        for a in apps.iter().filter(|a| a.priority == Priority::High) {
            seen_high.insert(a.id.clone());
            if a.down.max(a.up) > HIGH_ACTIVE_RATE {
                let since = *self.high_since.entry(a.id.clone()).or_insert(now);
                if now.saturating_sub(since) >= HIGH_SUSTAIN_MS {
                    active_high.push(a);
                }
            } else {
                self.high_since.remove(&a.id);
            }
        }
        self.high_since.retain(|id, _| seen_high.contains(id));

        // 2. Mark the adapters they use as contended (unknown → every adapter with traffic).
        for a in &active_high {
            let targets: Vec<String> = if a.adapters.is_empty() {
                self.peaks.iter().filter(|(_, p)| p.max() != (0.0, 0.0)).map(|(id, _)| id.clone()).collect()
            } else {
                a.adapters.clone()
            };
            for g in targets {
                let (pd, pu) = self.peaks.get(&g).map(|p| p.max()).unwrap_or((0.0, 0.0));
                let c = self.contended.entry(g).or_insert(Contention { last_high_ms: now, ref_down: pd, ref_up: pu });
                c.last_high_ms = now;
            }
        }
        // 3. Release after the quiet period; otherwise the reference only grows.
        self.contended.retain(|_, c| now.saturating_sub(c.last_high_ms) <= RELEASE_MS);
        for (g, c) in self.contended.iter_mut() {
            let (pd, pu) = self.peaks.get(g).map(|p| p.max()).unwrap_or((0.0, 0.0));
            c.ref_down = c.ref_down.max(pd);
            c.ref_up = c.ref_up.max(pu);
        }

        // 4. Split the low share between the low apps on each contended adapter.
        let lows: Vec<&AppSample> = apps.iter().filter(|a| a.priority == Priority::Low && (a.down > 0.0 || a.up > 0.0 || !a.adapters.is_empty())).collect();
        let on = |a: &AppSample, g: &str| a.adapters.is_empty() || a.adapters.iter().any(|x| x == g);
        let mut out = HashMap::new();
        for a in &lows {
            let mut caps = Caps::default();
            for (g, c) in &self.contended {
                if !on(a, g) {
                    continue;
                }
                let n = lows.iter().filter(|o| on(o, g)).count().max(1) as f64;
                let cap = |reference: f64| (reference > 0.0).then(|| ((reference * LOW_SHARE / n) as u64).max(MIN_CAP));
                if let Some(d) = cap(c.ref_down) {
                    caps.down = Some(caps.down.map_or(d, |x| x.min(d)));
                }
                if let Some(u) = cap(c.ref_up) {
                    caps.up = Some(caps.up.map_or(u, |x| x.min(u)));
                }
            }
            if caps.is_empty() {
                continue;
            }
            let prev = self.caps.get(&a.id).copied().unwrap_or_default();
            let stable = Caps { down: stabilize(prev.down, caps.down), up: stabilize(prev.up, caps.up) };
            out.insert(a.id.clone(), stable);
        }
        self.caps = out.clone();
        out
    }
}

/// Layer headroom caps under an app's effective policy: the stricter limit
/// wins; `"priority"` is added to `source` when a cap is the binding one.
/// `allow_down = false` (native backend) applies only the upload cap.
pub fn apply_caps(e: Option<EffectivePolicy>, caps: Caps, allow_down: bool) -> Option<EffectivePolicy> {
    let caps = Caps { down: if allow_down { caps.down } else { None }, up: caps.up };
    if caps.is_empty() {
        return e;
    }
    let mut e = e.unwrap_or_default();
    if e.blocked {
        return Some(e);
    }
    let mut bound = false;
    if let Some(c) = caps.down {
        if e.limit_down.map(|l| c < l).unwrap_or(true) {
            e.limit_down = Some(c);
            bound = true;
        }
    }
    if let Some(c) = caps.up {
        if e.limit_up.map(|l| c < l).unwrap_or(true) {
            e.limit_up = Some(c);
            bound = true;
        }
    }
    if bound {
        e.source.push("priority".into());
    }
    (!e.source.is_empty()).then_some(e)
}

/// DSCP for the native backend's QoS policies: high → 46 (EF), low → 8 (CS1).
pub fn dscp_for(p: Priority) -> Option<u8> {
    match p {
        Priority::High => Some(46),
        Priority::Low => Some(8),
        Priority::Normal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: f64 = 1_000_000.0;

    fn app(id: &str, p: Priority, down: f64, up: f64, adapters: &[&str]) -> AppSample {
        AppSample { id: id.into(), priority: p, down, up, adapters: adapters.iter().map(|s| s.to_string()).collect() }
    }

    fn rates(v: &[(&str, f64, f64)]) -> HashMap<String, (f64, f64)> {
        v.iter().map(|(g, rx, tx)| (g.to_string(), (*rx, *tx))).collect()
    }

    #[test]
    fn caps_need_a_sustained_high_app_and_split_evenly() {
        let mut h = Headroom::default();
        let ad = rates(&[("{ETH}", 10.0 * MB, 2.0 * MB)]);
        let quiet = vec![app("game", Priority::High, 1_000.0, 1_000.0, &["{ETH}"]), app("dl", Priority::Low, 9.0 * MB, 0.1 * MB, &["{ETH}"])];
        assert!(h.update(0, &quiet, &ad).is_empty(), "no busy high app → no caps");
        let busy = vec![
            app("game", Priority::High, 100_000.0, 80_000.0, &["{ETH}"]),
            app("dl", Priority::Low, 9.0 * MB, 0.1 * MB, &["{ETH}"]),
            app("sync", Priority::Low, 0.5 * MB, 1.0 * MB, &["{ETH}"]),
            app("browser", Priority::Normal, 1.0 * MB, 0.1 * MB, &["{ETH}"]),
        ];
        assert!(h.update(1_000, &busy, &ad).is_empty(), "one sample above the threshold is not sustained");
        let caps = h.update(2_000, &busy, &ad);
        assert_eq!(h.contended(), vec!["{ETH}".to_string()]);
        // 30 % of a 10 MB/s down / 2 MB/s up peak, split between the two low apps.
        let want = Caps { down: Some(1_500_000), up: Some(300_000) };
        assert_eq!(caps.get("dl"), Some(&want));
        assert_eq!(caps.get("sync"), Some(&want));
        assert!(!caps.contains_key("browser") && !caps.contains_key("game"), "normal/high apps are never capped");
    }

    #[test]
    fn release_five_seconds_after_the_high_app_goes_quiet() {
        let mut h = Headroom::default();
        let ad = rates(&[("{ETH}", 8.0 * MB, 1.0 * MB)]);
        let busy = vec![app("game", Priority::High, 200_000.0, 0.0, &["{ETH}"]), app("dl", Priority::Low, 7.0 * MB, 0.0, &["{ETH}"])];
        h.update(0, &busy, &ad);
        assert!(!h.update(1_000, &busy, &ad).is_empty());
        let quiet = vec![app("game", Priority::High, 0.0, 0.0, &["{ETH}"]), app("dl", Priority::Low, 2.0 * MB, 0.0, &["{ETH}"])];
        for t in [2_000u64, 3_000, 4_000, 5_000, 6_000] {
            assert!(!h.update(t, &quiet, &ad).is_empty(), "still held at t={t}");
        }
        assert!(h.update(6_001, &quiet, &ad).is_empty(), "released > 5 s after the last active sample (t=1000)");
        assert!(h.contended().is_empty());
        // A new burst needs the sustain again.
        assert!(h.update(7_000, &busy, &ad).is_empty());
        assert!(!h.update(8_000, &busy, &ad).is_empty());
    }

    #[test]
    fn reference_peak_does_not_spiral_down_while_contended() {
        let mut h = Headroom::default();
        let busy = |dl: f64| vec![app("game", Priority::High, 100_000.0, 0.0, &["{ETH}"]), app("dl", Priority::Low, dl, 0.0, &["{ETH}"])];
        h.update(0, &busy(10.0 * MB), &rates(&[("{ETH}", 10.0 * MB, 0.0)]));
        let first = h.update(1_000, &busy(10.0 * MB), &rates(&[("{ETH}", 10.0 * MB, 0.0)]));
        assert_eq!(first["dl"].down, Some(3_000_000));
        // The cap works: the line now only carries ~3.1 MB/s for a long time.
        let mut last = first.clone();
        for s in 2..120u64 {
            last = h.update(s * 1_000, &busy(3.0 * MB), &rates(&[("{ETH}", 3.1 * MB, 0.0)]));
        }
        assert_eq!(last["dl"].down, Some(3_000_000), "reference kept at the pre-cap peak");
        // A higher peak while contended raises the reference.
        let raised = h.update(121_000, &busy(3.0 * MB), &rates(&[("{ETH}", 20.0 * MB, 0.0)]));
        assert_eq!(raised["dl"].down, Some(6_000_000));
    }

    #[test]
    fn only_low_apps_on_contended_adapters_and_floor_and_hysteresis() {
        let mut h = Headroom::default();
        let ad = rates(&[("{ETH}", 1.0 * MB, 40_000.0), ("{WIFI}", 5.0 * MB, 1.0 * MB)]);
        let apps = vec![
            app("game", Priority::High, 300_000.0, 0.0, &["{ETH}"]),
            app("dl-eth", Priority::Low, 0.5 * MB, 0.0, &["{ETH}"]),
            app("dl-wifi", Priority::Low, 4.0 * MB, 0.0, &["{WIFI}"]),
            app("unknown", Priority::Low, 0.1 * MB, 0.0, &[]),
        ];
        h.update(0, &apps, &ad);
        let caps = h.update(1_000, &apps, &ad);
        assert!(!caps.contains_key("dl-wifi"), "Wi-Fi is not contended");
        // ETH: 30 % of 1 MB/s down split between dl-eth and the unknown-adapter app.
        assert_eq!(caps["dl-eth"].down, Some(150_000));
        assert_eq!(caps["unknown"].down, Some(150_000));
        // Up: 30 % of 40 KB/s / 2 = 6 KB/s → raised to the floor.
        assert_eq!(caps["dl-eth"].up, Some(MIN_CAP));
        // Small changes of the peak do not rewrite the cap (±25 %) …
        let ad2 = rates(&[("{ETH}", 1.2 * MB, 40_000.0), ("{WIFI}", 5.0 * MB, 1.0 * MB)]);
        assert_eq!(h.update(2_000, &apps, &ad2)["dl-eth"].down, Some(150_000));
        // … large ones do.
        let ad3 = rates(&[("{ETH}", 2.0 * MB, 40_000.0), ("{WIFI}", 5.0 * MB, 1.0 * MB)]);
        assert_eq!(h.update(3_000, &apps, &ad3)["dl-eth"].down, Some(300_000));
    }

    #[test]
    fn caps_layer_under_explicit_limits() {
        let caps = Caps { down: Some(1_000), up: Some(5_000) };
        // No policy yet → caps become the policy.
        let e = apply_caps(None, caps, true).unwrap();
        assert_eq!((e.limit_down, e.limit_up), (Some(1_000), Some(5_000)));
        assert_eq!(e.source, vec!["priority"]);
        // Stricter user limit wins; looser one is replaced.
        let user = EffectivePolicy { limit_down: Some(500), limit_up: Some(100_000), source: vec!["policy".into()], ..Default::default() };
        let e = apply_caps(Some(user.clone()), caps, true).unwrap();
        assert_eq!((e.limit_down, e.limit_up), (Some(500), Some(5_000)));
        assert_eq!(e.source, vec!["policy", "priority"]);
        // Native backend: upload only.
        let e = apply_caps(None, caps, false).unwrap();
        assert_eq!((e.limit_down, e.limit_up), (None, Some(5_000)));
        // Nothing binding → unchanged; blocked apps are left alone.
        let strict = EffectivePolicy { limit_down: Some(1), limit_up: Some(1), source: vec!["policy".into()], ..Default::default() };
        assert_eq!(apply_caps(Some(strict.clone()), caps, true), Some(strict));
        let blocked = EffectivePolicy { blocked: true, source: vec!["policy".into()], ..Default::default() };
        assert_eq!(apply_caps(Some(blocked.clone()), caps, true), Some(blocked));
        assert_eq!(apply_caps(None, Caps::default(), true), None);
    }

    #[test]
    fn dscp_mapping() {
        assert_eq!(dscp_for(Priority::High), Some(46));
        assert_eq!(dscp_for(Priority::Low), Some(8));
        assert_eq!(dscp_for(Priority::Normal), None);
    }
}
