//! Saved hosts: store ext key `"remote"` = `{ "hosts": [HostRecord…] }`.
//!
//! A record is the renderer's `RemoteHost` plus two private fields that never
//! leave this crate: the DPAPI-sealed secret and the pinned host key itself
//! (needed to write the ssh.exe `known_hosts` file).

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::secret::{self, Secret};
use crate::types::{HostEnvironment, RemoteAuth, RemoteHost, RemoteHostInput};
use crate::validate;

const EXT_KEY: &str = "remote";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostRecord {
    #[serde(flatten)]
    pub host: RemoteHost,
    /// base64 DPAPI blob of the password / key passphrase
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_blob: Option<String>,
    /// pinned host key, `<algorithm> <base64>`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
}

impl HostRecord {
    pub fn id(&self) -> &str {
        &self.host.id
    }

    pub fn secret(&self) -> Result<Option<Secret>, String> {
        match &self.secret_blob {
            Some(b) => secret::open(&self.host.id, b).map(Some),
            None => Ok(None),
        }
    }

    pub fn label(&self) -> String {
        format!("{}@{}:{}", self.host.user, self.host.host, self.host.port)
    }

    /// Connection parameters changed → existing sessions must be dropped.
    pub fn same_endpoint(&self, other: &HostRecord) -> bool {
        self.host.host.eq_ignore_ascii_case(&other.host.host)
            && self.host.port == other.host.port
            && self.host.user == other.host.user
            && self.host.auth == other.host.auth
            && self.host.key_path == other.host.key_path
            && self.secret_blob == other.secret_blob
    }
}

static LOCK: Mutex<()> = Mutex::new(());

fn load() -> Vec<HostRecord> {
    let Some(v) = devflow_core::store::ext_get(EXT_KEY) else { return Vec::new() };
    let arr = v.get("hosts").and_then(|h| h.as_array()).cloned().unwrap_or_default();
    arr.into_iter()
        .filter_map(|h| match serde_json::from_value::<HostRecord>(h) {
            Ok(mut r) if !r.host.id.is_empty() => {
                r.host.has_secret = r.secret_blob.is_some();
                Some(r)
            }
            Ok(_) => None,
            Err(e) => {
                log::warn!("remote: skipping unreadable host record: {e}");
                None
            }
        })
        .collect()
}

fn save(records: &[HostRecord]) {
    let hosts: Vec<Value> = records.iter().filter_map(|r| serde_json::to_value(r).ok()).collect();
    devflow_core::store::ext_set(EXT_KEY, json!({ "hosts": hosts }));
}

pub(crate) fn records() -> Vec<HostRecord> {
    let _g = LOCK.lock();
    load()
}

pub(crate) fn record(id: &str) -> Option<HostRecord> {
    records().into_iter().find(|r| r.host.id == id)
}

/// Read-modify-write one record; returns the updated record.
pub(crate) fn mutate<R>(id: &str, f: impl FnOnce(&mut HostRecord) -> R) -> Option<(HostRecord, R)> {
    let _g = LOCK.lock();
    let mut all = load();
    let rec = all.iter_mut().find(|r| r.host.id == id)?;
    let out = f(rec);
    rec.host.has_secret = rec.secret_blob.is_some();
    let snapshot = rec.clone();
    save(&all);
    Some((snapshot, out))
}

/// Fields only the app itself manages — the pin, probe results and
/// timestamps — are taken from the CURRENT stored record, so an edit that was
/// built before a concurrent trust / connect does not silently drop the new
/// pin. A different host/port resets the pin and the probe results.
pub(crate) fn merge_managed(rec: &mut HostRecord, current: &HostRecord) {
    rec.host.created_at = current.host.created_at;
    rec.host.last_connected_at = current.host.last_connected_at;
    let same_endpoint = rec.host.host.eq_ignore_ascii_case(&current.host.host) && rec.host.port == current.host.port;
    if same_endpoint {
        rec.host_key = current.host_key.clone();
        rec.host.host_key_fingerprint = current.host.host_key_fingerprint.clone();
        rec.host.host_key_algorithm = current.host.host_key_algorithm.clone();
        rec.host.os = current.host.os.clone();
        rec.host.docker_available = current.host.docker_available;
    } else {
        rec.host_key = None;
        rec.host.host_key_fingerprint = None;
        rec.host.host_key_algorithm = None;
        rec.host.os = None;
        rec.host.docker_available = None;
    }
}

