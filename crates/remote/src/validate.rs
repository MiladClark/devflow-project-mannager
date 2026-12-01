//! Input validation and POSIX shell quoting. Nothing user-supplied reaches a
//! remote shell or the ssh.exe argv without passing through here.

/// Quote `s` as ONE word for a POSIX shell (`sh -c`): bare when it only holds
/// safe characters, otherwise single-quoted (`'` → `'\''`). A leading `=` is
/// quoted too (zsh — a common login shell for ssh.exe commands — expands
/// `=cmd` to the command's path).
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && !s.starts_with('=')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'=' | b'@' | b',' | b'+' | b'%'));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Host name or IP literal (IPv6 may be given in brackets). Returns the
/// normalized form (brackets stripped, trimmed). Never starts with `-` (it is
/// placed on the ssh.exe argv).
pub fn host_name(raw: &str) -> Result<String, String> {
    let mut h = raw.trim();
    if h.starts_with('[') && h.ends_with(']') && h.len() > 2 {
        h = &h[1..h.len() - 1];
    }
    if h.is_empty() {
        return Err("Enter the server's host name or IP address.".into());
    }
    if h.len() > 253 {
        return Err("The host name is too long.".into());
    }
    let is_v6 = h.contains(':');
    let ok = if is_v6 {
        // hex groups, '.', ':' and an optional %zone
        let (addr, zone) = h.split_once('%').unwrap_or((h, ""));
        addr.parse::<std::net::Ipv6Addr>().is_ok() && zone.bytes().all(|b| b.is_ascii_alphanumeric())
    } else {
        h.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            && !h.starts_with(['-', '.'])
            && !h.ends_with('-')
            && !h.contains("..")
    };
    if !ok {
        return Err(format!("\"{}\" is not a valid host name or IP address.", raw.trim()));
    }
    Ok(h.to_string())
}

/// SSH login name: letters, digits, `. _ - @ +` (`@` for hosting panels that
/// use `user@domain` logins); never starts with `-`.
pub fn user_name(raw: &str) -> Result<String, String> {
    let u = raw.trim();
    if u.is_empty() {
        return Err("Enter the SSH user name.".into());
    }
    if u.len() > 64 {
        return Err("The user name is too long.".into());
    }
    if u.starts_with('-') || !u.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@' | b'+')) {
        return Err(format!("\"{u}\" is not a valid user name."));
    }
    Ok(u.to_string())
}

/// TCP port from a JSON number or numeric string.
pub fn port(v: &serde_json::Value) -> Result<u16, String> {
    let n = match v {
        serde_json::Value::Null => return Ok(22),
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(-1.0),
        serde_json::Value::String(s) if s.trim().is_empty() => return Ok(22),
        serde_json::Value::String(s) => s.trim().parse::<f64>().unwrap_or(-1.0),
        _ => -1.0,
    };
    if n.fract() != 0.0 || !(1.0..=65535.0).contains(&n) {
        return Err("The SSH port must be a number between 1 and 65535.".into());
    }
    Ok(n as u16)
}

pub const UNIT_TYPES: &[&str] = &[
    "service", "socket", "timer", "mount", "automount", "target", "path", "slice", "scope", "device", "swap",
];

/// Strict systemd unit name. Without a recognised suffix `.service` is
/// appended. `services_only` refuses other unit types (service control).
pub fn unit_name(raw: &str, services_only: bool) -> Result<String, String> {
    let u = raw.trim();
    if u.is_empty() || u.len() > 255 {
        return Err("Invalid unit name.".into());
    }
    if u.starts_with(['-', '.'])
        || !u.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@' | b':' | b'\\'))
    {
        return Err(format!("\"{u}\" is not a valid systemd unit name."));
    }
    let suffix = u.rsplit_once('.').map(|(_, s)| s).filter(|s| UNIT_TYPES.contains(s));
    let name = match suffix {
        Some("service") => u.to_string(),
        Some(_) if services_only => return Err(format!("\"{u}\" is not a service unit.")),
        Some(_) => u.to_string(),
        None => format!("{u}.service"),
    };
    let stem = &name[..name.rfind('.').unwrap_or(name.len())];
    if stem.is_empty() || stem.ends_with('@') && services_only {
        // "foo@.service" is a template, not something you can start
        return Err(format!("\"{u}\" is a template unit — pick an instance."));
    }
    Ok(name)
}

/// Unix socket path for `direct-streamlocal` (absolute, ≤ 107 bytes).
pub fn socket_path(p: &str) -> Result<String, String> {
    if !p.starts_with('/') || p.len() > 107 || p.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!("Invalid unix socket path \"{p}\" (must be absolute, ≤ 107 bytes)."));
    }
    Ok(p.to_string())
}

/// Target host of a TCP forward, as the SSH server resolves it.
pub fn forward_host(h: &str) -> Result<String, String> {
    let h = h.trim();
    let h = h.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(h);
    if h.is_empty() || h.len() > 253 || h.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(format!("Invalid forward target host \"{h}\"."));
    }
    Ok(h.to_string())
}

/// Tags: trimmed, non-empty, unique (case-insensitive), ≤ 20 × 32 chars.
pub fn tags(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in raw {
        let t: String = t.trim().chars().filter(|c| !c.is_control()).take(32).collect();
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
        if out.len() == 20 {
            break;
        }
    }
    out
}

