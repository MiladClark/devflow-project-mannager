//! End-to-end smoke test of the IPC handlers on this machine, through the
//! registry like the renderer would (headless host, temp data dir):
//! `cargo run -p devflow-net --example net_smoke`

use std::time::Duration;

use devflow_core::{call, json, Value};

fn short(v: &Value, n: usize) -> String {
    let s = v.to_string();
    if s.len() > n {
        format!("{}…", &s[..n])
    } else {
        s
    }
}

#[tokio::main]
async fn main() {
    let dir = std::env::temp_dir().join("devflow-net-smoke");
    let _ = std::fs::remove_dir_all(&dir);
    devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: dir }));
    devflow_net::register();
    devflow_net::start().await;

    let st = call("net:status", vec![]).await.unwrap();
    println!("net:status → {}", serde_json::to_string_pretty(&st).unwrap());

    let ad = call("net:adapters", vec![]).await.unwrap();
    for a in ad.as_array().unwrap() {
        println!(
            "net:adapters  {:<36} {:<8} {:<8} internet={} gw={} default={}",
            a["alias"].as_str().unwrap(),
            a["kind"].as_str().unwrap(),
            a["status"].as_str().unwrap(),
            a["internet"],
            a["hasGateway"],
            a["isDefaultRoute"]
        );
    }
    // second call after the background probe finished → rates + internet state
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let ad = call("net:adapters", vec![]).await.unwrap();
    let first = &ad[0];
    println!(
        "net:adapters (2nd) {}: rx {:.0} B/s tx {:.0} B/s internet={} latency={}",
        first["alias"], first["rxRate"].as_f64().unwrap_or(0.0), first["txRate"].as_f64().unwrap_or(0.0), first["internet"], first["latencyMs"]
    );

    let policy = json!({ "appId": "", "path": r"C:\Windows\System32\notepad.exe", "blocked": true, "fallback": true });
    println!("net:setPolicy → {}", call("net:setPolicy", vec![policy]).await.unwrap());
    let rule = json!({ "id": "", "name": "Block notepad at night", "appIds": [r"C:\Windows\System32\notepad.exe"],
        "triggers": [{ "type": "schedule", "days": [1,2,3,4,5], "from": "22:00", "to": "06:00" }],
        "actions": [{ "type": "block" }] });
    let saved = call("net:saveRule", vec![rule]).await.unwrap();
    println!("net:saveRule → {}", short(&saved, 220));
    println!("net:rules → {}", short(&call("net:rules", vec![]).await.unwrap(), 200));
    println!("net:updateSettings → {}", call("net:updateSettings", vec![json!({ "probeIntervalSecs": 1 })]).await.unwrap());
    println!("net:policies → {}", short(&call("net:policies", vec![]).await.unwrap(), 200));

    let apps = call("net:apps", vec![]).await.unwrap();
    let arr = apps.as_array().unwrap();
    println!("net:apps → {} apps", arr.len());
    for a in arr.iter().take(6) {
        println!(
            "   {:<28} conns={:<3} hosts={:<3} pids={} running={} adapters={}",
            a["name"].as_str().unwrap_or("?"),
            a["connections"],
            a["remoteHosts"],
            a["pids"],
            a["running"],
            a["adapters"]
        );
    }
    if let Some(np) = arr.iter().find(|a| a["id"].as_str().unwrap_or("").ends_with("notepad.exe")) {
        println!("   policy-only app present: {} running={}", np["name"], np["running"]);
    }

    let icon = call("net:appIcon", vec![json!(r"C:\Windows\explorer.exe")]).await.unwrap();
    println!("net:appIcon → {}", short(&icon, 60));
    println!("net:resetConnections → {}", call("net:resetConnections", vec![json!(r"c:\windows\explorer.exe")]).await.unwrap());
    let id = ad[0]["id"].clone();
    println!("net:setPrimaryAdapter(missing id) → {}", call("net:setPrimaryAdapter", vec![json!("{00000000-0000-0000-0000-000000000000}")]).await.unwrap());

    // live stream: count net:stats events for ~3 s
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n2 = n.clone();
    devflow_core::subscribe("net:stats", move |args| {
        let k = n2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if k == 1 {
            let s = &args[0];
            println!(
                "net:stats → source={} apps={} adapters={} totalDown={:.0} totalUp={:.0}",
                s["source"],
                s["apps"].as_array().map(|a| a.len()).unwrap_or(0),
                s["adapters"].as_array().map(|a| a.len()).unwrap_or(0),
                s["totalDown"].as_f64().unwrap_or(0.0),
                s["totalUp"].as_f64().unwrap_or(0.0)
            );
        }
    });
    call("net:watch", vec![json!(true)]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(3300)).await;
    call("net:watch", vec![json!(false)]).await.unwrap();
    println!("net:stats events in ~3.3 s: {}", n.load(std::sync::atomic::Ordering::SeqCst));

    if std::env::args().any(|a| a == "--speed") {
        println!("net:testAdapter → {}", call("net:testAdapter", vec![id]).await.unwrap());
    }
    devflow_net::shutdown().await;
}
