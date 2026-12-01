//! Network control — app side (unprivileged).
//!
//! * Source of truth for policies/rules/settings: [`config`] (app store key
//!   `"network"`), pushed to the service with `setConfig` on every change and
//!   on every (re)connect.
//! * [`client`]: named-pipe client for `devflow-netd` (JSON lines, reconnect).
//! * Without the service everything still works in monitor-only mode: adapters
//!   via `devflow-netsys`, apps from the TCP/UDP owner tables (`source:"local"`).
//! * Privileged one-shots without the service run `devflow-netd.exe` elevated
//!   (UAC) — see [`helper`].
//!
//! Events: `net:stats` (NetSnapshot, every 1 s while watched) and `net:status`
//! (NetEngineStatus, on change).

mod adapters;
mod apps;
mod client;
mod config;
mod helper;
mod speedtest;
mod state;
mod status;

use std::sync::atomic::Ordering;
use std::time::Duration;

use devflow_core::host::FileFilter;
use devflow_core::{handle, handle_blocking, json, Args, Value};
use devflow_netproto::{normalize_app_id, AppPolicy, Call, NetActionResult, NetRule, NetSnapshot, ServiceState, StatsSource};

use crate::state::state;

const SERVICE_CALL_TIMEOUT: Duration = Duration::from_secs(60);

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| format!("network task failed: {e}"))
}

/// `{ ok: true }` for a saved change, plus `needsService: true` while the
/// engine isn't reachable ("saved — applies once the network engine runs").
fn saved() -> NetActionResult {
    NetActionResult { ok: true, error: None, needs_service: if client::is_connected() { None } else { Some(true) } }
}

/// Map a service call result to a `NetActionResult` (the service may answer
/// with its own `{ ok:false, error }` object).
fn to_action(r: Result<Value, String>) -> NetActionResult {
    match r {
        Ok(v) => {
            if v.get("ok").and_then(|x| x.as_bool()) == Some(false) {
                serde_json::from_value(v).unwrap_or_else(|_| NetActionResult::err("The network engine reported a failure."))
            } else {
                NetActionResult::ok()
            }
        }
        Err(e) => NetActionResult::err(e),
    }
}