/// Display name: trimmed, control chars dropped, ≤ 80 chars; falls back to `host`.
pub fn display_name(raw: &str, host: &str) -> String {
    let n: String = raw.trim().chars().filter(|c| !c.is_control()).take(80).collect();
    if n.trim().is_empty() {
        host.to_string()
    } else {
        n.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_quoting() {
        assert_eq!(shell_quote("nginx.service"), "nginx.service");
        assert_eq!(shell_quote("/var/run/docker.sock"), "/var/run/docker.sock");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(shell_quote("`x`;y|z&w>v<u*?~!#"), "'`x`;y|z&w>v<u*?~!#'");
        assert_eq!(shell_quote("a\nb"), "'a\nb'");
        assert_eq!(shell_quote(r"x\y"), r"'x\y'");
        // zsh expands a leading `=word` to a command path
        assert_eq!(shell_quote("=ls"), "'=ls'");
        assert_eq!(shell_quote("a=b"), "a=b");
    }

    /// Round-trip through a real POSIX shell when one is around (Git Bash).
    #[test]
    fn shell_quoting_survives_sh() {
        let sh = ["C:\\Program Files\\Git\\bin\\sh.exe", "/bin/sh"].into_iter().find(|p| std::path::Path::new(p).is_file());
        let Some(sh) = sh else { return };
        for s in ["plain", "a b", "it's", "$(echo pwned)", "`id`", "a\"b", "x;y&z|w", "*?[a]", "tab\there", r"back\slash", "'", "''", "=ls", "~root"] {
            let out = devflow_core::proc::std_command(sh).arg("-c").arg(format!("printf %s {}", shell_quote(s))).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), s, "quoting {s:?}");
        }
    }

    #[test]
    fn host_names() {
        assert_eq!(host_name(" example.com ").unwrap(), "example.com");
        assert_eq!(host_name("10.0.0.5").unwrap(), "10.0.0.5");
        assert_eq!(host_name("[::1]").unwrap(), "::1");
        assert_eq!(host_name("fe80::1%eth0").unwrap(), "fe80::1%eth0");
        assert_eq!(host_name("my_host-01.lan").unwrap(), "my_host-01.lan");
        for bad in ["", "-oProxyCommand=calc", "a b", "host;rm", "a..b", ".x", "x-", "user@host", "[::1", "::g", "h\nx"] {
            assert!(host_name(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn user_names() {
        assert_eq!(user_name(" deploy ").unwrap(), "deploy");
        assert_eq!(user_name("u.name_x-1").unwrap(), "u.name_x-1");
        assert_eq!(user_name("me@example.com").unwrap(), "me@example.com");
        for bad in ["", "-l", "a b", "a;b", "x$y", "a/b"] {
            assert!(user_name(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn ports() {
        assert_eq!(port(&json!(22)).unwrap(), 22);
        assert_eq!(port(&json!("2222")).unwrap(), 2222);
        assert_eq!(port(&json!(null)).unwrap(), 22);
        assert_eq!(port(&json!(65535.0)).unwrap(), 65535);
        for bad in [json!(0), json!(65536), json!(22.5), json!("x"), json!(-1), json!(true)] {
            assert!(port(&bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn unit_names() {
        assert_eq!(unit_name("nginx", true).unwrap(), "nginx.service");
        assert_eq!(unit_name("nginx.service", true).unwrap(), "nginx.service");
        assert_eq!(unit_name("postgresql@16-main.service", true).unwrap(), "postgresql@16-main.service");
        assert_eq!(unit_name(r"dev-disk-by\x2duuid.device", false).unwrap(), r"dev-disk-by\x2duuid.device");
        assert_eq!(unit_name("docker.socket", false).unwrap(), "docker.socket");
        assert_eq!(unit_name("redis-server.v2", true).unwrap(), "redis-server.v2.service");
        assert!(unit_name("docker.socket", true).is_err());
        assert!(unit_name("getty@.service", true).is_err());
        for bad in ["", "-x", "--now", "a b", "a;reboot", "$(id)", "x'y", "a/b", ".service", "*.service", "n\nx"] {
            assert!(unit_name(bad, false).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn socket_paths_and_targets() {
        assert!(socket_path("/var/run/docker.sock").is_ok());
        assert!(socket_path("var/run/docker.sock").is_err());
        assert!(socket_path("/a\nb").is_err());
        assert!(socket_path(&format!("/{}", "x".repeat(200))).is_err());
        assert_eq!(forward_host("[::1]").unwrap(), "::1");
        assert_eq!(forward_host(" db.internal ").unwrap(), "db.internal");
        assert!(forward_host("").is_err());
        assert!(forward_host("a b").is_err());
    }

    #[test]
    fn tags_and_names() {
        let t = tags(&["  web ".into(), "WEB".into(), "".into(), "db".into(), "x\u{7}y".into()]);
        assert_eq!(t, vec!["web", "db", "xy"]);
        assert_eq!(display_name("  ", "h.example"), "h.example");
        assert_eq!(display_name(" Prod DB\n", "h"), "Prod DB");
    }
}
