//! Rule automation: trigger evaluation (1 s tick), activation hysteresis and
//! effective-policy composition.
//!
//! Evaluation is per (rule, app): app-scoped triggers (`appActivity`,
//! `dataUsage` with scope `app`) are judged for each of the rule's apps, so
//! "Steam downloads > 2 MB/s for 5 s" activates the rule for Steam only. A rule
//! without app-scoped triggers and with an empty app list applies to every app
//! (key [`WILDCARD`]).

use std::collections::{HashMap, HashSet};

use devflow_netproto::{
    normalize_app_id, AdapterCondition, AppPolicy, Compare, EffectivePolicy, InternetState, MatchMode, NetRule, RateMetric,
    RuleAction, RuleTrigger, UsagePeriod, UsageScope,
};

/// Key used for rules that apply to every app.
pub const WILDCARD: &str = "*";

/// What the rules engine needs to know about one adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterView {
    pub up: bool,
    pub has_gateway: bool,
    /// Has an address we can route through (IPv4 for now).
    pub routable: bool,
    pub internet: InternetState,
}

impl AdapterView {
    /// Usable as a pin target right now.
    pub fn usable(&self) -> bool {
        self.up && self.has_gateway && self.routable && self.internet != InternetState::None
    }
}

/// Adapter GUIDs are compared case-insensitively.
pub fn guid_key(id: &str) -> String {
    id.trim().to_ascii_uppercase()
}

pub trait UsageQuery {
    /// Bytes (down + up) used by `app` in the current period, optionally on one adapter.
    fn app_bytes(&self, app: &str, adapter: Option<&str>, period: UsagePeriod) -> u64;
    /// Bytes used through `adapter` (all adapters when `None`) in the current period.
    fn adapter_bytes(&self, adapter: Option<&str>, period: UsagePeriod) -> u64;
}

pub struct Inputs<'a> {
    pub now_ms: u64,
    /// Local day of week, 0 = Sunday.
    pub weekday: u8,
    /// Local minutes since midnight.
    pub minute_of_day: u32,
    /// app id → (down, up) bytes/s over the last second.
    pub app_rates: &'a HashMap<String, (f64, f64)>,
    /// Running processes: lowercase exe file names AND normalized full paths.
    pub running: &'a HashSet<String>,
    /// Keyed by [`guid_key`].
    pub adapters: &'a HashMap<String, AdapterView>,
    pub usage: &'a dyn UsageQuery,
    /// Apps seen with network activity (targets of empty-app-list rules with app triggers).
    pub known_apps: &'a [String],
}

#[derive(Debug, Clone, Default)]
struct KeyState {
    active: bool,
    since_ms: u64,
    last_true_ms: u64,
    /// Per trigger: since when the activity condition holds continuously.
    sustain: Vec<Option<u64>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleStatus {
    pub id: String,
    pub active: bool,
    /// Active keys: app ids, or [`WILDCARD`].
    pub keys: Vec<String>,
    /// Earliest activation among the active keys.
    pub since_ms: Option<u64>,
    pub last_triggered_ms: Option<u64>,
}

#[derive(Debug, Default)]
pub struct RuleEngine {
    states: HashMap<(String, String), KeyState>,
    last_triggered: HashMap<String, u64>,
}

fn is_app_scoped(t: &RuleTrigger) -> bool {
    matches!(t, RuleTrigger::AppActivity { .. } | RuleTrigger::DataUsage { scope: UsageScope::App, .. })
}

/// Parse `"HH:MM"` (seconds ignored) into minutes since midnight; `"24:00"` = 1440.
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let mut it = s.trim().split(':');
    let h: u32 = it.next()?.trim().parse().ok()?;
    let m: u32 = it.next()?.trim().parse().ok()?;
    if let Some(sec) = it.next() {
        let _: u32 = sec.trim().parse().ok()?;
    }
    if it.next().is_some() || m >= 60 || h > 24 || (h == 24 && m != 0) {
        return None;
    }
    Some(h * 60 + m)
}

