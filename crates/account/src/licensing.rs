//! Licensing / DevTune sign-in (port of `electron/lib/licensing.ts` and
//! `electron/ipc/licensing.ts`).
//!
//! Persisted state lives in `<data_dir>/devflow-license.json` — the same
//! plain-JSON file (2-space indented) the Electron build wrote; the TS never
//! used `safeStorage`, so existing installs carry over unchanged. The file is
//! kept as a raw JSON object so unknown keys survive and JS `undefined`
//! (= key absent) vs `null` semantics are preserved.

use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine;
use devflow_core::license::LicenseSnapshot;
use devflow_core::types::Entitlements;
use devflow_core::{emit, handle, json, Args, Value};
use parking_lot::Mutex;
use serde_json::Map;

use crate::entitlements::{free_limits, guest_limits, map_entitlements};
use crate::platform;
use crate::util::{self, js_number, js_truthy, parse_js_date_ms, put};

type Obj = Map<String, Value>;

/// `process.env.DEVTUNE_URL ?? 'https://devtune.app'`
pub fn default_server_url() -> String {
    std::env::var("DEVTUNE_URL").unwrap_or_else(|_| devflow_core::license::DEFAULT_SERVER_URL.to_string())
}

/// Ed25519 public key of the DevTune licensing service (SPKI DER, base64).
const LICENSE_PUBLIC_KEY_SPKI: &str = "MCowBQYDK2VwAyEAC7is86fZgO4RXRnC4YzTHcx+QYM+8hzDmMvYK89mB6c=";

fn public_key() -> Option<&'static ed25519_dalek::VerifyingKey> {
    static K: OnceLock<Option<ed25519_dalek::VerifyingKey>> = OnceLock::new();
    K.get_or_init(|| {
        let der = base64::engine::general_purpose::STANDARD.decode(LICENSE_PUBLIC_KEY_SPKI).ok()?;
        let raw: [u8; 32] = der.get(der.len().checked_sub(32)?..)?.try_into().ok()?;
        ed25519_dalek::VerifyingKey::from_bytes(&raw).ok()
    })
    .as_ref()
}

// ---------------------------------------------------------------- persistence

fn cache() -> &'static Mutex<Option<Obj>> {
    static C: OnceLock<Mutex<Option<Obj>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn file_path() -> std::path::PathBuf {
    util::data_dir().join("devflow-license.json")
}

fn save(st: &Obj) {
    let path = file_path();
    let text = match serde_json::to_string_pretty(st) {
        Ok(t) => t,
        Err(e) => return log::error!("licensing: serialize failed: {e}"),
    };
    let tmp = path.with_extension("json.tmp");
    let res = std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = std::fs::write(&path, &text) {
            log::error!("licensing: could not write {}: {e}", path.display());
        }
    }
}

/// Hostnames that should be migrated to the default server URL on load.
fn should_migrate_server_url(url: &str) -> bool {
    match reqwest::Url::parse(url) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("").to_ascii_lowercase();
            host == "devtune-website.vercel.app" || (host.ends_with(".vercel.app") && host.contains("devtune"))
        }
        Err(_) => false,
    }
}

fn trim_trailing_slashes(s: &str) -> &str {
    s.trim_end_matches('/')
}

/// `normalizeServerUrl(url)`
pub fn normalize_server_url(url: Option<&str>) -> String {
    let trimmed = trim_trailing_slashes(url.unwrap_or("").trim()).to_string();
    if trimmed.is_empty() || should_migrate_server_url(&trimmed) {
        return default_server_url();
    }
    trimmed
}

fn get_str<'a>(st: &'a Obj, k: &str) -> Option<&'a str> {
    st.get(k).and_then(Value::as_str)
}

fn truthy(st: &Obj, k: &str) -> bool {
    st.get(k).map(js_truthy).unwrap_or(false)
}

/// JS `obj.k = v` where `None` is `undefined` (key dropped on save).
fn set(st: &mut Obj, k: &str, v: Option<Value>) {
    match v {
        Some(v) => {
            st.insert(k.to_string(), v);
        }
        None => {
            st.remove(k);
        }
    }
}

