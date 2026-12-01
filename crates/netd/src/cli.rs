//! Command line. Every subcommand accepts `--result-file <path>` and writes
//! `{"ok":true}` / `{"ok":false,"error":"…"}` there before exiting (exit code
//! 0 = ok), so the app can read the outcome of an elevated (UAC) launch.
//!
//! ```text
//! devflow-netd install | uninstall | start | stop | version
//! devflow-netd adapter --id {GUID} --enable|--disable
//! devflow-netd primary --id {GUID} | --auto
//! devflow-netd service            (started by the SCM)
//! devflow-netd run                (foreground engine, Ctrl+C to stop)
//! ```

use std::ffi::OsString;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;

use serde_json::json;

use crate::VERSION;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    Install,
    Uninstall,
    Start,
    Stop,
    Version,
    Adapter { id: String, enable: bool },
    Primary { id: Option<String> },
    Service,
    Run,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub cmd: Cmd,
    pub result_file: Option<PathBuf>,
}

pub const USAGE: &str = "usage: devflow-netd <install|uninstall|start|stop|version|service|run> [--result-file <path>]\n\
       devflow-netd adapter --id {GUID} --enable|--disable [--result-file <path>]\n\
       devflow-netd primary --id {GUID}|--auto [--result-file <path>]";

/// Parse arguments. On error the result file (if it could be found) is
/// returned too, so the failure can still be reported there.
pub fn parse(args: &[String]) -> Result<Parsed, (String, Option<PathBuf>)> {
    let mut sub: Option<String> = None;
    let mut result_file = None;
    let mut id = None;
    let (mut enable, mut disable, mut auto) = (false, false, false);
    let mut errors = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a, None),
        };
        let value = |i: &mut usize| -> Option<String> {
            if inline.is_some() {
                return inline.clone();
            }
            *i += 1;
            args.get(*i).cloned()
        };
        match flag {
            "--result-file" => match value(&mut i) {
                Some(v) => result_file = Some(PathBuf::from(v)),
                None => errors.push("--result-file needs a path".to_string()),
            },
            "--id" => match value(&mut i) {
                Some(v) => id = Some(v),
                None => errors.push("--id needs a value".to_string()),
            },
            "--enable" => enable = true,
            "--disable" => disable = true,
            "--auto" => auto = true,
            "-h" | "--help" | "help" if sub.is_none() => sub = Some("help".into()),
            f if f.starts_with('-') => errors.push(format!("unknown option {f}")),
            s if sub.is_none() => sub = Some(s.to_ascii_lowercase()),
            s => errors.push(format!("unexpected argument {s}")),
        }
        i += 1;
    }
    let fail = |m: String| Err((m, result_file.clone()));
    if !errors.is_empty() {
        return fail(errors.join("; "));
    }
    let cmd = match sub.as_deref() {
        Some("install") => Cmd::Install,
        Some("uninstall") => Cmd::Uninstall,
        Some("start") => Cmd::Start,
        Some("stop") => Cmd::Stop,
        Some("version") => Cmd::Version,
        Some("service") => Cmd::Service,
        Some("run") => Cmd::Run,
        Some("help") => Cmd::Help,
        Some("adapter") => {
            let Some(id) = id.clone() else { return fail("adapter: --id {GUID} is required".into()) };
            if enable == disable {
                return fail("adapter: pass exactly one of --enable / --disable".into());
            }
            Cmd::Adapter { id, enable }
        }
        Some("primary") => match (id.clone(), auto) {
            (Some(id), false) => Cmd::Primary { id: Some(id) },
            (None, true) => Cmd::Primary { id: None },
            _ => return fail("primary: pass either --id {GUID} or --auto".into()),
        },
        Some(other) => return fail(format!("unknown command {other:?}\n{USAGE}")),
        None => return fail(USAGE.to_string()),
    };
    Ok(Parsed { cmd, result_file })
}

fn write_result(path: Option<&PathBuf>, value: serde_json::Value) {
    if let Some(p) = path {
        if let Err(e) = std::fs::write(p, value.to_string()) {
            eprintln!("cannot write result file {}: {e}", p.display());
        }
    }
}

