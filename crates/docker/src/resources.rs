//! Overview (status + counts + `system df`), volumes, networks, prune.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bollard::models::{ContainerSummary as ApiSummary, SystemDataUsageResponse};
use bollard::query_parameters::{
    DataUsageOptions, ListContainersOptions, ListImagesOptions, ListNetworksOptions, ListVolumesOptions,
    PruneBuildOptions, PruneContainersOptions, PruneImagesOptions, PruneVolumesOptions, RemoveVolumeOptions,
};
use parking_lot::Mutex;

use crate::client::{docker, docker_for, status, timed, T_ACTION, T_QUICK, T_SLOW};
use crate::context::{self, Target};
use crate::convert::{parse_ts_ms, strip_slash};
use crate::types::{ActionResult, DockerDiskUsage, DockerOverview, NetworkInfo, VolumeInfo};
use crate::validate;

/// `system df` walks the whole data root (seconds with a big build cache), so
/// it is cached: fresh for 20 s; after that — or after an engine event marked
/// it stale — the cached value is served at once while a background refresh
/// runs, which emits `docker:changed` when the numbers moved. Our own
/// disk-changing actions (prune, remove image / volume / container, pull)
/// drop it so their result is exact.
const DF_FRESH: Duration = Duration::from_secs(20);
const T_DF: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq)]
struct DfEntry {
    /// the engine it was measured on
    target: Target,
    at: Instant,
    stale: bool,
    disk: Option<DockerDiskUsage>,
    volume_sizes: HashMap<String, u64>,
}

static DF_CACHE: Mutex<Option<DfEntry>> = Mutex::new(None);
static DF_REFRESHING: AtomicBool = AtomicBool::new(false);

/// Forget the cached `system df` (the next caller waits for a fresh one).
pub fn invalidate_df() {
    *DF_CACHE.lock() = None;
}

/// Engine event: serve the cached value once more, refresh in the background.
pub fn mark_df_stale() {
    if let Some(e) = DF_CACHE.lock().as_mut() {
        e.stale = true;
    }
}

async fn fetch_df(target: Target) -> Option<DfEntry> {
    let d = docker_for(&target).await.ok()?;
    // verbose: the per-volume sizes come with the same walk
    let df = timed(T_DF, d.df(Some(DataUsageOptions { _type: None, verbose: true }))).await.ok()?;
    let e = DfEntry {
        target,
        at: Instant::now(),
        stale: false,
        disk: disk_usage_from(&df),
        volume_sizes: volume_sizes(&df),
    };
    // a context switch during the walk: don't cache the old engine's numbers
    if e.target == context::current() {
        *DF_CACHE.lock() = Some(e.clone());
    }
    Some(e)
}

fn refresh_in_background(old: DfEntry) {
    if DF_REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let new = fetch_df(old.target.clone()).await;
        DF_REFRESHING.store(false, Ordering::SeqCst);
        if let Some(n) = new {
            if n.disk != old.disk || n.volume_sizes != old.volume_sizes {
                devflow_core::emit!("docker:changed");
            }
        }
    });
}

async fn df_entry() -> Option<DfEntry> {
    let target = context::current();
    let cached = DF_CACHE.lock().clone().filter(|e| e.target == target);
    match cached {
        Some(e) if !e.stale && e.at.elapsed() < DF_FRESH => Some(e),
        Some(e) => {
            refresh_in_background(e.clone());
            Some(e)
        }
        None => fetch_df(target).await,
    }
}

fn u(v: Option<i64>) -> u64 {
    v.and_then(|x| u64::try_from(x).ok()).unwrap_or(0)
}