/// `load()` — run `f` on the cached persisted state (loading it first).
fn with_state<R>(f: impl FnOnce(&mut Obj) -> R) -> R {
    let mut g = cache().lock();
    if g.is_none() {
        let loaded = std::fs::read_to_string(file_path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            });
        *g = Some(match loaded {
            Some(m) => m,
            None => {
                let mut m = Obj::new();
                m.insert("serverUrl".into(), json!(default_server_url()));
                m.insert("installId".into(), json!(devflow_core::new_id()));
                save(&m);
                m
            }
        });
    }
    let st = g.as_mut().expect("loaded");
    if !truthy(st, "serverUrl") || get_str(st, "serverUrl").is_none() {
        st.insert("serverUrl".into(), json!(default_server_url()));
    }
    let current = get_str(st, "serverUrl").unwrap_or("").to_string();
    let normalized = normalize_server_url(Some(&current));
    if normalized != trim_trailing_slashes(&current) {
        st.insert("serverUrl".into(), json!(normalized));
        save(st);
    }
    f(st)
}

fn mutate(f: impl FnOnce(&mut Obj)) {
    with_state(|st| {
        f(st);
        save(st);
    })
}

/// `resolvedServerUrl()`
pub fn resolved_server_url() -> String {
    with_state(|st| normalize_server_url(get_str(st, "serverUrl")))
}

// ---------------------------------------------------------------- token

fn b64url_lenient() -> &'static base64::engine::GeneralPurpose {
    static E: OnceLock<base64::engine::GeneralPurpose> = OnceLock::new();
    E.get_or_init(|| {
        let cfg = base64::engine::GeneralPurposeConfig::new()
            .with_encode_padding(false)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true);
        base64::engine::GeneralPurpose::new(&base64::alphabet::URL_SAFE, cfg)
    })
}

/// Node `Buffer.from(s, 'base64url')` (accepts either alphabet, padding optional).
fn decode_b64url(s: &str) -> Option<Vec<u8>> {
    let cleaned: String = s
        .chars()
        .take_while(|&c| c != '=')
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    b64url_lenient().decode(cleaned).ok()
}

/// `verifyToken(token)` — offline Ed25519 check, returns the payload object.
pub fn verify_token_with(token: &str, key: &ed25519_dalek::VerifyingKey) -> Option<Obj> {
    use ed25519_dalek::Verifier;
    let mut parts = token.split('.');
    let (h, p, s) = (parts.next()?, parts.next()?, parts.next()?);
    if h.is_empty() || p.is_empty() || s.is_empty() {
        return None;
    }
    let sig = ed25519_dalek::Signature::from_slice(&decode_b64url(s)?).ok()?;
    key.verify(format!("{h}.{p}").as_bytes(), &sig).ok()?;
    let payload = decode_b64url(p)?;
    match serde_json::from_str::<Value>(&String::from_utf8_lossy(&payload)).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn verify_token(token: &str) -> Option<Obj> {
    verify_token_with(token, public_key()?)
}

/// `maskKey(key)`
pub fn mask_key(key: Option<&str>) -> Option<String> {
    let key = key.filter(|k| !k.is_empty())?;
    if key == "freeappdevflow2026" {
        return Some(key.to_string());
    }
    let parts: Vec<&str> = key.split('-').collect();
    if parts.len() < 3 {
        return Some("****".into());
    }
    Some([parts[0], "****", "****", "****", parts[parts.len() - 1]].join("-"))
}

fn date_ms(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => parse_js_date_ms(s),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64),
        _ => None,
    }
}

/// `daysRemaining(expiresAt)`
fn days_remaining(expires_at: Option<&Value>, now_ms: i64) -> Option<Value> {
    let v = expires_at.filter(|v| js_truthy(v))?;
    let ms = date_ms(v)? - now_ms;
    if ms <= 0 {
        return Some(json!(0));
    }
    Some(json!((ms as f64 / 86_400_000.0).ceil() as i64))
}

/// Inputs of `getLicenseState()` that come from the environment.
pub struct Env<'a> {
    pub now_ms: i64,
    pub server_url: String,
    pub app_version: String,
    pub device_label: String,
    pub verify: &'a dyn Fn(&str) -> Option<Obj>,
}

