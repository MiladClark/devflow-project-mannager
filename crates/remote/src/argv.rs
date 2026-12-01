//! `ssh.exe` argv for interactive sessions (app terminal, `docker exec` on the
//! host). Host-key checking is pinned: a per-host `known_hosts` file holding
//! ONLY the trusted key, `StrictHostKeyChecking=yes`, no global file, no user
//! `~/.ssh/config` (`-F none`, so ssh.exe reaches exactly the host the app
//! verified). Passwords/passphrases are never put on the argv — ssh.exe asks
//! for them in the terminal.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::hostkey;
use crate::store::HostRecord;
use crate::types::RemoteAuth;

/// ssh.exe of the built-in Windows OpenSSH client when present (an absolute
/// path, so Git-for-Windows' MSYS ssh on PATH is never picked by accident).
pub(crate) fn ssh_exe() -> String {
    if let Ok(root) = std::env::var("SystemRoot") {
        let p = Path::new(&root).join("System32").join("OpenSSH").join("ssh.exe");
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    "ssh.exe".into()
}

fn file_name_for(id: &str) -> String {
    if !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        id.to_string()
    } else {
        hex_prefix(&Sha256::digest(id.as_bytes()))
    }
}

fn hex_prefix(d: &[u8]) -> String {
    d.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn known_hosts_dir() -> PathBuf {
    devflow_core::host::host().data_dir().join("remote").join("known_hosts")
}

pub(crate) fn known_hosts_path(id: &str) -> PathBuf {
    known_hosts_dir().join(file_name_for(id))
}

/// (Re)write the host's pinned `known_hosts` file.
pub(crate) fn write_known_hosts(rec: &HostRecord) -> Result<PathBuf, String> {
    write_known_hosts_in(&known_hosts_dir(), rec)
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_known_hosts_in(dir: &Path, rec: &HostRecord) -> Result<PathBuf, String> {
    let key = rec.host_key.as_deref().ok_or_else(|| {
        format!("{} has no trusted host key yet — test the connection and trust the server's key first.", rec.label())
    })?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let path = dir.join(file_name_for(rec.id()));
    let line = hostkey::known_hosts_line(&rec.host.host, rec.host.port, key);
    // unchanged: leave it alone (replacing a file another ssh.exe is reading
    // fails on Windows with a sharing violation)
    if std::fs::read_to_string(&path).is_ok_and(|cur| cur == line) {
        return Ok(path);
    }
    // a unique temp name: concurrent callers must not rename each other's file away
    let tmp = path.with_extension(format!("{}-{}.tmp", std::process::id(), TMP_SEQ.fetch_add(1, Ordering::Relaxed)));
    let res = std::fs::write(&tmp, &line).and_then(|_| std::fs::rename(&tmp, &path));
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        // a concurrent writer may have put the very same content in place
        if std::fs::read_to_string(&path).is_ok_and(|cur| cur == line) {
            return Ok(path);
        }
        return Err(format!("Cannot write {}: {e}", path.display()));
    }
    Ok(path)
}

pub(crate) fn remove_known_hosts(id: &str) {
    let _ = std::fs::remove_file(known_hosts_path(id));
}

/// A file path as an ssh config value (`-o Key="value"`): forward slashes
/// (no backslash escapes), double quotes so a path with spaces stays one
/// value, and `%` doubled — ssh.exe expands `%x` tokens in `IdentityFile` /
/// `UserKnownHostsFile` and aborts on an unknown one. `${…}` (environment
/// expansion) cannot be escaped, so such a path is refused.
fn config_path(p: &Path) -> Result<String, String> {
    let s = p.to_string_lossy();
    if s.contains("${") || s.contains('"') {
        return Err(format!("ssh.exe cannot use the path {s} (it contains `${{` or `\"`) — move the file."));
    }
    Ok(format!("\"{}\"", s.replace('\\', "/").replace('%', "%%")))
}

/// ssh flags a caller may lead `extra` with; they are moved before `--`.
const HOISTABLE: &[&str] = &["-t", "-tt", "-T"];

/// Pure argv builder (unit-tested). `extra` = optional leading `-t`/`-tt`/`-T`,
/// then the remote command words (joined by ssh with spaces and run by the
/// remote login shell — quote them with [`crate::shell_quote`]).
pub(crate) fn build(ssh: &str, rec: &HostRecord, known_hosts: &Path, extra: &[&str]) -> Result<Vec<String>, String> {
    let alg = rec.host_key.as_deref().and_then(|k| k.split_whitespace().next()).unwrap_or_default().to_string();
    let lead = extra.iter().take_while(|a| HOISTABLE.contains(a)).count();
    let (flags, command) = extra.split_at(lead);
    if command.iter().any(|a| a.contains('\0')) {
        return Err("ssh: invalid argument".into());
    }
    let mut v: Vec<String> = vec![ssh.to_string()];
    let tty = flags.last().copied().unwrap_or("-t");
    v.push(tty.to_string());
    v.extend(["-F", "none"].map(String::from));
    v.extend(["-p".to_string(), rec.host.port.to_string()]);
    // `-o IdentityFile=` rather than `-i`: ssh.exe checks a `-i` path verbatim
    // but later %-expands it, so a path containing `%` cannot work with `-i`
    let identity = match rec.host.auth {
        RemoteAuth::Key => {
            let key = rec.host.key_path.as_deref().ok_or("No private key file is set for this host.")?;
            Some(config_path(Path::new(key))?)
        }
        _ => None,
    };
    let known_hosts = config_path(known_hosts)?;
    let mut opt = |s: String| {
        v.push("-o".into());
        v.push(s);
    };
    if let Some(key) = identity {
        opt(format!("IdentityFile={key}"));
        opt("IdentitiesOnly=yes".into());
    }
    opt(format!("UserKnownHostsFile={known_hosts}"));
    opt("GlobalKnownHostsFile=none".into());
    opt("StrictHostKeyChecking=yes".into());
    opt("UpdateHostKeys=no".into());
    opt("CheckHostIP=no".into());
    if let Some(a) = hostkey::host_key_algorithms(&alg) {
        opt(format!("HostKeyAlgorithms={a}"));
    }
    opt("ServerAliveInterval=30".into());
    opt("ServerAliveCountMax=3".into());
    opt("ConnectTimeout=15".into());
    if rec.host.auth == RemoteAuth::Password {
        opt("PreferredAuthentications=keyboard-interactive,password".into());
        opt("PubkeyAuthentication=no".into());
    }
    // `--`: nothing after the destination can be parsed as an ssh option
    v.push("--".into());
    v.push(format!("{}@{}", rec.host.user, rec.host.host));
    v.extend(command.iter().map(|s| s.to_string()));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RemoteHost;

    fn rec(auth: RemoteAuth) -> HostRecord {
        HostRecord {
            host: RemoteHost {
                id: "h1".into(),
                host: "10.0.0.5".into(),
                port: 2222,
                user: "deploy".into(),
                auth,
                key_path: (auth == RemoteAuth::Key).then(|| r"C:\Users\Me\.ssh\id_ed25519".to_string()),
                ..Default::default()
            },
            secret_blob: None,
            host_key: Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILeMcTvzl21FTXPEZf8H+d1jBONuSw0YGRRbUEosOV4j".into()),
        }
    }

    const KH: &str = r"C:\Users\Me\AppData\Roaming\DevFlow Manager\remote\known_hosts\h1";

    #[test]
    fn key_auth_argv() {
        let v = build(r"C:\Windows\System32\OpenSSH\ssh.exe", &rec(RemoteAuth::Key), Path::new(KH), &[]).unwrap();
        assert_eq!(
            v,
            [
                r"C:\Windows\System32\OpenSSH\ssh.exe", "-t", "-F", "none", "-p", "2222",
                "-o", "IdentityFile=\"C:/Users/Me/.ssh/id_ed25519\"", "-o", "IdentitiesOnly=yes",
                "-o", "UserKnownHostsFile=\"C:/Users/Me/AppData/Roaming/DevFlow Manager/remote/known_hosts/h1\"",
                "-o", "GlobalKnownHostsFile=none", "-o", "StrictHostKeyChecking=yes", "-o", "UpdateHostKeys=no",
                "-o", "CheckHostIP=no", "-o", "HostKeyAlgorithms=ssh-ed25519",
                "-o", "ServerAliveInterval=30", "-o", "ServerAliveCountMax=3", "-o", "ConnectTimeout=15",
                "--", "deploy@10.0.0.5",
            ]
        );
    }

    #[test]
    fn password_agent_and_extra_args() {
        let v = build("ssh.exe", &rec(RemoteAuth::Password), Path::new(KH), &["uptime"]).unwrap();
        assert!(!v.iter().any(|a| a.starts_with("IdentityFile=")));
        assert!(v.contains(&"PreferredAuthentications=keyboard-interactive,password".to_string()));
        assert!(v.contains(&"PubkeyAuthentication=no".to_string()));
        assert_eq!(&v[v.len() - 3..], ["--", "deploy@10.0.0.5", "uptime"]);
        // never a secret on the argv
        assert!(v.iter().all(|a| !a.to_ascii_lowercase().contains("pass=")));

        let v = build("ssh.exe", &rec(RemoteAuth::Agent), Path::new(KH), &["-t", "docker", "exec", "-it", "abc", "sh"]).unwrap();
        assert!(!v.iter().any(|a| a.starts_with("IdentityFile=")) && !v.contains(&"PubkeyAuthentication=no".to_string()));
        // leading -t hoisted before `--`; the rest stays the remote command
        assert_eq!(v.iter().filter(|a| *a == "-t").count(), 1);
        assert_eq!(&v[v.len() - 7..], ["--", "deploy@10.0.0.5", "docker", "exec", "-it", "abc", "sh"]);
        let v = build("ssh.exe", &rec(RemoteAuth::Agent), Path::new(KH), &["-T", "cat"]).unwrap();
        assert_eq!(v[1], "-T");
        assert!(!v.contains(&"-t".to_string()));
        // an option-looking word after the command words is NOT hoisted
        let v = build("ssh.exe", &rec(RemoteAuth::Agent), Path::new(KH), &["ls", "-oProxyCommand=calc"]).unwrap();
        let dd = v.iter().position(|a| a == "--").unwrap();
        assert!(v[..dd].iter().all(|a| !a.contains("ProxyCommand")));
        assert!(build("ssh.exe", &rec(RemoteAuth::Agent), Path::new(KH), &["a\0b"]).is_err());
    }

    #[test]
    fn rsa_pin_uses_sha2_algorithms_and_needs_a_pin() {
        let mut r = rec(RemoteAuth::Agent);
        r.host_key = Some("ssh-rsa AAAAB3NzaC1yc2E".into());
        let v = build("ssh.exe", &r, Path::new(KH), &[]).unwrap();
        assert!(v.contains(&"HostKeyAlgorithms=rsa-sha2-512,rsa-sha2-256".to_string()));
    }

    /// Regression: ssh.exe %-expands `IdentityFile` / `UserKnownHostsFile`
    /// (and a `-i` path, after checking it verbatim) and aborts on an unknown
    /// `%x` — a key or data folder containing `%` broke every terminal.
    #[test]
    fn percent_in_paths_is_escaped_and_dollar_brace_refused() {
        let mut r = rec(RemoteAuth::Key);
        r.host.key_path = Some(r"C:\keys\100%zip\id".into());
        let v = build("ssh.exe", &r, Path::new(r"C:\Users\a%b\kh"), &[]).unwrap();
        assert!(v.contains(&"IdentityFile=\"C:/keys/100%%zip/id\"".to_string()), "{v:?}");
        assert!(v.contains(&"UserKnownHostsFile=\"C:/Users/a%%b/kh\"".to_string()), "{v:?}");
        assert!(!v.contains(&"-i".to_string()));
        r.host.key_path = Some(r"C:\keys\${HOME}\id".into());
        assert!(build("ssh.exe", &r, Path::new(KH), &[]).unwrap_err().contains("${"));
        assert!(build("ssh.exe", &rec(RemoteAuth::Agent), Path::new(r"C:\x${Y}\kh"), &[]).is_err());
    }

    /// Regression: concurrent `ssh_argv` calls shared one temp file name and
    /// renamed each other's file away ("Cannot write …"); an unchanged file
    /// is not rewritten (replacing a file ssh.exe has open fails on Windows).
    #[test]
    fn known_hosts_writes_are_concurrency_safe_and_idempotent() {
        let dir = std::env::temp_dir().join(format!("devflow-remote-kh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = rec(RemoteAuth::Agent);
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let (dir, r) = (dir.clone(), r.clone());
                std::thread::spawn(move || (0..20).map(|_| write_known_hosts_in(&dir, &r)).collect::<Result<Vec<_>, _>>())
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
        let path = dir.join("h1");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("[10.0.0.5]:2222 {}\n", r.host_key.as_deref().unwrap()));
        // no temp files left behind
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        // identical content: the file is left untouched
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        write_known_hosts_in(&dir, &r).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before);
        // a new pin replaces it
        let mut r2 = r.clone();
        r2.host_key = Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGRldmZsb3ctdGVzdC1rZXktMDEyMzQ1Njc4OWFi".into());
        write_known_hosts_in(&dir, &r2).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("IGRldmZsb3ct"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names() {
        assert_eq!(file_name_for("1b4e28ba-2fa1-11d2-883f-0016d3cca427"), "1b4e28ba-2fa1-11d2-883f-0016d3cca427");
        let weird = file_name_for("../../evil");
        assert_eq!(weird.len(), 32);
        assert!(weird.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
