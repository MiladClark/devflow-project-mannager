//! Driver-free upload limits and DSCP marking via Windows QoS policies (Pacer /
//! psched): `New-NetQosPolicy -AppPathNameMatchCondition <exe>
//! [-ThrottleRateActionBitsPerSecond <bps>] [-DSCPAction <0-63>] -PolicyStore ActiveStore`
//! — non-persistent, so a reboot never leaves stale throttles behind; the
//! service re-applies them on start. Download limits and routing are not
//! possible without WinDivert. DSCP is best effort (routers may ignore it).

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;

pub const QOS_PREFIX: &str = "DevFlow Net Limit - ";
pub const PS_TIMEOUT: Duration = Duration::from_secs(90);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// FNV-1a 64 — stable across Rust versions (DefaultHasher is not).
pub fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// `"DevFlow Net Limit - <16 hex>"` for an app id.
pub fn policy_name(app_id: &str) -> String {
    format!("{QOS_PREFIX}{:016x}", fnv1a64(app_id))
}

/// PowerShell single-quoted literal.
pub fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// One QoS policy we want in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QosPolicy {
    pub name: String,
    pub path: String,
    /// Upload throttle; `None` = no throttle.
    pub bits_per_sec: Option<u64>,
    /// DSCP value to mark the app's outbound packets with.
    pub dscp: Option<u8>,
}

/// Script that removes `remove` (by name) and creates `add`; prints
/// `OK <name>` / `ERR <name> <message>` per created policy.
pub fn sync_script(remove: &[String], add: &[QosPolicy]) -> String {
    let mut s = String::from("$ErrorActionPreference = 'Stop'\n$ProgressPreference = 'SilentlyContinue'\n");
    for n in remove {
        s.push_str(&format!(
            "try {{ Remove-NetQosPolicy -Name {} -PolicyStore ActiveStore -Confirm:$false -ErrorAction Stop }} catch {{ }}\n",
            ps_quote(n)
        ));
    }
    for p in add {
        let mut actions = String::new();
        if let Some(bps) = p.bits_per_sec {
            actions.push_str(&format!(" -ThrottleRateActionBitsPerSecond {}", bps.max(8_000)));
        }
        if let Some(d) = p.dscp {
            actions.push_str(&format!(" -DSCPAction {}", d.min(63)));
        }
        if actions.is_empty() {
            continue;
        }
        let n = ps_quote(&p.name);
        s.push_str(&format!(
            "try {{ New-NetQosPolicy -Name {n} -AppPathNameMatchCondition {}{actions} -PolicyStore ActiveStore -ErrorAction Stop | Out-Null; Write-Output ('OK ' + {n}) }} catch {{ Write-Output ('ERR ' + {n} + ' ' + $_.Exception.Message) }}\n",
            ps_quote(&p.path)
        ));
    }
    s
}

/// Removes every policy carrying our prefix (start-up clean slate, uninstall).
pub fn remove_all_script() -> String {
    format!(
        "$ProgressPreference = 'SilentlyContinue'\nGet-NetQosPolicy -PolicyStore ActiveStore -ErrorAction SilentlyContinue | Where-Object {{ $_.Name -like {} }} | ForEach-Object {{ try {{ Remove-NetQosPolicy -Name $_.Name -PolicyStore ActiveStore -Confirm:$false -ErrorAction Stop }} catch {{ }} }}\nWrite-Output 'DONE'\n",
        ps_quote(&format!("{QOS_PREFIX}*"))
    )
}

/// Parse `OK`/`ERR` lines → (succeeded names, failures name → message).
pub fn parse_results(out: &str) -> (Vec<String>, Vec<(String, String)>) {
    let mut ok = Vec::new();
    let mut err = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("OK ") {
            ok.push(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("ERR ") {
            // name is "DevFlow Net Limit - <16 hex>"
            let cut = rest.find(QOS_PREFIX).map(|i| i + QOS_PREFIX.len() + 16).unwrap_or(rest.len()).min(rest.len());
            err.push((rest[..cut].trim().to_string(), rest[cut..].trim().to_string()));
        }
    }
    (ok, err)
}

fn powershell_exe() -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into());
    root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Run a PowerShell script (as the current user — SYSTEM in the service)
/// without a console window; returns stdout.
pub fn run_powershell(script: &str, timeout: Duration) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    // devflow_core::proc is not a dependency of the service; CREATE_NO_WINDOW
    // gives the same "no console window" guarantee.
    let mut child = Command::new(powershell_exe())
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("powershell: {e}"))?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = stdout.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("powershell timed out".into());
            }
            Err(e) => return Err(format!("powershell: {e}")),
        }
    };
    let out = out_t.join().unwrap_or_default();
    let err = err_t.join().unwrap_or_default();
    if !status.success() && out.trim().is_empty() {
        return Err(format!("powershell exited with {status}: {}", err.trim()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_stable_and_prefixed() {
        let a = policy_name(r"c:\steam\steam.exe");
        assert!(a.starts_with(QOS_PREFIX));
        assert_eq!(a.len(), QOS_PREFIX.len() + 16);
        assert_eq!(a, policy_name(r"c:\steam\steam.exe"));
        assert_ne!(a, policy_name(r"c:\steam\steamwebhelper.exe"));
        assert_eq!(fnv1a64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64("a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn script_quotes_paths_and_converts_units() {
        let s = sync_script(
            &["DevFlow Net Limit - 0000000000000001".into()],
            &[QosPolicy {
                name: "DevFlow Net Limit - 00000000000000aa".into(),
                path: r"C:\Games\O'Brien\game.exe".into(),
                bits_per_sec: Some(800_000),
                dscp: None,
            }],
        );
        assert!(s.contains("Remove-NetQosPolicy -Name 'DevFlow Net Limit - 0000000000000001' -PolicyStore ActiveStore"));
        assert!(s.contains(r"-AppPathNameMatchCondition 'C:\Games\O''Brien\game.exe'"));
        assert!(s.contains("-ThrottleRateActionBitsPerSecond 800000 -PolicyStore ActiveStore"));
        // tiny limits are raised to the 8 kbit/s floor
        let q = |bps: Option<u64>, dscp: Option<u8>| QosPolicy { name: "n".into(), path: "p".into(), bits_per_sec: bps, dscp };
        let s = sync_script(&[], &[q(Some(8), None)]);
        assert!(s.contains("-ThrottleRateActionBitsPerSecond 8000 -PolicyStore"));
        // DSCP only, DSCP + throttle, and nothing at all (skipped)
        let s = sync_script(&[], &[q(None, Some(46))]);
        assert!(s.contains("-AppPathNameMatchCondition 'p' -DSCPAction 46 -PolicyStore ActiveStore"));
        assert!(!s.contains("Throttle"));
        let s = sync_script(&[], &[q(Some(80_000), Some(8))]);
        assert!(s.contains("-ThrottleRateActionBitsPerSecond 80000 -DSCPAction 8 -PolicyStore"));
        assert!(!sync_script(&[], &[q(None, None)]).contains("New-NetQosPolicy"));
        assert!(remove_all_script().contains("-like 'DevFlow Net Limit - *'"));
    }

    #[test]
    fn result_parsing() {
        let out = "OK DevFlow Net Limit - 00000000000000aa\r\nERR DevFlow Net Limit - 00000000000000bb Access denied\r\nnoise\n";
        let (ok, err) = parse_results(out);
        assert_eq!(ok, vec!["DevFlow Net Limit - 00000000000000aa".to_string()]);
        assert_eq!(err, vec![("DevFlow Net Limit - 00000000000000bb".to_string(), "Access denied".to_string())]);
    }
}