/// Save a record built by [`build_record`]: inserted when new, otherwise
/// merged over the current one ([`merge_managed`]). `edit` = it was built
/// from an existing record (refused if that was deleted meanwhile). Returns
/// (saved record, previous record).
pub(crate) fn save_edit(mut rec: HostRecord, edit: bool) -> Result<(HostRecord, Option<HostRecord>), String> {
    let _g = LOCK.lock();
    let mut all = load();
    let previous = match all.iter_mut().find(|r| r.host.id == rec.host.id) {
        Some(slot) => {
            merge_managed(&mut rec, slot);
            rec.host.has_secret = rec.secret_blob.is_some();
            Some(std::mem::replace(slot, rec.clone()))
        }
        None if edit => return Err("This server was deleted in the meantime.".into()),
        None => {
            all.push(rec.clone());
            None
        }
    };
    save(&all);
    Ok((rec, previous))
}

pub(crate) fn remove(id: &str) -> Option<HostRecord> {
    let _g = LOCK.lock();
    let mut all = load();
    let i = all.iter().position(|r| r.host.id == id)?;
    let r = all.remove(i);
    save(&all);
    Some(r)
}

/// Validate a `RemoteHostInput` and merge it over `existing` (if any) into a
/// record. Pure apart from reading the key file and DPAPI.
///
/// * `secret`: undefined/null keeps the stored one, `""` clears it; switching
///   the auth method without a new secret drops the old one (a password is not
///   a passphrase).
/// * a different host/port invalidates the pinned host key.
/// * `readOnly` missing → `environment == production`.
pub(crate) fn build_record(input: &RemoteHostInput, existing: Option<&HostRecord>, id: &str) -> Result<HostRecord, String> {
    let host = validate::host_name(&input.host)?;
    let port = validate::port(&input.port)?;
    let user = validate::user_name(&input.user)?;
    let auth = input.auth.unwrap_or(RemoteAuth::Key);
    let environment = input.environment.unwrap_or_default();
    let read_only = input.read_only.unwrap_or(environment == HostEnvironment::Production);

    let key_path = match auth {
        RemoteAuth::Key => {
            let p = input.key_path.as_deref().map(str::trim).filter(|p| !p.is_empty());
            let Some(p) = p else { return Err("Choose the private key file for this host.".into()) };
            check_key_file(p)?;
            Some(p.to_string())
        }
        _ => None,
    };

    let mut rec = existing.cloned().unwrap_or_default();
    let endpoint_changed = existing.is_some_and(|e| !e.host.host.eq_ignore_ascii_case(&host) || e.host.port != port);
    let auth_changed = existing.is_some_and(|e| e.host.auth != auth);

    rec.host.id = id.to_string();
    rec.host.name = validate::display_name(&input.name, &host);
    rec.host.host = host;
    rec.host.port = port;
    rec.host.user = user;
    rec.host.auth = auth;
    rec.host.key_path = key_path;
    rec.host.environment = environment;
    rec.host.read_only = read_only;
    rec.host.tags = validate::tags(&input.tags);
    if existing.is_none() {
        rec.host.created_at = devflow_core::now_ms();
        rec.host.last_connected_at = None;
        rec.host.os = None;
        rec.host.docker_available = None;
    }
    if endpoint_changed {
        rec.host_key = None;
        rec.host.host_key_fingerprint = None;
        rec.host.host_key_algorithm = None;
        rec.host.os = None;
        rec.host.docker_available = None;
    }

    match input.secret.as_deref() {
        None if auth_changed => rec.secret_blob = None,
        None => {}
        Some("") => rec.secret_blob = None,
        Some(s) => {
            if s.len() > 4096 || s.contains('\0') {
                return Err("The password / passphrase is not valid.".into());
            }
            rec.secret_blob = Some(secret::seal(id, s)?);
        }
    }
    if auth == RemoteAuth::Agent {
        rec.secret_blob = None;
    }
    if auth == RemoteAuth::Password && rec.secret_blob.is_none() {
        return Err("Enter the password for this host.".into());
    }
    if auth == RemoteAuth::Key {
        // a wrong passphrase is caught here rather than on first connect
        let pass = rec.secret()?;
        crate::ssh::load_private_key(rec.host.key_path.as_deref().unwrap_or_default(), pass.as_ref().map(|s| s.expose()))?;
    }
    rec.host.has_secret = rec.secret_blob.is_some();
    Ok(rec)
}

