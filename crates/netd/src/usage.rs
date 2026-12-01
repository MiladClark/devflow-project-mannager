//! Data usage per local day, per app (and per adapter within the app) and per
//! adapter. Persisted to `%ProgramData%\DevFlow\netd\usage.json`, ~62 days kept.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::NaiveDate;
use devflow_netproto::UsagePeriod;
use serde::{Deserialize, Serialize};

use crate::rules::{guid_key, UsageQuery};

pub const KEEP_DAYS: i64 = 62;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Bytes {
    pub down: u64,
    pub up: u64,
}

impl Bytes {
    pub fn total(&self) -> u64 {
        self.down.saturating_add(self.up)
    }
    fn add(&mut self, down: u64, up: u64) {
        self.down = self.down.saturating_add(down);
        self.up = self.up.saturating_add(up);
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppDay {
    #[serde(default)]
    pub total: Bytes,
    /// Adapter GUID (uppercase) → bytes; `""` when the adapter is unknown.
    #[serde(default)]
    pub by_adapter: BTreeMap<String, Bytes>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DayUsage {
    #[serde(default)]
    pub apps: BTreeMap<String, AppDay>,
    #[serde(default)]
    pub adapters: BTreeMap<String, Bytes>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageStore {
    #[serde(default)]
    pub version: u32,
    /// `YYYY-MM-DD` (local date) → usage.
    #[serde(default)]
    pub days: BTreeMap<String, DayUsage>,
    /// The local date "today" refers to for [`UsageQuery`].
    #[serde(skip)]
    pub today: Option<NaiveDate>,
}

pub fn day_key(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

impl UsageStore {
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                log::warn!("usage.json unreadable ({e}); starting fresh");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        crate::paths::write_atomic(path, &data)
    }

    pub fn set_today(&mut self, d: NaiveDate) {
        self.today = Some(d);
    }

    pub fn add_app(&mut self, day: NaiveDate, app: &str, adapter: Option<&str>, down: u64, up: u64) {
        if down == 0 && up == 0 {
            return;
        }
        let d = self.days.entry(day_key(day)).or_default();
        let a = d.apps.entry(app.to_string()).or_default();
        a.total.add(down, up);
        a.by_adapter.entry(adapter.map(guid_key).unwrap_or_default()).or_default().add(down, up);
    }

    pub fn add_adapter(&mut self, day: NaiveDate, adapter: &str, down: u64, up: u64) {
        if down == 0 && up == 0 {
            return;
        }
        self.days.entry(day_key(day)).or_default().adapters.entry(guid_key(adapter)).or_default().add(down, up);
    }

    pub fn app_day(&self, day: NaiveDate, app: &str) -> Bytes {
        self.days.get(&day_key(day)).and_then(|d| d.apps.get(app)).map(|a| a.total).unwrap_or_default()
    }

    fn period_days(&self, period: UsagePeriod) -> Vec<&DayUsage> {
        let Some(today) = self.today else { return vec![] };
        match period {
            UsagePeriod::Day => self.days.get(&day_key(today)).into_iter().collect(),
            UsagePeriod::Month => {
                let prefix = today.format("%Y-%m-").to_string();
                self.days.iter().filter(|(k, _)| k.starts_with(&prefix)).map(|(_, v)| v).collect()
            }
        }
    }

    /// Drop days older than [`KEEP_DAYS`].
    pub fn prune(&mut self, today: NaiveDate) {
        let cutoff = day_key(today - chrono::Duration::days(KEEP_DAYS));
        self.days.retain(|k, _| k.as_str() > cutoff.as_str());
    }
}

impl UsageQuery for UsageStore {
    fn app_bytes(&self, app: &str, adapter: Option<&str>, period: UsagePeriod) -> u64 {
        let key = adapter.map(guid_key);
        self.period_days(period)
            .into_iter()
            .filter_map(|d| d.apps.get(app))
            .map(|a| match &key {
                None => a.total.total(),
                Some(k) => a.by_adapter.get(k).map(|b| b.total()).unwrap_or(0),
            })
            .sum()
    }

    fn adapter_bytes(&self, adapter: Option<&str>, period: UsagePeriod) -> u64 {
        let key = adapter.map(guid_key);
        self.period_days(period)
            .into_iter()
            .map(|d| match &key {
                None => d.adapters.values().map(|b| b.total()).sum::<u64>(),
                Some(k) => d.adapters.get(k).map(|b| b.total()).unwrap_or(0),
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn accumulate_and_query_periods() {
        let mut u = UsageStore::default();
        u.add_app(d("2026-11-30"), "steam.exe", Some("{a}"), 100, 10);
        u.add_app(d("2026-12-01"), "steam.exe", Some("{A}"), 1_000, 100);
        u.add_app(d("2026-12-01"), "steam.exe", None, 5, 5);
        u.add_app(d("2026-12-02"), "steam.exe", Some("{B}"), 7, 0);
        u.add_adapter(d("2026-12-01"), "{a}", 2_000, 200);
        u.add_adapter(d("2026-12-02"), "{B}", 50, 50);
        u.set_today(d("2026-12-02"));
        assert_eq!(u.app_bytes("steam.exe", None, UsagePeriod::Day), 7);
        assert_eq!(u.app_bytes("steam.exe", None, UsagePeriod::Month), 1_100 + 10 + 7);
        assert_eq!(u.app_bytes("steam.exe", Some("{a}"), UsagePeriod::Month), 1_100, "November excluded, GUID case-insensitive");
        assert_eq!(u.adapter_bytes(Some("{A}"), UsagePeriod::Month), 2_200);
        assert_eq!(u.adapter_bytes(None, UsagePeriod::Day), 100);
        assert_eq!(u.app_day(d("2026-12-01"), "steam.exe"), Bytes { down: 1_005, up: 105 });
        assert_eq!(u.app_bytes("other.exe", None, UsagePeriod::Month), 0);
    }

    #[test]
    fn prune_keeps_about_two_months() {
        let mut u = UsageStore::default();
        u.add_adapter(d("2026-09-01"), "{A}", 1, 1);
        u.add_adapter(d("2026-10-01"), "{A}", 1, 1);
        u.add_adapter(d("2026-12-01"), "{A}", 1, 1);
        u.prune(d("2026-12-01"));
        let keys: Vec<_> = u.days.keys().cloned().collect();
        assert_eq!(keys, vec!["2026-10-01".to_string(), "2026-12-01".to_string()]);
    }

    #[test]
    fn json_roundtrip_and_atomic_save() {
        let dir = std::env::temp_dir().join(format!("netd-usage-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("usage.json");
        let mut u = UsageStore::default();
        u.add_app(d("2026-12-01"), r"c:\a.exe", Some("{X}"), 1, 2);
        u.save(&p).unwrap();
        let back = UsageStore::load(&p);
        assert_eq!(back.days, u.days);
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.contains("byAdapter"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