/// `getLicenseState()` as a pure function of the persisted state.
pub fn compute_state(st: &Obj, env: &Env) -> Value {
    let signed_in = truthy(st, "signedIn");
    let mut base = Obj::new();
    base.insert("activated".into(), json!(false));
    base.insert("valid".into(), json!(false));
    base.insert("inGrace".into(), json!(false));
    base.insert("signedIn".into(), json!(signed_in));
    base.insert("guestMode".into(), json!(truthy(st, "guestMode") && !signed_in));
    base.insert("serverUrl".into(), json!(env.server_url));
    base.insert("appVersion".into(), json!(env.app_version));
    base.insert("deviceLabel".into(), json!(env.device_label));
    put(&mut base, "licenseKey", mask_key(get_str(st, "licenseKey")).map(Value::String));
    for k in ["email", "userName", "avatarUrl", "seatsUsed", "lastValidatedAt"] {
        put(&mut base, k, st.get(k).cloned());
    }

    let Some(token) = get_str(st, "token").filter(|t| !t.is_empty()) else {
        return Value::Object(base);
    };
    let Some(payload) = (env.verify)(token) else {
        return Value::Object(base);
    };

    let now = (env.now_ms as f64 / 1000.0).floor();
    // `payload.exp < now` (undefined → NaN → false)
    let exp = payload.get("exp").map(js_number).unwrap_or(f64::NAN);
    let expired = exp < now;
    let grace = payload.get("grace_until").filter(|v| !v.is_null()).map(js_number).unwrap_or(0.0);
    let in_grace = expired && grace > now;
    let expires_at = payload.get("expires_at").filter(|v| !v.is_null());
    let plan_expired = expires_at.and_then(date_ms).map(|ms| ms < env.now_ms).unwrap_or(false);

    let mut out = base;
    out.insert("activated".into(), json!(true));
    out.insert("valid".into(), json!((!expired || in_grace) && !plan_expired));
    out.insert("inGrace".into(), json!(in_grace));
    for (k, pk) in [
        ("plan", "plan"),
        ("tier", "tier"),
        ("entitlements", "entitlements"),
        ("seatLimit", "seats"),
        ("tokenExpiresAt", "exp"),
        ("graceUntil", "grace_until"),
        ("displayKey", "display_key"),
    ] {
        match payload.get(pk) {
            Some(v) => {
                out.insert(k.into(), v.clone());
            }
            None => {
                out.remove(k);
            }
        }
    }
    out.insert("expiresAt".into(), expires_at.cloned().unwrap_or(Value::Null));
    match days_remaining(expires_at, env.now_ms) {
        Some(d) => out.insert("daysRemaining".into(), d),
        None => out.remove("daysRemaining"),
    };
    let key = get_str(st, "licenseKey")
        .map(str::to_string)
        .or_else(|| payload.get("display_key").and_then(Value::as_str).map(str::to_string));
    match mask_key(key.as_deref()) {
        Some(m) => out.insert("licenseKey".into(), json!(m)),
        None => out.remove("licenseKey"),
    };
    Value::Object(out)
}

/// `getEnforcedEntitlements()` for a computed state.
pub fn enforced_entitlements(state: &Value, guest: bool) -> Entitlements {
    if guest {
        return guest_limits();
    }
    if state.get("valid").and_then(Value::as_bool) != Some(true) {
        return free_limits();
    }
    let plan = plan_of(state);
    map_entitlements(state.get("entitlements"), &plan)
}

/// `s.plan ?? s.tier ?? 'pro'`
pub fn plan_of(state: &Value) -> String {
    let pick = |k: &str| state.get(k).filter(|v| !v.is_null()).map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    });
    pick("plan").or_else(|| pick("tier")).unwrap_or_else(|| "pro".into())
}

/// `getLicenseState()` — also refreshes the cross-crate license snapshot.
pub fn get_license_state() -> Value {
    let (state, guest) = with_state(|st| {
        let server_url = normalize_server_url(get_str(st, "serverUrl"));
        let env = Env {
            now_ms: util::now_ms(),
            server_url,
            app_version: util::app_version(),
            device_label: platform::hostname(),
            verify: &verify_token,
        };
        (compute_state(st, &env), truthy(st, "guestMode") && !truthy(st, "signedIn"))
    });
    publish(&state, guest);
    state
}

