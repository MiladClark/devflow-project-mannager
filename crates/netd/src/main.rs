//! `devflow-netd` — the privileged half of DevFlow's per-app "Network Control".
//!
//! Runs as the LocalSystem service [`devflow_netproto::SERVICE_NAME`] and talks to
//! the unprivileged app over the named pipe [`devflow_netproto::PIPE_NAME`].
//! The same binary is also the admin helper the app elevates for one-shot
//! actions (`install`, `uninstall`, `adapter`, `primary`, …) — see [`cli`].
//!
//! Module map:
//! * [`cli`]       argument parsing, `--result-file`, subcommand dispatch
//! * [`service`]   SCM entry point + install/uninstall/start/stop
//! * [`daemon`]    the controller: 1 s tick, rules, firewall sync, snapshots, pipe calls
//! * [`pipe`]      JSON-lines named-pipe server
//! * [`engine`]    traffic engine: WinDivert backend (sniff / intercept, NAT,
//!   shaping) or native backend (ETW stats + QoS upload limits)
//! * [`windivert`] hand-written FFI for WinDivert 2.2 (loaded with libloading)
//! * [`etw`]       driver-free per-app stats (Microsoft-Windows-Kernel-Network)
//! * [`qos`]       driver-free upload limits (Windows QoS policies)
//! * [`enforce`]   background firewall/QoS reconciliation
//! * [`packet`]    IPv4/IPv6/TCP/UDP parsing, rewriting, checksums
//! * [`flows`]     port → pid → app attribution
//! * [`nat`]       source-NAT table for "use this connection"
//! * [`shaper`]    token buckets + bounded queues for rate limits
//! * [`rules`]     triggers, hysteresis, effective-policy composition
//! * [`priority`]  bandwidth priority: dynamic headroom for HIGH apps, DSCP
//! * [`usage`]     per-day data usage persistence
//! * [`config`]    NetConfig validation + persistence
//! * [`adapters`]  adapter enable/disable + metric (primary) one-shots, state file
//! * [`logger`], [`paths`]

mod adapters;
mod cli;
mod config;
mod daemon;
mod enforce;
mod engine;
mod etw;
mod flows;
mod logger;
mod nat;
mod packet;
mod paths;
mod pipe;
mod priority;
mod qos;
mod rules;
mod service;
mod shaper;
mod usage;
mod windivert;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let code = cli::main(std::env::args_os().skip(1).collect());
    std::process::exit(code);
}
