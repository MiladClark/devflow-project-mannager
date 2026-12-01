//! Adapter one-shots shared by the CLI (`adapter`, `primary`) and the pipe
//! calls (`setAdapterEnabled`, `setAdapterMetric`, `setPrimaryAdapter`).
//!
//! Every interface metric we change is remembered with its original value in
//! `%ProgramData%\DevFlow\netd\state.json`, so `primary --auto` and `uninstall`
//! can put things back exactly.

use devflow_netsys::AdapterInfo;
use serde::{Deserialize, Serialize};

use crate::rules::guid_key;

/// Metric given to the preferred adapter (Windows' automatic metrics are ≥ 5,
/// typically 25–55 for Ethernet/Wi-Fi).
pub const PRIMARY_METRIC: u32 = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetdState {
    #[serde(default)]
    pub metrics: Vec<ChangedMetric>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChangedMetric {
    pub adapter_id: String,
    pub orig_auto: bool,
    pub orig_metric: Option<u32>,
}

impl NetdState {
    pub fn load() -> Self {
        std::fs::read(crate::paths::state_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::paths::write_atomic(&crate::paths::state_path(), &data)
    }

    fn find(&self, id: &str) -> Option<&ChangedMetric> {
        self.metrics.iter().find(|m| guid_key(&m.adapter_id) == guid_key(id))
    }

    /// Remember the original metric the first time we touch an adapter.
    pub fn remember(&mut self, id: &str, orig_auto: bool, orig_metric: Option<u32>) {
        if self.find(id).is_none() {
            self.metrics.push(ChangedMetric { adapter_id: guid_key(id), orig_auto, orig_metric });
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.metrics.retain(|m| guid_key(&m.adapter_id) != guid_key(id));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetricView {
    pub id: String,
    pub index: u32,
    pub metric: Option<u32>,
    pub auto: bool,
    pub up: bool,
}

impl From<&AdapterInfo> for MetricView {
    fn from(a: &AdapterInfo) -> Self {
        MetricView { id: a.id.clone(), index: a.index, metric: a.metric_v4, auto: a.auto_metric, up: a.oper_up }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetricChange {
    pub id: String,
    pub index: u32,
    /// `None` = automatic.
    pub metric: Option<u32>,
}

fn original(m: &ChangedMetric) -> Option<u32> {
    if m.orig_auto {
        None
    } else {
        m.orig_metric
    }
}

/// Plan "make `target` the preferred adapter": restore every other adapter we
/// changed earlier, then give the target a metric below everybody else's
/// (5, or lower if some adapter is manually set to ≤ 5).
pub fn plan_primary(adapters: &[MetricView], state: &NetdState, target: &str) -> Result<Vec<MetricChange>, String> {
    let tk = guid_key(target);
    let t = adapters.iter().find(|a| guid_key(&a.id) == tk).ok_or_else(|| format!("adapter {target} not found"))?;
    if t.index == 0 {
        return Err(format!("adapter {} has no IPv4 binding (disabled or disconnected)", t.id));
    }
    let min_other = adapters
        .iter()
        .filter(|a| guid_key(&a.id) != tk && a.index != 0 && a.up)
        .filter_map(|a| match state.find(&a.id) {
            Some(m) => original(m), // will be restored to this (None = automatic ≥ 5)
            None => a.metric,
        })
        .min();
    let metric = match min_other {
        Some(m) if m <= PRIMARY_METRIC => m.saturating_sub(1).max(1),
        _ => PRIMARY_METRIC,
    };
    let mut changes = Vec::new();
    for m in &state.metrics {
        if guid_key(&m.adapter_id) == tk {
            continue;
        }
        if let Some(a) = adapters.iter().find(|a| guid_key(&a.id) == guid_key(&m.adapter_id)) {
            if a.index != 0 {
                changes.push(MetricChange { id: a.id.clone(), index: a.index, metric: original(m) });
            }
        }
    }
    changes.push(MetricChange { id: t.id.clone(), index: t.index, metric: Some(metric) });
    Ok(changes)
}

fn find_adapter<'a>(list: &'a [AdapterInfo], id: &str) -> Result<&'a AdapterInfo, String> {
    let k = guid_key(id);
    list.iter().find(|a| guid_key(&a.id) == k).ok_or_else(|| format!("adapter {id} not found"))
}

/// (admin) Enable/disable an adapter by GUID.
pub fn set_enabled(id: &str, enabled: bool) -> Result<(), String> {
    let list = devflow_netsys::list_adapters()?;
    let a = find_adapter(&list, id)?;
    devflow_netsys::set_adapter_enabled(&a.alias, enabled)
}

/// (admin) Set one adapter's metric; `None` restores the original/automatic one.
pub fn set_metric(id: &str, metric: Option<u32>) -> Result<(), String> {
    let list = devflow_netsys::list_adapters()?;
    let a = find_adapter(&list, id)?;
    if a.index == 0 {
        return Err(format!("adapter {} has no IPv4 binding", a.alias));
    }
    let mut st = NetdState::load();
    match metric {
        Some(m) => {
            st.remember(&a.id, a.auto_metric, a.metric_v4);
            devflow_netsys::set_interface_metric(a.index, Some(m))?;
        }
        None => {
            let restore = st.find(&a.id).and_then(original);
            devflow_netsys::set_interface_metric(a.index, restore)?;
            st.forget(&a.id);
        }
    }
    st.save()
}

/// (admin) Make `id` Windows' preferred adapter, or (`None`) restore every
/// metric we changed.
pub fn set_primary(id: Option<&str>) -> Result<(), String> {
    let list = devflow_netsys::list_adapters()?;
    let mut st = NetdState::load();
    let Some(id) = id else { return restore_all_with(&list, &mut st) };
    let views: Vec<MetricView> = list.iter().map(MetricView::from).collect();
    for ch in plan_primary(&views, &st, id)? {
        let info = find_adapter(&list, &ch.id)?;
        match ch.metric {
            Some(m) => {
                st.remember(&info.id, info.auto_metric, info.metric_v4);
                devflow_netsys::set_interface_metric(ch.index, Some(m))?;
            }
            None => {
                devflow_netsys::set_interface_metric(ch.index, None)?;
                st.forget(&info.id);
            }
        }
        // Persist after every step so a failure half-way stays restorable.
        st.save()?;
        if let Some(m) = ch.metric {
            if guid_key(&ch.id) != guid_key(id) {
                log::info!("restored metric of {} to {m}", info.alias);
            }
        }
    }
    log::info!("{id} is now the preferred adapter");
    Ok(())
}

/// (admin) Restore every metric we changed (also used by `uninstall`).
pub fn restore_all() -> Result<(), String> {
    let list = devflow_netsys::list_adapters()?;
    let mut st = NetdState::load();
    restore_all_with(&list, &mut st)
}

fn restore_all_with(list: &[AdapterInfo], st: &mut NetdState) -> Result<(), String> {
    let mut errors = Vec::new();
    for m in st.metrics.clone() {
        match list.iter().find(|a| guid_key(&a.id) == guid_key(&m.adapter_id)) {
            Some(a) if a.index != 0 => match devflow_netsys::set_interface_metric(a.index, original(&m)) {
                Ok(()) => st.forget(&m.adapter_id),
                Err(e) => errors.push(format!("{}: {e}", a.alias)),
            },
            // Adapter gone or unbound: nothing to restore any more.
            _ => st.forget(&m.adapter_id),
        }
    }
    st.save()?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(id: &str, index: u32, metric: u32) -> MetricView {
        MetricView { id: id.into(), index, metric: Some(metric), auto: true, up: true }
    }

    #[test]
    fn primary_gets_lowest_metric() {
        let adapters = vec![v("{WIFI}", 7, 35), v("{ETH}", 12, 25), v("{CELL}", 20, 45)];
        let ch = plan_primary(&adapters, &NetdState::default(), "{wifi}").unwrap();
        assert_eq!(ch, vec![MetricChange { id: "{WIFI}".into(), index: 7, metric: Some(PRIMARY_METRIC) }]);
    }

    #[test]
    fn manual_low_metrics_are_undercut() {
        let adapters = vec![v("{WIFI}", 7, 35), v("{VPN}", 30, 3)];
        let ch = plan_primary(&adapters, &NetdState::default(), "{WIFI}").unwrap();
        assert_eq!(ch.last().unwrap().metric, Some(2));
        let adapters = vec![v("{WIFI}", 7, 35), v("{VPN}", 30, 1)];
        assert_eq!(plan_primary(&adapters, &NetdState::default(), "{WIFI}").unwrap().last().unwrap().metric, Some(1));
        // a down adapter does not count
        let mut down = v("{VPN}", 30, 1);
        down.up = false;
        assert_eq!(plan_primary(&[v("{WIFI}", 7, 35), down], &NetdState::default(), "{WIFI}").unwrap()[0].metric, Some(PRIMARY_METRIC));
    }

    #[test]
    fn switching_primary_restores_the_previous_one() {
        let mut st = NetdState::default();
        st.remember("{eth}", true, Some(25)); // we made ETH primary earlier (it is at 5 now)
        st.remember("{CELL}", false, Some(40)); // and changed CELL from a manual 40
        let adapters = vec![v("{WIFI}", 7, 35), v("{ETH}", 12, 5), v("{CELL}", 20, 4)];
        let ch = plan_primary(&adapters, &st, "{WIFI}").unwrap();
        assert_eq!(
            ch,
            vec![
                MetricChange { id: "{ETH}".into(), index: 12, metric: None },
                MetricChange { id: "{CELL}".into(), index: 20, metric: Some(40) },
                MetricChange { id: "{WIFI}".into(), index: 7, metric: Some(PRIMARY_METRIC) },
            ]
        );
        assert!(plan_primary(&adapters, &st, "{NOPE}").is_err());
        let mut unbound = adapters.clone();
        unbound[0].index = 0;
        assert!(plan_primary(&unbound, &st, "{WIFI}").is_err());
    }

    #[test]
    fn state_remember_forget() {
        let mut st = NetdState::default();
        st.remember("{a}", true, Some(25));
        st.remember("{A}", false, Some(1)); // first value wins
        assert_eq!(st.metrics, vec![ChangedMetric { adapter_id: "{A}".into(), orig_auto: true, orig_metric: Some(25) }]);
        st.forget("{a}");
        assert!(st.metrics.is_empty());
        let json = serde_json::to_string(&NetdState { metrics: vec![ChangedMetric { adapter_id: "{A}".into(), orig_auto: false, orig_metric: Some(9) }] }).unwrap();
        assert_eq!(json, r#"{"metrics":[{"adapterId":"{A}","origAuto":false,"origMetric":9}]}"#);
    }
}