/// `GET /system/df` (API ≥ 1.52 summary shape) → `DockerDiskUsage`; `None`
/// when the engine returned none of the usage sections (older engines).
pub fn disk_usage_from(df: &SystemDataUsageResponse) -> Option<DockerDiskUsage> {
    let (i, c, v, b) = (&df.image_usage, &df.container_usage, &df.volume_usage, &df.build_cache_usage);
    if i.is_none() && c.is_none() && v.is_none() && b.is_none() {
        return None;
    }
    let size = |t: Option<i64>| u(t);
    let images_bytes = size(i.as_ref().and_then(|x| x.total_size));
    let containers_bytes = size(c.as_ref().and_then(|x| x.total_size));
    let volumes_bytes = size(v.as_ref().and_then(|x| x.total_size));
    let build_cache_bytes = size(b.as_ref().and_then(|x| x.total_size));
    let reclaimable_bytes = [
        i.as_ref().and_then(|x| x.reclaimable),
        c.as_ref().and_then(|x| x.reclaimable),
        v.as_ref().and_then(|x| x.reclaimable),
        b.as_ref().and_then(|x| x.reclaimable),
    ]
    .into_iter()
    .map(u)
    .sum();
    Some(DockerDiskUsage { images_bytes, containers_bytes, volumes_bytes, build_cache_bytes, reclaimable_bytes })
}

pub async fn overview() -> DockerOverview {
    let st = status().await;
    let mut ov =
        DockerOverview { status: st, containers: 0, running: 0, images: 0, volumes: 0, networks: 0, disk: None };
    if !ov.status.running {
        return ov;
    }
    let Ok(d) = docker().await else { return ov };
    let copts = ListContainersOptions { all: true, ..Default::default() };
    let (containers, images, volumes, networks, disk) = tokio::join!(
        timed(T_QUICK, d.list_containers(Some(copts))),
        timed(T_QUICK, d.list_images(Some(ListImagesOptions::default()))),
        timed(T_QUICK, d.list_volumes(None::<ListVolumesOptions>)),
        timed(T_QUICK, d.list_networks(None::<ListNetworksOptions>)),
        df_entry(),
    );
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    if let Ok(c) = containers {
        ov.containers = count(c.len());
        ov.running = count(c.iter().filter(|c| crate::convert::summary_state(c.state) == "running").count());
    }
    ov.images = images.map(|i| count(i.len())).unwrap_or(0);
    ov.volumes = volumes.map(|v| count(v.volumes.map(|v| v.len()).unwrap_or(0))).unwrap_or(0);
    ov.networks = networks.map(|n| count(n.len())).unwrap_or(0);
    ov.disk = disk.and_then(|e| e.disk);
    ov
}

fn container_name(c: &ApiSummary) -> String {
    c.names.as_deref().and_then(|n| n.first()).map(|n| strip_slash(n)).unwrap_or_default()
}

/// Volume name → names of the containers mounting it.
pub fn volume_users(containers: &[ApiSummary]) -> HashMap<String, BTreeSet<String>> {
    let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
    for c in containers {
        for m in c.mounts.as_deref().unwrap_or_default() {
            if m.typ.as_deref() == Some("volume") {
                if let Some(n) = m.name.as_ref().filter(|n| !n.is_empty()) {
                    out.entry(n.clone()).or_default().insert(container_name(c));
                }
            }
        }
    }
    out
}

/// Volume sizes from a verbose `system df` (`VolumeUsage.Items[].UsageData.Size`;
/// `-1` = not computed).
pub fn volume_sizes(df: &SystemDataUsageResponse) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    let items = df.volume_usage.as_ref().and_then(|v| v.items.as_ref());
    for it in items.into_iter().flatten() {
        let name = it.get("Name").and_then(|n| n.as_str());
        let size = it.get("UsageData").and_then(|u| u.get("Size")).and_then(|s| s.as_i64());
        if let (Some(n), Some(s)) = (name, size) {
            if s >= 0 {
                out.insert(n.to_string(), s as u64);
            }
        }
    }
    out
}