/// Local-time window check. `days` empty = every day; `from == to` = all day;
/// `from > to` wraps midnight (the early-morning part belongs to the previous
/// day's window, so "Fri 22:00–06:00" matches Saturday 03:00).
pub fn schedule_matches(days: &[u8], from: u32, to: u32, weekday: u8, minute: u32) -> bool {
    let day_ok = |d: u8| days.is_empty() || days.contains(&d);
    if from == to {
        return day_ok(weekday);
    }
    if from < to {
        return day_ok(weekday) && minute >= from && minute < to;
    }
    (day_ok(weekday) && minute >= from) || (day_ok((weekday + 6) % 7) && minute < to)
}

fn process_running(running: &HashSet<String>, exe: &str) -> bool {
    let e = normalize_app_id(exe);
    if e == "system" {
        return false;
    }
    if running.contains(&e) {
        return true;
    }
    !e.contains('\\') && !e.ends_with(".exe") && running.contains(&format!("{e}.exe"))
}

fn adapter_condition(adapters: &HashMap<String, AdapterView>, id: &str, cond: AdapterCondition) -> bool {
    let v = adapters.get(&guid_key(id));
    match cond {
        AdapterCondition::Down => v.map(|v| !v.up).unwrap_or(true),
        AdapterCondition::Up => v.map(|v| v.up).unwrap_or(false),
        AdapterCondition::NoInternet => v.map(|v| !v.up || v.internet == InternetState::None).unwrap_or(true),
    }
}

impl RuleEngine {
    /// Evaluate every enabled rule. Call once per tick.
    pub fn evaluate(&mut self, rules: &[NetRule], inp: &Inputs) -> Vec<RuleStatus> {
        let now = inp.now_ms;
        let mut touched: HashSet<(String, String)> = HashSet::new();
        let mut out = Vec::with_capacity(rules.len());
        for rule in rules {
            if !rule.enabled {
                out.push(RuleStatus { id: rule.id.clone(), active: false, keys: vec![], since_ms: None, last_triggered_ms: self.last_triggered.get(&rule.id).copied() });
                continue;
            }
            let app_scoped = rule.triggers.iter().any(is_app_scoped);
            let keys: Vec<String> = if !rule.app_ids.is_empty() {
                rule.app_ids.iter().map(|a| normalize_app_id(a)).collect()
            } else if app_scoped {
                inp.known_apps.to_vec()
            } else {
                vec![WILDCARD.to_string()]
            };
            let mut active_keys = Vec::new();
            let mut since: Option<u64> = None;
            for key in keys {
                let sk = (rule.id.clone(), key.clone());
                touched.insert(sk.clone());
                let st = self.states.entry(sk).or_default();
                st.sustain.resize(rule.triggers.len(), None);
                let results: Vec<bool> =
                    rule.triggers.iter().enumerate().map(|(i, t)| eval_trigger(t, &key, inp, &mut st.sustain[i])).collect();
                let holds = !results.is_empty()
                    && match rule.r#match {
                        MatchMode::All => results.iter().all(|&b| b),
                        MatchMode::Any => results.iter().any(|&b| b),
                    };
                if holds {
                    if !st.active {
                        st.active = true;
                        st.since_ms = now;
                        self.last_triggered.insert(rule.id.clone(), now);
                    }
                    st.last_true_ms = now;
                } else if st.active && now.saturating_sub(st.last_true_ms) >= rule.release_after_secs as u64 * 1000 {
                    st.active = false;
                }
                if st.active {
                    since = Some(since.map_or(st.since_ms, |s| s.min(st.since_ms)));
                    active_keys.push(key);
                }
            }
            out.push(RuleStatus {
                id: rule.id.clone(),
                active: !active_keys.is_empty(),
                keys: active_keys,
                since_ms: since,
                last_triggered_ms: self.last_triggered.get(&rule.id).copied(),
            });
        }
        self.states.retain(|k, _| touched.contains(k));
        let ids: HashSet<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        self.last_triggered.retain(|k, _| ids.contains(k.as_str()));
        out
    }
}