fn publish(state: &Value, guest: bool) {
    devflow_core::license::publish(LicenseSnapshot {
        entitlements: enforced_entitlements(state, guest),
        guest,
        server_url: state.get("serverUrl").and_then(Value::as_str).unwrap_or_default().to_string(),
        state: state.clone(),
    });
}

/// `broadcastLicenseChanged()`
pub fn broadcast_license_changed() -> Value {
    let state = get_license_state();
    emit!("license:changed", state);
    state
}

/// `getUpdateChannel()` input: entitlements when valid && activated, else free.
pub fn update_entitlements() -> Entitlements {
    let s = get_license_state();
    let valid = s.get("valid").and_then(Value::as_bool) == Some(true);
    let activated = s.get("activated").and_then(Value::as_bool) == Some(true);
    if valid && activated {
        map_entitlements(s.get("entitlements"), &plan_of(&s))
    } else {
        free_limits()
    }
}

// ---------------------------------------------------------------- server calls

/// `friendlyError(code, status)`
pub fn friendly_error(code: Option<&Value>, status: u16) -> String {
    let code = code.and_then(Value::as_str);
    let mapped = match code {
        Some("invalid_credentials") => Some("Email or password is incorrect."),
        Some("license_not_found") => Some("License key not found."),
        Some("no_active_license") => {
            Some("This account has no active license. Start a trial or purchase a plan on the website.")
        }
        Some("seat_limit_reached") => {
            Some("All device seats are in use. Free a device from your account page on the website.")
        }
        Some("license_expired") => Some("This license has expired."),
        Some("device_not_activated") => Some("This device is not activated for the license."),
        Some("device_fingerprint_required") => Some("Device fingerprint missing."),
        Some("freeapp_provision_failed") => Some(
            "Could not activate your free app license. Contact support or try again after the site admin re-enables the Free App plan.",
        ),
        Some("freeapp_plan_missing") => Some("Free App plan is not configured on the server."),
        _ => None,
    };
    if let Some(m) = mapped {
        return m.to_string();
    }
    match code {
        Some(c) if c.starts_with("license_") => format!("License is {}.", c.replacen("license_", "", 1)),
        Some(c) => c.to_string(),
        None => format!("Server error (HTTP {status})"),
    }
}

const CONNECT_ERROR: &str = "Could not reach the DevTune server. Check the server URL or your connection.";

/// POST JSON → (status, json-or-{}). `Err` carries the user-facing message.
async fn post(pathname: &str, body: Value) -> Result<(u16, Value), String> {
    let base = resolved_server_url();
    let url = reqwest::Url::parse(&base).and_then(|b| b.join(pathname)).map_err(|_| "Invalid URL".to_string())?;
    let res = util::http()
        .post(url)
        .json(&body)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| CONNECT_ERROR.to_string())?;
    let status = res.status().as_u16();
    let json = res.json::<Value>().await.unwrap_or_else(|_| json!({}));
    Ok((status, json))
}

fn device_body(install_id: Option<Value>) -> Value {
    let mut d = Obj::new();
    d.insert("fingerprint".into(), json!(platform::fingerprint()));
    put(&mut d, "install_id", install_id);
    d.insert("label".into(), json!(platform::hostname()));
    d.insert("os_name".into(), json!("Windows"));
    d.insert("os_version".into(), json!(platform::os_release()));
    Value::Object(d)
}

fn result(ok: bool, error: Option<String>) -> Value {
    let mut m = Obj::new();
    m.insert("ok".into(), json!(ok));
    put(&mut m, "error", error.map(Value::String));
    m.insert("state".into(), get_license_state());
    Value::Object(m)
}

fn ok_result_with(state: Value) -> Value {
    json!({ "ok": true, "state": state })
}

fn truthy_field(v: &Value, k: &str) -> bool {
    v.get(k).map(js_truthy).unwrap_or(false)
}