pub async fn volumes() -> Result<Vec<VolumeInfo>, String> {
    let d = docker().await?;
    let copts = ListContainersOptions { all: true, ..Default::default() };
    let (vols, containers, df) = tokio::join!(
        timed(T_QUICK, d.list_volumes(None::<ListVolumesOptions>)),
        timed(T_QUICK, d.list_containers(Some(copts))),
        df_entry(),
    );
    let vols = vols?.volumes.unwrap_or_default();
    let users = volume_users(&containers.unwrap_or_default());
    let sizes = df.map(|e| e.volume_sizes).unwrap_or_default();
    let mut out: Vec<VolumeInfo> = vols
        .into_iter()
        .map(|v| VolumeInfo {
            used_by: users.get(&v.name).map(|s| s.iter().cloned().collect()).unwrap_or_default(),
            size_bytes: sizes
                .get(&v.name)
                .copied()
                .or_else(|| v.usage_data.as_ref().and_then(|u| u64::try_from(u.size).ok())),
            created_at: v.created_at.as_deref().and_then(parse_ts_ms),
            driver: v.driver,
            mountpoint: v.mountpoint,
            name: v.name,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub async fn remove_volume(target: &Target, name: &str) -> ActionResult {
    let name = match validate::volume_name(name) {
        Ok(n) => n,
        Err(e) => return ActionResult::fail(e),
    };
    let d = match docker_for(target).await {
        Ok(d) => d,
        Err(e) => return ActionResult::fail(e),
    };
    let r = timed(T_ACTION, d.remove_volume(&name, Some(RemoveVolumeOptions { force: false }))).await;
    if r.is_ok() {
        invalidate_df();
    }
    ActionResult::from_result(r)
}

pub async fn networks() -> Result<Vec<NetworkInfo>, String> {
    let d = docker().await?;
    let copts = ListContainersOptions { all: true, ..Default::default() };
    let (nets, containers) = tokio::join!(
        timed(T_QUICK, d.list_networks(None::<ListNetworksOptions>)),
        timed(T_QUICK, d.list_containers(Some(copts))),
    );
    let nets = nets?;
    let mut members: HashMap<String, BTreeSet<String>> = HashMap::new();
    for c in containers.unwrap_or_default() {
        let name = container_name(&c);
        for net in c.network_settings.and_then(|n| n.networks).map(|n| n.into_keys().collect::<Vec<_>>()).unwrap_or_default() {
            members.entry(net).or_default().insert(name.clone());
        }
    }
    let mut out: Vec<NetworkInfo> = nets
        .into_iter()
        .map(|n| {
            let name = n.name.unwrap_or_default();
            let cfg = n.ipam.and_then(|i| i.config).and_then(|c| c.into_iter().find(|c| c.subnet.is_some()));
            NetworkInfo {
                id: n.id.unwrap_or_default(),
                containers: members.get(&name).map(|s| s.iter().cloned().collect()).unwrap_or_default(),
                driver: n.driver.unwrap_or_default(),
                scope: n.scope.unwrap_or_default(),
                subnet: cfg.as_ref().and_then(|c| c.subnet.clone()).filter(|s| !s.is_empty()),
                gateway: cfg.and_then(|c| c.gateway).filter(|s| !s.is_empty()),
                name,
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn reclaimed(v: Option<i64>) -> ActionResult {
    invalidate_df();
    ActionResult { ok: true, error: None, reclaimed_bytes: Some(u(v)) }
}

/// `docker:prune(what)` — conservative: stopped containers, dangling images,
/// unused *anonymous* volumes, unused build cache.
pub async fn prune(target: &Target, what: &str) -> ActionResult {
    let d = match docker_for(target).await {
        Ok(d) => d,
        Err(e) => return ActionResult::fail(e),
    };
    let filters = |k: &str, v: &str| Some(HashMap::from([(k.to_string(), vec![v.to_string()])]));
    let res = match what {
        "containers" => {
            timed(T_SLOW, d.prune_containers(None::<PruneContainersOptions>)).await.map(|r| r.space_reclaimed)
        }
        "images" => {
            let opts = PruneImagesOptions { filters: filters("dangling", "true") };
            timed(T_SLOW, d.prune_images(Some(opts))).await.map(|r| r.space_reclaimed)
        }
        "volumes" => {
            // API ≥ 1.42 prunes only anonymous volumes; say so explicitly. Older
            // engines reject the filter, so named volumes are never at risk.
            let opts = PruneVolumesOptions { filters: filters("all", "false") };
            timed(T_SLOW, d.prune_volumes(Some(opts))).await.map(|r| r.space_reclaimed)
        }
        "build-cache" => {
            let opts = PruneBuildOptions { all: Some(false), ..Default::default() };
            timed(T_SLOW, d.prune_build(Some(opts))).await.map(|r| r.space_reclaimed)
        }
        other => return ActionResult::fail(format!("Unknown prune target: {other}")),
    };
    match res {
        Ok(v) => reclaimed(v),
        Err(e) => ActionResult::fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn df_summary_and_volume_sizes() {
        let df: SystemDataUsageResponse = serde_json::from_value(json!({
            "ImageUsage": { "ActiveCount": 5, "TotalCount": 17, "Reclaimable": 5_438_000_000i64, "TotalSize": 11_900_000_000i64 },
            "ContainerUsage": { "ActiveCount": 3, "TotalCount": 8, "Reclaimable": 733_200, "TotalSize": 794_600 },
            "VolumeUsage": {
                "ActiveCount": 7, "TotalCount": 12, "Reclaimable": 164_500_000, "TotalSize": 865_300_000,
                "Items": [
                    { "Name": "hosh_hosh-postgres", "Driver": "local", "Mountpoint": "/var/lib/docker/volumes/hosh_hosh-postgres/_data",
                      "UsageData": { "Size": 52_000_000, "RefCount": 1 } },
                    { "Name": "uncounted", "UsageData": { "Size": -1, "RefCount": 0 } }
                ]
            },
            "BuildCacheUsage": { "ActiveCount": 0, "TotalCount": 111, "Reclaimable": 17_360_000_000i64, "TotalSize": 27_130_000_000i64 }
        }))
        .unwrap();
        let du = disk_usage_from(&df).unwrap();
        assert_eq!(du.images_bytes, 11_900_000_000);
        assert_eq!(du.containers_bytes, 794_600);
        assert_eq!(du.volumes_bytes, 865_300_000);
        assert_eq!(du.build_cache_bytes, 27_130_000_000);
        assert_eq!(du.reclaimable_bytes, 5_438_000_000 + 733_200 + 164_500_000 + 17_360_000_000);
        let sizes = volume_sizes(&df);
        assert_eq!(sizes.get("hosh_hosh-postgres"), Some(&52_000_000));
        assert!(!sizes.contains_key("uncounted"));
        // pre-1.52 engines answer with the legacy layout → no summary
        let legacy: SystemDataUsageResponse =
            serde_json::from_value(json!({ "LayersSize": 1, "Images": [], "Containers": [], "Volumes": [] })).unwrap();
        assert_eq!(disk_usage_from(&legacy), None);
    }

    #[test]
    fn volume_usage_by_containers() {
        let containers: Vec<ApiSummary> = serde_json::from_value(json!([
            { "Names": ["/hosh-postgres-1"], "Mounts": [{ "Type": "volume", "Name": "hosh_hosh-postgres", "Destination": "/var/lib/postgresql/data" }] },
            { "Names": ["/backup"], "Mounts": [
                { "Type": "volume", "Name": "hosh_hosh-postgres", "Destination": "/src" },
                { "Type": "bind", "Source": "D:\\backups", "Destination": "/dst" }
            ] },
            { "Names": ["/plain"] }
        ]))
        .unwrap();
        let users = volume_users(&containers);
        assert_eq!(users.len(), 1);
        assert_eq!(users["hosh_hosh-postgres"].iter().collect::<Vec<_>>(), vec!["backup", "hosh-postgres-1"]);
    }
}