fn eval_trigger(t: &RuleTrigger, key: &str, inp: &Inputs, sustain: &mut Option<u64>) -> bool {
    match t {
        RuleTrigger::Always => true,
        RuleTrigger::Schedule { days, from, to } => match (parse_hhmm(from), parse_hhmm(to)) {
            (Some(f), Some(t)) => schedule_matches(days, f, t, inp.weekday, inp.minute_of_day),
            _ => false,
        },
        RuleTrigger::AppActivity { metric, op, rate, for_secs } => {
            let (down, up) = inp.app_rates.get(key).copied().unwrap_or((0.0, 0.0));
            let v = match metric {
                RateMetric::Down => down,
                RateMetric::Up => up,
                RateMetric::Total => down + up,
            };
            let cond = match op {
                Compare::Above => v > *rate as f64,
                Compare::Below => v < *rate as f64,
            };
            if cond {
                let since = *sustain.get_or_insert(inp.now_ms);
                inp.now_ms.saturating_sub(since) >= *for_secs as u64 * 1000
            } else {
                *sustain = None;
                false
            }
        }
        RuleTrigger::ProcessRunning { exe } => process_running(inp.running, exe),
        RuleTrigger::AdapterState { adapter_id, state } => adapter_condition(inp.adapters, adapter_id, *state),
        RuleTrigger::DataUsage { scope, adapter_id, period, over_bytes } => {
            let used = match scope {
                UsageScope::App if key != WILDCARD => inp.usage.app_bytes(key, adapter_id.as_deref(), *period),
                UsageScope::App => 0,
                UsageScope::Adapter => inp.usage.adapter_bytes(adapter_id.as_deref(), *period),
            };
            used > *over_bytes
        }
    }
}

/// Order in which active rules are applied: priority ascending, then age, then id.
pub fn sort_rules(rules: &mut [&NetRule]) {
    rules.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.created_at.cmp(&b.created_at)).then(a.id.cmp(&b.id)));
}