/// `json.k ?? undefined` (null and missing both → None)
fn nn(v: &Value, k: &str) -> Option<Value> {
    v.get(k).filter(|x| !x.is_null()).cloned()
}

/// `activate(opts)`
pub async fn activate(opts: Value) -> Value {
    let install_id = with_state(|st| st.get("installId").cloned());
    let field = |k: &str| opts.get(k).filter(|v| js_truthy(v)).cloned();
    let mut body = Obj::new();
    put(&mut body, "email", field("email"));
    put(&mut body, "password", field("password"));
    put(&mut body, "license_key", field("licenseKey"));
    body.insert("app_version".into(), json!(util::app_version()));
    body.insert("device".into(), device_body(install_id));

    match post("/api/licensing/activate", Value::Object(body)).await {
        Err(e) => result(false, Some(e)),
        Ok((status, json)) => {
            if status != 200 || !truthy_field(&json, "ok") {
                return result(false, Some(friendly_error(json.get("error"), status)));
            }
            mutate(|st| {
                set(st, "token", json.get("token").cloned());
                let key = nn(&json, "license_key").or_else(|| nn(&opts, "licenseKey")).or_else(|| st.get("licenseKey").cloned());
                set(st, "licenseKey", key);
                if let Some(email) = field("email") {
                    st.insert("email".into(), email);
                }
                st.insert("lastValidatedAt".into(), json!(util::now_ms()));
            });
            broadcast_license_changed();
            result(true, None)
        }
    }
}

/// `refresh()`
pub async fn refresh() -> Value {
    let (key, signed_in) = with_state(|st| (get_str(st, "licenseKey").filter(|s| !s.is_empty()).map(str::to_string), truthy(st, "signedIn")));
    let Some(key) = key else {
        if signed_in {
            return result(true, None);
        }
        return result(false, Some("Not signed in — use Sign in with DevTune.".into()));
    };
    let body = json!({ "license_key": key, "device_fingerprint": platform::fingerprint() });
    match post("/api/licensing/validate", body).await {
        Err(e) => result(false, Some(e)),
        Ok((status, json)) => {
            if status != 200 || !truthy_field(&json, "valid") {
                if status == 403 || status == 404 {
                    clear_license();
                }
                return result(false, Some(friendly_error(json.get("error"), status)));
            }
            mutate(|st| {
                set(st, "token", json.get("token").cloned());
                st.insert("lastValidatedAt".into(), json!(util::now_ms()));
            });
            broadcast_license_changed();
            result(true, None)
        }
    }
}

fn state_valid(s: &Value) -> bool {
    s.get("valid").and_then(Value::as_bool) == Some(true)
}

/// `pollValidateIfLicensed()`
pub async fn poll_validate_if_licensed() {
    let licensed = with_state(|st| truthy(st, "token") && truthy(st, "licenseKey"));
    if !licensed {
        return;
    }
    let before = get_license_state();
    let _ = refresh().await;
    let after = get_license_state();
    let after_signed_in = after.get("signedIn").and_then(Value::as_bool) == Some(true);
    if state_valid(&before) && !state_valid(&after) && !after_signed_in {
        broadcast_license_changed();
    }
}

/// `startOAuthSignIn()`
pub async fn start_oauth_sign_in() -> Value {
    match crate::oauth::run_oauth_loopback(&resolved_server_url()).await {
        Ok((code, state)) => complete_oauth_exchange(&code, &state).await,
        Err(e) => result(false, Some(e)),
    }
}