fn execute(cmd: &Cmd) -> Result<(), String> {
    match cmd {
        Cmd::Install => crate::service::install(),
        Cmd::Uninstall => crate::service::uninstall(),
        Cmd::Start => crate::service::start(),
        Cmd::Stop => crate::service::stop(),
        Cmd::Adapter { id, enable } => crate::adapters::set_enabled(id, *enable),
        Cmd::Primary { id } => crate::adapters::set_primary(id.as_deref()),
        Cmd::Service => crate::service::run_dispatcher(),
        Cmd::Run => {
            let runner = crate::service::Runner::start()?;
            eprintln!("devflow-netd {VERSION} running in the foreground — Ctrl+C to stop");
            runner.wait_ctrl_c();
            eprintln!("stopping…");
            runner.stop();
            Ok(())
        }
        Cmd::Version | Cmd::Help => Ok(()),
    }
}

/// Entry point; returns the process exit code.
pub fn main(raw: Vec<OsString>) -> i32 {
    let args: Vec<String> = raw.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let parsed = match parse(&args) {
        Ok(p) => p,
        Err((msg, rf)) => {
            eprintln!("{msg}");
            write_result(rf.as_ref(), json!({ "ok": false, "error": msg }));
            return 2;
        }
    };
    match parsed.cmd {
        Cmd::Version => {
            println!("{VERSION}");
            write_result(parsed.result_file.as_ref(), json!({ "ok": true, "version": VERSION }));
            return 0;
        }
        Cmd::Help => {
            println!("devflow-netd {VERSION}\n{USAGE}");
            write_result(parsed.result_file.as_ref(), json!({ "ok": true }));
            return 0;
        }
        Cmd::Run => crate::logger::init(true),
        Cmd::Service => {} // the service initializes logging itself
        _ => crate::logger::init(false),
    }
    if !matches!(parsed.cmd, Cmd::Service | Cmd::Run) {
        log::info!("command {:?}", parsed.cmd);
    }
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| execute(&parsed.cmd))).unwrap_or_else(|p| {
        let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
        Err(format!("internal error: {msg}"))
    });
    match res {
        Ok(()) => {
            write_result(parsed.result_file.as_ref(), json!({ "ok": true }));
            0
        }
        Err(e) => {
            log::error!("{:?} failed: {e}", parsed.cmd);
            eprintln!("error: {e}");
            write_result(parsed.result_file.as_ref(), json!({ "ok": false, "error": e }));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Parsed, (String, Option<PathBuf>)> {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn parses_commands() {
        assert_eq!(p("install").unwrap().cmd, Cmd::Install);
        assert_eq!(p("UNINSTALL --result-file C:\\t\\r.json").unwrap(), Parsed { cmd: Cmd::Uninstall, result_file: Some("C:\\t\\r.json".into()) });
        assert_eq!(p("--result-file=r.json version").unwrap().result_file, Some("r.json".into()));
        assert_eq!(p("adapter --id {A} --disable").unwrap().cmd, Cmd::Adapter { id: "{A}".into(), enable: false });
        assert_eq!(p("adapter --enable --id={A}").unwrap().cmd, Cmd::Adapter { id: "{A}".into(), enable: true });
        assert_eq!(p("primary --id {B}").unwrap().cmd, Cmd::Primary { id: Some("{B}".into()) });
        assert_eq!(p("primary --auto").unwrap().cmd, Cmd::Primary { id: None });
        assert_eq!(p("service").unwrap().cmd, Cmd::Service);
        assert_eq!(p("run").unwrap().cmd, Cmd::Run);
        assert_eq!(p("--help").unwrap().cmd, Cmd::Help);
    }

    #[test]
    fn errors_keep_the_result_file() {
        let (msg, rf) = p("adapter --id {A} --result-file out.json").unwrap_err();
        assert!(msg.contains("--enable"));
        assert_eq!(rf, Some("out.json".into()));
        assert!(p("adapter --id {A} --enable --disable").is_err());
        assert!(p("primary").is_err());
        assert!(p("primary --id {A} --auto").is_err());
        assert!(p("frobnicate").unwrap_err().0.contains("unknown command"));
        assert!(p("install --bogus").unwrap_err().0.contains("unknown option"));
        assert!(p("install extra").is_err());
        assert!(p("").is_err());
        assert!(p("install --result-file").is_err());
    }
}
