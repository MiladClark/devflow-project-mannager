//! Real-machine smoke test of the unprivileged helpers:
//! `cargo run -p devflow-netsys --example smoke`

use std::collections::HashMap;
use std::time::{Duration, Instant};

fn main() {
    let t = Instant::now();
    let adapters = devflow_netsys::list_adapters().expect("list_adapters");
    println!("list_adapters: {} adapters in {:?}", adapters.len(), t.elapsed());
    let wifi = devflow_netsys::wifi_info();
    for a in &adapters {
        println!(
            "  {} idx={} {:?} up={} enabled={} default={} metric={:?} auto={} speed={:?} mac={:?}\n     alias={:?} desc={:?}\n     v4={:?} gw4={:?} v6#={} dns={:?} rx={} tx={} wifi={:?}",
            a.id,
            a.index,
            a.kind(),
            a.oper_up,
            a.admin_enabled,
            a.is_default_route,
            a.metric_v4,
            a.auto_metric,
            a.link_speed_bps,
            a.mac,
            a.alias,
            a.description,
            a.ipv4,
            a.gateways_v4,
            a.ipv6.len(),
            a.dns,
            a.rx_bytes,
            a.tx_bytes,
            wifi.get(&a.id)
        );
    }
    println!("wifi_info: {:?}", wifi);

    let c1 = devflow_netsys::interface_counters();
    std::thread::sleep(Duration::from_secs(1));
    let c2 = devflow_netsys::interface_counters();
    println!("interface_counters: {} interfaces", c2.len());
    for a in adapters.iter().filter(|a| a.oper_up) {
        if let (Some(p), Some(c)) = (c1.get(&a.index), c2.get(&a.index)) {
            println!("  {:<28} rx {:>8} B/s  tx {:>8} B/s", a.alias, c.0.saturating_sub(p.0), c.1.saturating_sub(p.1));
        }
    }

    let t = Instant::now();
    let tcp = devflow_netsys::tcp_table();
    let udp = devflow_netsys::udp_table();
    let est = tcp.iter().filter(|s| s.state == Some(5)).count();
    let v6 = tcp.iter().filter(|s| s.local.is_ipv6()).count();
    println!(
        "tcp_table: {} sockets ({} established, {} v6), udp_table: {} endpoints, in {:?}",
        tcp.len(),
        est,
        v6,
        udp.len(),
        t.elapsed()
    );
    for s in tcp.iter().filter(|s| s.state == Some(5)).take(3) {
        println!("  {:?} {} -> {:?} pid {}", s.proto, s.local, s.remote, s.pid);
    }

    let t = Instant::now();
    let paths = devflow_netsys::process_paths();
    let names = devflow_netsys::process_exe_names();
    println!("process_paths: {} readable of {} processes in {:?}", paths.len(), names.len(), t.elapsed());
    let mut by_app: HashMap<String, u32> = HashMap::new();
    for s in tcp.iter().filter(|s| s.state == Some(5)) {
        let id = paths.get(&s.pid).map(|p| devflow_netsys::normalize_app_id(p)).unwrap_or_else(|| "?".into());
        *by_app.entry(id).or_default() += 1;
    }
    let mut v: Vec<_> = by_app.into_iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    for (id, n) in v.iter().take(6) {
        let name = if id == "?" { "?".to_string() } else { devflow_netsys::app_display_name(id) };
        println!("  {n:>3} conns  {name}  ({id})");
    }

    let me = std::env::current_exe().unwrap();
    let samples = [
        r"C:\Windows\explorer.exe".to_string(),
        r"C:\Windows\System32\notepad.exe".to_string(),
        me.to_string_lossy().into_owned(),
    ];
    for p in &samples {
        let t = Instant::now();
        let png = devflow_netsys::exe_icon_png(p, 32);
        println!(
            "exe_icon_png({p}): {} in {:?}; name = {:?}",
            png.as_ref().map(|b| format!("{} bytes PNG, sig ok = {}", b.len(), b.starts_with(b"\x89PNG"))).unwrap_or("None".into()),
            t.elapsed(),
            devflow_netsys::app_display_name(p)
        );
    }
    if let Some(png) = devflow_netsys::exe_icon_png(r"C:\Windows\explorer.exe", 32) {
        let out = std::env::temp_dir().join("devflow-netsys-explorer.png");
        let _ = std::fs::write(&out, png);
        println!("  wrote {}", out.display());
    }

    println!("is_elevated: {}", devflow_netsys::is_elevated());
    println!("firewall::blocked_apps: {:?}", devflow_netsys::firewall::blocked_apps());

    for a in adapters.iter().filter(|a| a.oper_up && a.has_gateway()) {
        if let Some(ip) = a.probe_address() {
            let r = devflow_netsys::probe_internet(ip, Duration::from_secs(3));
            println!("probe_internet({} via {ip}): {:?}", a.alias, r);
        }
    }
}