/// `completeOAuthExchange(code, state)`
pub async fn complete_oauth_exchange(code: &str, state: &str) -> Value {
    let install_id = with_state(|st| st.get("installId").cloned());
    let body = json!({
        "code": code,
        "state": state,
        "app_version": util::app_version(),
        "device": device_body(install_id),
    });
    match post("/api/oauth/device/exchange", body).await {
        Err(e) => result(false, Some(e)),
        Ok((status, json)) => {
            if status == 409 && json.get("error").and_then(Value::as_str) == Some("seat_limit_reached") {
                return result(false, Some(friendly_error(json.get("error"), status)));
            }
            if status != 200 || !truthy_field(&json, "ok") {
                return result(false, Some(friendly_error(json.get("error"), status)));
            }
            let user = json.get("user").filter(|u| !u.is_null());
            mutate(|st| {
                st.insert("signedIn".into(), json!(true));
                st.remove("guestMode");
                set(st, "userName", user.and_then(|u| u.get("name")).cloned());
                set(st, "email", user.and_then(|u| u.get("email")).cloned());
                set(st, "avatarUrl", user.and_then(|u| nn(u, "avatar_url")));
                st.insert("lastValidatedAt".into(), json!(util::now_ms()));
                if truthy_field(&json, "token") {
                    set(st, "token", json.get("token").cloned());
                    set(st, "licenseKey", json.get("license_key").cloned());
                    set(st, "deviceId", json.get("device_id").cloned());
                    let seats = json.get("seats").filter(|s| !s.is_null());
                    set(st, "seatsUsed", seats.and_then(|s| s.get("used")).cloned());
                } else {
                    for k in ["token", "licenseKey", "deviceId", "seatsUsed"] {
                        st.remove(k);
                    }
                }
            });
            broadcast_license_changed();
            result(true, None)
        }
    }
}

/// `signOutDevice()`
pub async fn sign_out_device() -> Value {
    let (key, device_id) = with_state(|st| {
        (get_str(st, "licenseKey").filter(|s| !s.is_empty()).map(str::to_string), st.get("deviceId").cloned())
    });
    let Some(key) = key else {
        clear_license();
        return result(true, None);
    };
    let mut body = Obj::new();
    body.insert("license_key".into(), json!(key));
    body.insert("device_fingerprint".into(), json!(platform::fingerprint()));
    put(&mut body, "device_id", device_id);
    match post("/api/licensing/deactivate-device", Value::Object(body)).await {
        Err(_) => result(false, Some("Sign out requires an internet connection. Connect and try again.".into())),
        Ok((status, json)) => {
            if status != 200 || !truthy_field(&json, "ok") {
                let mut e = friendly_error(json.get("error"), status);
                if e.is_empty() {
                    e = "Could not deactivate device online.".into();
                }
                return result(false, Some(e));
            }
            ok_result_with(clear_license())
        }
    }
}

const SESSION_KEYS: [&str; 9] =
    ["token", "licenseKey", "email", "userName", "avatarUrl", "deviceId", "signedIn", "seatsUsed", "lastValidatedAt"];

/// `clearLicense()`
pub fn clear_license() -> Value {
    mutate(|st| {
        for k in SESSION_KEYS {
            st.remove(k);
        }
        st.remove("guestMode");
    });
    broadcast_license_changed();
    get_license_state()
}

/// `setServerUrl(url)` — invalid input keeps the previous URL.
pub fn set_server_url(url: Option<&str>) -> Value {
    if let Some(u) = url.and_then(|u| reqwest::Url::parse(u).ok()) {
        if u.scheme() == "http" || u.scheme() == "https" {
            let origin = u.origin().ascii_serialization();
            mutate(|st| {
                st.insert("serverUrl".into(), json!(normalize_server_url(Some(&origin))));
            });
        }
    }
    get_license_state()
}

/// `refreshIfDue()` — revalidate when the last check is older than 24 h.
pub async fn refresh_if_due() {
    let due = with_state(|st| {
        if !truthy(st, "token") || !truthy(st, "licenseKey") {
            return false;
        }
        let last = st.get("lastValidatedAt").map(js_number).unwrap_or(f64::NAN);
        let fresh = truthy(st, "lastValidatedAt") && (util::now_ms() as f64 - last) < 86_400_000.0;
        !fresh
    });
    if due {
        let _ = refresh().await;
    }
}

/// `enterGuestMode()`
pub fn enter_guest_mode() -> Value {
    mutate(|st| {
        st.insert("guestMode".into(), json!(true));
        for k in SESSION_KEYS {
            st.remove(k);
        }
    });
    broadcast_license_changed()
}

/// `exitGuestMode()`
pub fn exit_guest_mode() -> Value {
    let was_guest = with_state(|st| truthy(st, "guestMode"));
    if !was_guest {
        return get_license_state();
    }
    mutate(|st| {
        st.remove("guestMode");
    });
    broadcast_license_changed()
}

