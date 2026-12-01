//! Images: list (+ containers using each), remove, pull with aggregated
//! progress (`docker:pullProgress`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use bollard::models::CreateImageInfo;
use bollard::query_parameters::{CreateImageOptions, ListContainersOptions, ListImagesOptions, RemoveImageOptions};
use devflow_core::emit;
use futures::StreamExt;
use parking_lot::Mutex;

use crate::client::{docker, docker_for, friendly, timed, T_ACTION, T_QUICK};
use crate::context::Target;
use crate::convert::secs_to_ms;
use crate::types::{ActionResult, ImageInfo, PullProgress};
use crate::validate;

/// No pull message for this long → give up (the engine aborts the pull when
/// the request is dropped).
const PULL_STALL: Duration = Duration::from_secs(120);
const PULL_MAX: Duration = Duration::from_secs(60 * 60);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

fn is_dangling_tags(tags: &[String]) -> bool {
    tags.iter().all(|t| t == "<none>:<none>" || t.ends_with(":<none>") || t.starts_with("<none>"))
}

pub async fn list() -> Result<Vec<ImageInfo>, String> {
    let d = docker().await?;
    let copts = ListContainersOptions { all: true, ..Default::default() };
    let (images, containers) = tokio::join!(
        timed(T_QUICK, d.list_images(Some(ListImagesOptions::default()))),
        timed(T_QUICK, d.list_containers(Some(copts))),
    );
    let images = images?;
    let mut using: HashMap<String, u32> = HashMap::new();
    for c in containers.unwrap_or_default() {
        if let Some(img) = c.image_id {
            *using.entry(img).or_default() += 1;
        }
    }
    let mut out: Vec<ImageInfo> = images
        .into_iter()
        .map(|i| {
            let tags: Vec<String> = i.repo_tags.iter().filter(|t| !is_dangling_tags(std::slice::from_ref(t))).cloned().collect();
            ImageInfo {
                containers: using.get(&i.id).copied().unwrap_or(0),
                dangling: is_dangling_tags(&i.repo_tags),
                repo_tags: tags,
                size_bytes: u64::try_from(i.size).unwrap_or(0),
                created_at: secs_to_ms(i.created),
                id: i.id,
            }
        })
        .collect();
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub async fn remove(engine: &Target, id: &str, force: bool) -> ActionResult {
    let target = match validate::image_target(id) {
        Ok(t) => t,
        Err(e) => return ActionResult::fail(e),
    };
    let d = match docker_for(engine).await {
        Ok(d) => d,
        Err(e) => return ActionResult::fail(e),
    };
    let opts = RemoveImageOptions { force, noprune: false, platforms: None };
    ActionResult::from_result(timed(T_ACTION, d.remove_image(&target, Some(opts), None)).await.map(|_| ()))
}

// ---------------------------------------------------------------------------
// pull progress (unit-tested)

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Layer {
    /// 0..1 of the download phase
    download: f64,
    /// 0..1 of the extract phase
    extract: f64,
    done: bool,
}

impl Layer {
    /// Download counts 80 %, extraction 20 % of a layer.
    fn fraction(&self) -> f64 {
        if self.done {
            1.0
        } else {
            0.8 * self.download.clamp(0.0, 1.0) + 0.2 * self.extract.clamp(0.0, 1.0)
        }
    }
}

/// Aggregates the engine's per-layer JSON messages into one percentage.
#[derive(Debug, Default)]
pub struct PullTracker {
    layers: HashMap<String, Layer>,
    order: Vec<String>,
    last_status: String,
    pub error: Option<String>,
}

fn ratio(info: &CreateImageInfo) -> Option<f64> {
    let p = info.progress_detail.as_ref()?;
    let (cur, total) = (p.current?, p.total?);
    (total > 0).then(|| cur as f64 / total as f64)
}

impl PullTracker {
    pub fn update(&mut self, info: &CreateImageInfo) {
        if let Some(e) = info.error_detail.as_ref().and_then(|e| e.message.clone()).filter(|m| !m.is_empty()) {
            self.error = Some(e);
            return;
        }
        let status = info.status.clone().unwrap_or_default();
        let id = info.id.clone().unwrap_or_default();
        // layer ids are short hex digests; other ids are the tag ("7-alpine: Pulling from …")
        let is_layer = id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_layer {
            if !status.is_empty() {
                self.last_status = match (id.is_empty(), status.starts_with("Pulling from")) {
                    (false, true) | (true, _) => status,
                    (false, false) => format!("{id}: {status}"),
                };
            }
            return;
        }
        if !self.layers.contains_key(&id) {
            self.order.push(id.clone());
        }
        let l = self.layers.entry(id).or_default();
        match status.as_str() {
            "Downloading" => l.download = ratio(info).unwrap_or(l.download),
            "Verifying Checksum" | "Download complete" => l.download = 1.0,
            "Extracting" => {
                l.download = 1.0;
                l.extract = ratio(info).unwrap_or(l.extract);
            }
            "Pull complete" | "Already exists" => l.done = true,
            _ => {} // "Pulling fs layer", "Waiting", "Retrying in …"
        }
    }

    pub fn percent(&self) -> Option<f64> {
        if self.layers.is_empty() {
            return None;
        }
        let sum: f64 = self.layers.values().map(Layer::fraction).sum();
        Some((sum / self.layers.len() as f64 * 1000.0).round() / 10.0)
    }

    pub fn status(&self) -> String {
        let total = self.layers.len();
        let done = self.layers.values().filter(|l| l.done).count();
        if total > 0 && done < total {
            let downloading = self.layers.values().any(|l| !l.done && l.download < 1.0);
            let verb = if downloading { "Downloading" } else { "Extracting" };
            format!("{verb} · {done}/{total} layers")
        } else if !self.last_status.is_empty() {
            self.last_status.trim_start_matches("Status: ").to_string()
        } else {
            "Pulling…".to_string()
        }
    }
}

static PULLING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

struct PullGuard(String);
impl Drop for PullGuard {
    fn drop(&mut self) {
        PULLING.lock().remove(&self.0);
    }
}

fn progress(image: &str, percent: Option<f64>, status: String, done: bool, error: Option<String>) {
    emit!("docker:pullProgress", PullProgress { image: image.to_string(), percent, status, done, error });
}

/// `docker:pull(image)` — resolves when the pull finished (or failed);
/// progress is streamed as `docker:pullProgress`.
pub async fn pull(engine: &Target, image: &str) -> ActionResult {
    let r = match validate::image_ref(image) {
        Ok(r) => r,
        Err(e) => return ActionResult::fail(e),
    };
    let display = image.trim().to_string();
    let key = format!("{}|{}", engine.host_id().unwrap_or(""), r.display());
    if !PULLING.lock().insert(key.clone()) {
        return ActionResult::fail(format!("{display} is already being pulled"));
    }
    let _guard = PullGuard(key);
    let d = match docker_for(engine).await {
        Ok(d) => d,
        Err(e) => return ActionResult::fail(e),
    };
    // fail fast (and with the friendly text) when the engine is down
    if let Err(e) = timed(T_QUICK, d.ping()).await {
        progress(&display, None, e.clone(), true, Some(e.clone()));
        return ActionResult::fail(e);
    }
    progress(&display, None, "Starting pull…".into(), false, None);
    let opts = CreateImageOptions { from_image: Some(r.name.clone()), tag: Some(r.pull_tag()), ..Default::default() };
    let mut stream = d.create_image(Some(opts), None, None);
    let mut tracker = PullTracker::default();
    let started = Instant::now();
    let mut last_emit = Instant::now() - PROGRESS_EVERY;
    let outcome: Result<(), String> = loop {
        if started.elapsed() > PULL_MAX {
            break Err("Pull timed out".to_string());
        }
        if crate::shutting_down() {
            break Err("DevFlow is quitting".to_string());
        }
        match tokio::time::timeout(PULL_STALL, stream.next()).await {
            Err(_) => break Err("Pull stalled (no progress for 2 minutes)".to_string()),
            Ok(None) => break Ok(()),
            Ok(Some(Err(e))) => break Err(friendly(&e)),
            Ok(Some(Ok(info))) => {
                tracker.update(&info);
                if let Some(e) = tracker.error.clone() {
                    break Err(e);
                }
                if last_emit.elapsed() >= PROGRESS_EVERY {
                    last_emit = Instant::now();
                    progress(&display, tracker.percent(), tracker.status(), false, None);
                }
            }
        }
    };
    drop(stream);
    match outcome {
        Ok(()) => {
            progress(&display, Some(100.0), tracker.status(), true, None);
            ActionResult::success()
        }
        Err(e) => {
            progress(&display, tracker.percent(), "Pull failed".into(), true, Some(e.clone()));
            ActionResult::fail(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(v: serde_json::Value) -> CreateImageInfo {
        serde_json::from_value(v).unwrap()
    }

    /// The message sequence of a real `docker pull redis:7-alpine` (two layers shown).
    #[test]
    fn pull_progress_aggregation() {
        let mut t = PullTracker::default();
        assert_eq!(t.percent(), None);
        t.update(&msg(json!({ "status": "Pulling from library/redis", "id": "7-alpine" })));
        assert_eq!(t.status(), "Pulling from library/redis");
        t.update(&msg(json!({ "status": "Pulling fs layer", "progressDetail": {}, "id": "f18232174bc9" })));
        t.update(&msg(json!({ "status": "Already exists", "progressDetail": {}, "id": "a1b2c3d4e5f6" })));
        assert_eq!(t.percent(), Some(50.0));
        assert_eq!(t.status(), "Downloading · 1/2 layers");
        t.update(&msg(json!({
            "status": "Downloading", "progressDetail": { "current": 1_814_000, "total": 3_628_000 },
            "progress": "[====>   ]", "id": "f18232174bc9"
        })));
        assert_eq!(t.percent(), Some(70.0)); // (0.8·0.5 + 1) / 2
        t.update(&msg(json!({ "status": "Download complete", "progressDetail": {}, "id": "f18232174bc9" })));
        assert_eq!(t.percent(), Some(90.0));
        assert_eq!(t.status(), "Extracting · 1/2 layers");
        t.update(&msg(json!({
            "status": "Extracting", "progressDetail": { "current": 1_814_000, "total": 3_628_000 }, "id": "f18232174bc9"
        })));
        assert_eq!(t.percent(), Some(95.0));
        t.update(&msg(json!({ "status": "Pull complete", "progressDetail": {}, "id": "f18232174bc9" })));
        t.update(&msg(json!({ "status": "Digest: sha256:aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb791341686928560263b3" })));
        t.update(&msg(json!({ "status": "Status: Downloaded newer image for redis:7-alpine" })));
        assert_eq!(t.percent(), Some(100.0));
        assert_eq!(t.status(), "Downloaded newer image for redis:7-alpine");
        assert!(t.error.is_none());

        let mut up = PullTracker::default();
        up.update(&msg(json!({ "status": "Pulling from library/alpine", "id": "3.20" })));
        up.update(&msg(json!({ "status": "Status: Image is up to date for alpine:3.20" })));
        assert_eq!(up.status(), "Image is up to date for alpine:3.20");
        assert_eq!(up.percent(), None);

        let mut err = PullTracker::default();
        err.update(&msg(json!({ "errorDetail": { "message": "manifest for redis:nope not found" }, "error": "x" })));
        assert_eq!(err.error.as_deref(), Some("manifest for redis:nope not found"));
    }

    #[test]
    fn dangling_tags() {
        assert!(is_dangling_tags(&[]));
        assert!(is_dangling_tags(&["<none>:<none>".to_string()]));
        assert!(!is_dangling_tags(&["redis:7-alpine".to_string()]));
    }
}