/// Base policy, then the actions of `active` rules (already sorted, later
/// overrides), then the fallback check for the pinned adapter. `None` when
/// nothing applies to the app.
pub fn compose(base: Option<&AppPolicy>, active: &[&NetRule], adapters: &HashMap<String, AdapterView>) -> Option<EffectivePolicy> {
    let mut e = EffectivePolicy::default();
    let mut fallback = true;
    if let Some(p) = base {
        e.blocked = p.blocked;
        e.limit_down = p.limit_down;
        e.limit_up = p.limit_up;
        e.adapter_id = p.adapter_id.clone();
        fallback = p.fallback;
        if p.blocked || p.limit_down.is_some() || p.limit_up.is_some() || p.adapter_id.is_some() {
            e.source.push("policy".into());
        }
    }
    for r in active {
        let mut contributed = false;
        for a in &r.actions {
            match a {
                RuleAction::Route { adapter_id } => e.adapter_id = Some(adapter_id.clone()),
                RuleAction::Limit { down, up } => {
                    if let Some(d) = down {
                        e.limit_down = Some(*d);
                    }
                    if let Some(u) = up {
                        e.limit_up = Some(*u);
                    }
                }
                RuleAction::Block => e.blocked = true,
                RuleAction::Allow => e.blocked = false,
            }
            contributed = true;
        }
        if contributed {
            e.source.push(format!("rule:{}", r.id));
        }
    }
    if let Some(id) = &e.adapter_id {
        let ok = adapters.get(&guid_key(id)).map(|v| v.usable()).unwrap_or(false);
        if !ok && fallback {
            e.adapter_id = None;
            e.source.push("fallback".into());
        }
    }
    (!e.source.is_empty()).then_some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoUsage;
    impl UsageQuery for NoUsage {
        fn app_bytes(&self, app: &str, adapter: Option<&str>, period: UsagePeriod) -> u64 {
            match (app, adapter, period) {
                ("heavy.exe", None, UsagePeriod::Day) => 5_000,
                ("heavy.exe", Some("{A}"), UsagePeriod::Month) => 50_000,
                _ => 0,
            }
        }
        fn adapter_bytes(&self, adapter: Option<&str>, _period: UsagePeriod) -> u64 {
            if adapter == Some("{CELL}") {
                10_000_000
            } else {
                0
            }
        }
    }

    fn rule(id: &str, apps: &[&str], triggers: Vec<RuleTrigger>, actions: Vec<RuleAction>) -> NetRule {
        NetRule {
            id: id.into(),
            name: id.into(),
            enabled: true,
            app_ids: apps.iter().map(|s| s.to_string()).collect(),
            triggers,
            r#match: MatchMode::All,
            actions,
            release_after_secs: 0,
            priority: 0,
            created_at: 0,
            active: None,
            active_apps: None,
            last_triggered_at: None,
        }
    }

    struct World {
        rates: HashMap<String, (f64, f64)>,
        running: HashSet<String>,
        adapters: HashMap<String, AdapterView>,
        known: Vec<String>,
    }

    impl World {
        fn new() -> Self {
            Self { rates: HashMap::new(), running: HashSet::new(), adapters: HashMap::new(), known: vec![] }
        }
        fn inputs(&self, now_ms: u64) -> Inputs<'_> {
            Inputs {
                now_ms,
                weekday: 1,
                minute_of_day: 600,
                app_rates: &self.rates,
                running: &self.running,
                adapters: &self.adapters,
                usage: &NoUsage,
                known_apps: &self.known,
            }
        }
    }

    #[test]
    fn hhmm_parsing() {
        assert_eq!(parse_hhmm("00:00"), Some(0));
        assert_eq!(parse_hhmm("7:05"), Some(425));
        assert_eq!(parse_hhmm("23:59:30"), Some(1439));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("24:01"), None);
        assert_eq!(parse_hhmm("12:60"), None);
        assert_eq!(parse_hhmm("noon"), None);
        assert_eq!(parse_hhmm("12"), None);
    }

    #[test]
    fn schedule_same_day_window() {
        let (f, t) = (parse_hhmm("09:00").unwrap(), parse_hhmm("17:00").unwrap());
        let weekdays = [1, 2, 3, 4, 5];
        assert!(schedule_matches(&weekdays, f, t, 1, 9 * 60));
        assert!(!schedule_matches(&weekdays, f, t, 1, 17 * 60), "end is exclusive");
        assert!(!schedule_matches(&weekdays, f, t, 0, 12 * 60), "Sunday not listed");
        assert!(schedule_matches(&[], f, t, 0, 12 * 60), "empty days = every day");
        assert!(schedule_matches(&[3], 0, 0, 3, 5), "from == to = all day");
        assert!(!schedule_matches(&[3], 0, 0, 4, 5));
    }

    #[test]
    fn schedule_wraps_midnight() {
        let (f, t) = (parse_hhmm("22:00").unwrap(), parse_hhmm("06:00").unwrap());
        // Friday (5) night window.
        let fri = [5];
        assert!(schedule_matches(&fri, f, t, 5, 23 * 60), "Fri 23:00");
        assert!(schedule_matches(&fri, f, t, 6, 3 * 60), "Sat 03:00 belongs to Friday's window");
        assert!(!schedule_matches(&fri, f, t, 5, 3 * 60), "Fri 03:00 belongs to Thursday's window");
        assert!(!schedule_matches(&fri, f, t, 6, 23 * 60), "Sat 23:00 not listed");
        assert!(!schedule_matches(&fri, f, t, 6, 6 * 60), "end exclusive");
        // Saturday (6) → Sunday (0) wrap of the weekday index.
        assert!(schedule_matches(&[6], f, t, 0, 60));
    }

    #[test]
    fn activity_needs_sustain_and_releases_with_hysteresis() {
        let steam = r"c:\steam\steam.exe";
        let mut r = rule(
            "dl",
            &[r"C:\Steam\steam.exe"],
            vec![RuleTrigger::AppActivity { metric: RateMetric::Down, op: Compare::Above, rate: 2_000_000, for_secs: 5 }],
            vec![RuleAction::Route { adapter_id: "{FAST}".into() }],
        );
        r.release_after_secs = 30;
        let rules = vec![r];
        let mut w = World::new();
        let mut eng = RuleEngine::default();
        let mut t = 0u64;
        let step = |w: &World, eng: &mut RuleEngine, t: u64| eng.evaluate(&rules, &w.inputs(t)).remove(0);

        w.rates.insert(steam.into(), (3_000_000.0, 10_000.0));
        for _ in 0..5 {
            assert!(!step(&w, &mut eng, t).active, "not sustained yet at t={t}");
            t += 1_000;
        }
        let s = step(&w, &mut eng, t); // 5 s of continuous activity
        assert!(s.active);
        assert_eq!(s.keys, vec![steam.to_string()]);
        assert_eq!(s.since_ms, Some(5_000));
        assert_eq!(s.last_triggered_ms, Some(5_000));
        // A short dip does not break it (hysteresis) …
        w.rates.insert(steam.into(), (0.0, 0.0));
        t += 1_000;
        assert!(step(&w, &mut eng, t).active);
        t += 28_000;
        assert!(step(&w, &mut eng, t).active, "29 s below threshold, still held");
        t += 1_000;
        assert!(!step(&w, &mut eng, t).active, "released after 30 s");
        // … and re-activation needs a fresh 5 s sustain.
        w.rates.insert(steam.into(), (3_000_000.0, 0.0));
        t += 1_000;
        assert!(!step(&w, &mut eng, t).active);
        // an interruption resets the sustain timer
        w.rates.insert(steam.into(), (100.0, 0.0));
        t += 1_000;
        assert!(!step(&w, &mut eng, t).active);
        w.rates.insert(steam.into(), (3_000_000.0, 0.0));
        let start = t + 1_000;
        for k in 0..=5 {
            let s = step(&w, &mut eng, start + k * 1_000);
            assert_eq!(s.active, k == 5, "k={k}");
        }
    }

    #[test]
    fn match_any_all_and_global_triggers() {
        let mut w = World::new();
        w.running.insert("cs2.exe".into());
        w.running.insert(r"c:\games\cs2.exe".into());
        w.adapters.insert("{WIFI}".into(), AdapterView { up: true, has_gateway: true, routable: true, internet: InternetState::None });
        let mut all = rule(
            "all",
            &[],
            vec![
                RuleTrigger::ProcessRunning { exe: "CS2.exe".into() },
                RuleTrigger::AdapterState { adapter_id: "{wifi}".into(), state: AdapterCondition::Up },
            ],
            vec![RuleAction::Block],
        );
        let mut eng = RuleEngine::default();
        let s = eng.evaluate(std::slice::from_ref(&all), &w.inputs(0)).remove(0);
        assert!(s.active);
        assert_eq!(s.keys, vec![WILDCARD.to_string()]);
        all.triggers.push(RuleTrigger::ProcessRunning { exe: "notrunning".into() });
        assert!(!eng.evaluate(std::slice::from_ref(&all), &w.inputs(1_000)).remove(0).active);
        all.r#match = MatchMode::Any;
        assert!(eng.evaluate(std::slice::from_ref(&all), &w.inputs(2_000)).remove(0).active);
        // name without .exe and full path both work
        let by_stem = rule("stem", &[], vec![RuleTrigger::ProcessRunning { exe: "cs2".into() }], vec![RuleAction::Block]);
        let by_path = rule("path", &[], vec![RuleTrigger::ProcessRunning { exe: r"C:/Games/CS2.EXE".into() }], vec![RuleAction::Block]);
        let res = eng.evaluate(&[by_stem, by_path], &w.inputs(3_000));
        assert!(res.iter().all(|r| r.active));
        // adapter conditions
        let noinet = rule("ni", &[], vec![RuleTrigger::AdapterState { adapter_id: "{WIFI}".into(), state: AdapterCondition::NoInternet }], vec![]);
        let missing_down = rule("md", &[], vec![RuleTrigger::AdapterState { adapter_id: "{GONE}".into(), state: AdapterCondition::Down }], vec![]);
        let res = eng.evaluate(&[noinet, missing_down], &w.inputs(4_000));
        assert!(res[0].active && res[1].active);
        // no triggers never activates; disabled rules are inactive
        let mut empty = rule("empty", &[], vec![], vec![RuleAction::Block]);
        assert!(!eng.evaluate(std::slice::from_ref(&empty), &w.inputs(5_000)).remove(0).active);
        empty.triggers.push(RuleTrigger::Always);
        empty.enabled = false;
        assert!(!eng.evaluate(std::slice::from_ref(&empty), &w.inputs(6_000)).remove(0).active);
    }

    #[test]
    fn data_usage_and_known_apps_expansion() {
        let mut w = World::new();
        w.known = vec!["heavy.exe".into(), "light.exe".into()];
        let r = rule(
            "cap",
            &[],
            vec![RuleTrigger::DataUsage { scope: UsageScope::App, adapter_id: None, period: UsagePeriod::Day, over_bytes: 1_000 }],
            vec![RuleAction::Limit { down: Some(10_000), up: None }],
        );
        let mut eng = RuleEngine::default();
        let s = eng.evaluate(std::slice::from_ref(&r), &w.inputs(0)).remove(0);
        assert_eq!(s.keys, vec!["heavy.exe".to_string()]);
        let per_adapter = rule(
            "m",
            &["heavy.exe"],
            vec![RuleTrigger::DataUsage { scope: UsageScope::App, adapter_id: Some("{A}".into()), period: UsagePeriod::Month, over_bytes: 40_000 }],
            vec![],
        );
        let cell = rule(
            "cell",
            &[],
            vec![RuleTrigger::DataUsage { scope: UsageScope::Adapter, adapter_id: Some("{CELL}".into()), period: UsagePeriod::Month, over_bytes: 9_000_000 }],
            vec![RuleAction::Block],
        );
        let res = eng.evaluate(&[per_adapter, cell], &w.inputs(0));
        assert!(res[0].active);
        assert!(res[1].active);
        assert_eq!(res[1].keys, vec![WILDCARD.to_string()]);
    }

    fn policy(app: &str) -> AppPolicy {
        AppPolicy {
            app_id: app.into(),
            name: None,
            path: app.into(),
            blocked: false,
            limit_down: None,
            limit_up: None,
            adapter_id: None,
            fallback: true,
            priority: Default::default(),
            updated_at: 0,
        }
    }

    #[test]
    fn composition_order_and_sources() {
        let mut adapters = HashMap::new();
        adapters.insert("{FAST}".to_string(), AdapterView { up: true, has_gateway: true, routable: true, internet: InternetState::Ok });
        adapters.insert("{SLOW}".to_string(), AdapterView { up: true, has_gateway: true, routable: true, internet: InternetState::Unknown });
        let mut base = policy("steam.exe");
        base.adapter_id = Some("{SLOW}".into());
        base.limit_up = Some(50_000);
        base.blocked = true;
        let mut r1 = rule("r1", &[], vec![], vec![RuleAction::Route { adapter_id: "{fast}".into() }, RuleAction::Limit { down: Some(1_000), up: None }]);
        r1.priority = 5;
        let mut r2 = rule("r2", &[], vec![], vec![RuleAction::Limit { down: Some(9_000), up: None }, RuleAction::Allow]);
        r2.priority = 1;
        let mut active = vec![&r1, &r2];
        sort_rules(&mut active);
        assert_eq!(active[0].id, "r2");
        let e = compose(Some(&base), &active, &adapters).unwrap();
        assert!(!e.blocked, "allow from r2");
        assert_eq!(e.limit_down, Some(1_000), "r1 (higher priority) overrides r2");
        assert_eq!(e.limit_up, Some(50_000), "untouched direction keeps the policy value");
        assert_eq!(e.adapter_id.as_deref(), Some("{fast}"));
        assert_eq!(e.source, vec!["policy", "rule:r2", "rule:r1"]);
        // nothing at all → None
        assert!(compose(Some(&policy("x.exe")), &[], &adapters).is_none());
        assert!(compose(None, &[], &adapters).is_none());
    }

    #[test]
    fn fallback_when_pinned_adapter_unusable() {
        let mut adapters = HashMap::new();
        adapters.insert("{CELL}".to_string(), AdapterView { up: true, has_gateway: true, routable: true, internet: InternetState::None });
        let mut p = policy("app.exe");
        p.adapter_id = Some("{CELL}".into());
        let e = compose(Some(&p), &[], &adapters).unwrap();
        assert_eq!(e.adapter_id, None);
        assert_eq!(e.source, vec!["policy", "fallback"]);
        // fallback disabled → keep the pin even though it is unusable
        p.fallback = false;
        let e = compose(Some(&p), &[], &adapters).unwrap();
        assert_eq!(e.adapter_id.as_deref(), Some("{CELL}"));
        // missing adapter / no gateway also fall back
        let r = rule("r", &[], vec![], vec![RuleAction::Route { adapter_id: "{NOPE}".into() }]);
        let e = compose(None, &[&r], &adapters).unwrap();
        assert_eq!(e.adapter_id, None);
        assert_eq!(e.source, vec!["rule:r", "fallback"]);
    }
}