// ---------------------------------------------------------------- wiring

fn poll_task() -> &'static Mutex<Option<tokio::task::JoinHandle<()>>> {
    static T: OnceLock<Mutex<Option<tokio::task::JoinHandle<()>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

pub fn register() {
    handle("license:state", |_a: Args| async move { Ok(get_license_state()) });
    handle("license:activate", |a: Args| async move {
        let opts = a.opt::<Value>(0).unwrap_or_else(|| json!({}));
        Ok(activate(opts).await)
    });
    handle("license:refresh", |_a: Args| async move { Ok(refresh().await) });
    handle("license:clear", |_a: Args| async move { Ok(clear_license()) });
    handle("license:setServerUrl", |a: Args| async move { Ok(set_server_url(a.opt_str(0).as_deref())) });
    handle("auth:start", |_a: Args| async move { Ok(start_oauth_sign_in().await) });
    handle("auth:guest", |_a: Args| async move { Ok(enter_guest_mode()) });
    handle("auth:exitGuest", |_a: Args| async move { Ok(exit_guest_mode()) });
    handle("auth:signOut", |_a: Args| async move { Ok(sign_out_device().await) });
    handle("auth:status", |_a: Args| async move { Ok(get_license_state()) });
    handle("license:poll", |_a: Args| async move {
        poll_validate_if_licensed().await;
        Ok(Value::Null)
    });

    // attachLicenseFocusHandler: revalidate whenever the window regains focus
    devflow_core::subscribe("app:focused", |_args| {
        crate::spawn(poll_validate_if_licensed());
    });

    // load the saved state synchronously and publish the first snapshot
    get_license_state();
}

/// `startLicensePolling()` + `refreshIfDue()`
pub fn start() {
    let mut g = poll_task().lock();
    if g.is_some() {
        return;
    }
    *g = Some(tokio::spawn(async {
        refresh_if_due().await;
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(60),
            Duration::from_secs(60),
        );
        loop {
            tick.tick().await;
            poll_validate_if_licensed().await;
            // keep the shared snapshot current across token/plan expiry
            get_license_state();
        }
    }));
}