/// The key file exists, is a file, and looks like a private key (not a `.pub`).
fn check_key_file(p: &str) -> Result<(), String> {
    let path = std::path::Path::new(p);
    if !path.is_absolute() {
        return Err("The private key path must be absolute.".into());
    }
    let meta = std::fs::metadata(path).map_err(|_| format!("The private key file {p} does not exist."))?;
    if !meta.is_file() {
        return Err(format!("{p} is not a file."));
    }
    if meta.len() > 64 * 1024 {
        return Err(format!("{p} is too large to be a private key."));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("Cannot read {p}: {e}"))?;
    let t = text.trim_start();
    if t.starts_with("ssh-") || t.starts_with("ecdsa-") || t.starts_with("sk-") {
        return Err(format!("{p} is a PUBLIC key — choose the private key file (without .pub)."));
    }
    if !(t.starts_with("-----BEGIN ") || t.starts_with("PuTTY-User-Key-File-")) {
        return Err(format!("{p} is not a private key file (OpenSSH, PEM or PuTTY .ppk)."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(v: Value) -> RemoteHostInput {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn record_json_keeps_private_fields_out_of_remote_host() {
        let r = HostRecord {
            host: RemoteHost { id: "a".into(), port: 22, has_secret: true, ..Default::default() },
            secret_blob: Some("AAAA".into()),
            host_key: Some("ssh-ed25519 AAAA".into()),
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["secretBlob"], "AAAA");
        assert_eq!(v["id"], "a");
        let back: HostRecord = serde_json::from_value(v).unwrap();
        assert_eq!(back.host_key.as_deref(), Some("ssh-ed25519 AAAA"));
        let public = serde_json::to_value(&back.host).unwrap();
        assert!(public.get("secretBlob").is_none() && public.get("hostKey").is_none());
    }

    #[test]
    fn build_record_defaults_and_validation() {
        // agent auth needs no secret/key; production defaults to read-only
        let r = build_record(
            &input(json!({ "name": "", "host": " Web.Example.com ", "port": 2222, "user": "deploy", "auth": "agent", "environment": "production", "tags": ["a", "A", " b "] })),
            None,
            "id1",
        )
        .unwrap();
        assert_eq!(r.host.name, "Web.Example.com");
        assert_eq!(r.host.host, "Web.Example.com");
        assert!(r.host.read_only);
        assert_eq!(r.host.tags, vec!["a", "b"]);
        assert!(!r.host.has_secret && r.host.key_path.is_none());
        assert!(r.host.created_at > 0);

        // explicit readOnly false on production is honoured
        let r2 = build_record(&input(json!({ "host": "h", "user": "u", "auth": "agent", "environment": "production", "readOnly": false })), None, "id2").unwrap();
        assert!(!r2.host.read_only);
        assert_eq!(r2.host.port, 22);

        // errors
        assert!(build_record(&input(json!({ "host": "-oProxyCommand=x", "user": "u", "auth": "agent" })), None, "x").is_err());
        assert!(build_record(&input(json!({ "host": "h", "user": "u", "auth": "agent", "port": 0 })), None, "x").is_err());
        assert!(build_record(&input(json!({ "host": "h", "user": "u", "auth": "key" })), None, "x").unwrap_err().contains("private key"));
        assert!(build_record(&input(json!({ "host": "h", "user": "u", "auth": "key", "keyPath": "C:\\definitely\\missing" })), None, "x")
            .unwrap_err()
            .contains("does not exist"));
        assert!(build_record(&input(json!({ "host": "h", "user": "u", "auth": "password" })), None, "x").unwrap_err().contains("password"));
    }

    #[test]
    fn endpoint_change_drops_pinned_key() {
        let mut base = build_record(&input(json!({ "host": "h", "user": "u", "auth": "agent" })), None, "id").unwrap();
        base.host_key = Some("ssh-ed25519 AAAA".into());
        base.host.host_key_fingerprint = Some("SHA256:x".into());
        base.host.os = Some("Linux".into());
        // rename only: pin kept
        let same = build_record(&input(json!({ "name": "n", "host": "H", "user": "u", "auth": "agent" })), Some(&base), "id").unwrap();
        assert!(same.host_key.is_some() && same.host.host_key_fingerprint.is_some());
        assert_eq!(same.host.created_at, base.host.created_at);
        // port change: pin dropped
        let moved = build_record(&input(json!({ "host": "h", "port": 2200, "user": "u", "auth": "agent" })), Some(&base), "id").unwrap();
        assert!(moved.host_key.is_none() && moved.host.host_key_fingerprint.is_none() && moved.host.os.is_none());
    }

    /// Regression: an edit built before a concurrent trust / connect wrote
    /// the stale record back, silently dropping the new pin.
    #[test]
    fn save_merges_app_managed_fields_from_the_current_record() {
        let old = build_record(&input(json!({ "host": "h", "user": "u", "auth": "agent" })), None, "id").unwrap();
        let mut current = old.clone();
        current.host_key = Some("ssh-ed25519 AAAA".into());
        current.host.host_key_fingerprint = Some("SHA256:x".into());
        current.host.host_key_algorithm = Some("ssh-ed25519".into());
        current.host.os = Some("Linux".into());
        current.host.docker_available = Some(true);
        current.host.last_connected_at = Some(7);
        // a rename built from the old snapshot keeps the pin trusted meanwhile
        let mut edit = build_record(&input(json!({ "name": "new", "host": "H", "user": "u2", "auth": "agent" })), Some(&old), "id").unwrap();
        merge_managed(&mut edit, &current);
        assert_eq!(edit.host.name, "new");
        assert_eq!(edit.host.user, "u2");
        assert_eq!(edit.host_key.as_deref(), Some("ssh-ed25519 AAAA"));
        assert_eq!(edit.host.host_key_fingerprint.as_deref(), Some("SHA256:x"));
        assert_eq!((edit.host.os.as_deref(), edit.host.docker_available, edit.host.last_connected_at), (Some("Linux"), Some(true), Some(7)));
        assert_eq!(edit.host.created_at, current.host.created_at);
        // a new address never inherits the pin
        let mut moved = build_record(&input(json!({ "host": "other", "user": "u", "auth": "agent" })), Some(&old), "id").unwrap();
        merge_managed(&mut moved, &current);
        assert!(moved.host_key.is_none() && moved.host.host_key_fingerprint.is_none() && moved.host.os.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn secret_keep_clear_and_auth_switch() {
        let base = build_record(&input(json!({ "host": "h", "user": "u", "auth": "password", "secret": "pw1" })), None, "sid").unwrap();
        assert!(base.host.has_secret);
        assert_eq!(base.secret().unwrap().unwrap().expose(), "pw1");
        // undefined keeps
        let kept = build_record(&input(json!({ "host": "h", "user": "u", "auth": "password" })), Some(&base), "sid").unwrap();
        assert_eq!(kept.secret().unwrap().unwrap().expose(), "pw1");
        // new value replaces
        let changed = build_record(&input(json!({ "host": "h", "user": "u", "auth": "password", "secret": "pw2" })), Some(&base), "sid").unwrap();
        assert_eq!(changed.secret().unwrap().unwrap().expose(), "pw2");
        // '' clears → password auth without a password is refused
        assert!(build_record(&input(json!({ "host": "h", "user": "u", "auth": "password", "secret": "" })), Some(&base), "sid").is_err());
        // switching to agent drops the secret
        let agent = build_record(&input(json!({ "host": "h", "user": "u", "auth": "agent" })), Some(&base), "sid").unwrap();
        assert!(!agent.host.has_secret && agent.secret_blob.is_none());
    }

    #[test]
    fn key_file_checks() {
        let dir = std::env::temp_dir().join(format!("devflow-remote-keycheck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pubk = dir.join("id.pub");
        std::fs::write(&pubk, "ssh-ed25519 AAAA x\n").unwrap();
        assert!(check_key_file(pubk.to_str().unwrap()).unwrap_err().contains("PUBLIC"));
        let junk = dir.join("junk");
        std::fs::write(&junk, "hello").unwrap();
        assert!(check_key_file(junk.to_str().unwrap()).unwrap_err().contains("not a private key"));
        assert!(check_key_file("relative/key").unwrap_err().contains("absolute"));
        assert!(check_key_file(dir.to_str().unwrap()).unwrap_err().contains("not a file"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
