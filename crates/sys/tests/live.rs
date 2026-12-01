//! Live smoke tests against the real machine. Ignored by default:
//! `cargo test -p devflow-sys --test live -- --ignored --nocapture`

use devflow_sys::{port_owner, stats, tools};

#[tokio::test]
#[ignore]
async fn live_detect_tools() {
    let t = std::time::Instant::now();
    let res = tools::detect_tools().await;
    println!("detect_tools took {:?}", t.elapsed());
    for r in &res {
        println!("{}", serde_json::to_string(r).unwrap());
    }
    assert_eq!(res.len(), devflow_sys::tooldefs::TOOLS.len());
}

#[tokio::test]
#[ignore]
async fn live_ports_and_stats() {
    let map = port_owner::listening_port_map().await;
    println!("listening: {map:?}");
    let t = std::time::Instant::now();
    let procs = stats::query_processes();
    println!("snapshot of {} processes took {:?}", procs.len(), t.elapsed());
    let me = std::process::id();
    let roots = [me];
    stats::get_process_tree_stats(&roots).await;
    let mut x = 0u64;
    for i in 0..30_000_000u64 {
        x = x.wrapping_add(i * i);
    }
    let s = stats::get_process_tree_stats(&roots).await;
    println!("tree stats {:?} (x={x})", s);
    println!("system {:?}", stats::get_system_stats());
    std::thread::sleep(std::time::Duration::from_millis(500));
    println!("system {:?}", stats::get_system_stats());
    if let Some((port, pid)) = map.iter().next() {
        println!("port {port} owned by {pid} = {}", port_owner::process_name(*pid));
    }
}