fn bad_arg(e: String) -> Result<Value, String> {
    Ok(serde_json::to_value(NetActionResult::err(e)).unwrap_or(Value::Null))
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// After install/uninstall/start: reconnect, wait (bounded) for the engine to
/// come up / go away, then publish the new status.
async fn after_service_change(expect_running: bool) {
    client::kick();
    for i in 0..40 {
        if client::is_connected() == expect_running {
            break;
        }
        if i % 4 == 0 {
            client::kick();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    status::refresh_and_emit().await;
}

// ------------------------------------------------------------------ stats ticker

fn build_snapshot() -> NetSnapshot {
    let infos = adapters::cached_adapters(Duration::from_secs(5));
    let rates = adapters::sample_now();
    let traffic = adapters::traffic(&infos, &rates);
    let (total_down, total_up) = adapters::totals(&infos, &rates);
    adapters::maybe_probe(&infos, false);
    let cfg = config::load();
    let svc = if client::is_connected() { state::fresh_service_snapshot(3_500) } else { None };
    let (apps, active_rules, source) = match svc {
        Some(s) => (apps::with_policies(s.apps, &cfg.policies), s.active_rules, StatsSource::Service),
        None => (apps::local_apps(&infos, &cfg.policies), vec![], StatsSource::Local),
    };
    NetSnapshot { ts: devflow_core::now_ms(), adapters: traffic, apps, total_down, total_up, active_rules, source }
}

async fn ticker() {
    let mut iv = tokio::time::interval(Duration::from_secs(1));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // status (SCM) is polled every 5th tick, starting with the first
    let mut until_status: u32 = 0;
    loop {
        iv.tick().await;
        if state::shutting_down() {
            break;
        }
        if !state::watched() {
            state().ticker_running.store(false, Ordering::SeqCst);
            // a watcher may have arrived between the check and the store
            if state::watched() && !state().ticker_running.swap(true, Ordering::SeqCst) {
                continue;
            }
            return;
        }
        if until_status == 0 {
            status::refresh_and_emit().await;
            until_status = 5;
        }
        until_status -= 1;
        if client::is_connected() && !client::is_subscribed() {
            client::sync_subscription().await;
        }
        match tokio::task::spawn_blocking(build_snapshot).await {
            Ok(snap) => devflow_core::emit!("net:stats", snap),
            Err(e) => log::warn!("net: snapshot failed: {e}"),
        }
    }
    state().ticker_running.store(false, Ordering::SeqCst);
}

fn ensure_ticker() {
    if !state().ticker_running.swap(true, Ordering::SeqCst) {
        tokio::spawn(ticker());
    }
}

// ------------------------------------------------------------------ handlers

/// Register IPC handlers / event subscriptions. Called once before the window opens.
pub fn register() {
    // ---- engine / service
    handle("net:status", |_a: Args| async move { Ok(status::refresh_and_emit().await) });

    handle("net:installService", |_a: Args| async move {
        let r = blocking(|| helper::run_helper(&["install"])).await?;
        after_service_change(r.ok).await;
        Ok(r)
    });

    handle("net:uninstallService", |_a: Args| async move {
        let r = blocking(|| helper::run_helper(&["uninstall"])).await?;
        after_service_change(!r.ok && client::is_connected()).await;
        Ok(r)
    });

    handle("net:startService", |_a: Args| async move {
        let st = blocking(helper::scm_state).await?;
        let r = match st {
            ServiceState::NotInstalled => NetActionResult::needs_service("The network engine is not installed."),
            ServiceState::Running if client::is_connected() => NetActionResult::ok(),
            _ => {
                blocking(|| match helper::scm_start() {
                    Ok(()) => NetActionResult::ok(),
                    Err(helper::StartError::AccessDenied) => helper::run_helper(&["start"]),
                    Err(helper::StartError::Other(e)) => NetActionResult::err(e),
                })
                .await?
            }
        };
        after_service_change(r.ok).await;
        Ok(r)
    });

    // ---- adapters
    handle("net:adapters", |_a: Args| async move { blocking(adapters::list).await });

    handle("net:setAdapterEnabled", |a: Args| async move {
        let id: String = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let enabled: bool = a.opt(1).unwrap_or(true);
        let info = blocking(move || devflow_netsys::find_adapter(&id)).await?;
        let Some(info) = info else { return to_json(NetActionResult::err("Adapter not found.")) };
        if info.admin_enabled == enabled {
            return to_json(NetActionResult::ok());
        }
        let r = if client::is_connected() {
            to_action(client::request(Call::SetAdapterEnabled { adapter_id: info.id.clone(), enabled }, SERVICE_CALL_TIMEOUT).await)
        } else {
            let gid = info.id.clone();
            blocking(move || helper::run_helper(&["adapter", "--id", &gid, if enabled { "--enable" } else { "--disable" }])).await?
        };
        adapters::invalidate();
        to_json(r)
    });

    handle("net:setPrimaryAdapter", |a: Args| async move {
        let id: Option<String> = a.opt_str(0).filter(|s| !s.trim().is_empty());
        let resolved = match id {
            Some(id) => {
                let info = blocking(move || devflow_netsys::find_adapter(&id)).await?;
                match info {
                    Some(i) if !i.admin_enabled => return to_json(NetActionResult::err(format!("{} is disabled.", i.alias))),
                    Some(i) => Some(i.id),
                    None => return to_json(NetActionResult::err("Adapter not found.")),
                }
            }
            None => None,
        };
        let r = if client::is_connected() {
            to_action(client::request(Call::SetPrimaryAdapter { adapter_id: resolved }, SERVICE_CALL_TIMEOUT).await)
        } else {
            blocking(move || match &resolved {
                Some(gid) => helper::run_helper(&["primary", "--id", gid]),
                None => helper::run_helper(&["primary", "--auto"]),
            })
            .await?
        };
        adapters::invalidate();
        to_json(r)
    });

    handle("net:testAdapter", |a: Args| async move {
        let id: String = a.str(0)?;
        Ok(speedtest::test_adapter(id).await)
    });

    // ---- apps
    handle("net:apps", |_a: Args| async move {
        let cfg = blocking(config::load).await?;
        if client::is_connected() {
            let snap = match state::fresh_service_snapshot(1_500) {
                Some(s) => Some(s),
                None => client::fetch_snapshot().await,
            };
            if let Some(s) = snap {
                return to_json(blocking(move || apps::with_policies(s.apps, &cfg.policies)).await?);
            }
        }
        to_json(
            blocking(move || {
                let infos = adapters::cached_adapters(Duration::from_secs(5));
                apps::local_apps(&infos, &cfg.policies)
            })
            .await?,
        )
    });

    handle_blocking("net:appIcon", |a: Args| Ok(apps::icon_data_url(&a.opt_str(0).unwrap_or_default())));

    handle_blocking("net:pickApp", |_a: Args| {
        let Some(host) = devflow_core::host::try_host() else { return Ok(Value::Null) };
        match host.pick_file("Choose an app", &[FileFilter::new("Programs", &["exe"])], None) {
            Some(p) => {
                let path = p.to_string_lossy().into_owned();
                Ok(json!({
                    "path": path,
                    "appId": normalize_app_id(&path),
                    "name": devflow_netsys::app_display_name(&path),
                }))
            }
            None => Ok(Value::Null),
        }
    });

    handle("net:resetConnections", |a: Args| async move {
        let app_id: String = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let app_id = normalize_app_id(&app_id);
        let r = if client::is_connected() {
            to_action(client::request(Call::ResetConnections { app_id }, Duration::from_secs(15)).await)
        } else if devflow_netsys::is_elevated() {
            blocking(move || {
                let pids = apps::pids_of(&app_id);
                devflow_netsys::reset_tcp_connections(&pids);
                NetActionResult::ok()
            })
            .await?
        } else {
            NetActionResult::needs_service("Install the network engine to reset an app's connections.")
        };
        to_json(r)
    });

    // ---- policies
    handle_blocking("net:policies", |_a: Args| Ok(config::load().policies));

    handle("net:setPolicy", |a: Args| async move {
        let mut p: AppPolicy = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let res = blocking(move || {
            if p.name.as_deref().is_none_or(|n| n.trim().is_empty()) && !p.path.trim().is_empty() && p.path != "system" {
                p.name = Some(devflow_netsys::app_display_name(p.path.trim()));
            }
            config::try_mutate(|c| config::upsert_policy(c, p, devflow_core::now_ms()))
        })
        .await?;
        match res {
            Ok((_, cfg)) => {
                client::push_config(cfg).await;
                to_json(saved())
            }
            Err(e) => to_json(NetActionResult::err(e)),
        }
    });

    handle("net:clearPolicy", |a: Args| async move {
        let app_id: String = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let (_, cfg) = blocking(move || config::mutate(|c| config::remove_policy(c, &app_id))).await?;
        client::push_config(cfg).await;
        to_json(saved())
    });

    // ---- rules
    handle("net:rules", |_a: Args| async move {
        let cfg = blocking(config::load).await?;
        let snap = if client::is_connected() {
            match state::fresh_service_snapshot(3_000) {
                Some(s) => Some(s),
                None => client::fetch_snapshot().await,
            }
        } else {
            None
        };
        let last = state().rule_last_triggered.lock().clone();
        to_json(config::rules_with_runtime(&cfg, snap.as_ref(), &last))
    });

    handle("net:saveRule", |a: Args| async move {
        let rule: NetRule = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let (rule, cfg) =
            blocking(move || config::mutate(|c| config::save_rule(c, rule, devflow_core::now_ms(), devflow_core::new_id))).await?;
        client::push_config(cfg).await;
        let mut v = to_json(saved())?;
        v["rule"] = to_json(rule)?;
        Ok(v)
    });

    handle("net:deleteRule", |a: Args| async move {
        let id: String = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let (_, cfg) = blocking(move || config::mutate(|c| config::delete_rule(c, &id))).await?;
        client::push_config(cfg).await;
        to_json(saved())
    });

    handle("net:reorderRules", |a: Args| async move {
        let ids: Vec<String> = match a.get(0) {
            Ok(v) => v,
            Err(e) => return bad_arg(e),
        };
        let (_, cfg) = blocking(move || config::mutate(|c| config::reorder_rules(c, &ids))).await?;
        client::push_config(cfg).await;
        to_json(saved())
    });

    // ---- settings
    handle_blocking("net:settings", |_a: Args| Ok(config::load().settings));

    handle("net:updateSettings", |a: Args| async move {
        let patch = a.raw(0).clone();
        let (settings, cfg) = blocking(move || {
            config::mutate(|c| {
                c.settings = config::patch_settings(&c.settings, &patch);
                c.settings.clone()
            })
        })
        .await?;
        client::push_config(cfg).await;
        to_json(settings)
    });

    // ---- live stream
    handle("net:watch", |a: Args| async move {
        let on = a.opt::<bool>(0).unwrap_or(false);
        let st = state();
        if on {
            st.watchers.fetch_add(1, Ordering::SeqCst);
            ensure_ticker();
            client::kick();
        } else {
            let mut cur = st.watchers.load(Ordering::SeqCst);
            while cur > 0 {
                match st.watchers.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(v) => cur = v,
                }
            }
        }
        client::sync_subscription().await;
        Ok(Value::Null)
    });
}

/// Start background work (pollers, servers). Called once after the window exists.
pub async fn start() {
    client::spawn();
}

/// Stop background work / child processes. Called once on quit.
pub async fn shutdown() {
    state().shutdown.store(true, Ordering::SeqCst);
    let _ = tokio::time::timeout(Duration::from_secs(1), client::shutdown()).await;
}