/// `stopLicensePolling()`
pub fn shutdown() {
    if let Some(h) = poll_task().lock().take() {
        h.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn token(payload: Value) -> String {
        let e = &base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let h = e.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
        let p = e.encode(payload.to_string());
        let sig = key().sign(format!("{h}.{p}").as_bytes());
        format!("{h}.{p}.{}", e.encode(sig.to_bytes()))
    }

    fn env_with<'a>(now_ms: i64, verify: &'a dyn Fn(&str) -> Option<Obj>) -> Env<'a> {
        Env {
            now_ms,
            server_url: "https://devtune.app".into(),
            app_version: "1.2.3".into(),
            device_label: "Box".into(),
            verify,
        }
    }

    #[test]
    fn public_key_parses() {
        assert!(public_key().is_some());
    }

    #[test]
    fn masks_keys() {
        assert_eq!(mask_key(None), None);
        assert_eq!(mask_key(Some("")), None);
        assert_eq!(mask_key(Some("freeappdevflow2026")).as_deref(), Some("freeappdevflow2026"));
        assert_eq!(mask_key(Some("AB-CD")).as_deref(), Some("****"));
        assert_eq!(mask_key(Some("DVF-1111-2222-3333-A1B2")).as_deref(), Some("DVF-****-****-****-A1B2"));
    }

    #[test]
    fn server_url_normalization() {
        std::env::remove_var("DEVTUNE_URL");
        assert_eq!(normalize_server_url(Some(" https://x.dev/// ")), "https://x.dev");
        assert_eq!(normalize_server_url(Some("")), "https://devtune.app");
        assert_eq!(normalize_server_url(Some("https://devtune-website.vercel.app")), "https://devtune.app");
        assert_eq!(normalize_server_url(Some("https://my-devtune-preview.vercel.app/")), "https://devtune.app");
        assert_eq!(normalize_server_url(Some("https://other.vercel.app")), "https://other.vercel.app");
    }

    #[test]
    fn friendly_errors() {
        assert_eq!(friendly_error(Some(&json!("license_expired")), 403), "This license has expired.");
        assert_eq!(friendly_error(Some(&json!("license_revoked")), 403), "License is revoked.");
        assert_eq!(friendly_error(Some(&json!("weird")), 500), "weird");
        assert_eq!(friendly_error(None, 502), "Server error (HTTP 502)");
    }

    #[test]
    fn token_verification() {
        let vk = key().verifying_key();
        let t = token(json!({ "plan": "pro", "exp": 10 }));
        assert_eq!(verify_token_with(&t, &vk).unwrap()["plan"], "pro");
        let mut bad = t.clone();
        bad.push('A');
        assert!(verify_token_with(&bad, &vk).is_none());
        assert!(verify_token_with("a.b", &vk).is_none());
        // the real DevTune key must not accept our test signature
        assert!(verify_token(&t).is_none());
    }

    #[test]
    fn state_without_token() {
        let mut st = Obj::new();
        st.insert("serverUrl".into(), json!("https://devtune.app"));
        st.insert("guestMode".into(), json!(true));
        st.insert("email".into(), json!(null));
        let none = |_: &str| None;
        let s = compute_state(&st, &env_with(0, &none));
        assert_eq!(s["activated"], false);
        assert_eq!(s["guestMode"], true);
        assert_eq!(s["signedIn"], false);
        assert_eq!(s["deviceLabel"], "Box");
        assert!(s.get("email").unwrap().is_null(), "null survives like JSON.stringify");
        assert!(s.get("licenseKey").is_none());
        assert_eq!(enforced_entitlements(&s, true).plan, "guest");
        assert_eq!(enforced_entitlements(&s, false).plan, "free");
    }

    #[test]
    fn state_with_valid_and_expired_tokens() {
        let vk = key().verifying_key();
        let verify = move |t: &str| verify_token_with(t, &vk);
        let now_ms = 1_700_000_000_000i64;
        let now = now_ms / 1000;
        let mut st = Obj::new();
        st.insert("signedIn".into(), json!(true));
        st.insert("licenseKey".into(), json!("DVF-AAAA-BBBB-CCCC-DDDD"));
        st.insert(
            "token".into(),
            json!(token(json!({
                "plan": "pro", "tier": "pro", "exp": now + 3600, "seats": 3,
                "entitlements": { "max_projects": "unlimited", "beta_channel": "true" },
                "expires_at": "2099-01-01T00:00:00.000Z", "display_key": "X"
            }))),
        );
        let s = compute_state(&st, &env_with(now_ms, &verify));
        assert_eq!(s["activated"], true);
        assert_eq!(s["valid"], true);
        assert_eq!(s["inGrace"], false);
        assert_eq!(s["seatLimit"], 3);
        assert_eq!(s["licenseKey"], "DVF-****-****-****-DDDD");
        assert!(s["daysRemaining"].as_i64().unwrap() > 1000);
        let e = enforced_entitlements(&s, false);
        assert_eq!(e.max_projects, devflow_core::types::UNLIMITED);
        assert!(e.beta_channel);

        // expired but inside grace
        st.insert(
            "token".into(),
            json!(token(json!({ "plan": "pro", "exp": now - 10, "grace_until": now + 100 }))),
        );
        let s = compute_state(&st, &env_with(now_ms, &verify));
        assert_eq!((s["valid"].clone(), s["inGrace"].clone()), (json!(true), json!(true)));
        assert!(s["expiresAt"].is_null());
        assert!(s.get("daysRemaining").is_none());

        // plan expired
        st.insert(
            "token".into(),
            json!(token(json!({ "plan": "pro", "exp": now + 10, "expires_at": "2000-01-01T00:00:00Z" }))),
        );
        let s = compute_state(&st, &env_with(now_ms, &verify));
        assert_eq!(s["valid"], false);
        assert_eq!(s["daysRemaining"], 0);
        assert_eq!(enforced_entitlements(&s, false).plan, "free");
    }

    #[test]
    fn plan_fallbacks() {
        assert_eq!(plan_of(&json!({ "plan": null, "tier": "team" })), "team");
        assert_eq!(plan_of(&json!({})), "pro");
    }
}
