//! New-project scaffolder — port of `electron/ipc/scaffold.ts`.
//!
//! Channels: `scaffold:create`, `scaffold:cancel`, `scaffold:input`.
//! Event: `scaffold:log` (`LogLine`).

pub mod exec;
pub mod files;
pub mod plugins;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use devflow_core::types::{Entitlements, Project};
use devflow_core::{handle, handle_blocking, json, license, store, Args, Value};
use devflow_sys::framework::js_truthy;
use devflow_sys::pm_adapter::{
    add_packages_command, electron_scaffold_command, install_dependencies_command, is_package_manager,
    next_scaffold_command, normalize_scaffold_version, package_manager_executable, package_manager_meta,
    payload_scaffold_command, render_command, strapi_scaffold_command, vite_scaffold_command,
};
use devflow_sys::{LogLine, LogStream, PackageManager};
use regex::Regex;
use serde::Serialize;

use crate::text::{is_absolute_win, win_join};
use exec::{run, run_pty, SCAFFOLD_TIMEOUT};

/// `log(text, stream)` → `scaffold:log` event.
pub(crate) fn slog(text: impl Into<String>, stream: LogStream) {
    devflow_core::emit!("scaffold:log", LogLine::now(stream, text));
}

static IN_PROGRESS: AtomicBool = AtomicBool::new(false);

fn in_progress() -> bool {
    IN_PROGRESS.load(Ordering::SeqCst)
}

/// `ScaffoldResult`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
}

impl ScaffoldResult {
    fn fail(error: impl Into<String>) -> Self {
        Self { ok: false, project: None, error: Some(error.into()), cancelled: None }
    }
    fn cancelled() -> Self {
        Self { ok: false, project: None, error: Some("Installation cancelled".into()), cancelled: Some(true) }
    }
}

/// The renderer's `ScaffoldOptions`, after the shape checks of `scaffold()`.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub framework: String,
    pub cms: String,
    pub name: String,
    pub parent_dir: String,
    pub preferred_port: Option<u16>,
    pub plugins: Vec<Value>,
    pub typescript: bool,
    pub tailwind: bool,
    package_manager: Value,
    scaffold_version: Value,
}

const VALID_FRAMEWORKS: [&str; 5] = ["next", "vite-react", "vite-vue", "vite-vanilla", "electron"];
const VALID_CMS: [&str; 4] = ["none", "payload", "strapi", "decap"];

fn name_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9._-]*$").expect("static regex"))
}

/// The request validation of `scaffold()` that does not depend on the
/// license or the machine (same order and messages as TS).
pub fn parse_request(opts: &Value) -> Result<Request, String> {
    let empty = serde_json::Map::new();
    let o = match opts {
        Value::Object(m) => m,
        // arrays are objects in JS: they pass the first check and fail the next
        Value::Array(_) => &empty,
        _ => return Err("Invalid project setup request.".into()),
    };
    let s = |k: &str| o.get(k).and_then(Value::as_str);
    let framework = s("framework").filter(|f| VALID_FRAMEWORKS.contains(f));
    let cms = s("cms").filter(|c| VALID_CMS.contains(c));
    let (Some(framework), Some(cms)) = (framework, cms) else {
        return Err("Unsupported framework or CMS selection.".into());
    };
    let Some(name) = s("name").filter(|n| name_re().is_match(n)) else {
        return Err("Invalid project name. Use lowercase letters, numbers, dots, dashes, or underscores.".into());
    };
    let Some(parent_dir) = s("parentDir").filter(|p| is_absolute_win(p)) else {
        return Err("Choose a valid absolute parent folder.".into());
    };
    // `opts.preferredPort !== undefined` — a present null (JSON of NaN) is invalid too
    let preferred_port = match o.get("preferredPort") {
        None => None,
        Some(v) => {
            let n = v.as_f64().filter(|n| n.fract() == 0.0 && (1.0..=65535.0).contains(n));
            match n {
                Some(n) => Some(n as u16),
                None => return Err("Preferred port must be between 1 and 65535.".into()),
            }
        }
    };
    let plugins = match o.get("plugins") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return Err("Invalid add-on selection.".into()),
    };
    let get = |k: &str| o.get(k).cloned().unwrap_or(Value::Null);
    Ok(Request {
        framework: framework.to_string(),
        cms: cms.to_string(),
        name: name.to_string(),
        parent_dir: parent_dir.to_string(),
        preferred_port,
        plugins,
        typescript: js_truthy(&get("typescript")),
        tailwind: js_truthy(&get("tailwind")),
        package_manager: get("packageManager"),
        scaffold_version: get("scaffoldVersion"),
    })
}

/// Guest / plan checks of `scaffold()`.
pub fn check_entitlements(req: &Request, guest: bool, limits: &Entitlements, project_count: usize) -> Result<(), String> {
    if guest {
        return Err(license::GUEST_ACTION_ERROR.into());
    }
    if project_count >= limits.max_projects as usize {
        return Err(format!(
            "Free plan is limited to {} projects. Upgrade on the DevTune website to create more.",
            limits.max_projects
        ));
    }
    if req.cms != "none" && !limits.premium_templates {
        return Err("CMS project templates (Payload, Strapi, Decap) require a Pro license or an active trial.".into());
    }
    Ok(())
}

/// Package manager + generator version checks of `scaffold()`.
pub fn resolve_tooling(req: &Request) -> Result<(PackageManager, String), String> {
    // Older renderer previews did not send this field: npm is the explicit fallback.
    let requested = if req.package_manager.is_null() { json!("npm") } else { req.package_manager.clone() };
    if !is_package_manager(&requested) {
        return Err("Unsupported package manager.".into());
    }
    let pm = requested.as_str().and_then(PackageManager::parse).unwrap_or_default();
    let Some(version) = normalize_scaffold_version(&req.scaffold_version) else {
        return Err("Invalid stack version. Use a version or release tag such as latest, 15, 6.2.0, or canary.".into());
    };
    if req.cms == "payload" && pm == PackageManager::Bun {
        return Err("Payload projects currently support npm, pnpm, or Yarn. Choose a supported manager.".into());
    }
    Ok((pm, version))
}

/// Vite template for the framework/language combination.
pub fn vite_template(framework: &str, typescript: bool) -> &'static str {
    match (framework, typescript) {
        ("vite-react", true) => "react-ts",
        ("vite-react", false) => "react",
        ("vite-vue", true) => "vue-ts",
        ("vite-vue", false) => "vue",
        (_, true) => "vanilla-ts",
        (_, false) => "vanilla",
    }
}

/// `create-next-app` flags.
pub fn next_flags(typescript: bool, tailwind: bool) -> Vec<&'static str> {
    vec![
        if typescript { "--typescript" } else { "--javascript" },
        if tailwind { "--tailwind" } else { "--no-tailwind" },
        "--eslint",
        "--app",
        "--no-src-dir",
        "--import-alias",
        "@/*",
    ]
}

/// `runFailure(code, interactiveError, exitError)`.
fn run_failure(code: i64, interactive_error: &str, exit_error: &str) -> Option<ScaffoldResult> {
    if exec::cancelled() {
        return Some(ScaffoldResult::cancelled());
    }
    if code == 130 {
        return Some(ScaffoldResult::fail(interactive_error));
    }
    if code != 0 {
        return Some(ScaffoldResult::fail(exit_error));
    }
    None
}

struct Ctx {
    req: Request,
    pm: PackageManager,
    version: String,
    pm_version: String,
    project_dir: PathBuf,
}

async fn add_packages(ctx: &Ctx, packages: &[&str], dev: bool) -> Result<i64, String> {
    let cmd = render_command(&add_packages_command(ctx.pm, packages, dev));
    run(&cmd, &ctx.project_dir, SCAFFOLD_TIMEOUT).await
}

async fn apply_prettier(ctx: &Ctx) -> Result<i64, String> {
    let code = add_packages(ctx, &["prettier"], true).await?;
    if code != 0 {
        return Ok(code);
    }
    files::write_prettierrc(&ctx.project_dir)?;
    files::patch_package_scripts(&ctx.project_dir, &[("format", "prettier --write .")])?;
    Ok(0)
}

async fn apply_eslint(ctx: &Ctx) -> Result<i64, String> {
    let vue = ctx.req.framework == "vite-vue";
    let packages: &[&str] = if vue {
        &["eslint", "@eslint/js", "typescript-eslint", "eslint-plugin-vue", "vue-eslint-parser", "globals"]
    } else {
        &["eslint", "@eslint/js", "typescript-eslint", "eslint-plugin-react-hooks", "eslint-plugin-react-refresh", "globals"]
    };
    let code = add_packages(ctx, packages, true).await?;
    if code != 0 {
        return Ok(code);
    }
    files::write_eslint_config(&ctx.project_dir, vue)?;
    files::patch_package_scripts(&ctx.project_dir, &[("lint", "eslint .")])?;
    Ok(0)
}

async fn apply_vitest(ctx: &Ctx) -> Result<i64, String> {
    let packages: &[&str] = match ctx.req.framework.as_str() {
        "vite-vue" => &["vitest", "@vue/test-utils", "jsdom"],
        "vite-vanilla" => &["vitest", "jsdom"],
        "vite-react" | "next" | "electron" => &["vitest", "jsdom", "@testing-library/react", "@testing-library/jest-dom"],
        _ => return Ok(0),
    };
    let code = add_packages(ctx, packages, true).await?;
    if code != 0 {
        return Ok(code);
    }
    files::write_vitest_config(&ctx.project_dir)?;
    files::patch_package_scripts(&ctx.project_dir, &[("test", "vitest"), ("test:ui", "vitest --ui")])?;
    Ok(0)
}

async fn apply_plugin(ctx: &Ctx, id: &str) -> Result<i64, String> {
    match id {
        "prettier" => apply_prettier(ctx).await,
        "eslint" => apply_eslint(ctx).await,
        "vitest" => apply_vitest(ctx).await,
        "react-router" => add_packages(ctx, &["react-router-dom"], false).await,
        "pinia" => add_packages(ctx, &["pinia"], false).await,
        "lucide" if ctx.req.framework == "vite-vue" => add_packages(ctx, &["lucide-vue-next"], false).await,
        "lucide" => add_packages(ctx, &["lucide-react"], false).await,
        "zustand" => add_packages(ctx, &["zustand"], false).await,
        "tanstack-query" => add_packages(ctx, &["@tanstack/react-query"], false).await,
        _ => Ok(0),
    }
}

async fn apply_plugins(ctx: &Ctx) -> Result<Option<String>, String> {
    for id in plugins::normalize_plugins(&ctx.req.plugins, &ctx.req.framework, &ctx.req.cms) {
        slog(format!("Installing add-on: {id}..."), LogStream::Sys);
        let code = apply_plugin(ctx, &id).await?;
        if code != 0 {
            return Ok(Some(format!("Add-on \"{id}\" setup exited with code {code}")));
        }
        slog(format!("Add-on ready: {id}"), LogStream::Sys);
    }
    Ok(None)
}

/// Stage 2 for Vite/Electron: `<pm> install` then optional Tailwind packages.
async fn install_deps_and_tailwind(ctx: &Ctx, electron: bool) -> Result<Option<ScaffoldResult>, String> {
    slog("Stage 2/4: Installing dependencies...", LogStream::Sys);
    let install_cmd = render_command(&install_dependencies_command(ctx.pm));
    let code = run(&install_cmd, &ctx.project_dir, SCAFFOLD_TIMEOUT).await?;
    if let Some(fail) =
        run_failure(code, &format!("{install_cmd} was interrupted."), &format!("{install_cmd} exited with code {code}"))
    {
        return Ok(Some(fail));
    }
    if ctx.req.tailwind {
        let code = add_packages(ctx, &["tailwindcss", "@tailwindcss/vite"], false).await?;
        if let Some(fail) =
            run_failure(code, "tailwind install was interrupted.", &format!("tailwind install exited with code {code}"))
        {
            return Ok(Some(fail));
        }
        if electron {
            files::add_tailwind_to_electron(&ctx.project_dir)?;
        } else {
            files::add_tailwind_to_vite(&ctx.project_dir)?;
        }
    }
    Ok(None)
}

/// The `try { … }` body of `scaffold()`: `Ok(Some(result))` is an early
/// return, `Ok(None)` continues with the import, `Err` is a thrown error.
async fn pipeline(ctx: &Ctx) -> Result<Option<ScaffoldResult>, String> {
    let req = &ctx.req;
    let parent = Path::new(&req.parent_dir);
    let (pm, name, version) = (ctx.pm, req.name.as_str(), ctx.version.as_str());

    if req.cms == "payload" {
        slog("Stage 1/4: Scaffolding Payload CMS project...", LogStream::Sys);
        // Payload is a code-first CMS embedded in its own Next.js app (TypeScript only).
        // --db-connection-string and --no-agent are required even with -y: without
        // them the CLI stops at "Enter SQLite connection string" / "Select a coding agent".
        let code = run_pty(&render_command(&payload_scaffold_command(pm, name, version)), parent, SCAFFOLD_TIMEOUT).await?;
        if let Some(f) = run_failure(
            code,
            "create-payload-app stopped on a question that was left unanswered.",
            &format!("create-payload-app exited with code {code}"),
        ) {
            return Ok(Some(f));
        }
    } else if req.cms == "strapi" {
        slog("Stage 1/4: Scaffolding Strapi CMS project...", LogStream::Sys);
        // Strapi is a standalone headless CMS service (default port 1337)
        let cmd = render_command(&strapi_scaffold_command(pm, name, req.typescript, version));
        let code = run_pty(&cmd, parent, SCAFFOLD_TIMEOUT).await?;
        if let Some(f) = run_failure(
            code,
            "create-strapi-app stopped on a question that was left unanswered.",
            &format!("create-strapi-app exited with code {code}"),
        ) {
            return Ok(Some(f));
        }
    } else if req.framework == "next" {
        slog("Stage 1/4: Scaffolding Next.js project...", LogStream::Sys);
        let flags = next_flags(req.typescript, req.tailwind);
        let code = run_pty(&render_command(&next_scaffold_command(pm, name, &flags, version)), parent, SCAFFOLD_TIMEOUT).await?;
        if let Some(f) = run_failure(
            code,
            "create-next-app stopped on a question that was left unanswered.",
            &format!("create-next-app exited with code {code}"),
        ) {
            return Ok(Some(f));
        }
    } else if req.framework == "electron" {
        slog("Stage 1/4: Scaffolding Electron project...", LogStream::Sys);
        let template = if req.typescript { "react-ts" } else { "react" };
        // --skip disables updater/mirror prompts in the quick-start generator.
        let cmd = render_command(&electron_scaffold_command(pm, name, template, version));
        let code = run_pty(&cmd, parent, SCAFFOLD_TIMEOUT).await?;
        if let Some(f) = run_failure(
            code,
            "create-electron stopped on a question (framework/updater/mirror) that was left unanswered.",
            &format!("create-electron exited with code {code}"),
        ) {
            return Ok(Some(f));
        }
        if let Some(f) = install_deps_and_tailwind(ctx, true).await? {
            return Ok(Some(f));
        }
    } else {
        slog("Stage 1/4: Scaffolding Vite project...", LogStream::Sys);
        let template = vite_template(&req.framework, req.typescript);
        let cmd = render_command(&vite_scaffold_command(pm, name, template, version));
        let code = run_pty(&cmd, parent, SCAFFOLD_TIMEOUT).await?;
        if let Some(f) = run_failure(
            code,
            "create-vite stopped on a question that was left unanswered.",
            &format!("create-vite exited with code {code}"),
        ) {
            return Ok(Some(f));
        }
        if let Some(f) = install_deps_and_tailwind(ctx, false).await? {
            return Ok(Some(f));
        }
    }

    // The create tool reported success but never produced the project folder —
    // running the add-on installs with a non-existent cwd used to surface as a
    // cryptic "spawn cmd.exe ENOENT". Fail clearly instead.
    if !ctx.project_dir.exists() {
        return Ok(Some(ScaffoldResult::fail(format!(
            "The scaffolding tool finished without creating \"{}\" at {}. It likely failed above — check the terminal logs.",
            req.name,
            ctx.project_dir.display()
        ))));
    }

    // Pin the selected manager so future imports and every later DevFlow
    // command resolve the same tool instead of guessing from a missing lockfile.
    files::patch_package_manager(&ctx.project_dir, &format!("{}@{}", pm.as_str(), ctx.pm_version))?;

    if req.cms == "decap" {
        slog("Stage 3/4: Adding Decap CMS files...", LogStream::Sys);
        files::add_decap_cms(&ctx.project_dir, &req.framework)?;
    }

    slog("Stage 3/4: Installing add-ons...", LogStream::Sys);
    if let Some(err) = apply_plugins(ctx).await? {
        return Ok(Some(ScaffoldResult::fail(err)));
    }
    if exec::cancelled() {
        return Ok(Some(ScaffoldResult::cancelled()));
    }
    Ok(None)
}

/// `cleanupPartialProject(projectDir)`.
async fn cleanup_partial_project(project_dir: PathBuf) {
    if !project_dir.exists() {
        return;
    }
    let dir = project_dir.clone();
    let res = tokio::task::spawn_blocking(move || {
        // the killed CLI may still hold handles for a moment — retry briefly
        let mut last = Ok(());
        for attempt in 0..4 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(250));
            }
            last = std::fs::remove_dir_all(&dir);
            if last.is_ok() || !dir.exists() {
                return Ok(());
            }
        }
        last
    })
    .await
    .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
    match res {
        Ok(()) => slog(format!("Removed incomplete project folder: {}", project_dir.display()), LogStream::Sys),
        Err(e) => slog(format!("Could not remove folder: {e}"), LogStream::Err),
    }
}

/// Result of `internal:projects.importFromPath`.
#[derive(Debug, serde::Deserialize)]
struct ImportResult {
    ok: bool,
    #[serde(default)]
    project: Option<Value>,
    #[serde(default)]
    error: Option<String>,
}

/// `scaffold(opts)`. `Err` only where the TS handler threw (creating the parent folder).
pub async fn scaffold(opts: Value) -> Result<ScaffoldResult, String> {
    let req = match parse_request(&opts) {
        Ok(r) => r,
        Err(e) => return Ok(ScaffoldResult::fail(e)),
    };
    let limits = license::entitlements();
    if let Err(e) = check_entitlements(&req, license::is_guest(), &limits, store::projects().len()) {
        return Ok(ScaffoldResult::fail(e));
    }
    let (pm, version) = match resolve_tooling(&req) {
        Ok(v) => v,
        Err(e) => return Ok(ScaffoldResult::fail(e)),
    };
    let meta = package_manager_meta(pm);
    let Some(pm_version) = exec::detect_package_manager_version(package_manager_executable(pm)).await else {
        return Ok(ScaffoldResult::fail(format!(
            "{} is not available in PATH. Install it from Apps & Tools, then retry.",
            meta.name
        )));
    };
    slog(format!("Using {} v{pm_version}; scaffold generator {version}", meta.name), LogStream::Sys);

    let project_dir = PathBuf::from(win_join(&req.parent_dir, &req.name));
    if project_dir.exists() {
        return Ok(ScaffoldResult::fail(format!("Folder already exists: {}", project_dir.display())));
    }
    let parent = req.parent_dir.clone();
    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&parent))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("mkdir '{}': {e}", req.parent_dir))?;

    exec::reset_cancelled();
    IN_PROGRESS.store(true, Ordering::SeqCst);
    let ctx = Ctx { req, pm, version, pm_version, project_dir };

    let outcome = pipeline(&ctx).await;

    // finally { … }
    IN_PROGRESS.store(false, Ordering::SeqCst);
    exec::forget_child();
    if exec::cancelled() {
        cleanup_partial_project(ctx.project_dir.clone()).await;
    }
    match outcome {
        Ok(Some(early)) => return Ok(early),
        Ok(None) => {}
        Err(_) if exec::cancelled() => return Ok(ScaffoldResult::cancelled()),
        Err(e) => return Ok(ScaffoldResult::fail(e)),
    }

    slog("Stage 4/4: Importing project into DevFlow...", LogStream::Sys);
    let dir = ctx.project_dir.to_string_lossy().into_owned();
    let imported = devflow_core::call("internal:projects.importFromPath", vec![json!(dir)])
        .await
        .and_then(|v| serde_json::from_value::<ImportResult>(v).map_err(|e| e.to_string()));
    let imported = match imported {
        Ok(r) => r,
        Err(e) => return Ok(ScaffoldResult::fail(e)),
    };
    let project_id = imported
        .project
        .as_ref()
        .filter(|_| imported.ok)
        .and_then(|p| p.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let Some(project_id) = project_id else {
        return Ok(ScaffoldResult { ok: false, project: None, error: imported.error, cancelled: None });
    };
    if let Some(port) = ctx.req.preferred_port {
        let mut patch = serde_json::Map::new();
        patch.insert("preferredPort".into(), json!(port));
        store::update_project(&project_id, &patch);
        // The import already broadcast the project list WITHOUT the port; send
        // it again so the UI (project list, settings form) shows the chosen
        // port — otherwise saving the stale settings form would clear it.
        devflow_core::emit!("projects:changed", store::projects());
    }
    slog("Done.", LogStream::Sys);
    Ok(ScaffoldResult { ok: true, project: store::project(&project_id), error: None, cancelled: None })
}

/// `scaffold:input` — echo + write into the running CLI's terminal.
fn input(data: &Value) -> Value {
    let Some(data) = data.as_str().filter(|_| in_progress()) else {
        return json!({ "ok": false });
    };
    // Echo it so the panel reads like a real terminal session.
    let shown = data.trim_end_matches(['\r', '\n']);
    if !shown.is_empty() {
        slog(format!("> {shown}"), LogStream::Sys);
    }
    json!({ "ok": exec::write_input(data) })
}

/// `scaffold:cancel`.
async fn cancel() -> Value {
    if !in_progress() {
        return json!({ "ok": false });
    }
    slog("Installation cancelled by user.", LogStream::Sys);
    exec::cancel_active().await;
    json!({ "ok": true })
}

pub fn register() {
    handle("scaffold:create", |a: Args| async move { scaffold(a.raw(0).clone()).await });
    handle_blocking("scaffold:input", |a: Args| Ok(input(a.raw(0))));
    handle("scaffold:cancel", |_a: Args| async move { Ok(cancel().await) });
}

/// Kill a running scaffold (app quit). The pipeline then removes the partial folder if it still gets the chance.
pub async fn shutdown() {
    if in_progress() {
        exec::cancel_active().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Value {
        json!({
            "framework": "vite-react", "cms": "none", "packageManager": "pnpm", "scaffoldVersion": "latest",
            "typescript": true, "tailwind": false, "plugins": ["eslint"], "name": "my-app", "parentDir": "D:\\dev",
        })
    }

    fn with(k: &str, v: Value) -> Value {
        let mut o = base();
        o[k] = v;
        o
    }

    fn without(k: &str) -> Value {
        let mut o = base();
        o.as_object_mut().unwrap().remove(k);
        o
    }

    #[test]
    fn request_validation() {
        assert_eq!(parse_request(&json!(null)).unwrap_err(), "Invalid project setup request.");
        assert_eq!(parse_request(&json!("x")).unwrap_err(), "Invalid project setup request.");
        assert_eq!(parse_request(&json!([])).unwrap_err(), "Unsupported framework or CMS selection.");
        assert_eq!(parse_request(&with("framework", json!("svelte"))).unwrap_err(), "Unsupported framework or CMS selection.");
        assert_eq!(parse_request(&with("cms", json!("wordpress"))).unwrap_err(), "Unsupported framework or CMS selection.");
        let bad_name = "Invalid project name. Use lowercase letters, numbers, dots, dashes, or underscores.";
        for n in [json!("My App"), json!("-x"), json!(""), json!(1), json!("a/b")] {
            assert_eq!(parse_request(&with("name", n)).unwrap_err(), bad_name);
        }
        assert_eq!(parse_request(&with("parentDir", json!("dev"))).unwrap_err(), "Choose a valid absolute parent folder.");
        assert_eq!(parse_request(&without("parentDir")).unwrap_err(), "Choose a valid absolute parent folder.");
        let bad_port = "Preferred port must be between 1 and 65535.";
        for p in [json!(null), json!(0), json!(65536), json!(80.5), json!("3000")] {
            assert_eq!(parse_request(&with("preferredPort", p)).unwrap_err(), bad_port);
        }
        assert_eq!(parse_request(&with("preferredPort", json!(3000.0))).unwrap().preferred_port, Some(3000));
        assert_eq!(parse_request(&with("plugins", json!("eslint"))).unwrap_err(), "Invalid add-on selection.");
        assert_eq!(parse_request(&with("plugins", json!(null))).unwrap_err(), "Invalid add-on selection.");
        let r = parse_request(&without("plugins")).unwrap();
        assert!(r.plugins.is_empty());
        assert_eq!(r.preferred_port, None);
        assert!(r.typescript && !r.tailwind);
        assert!(parse_request(&with("typescript", json!(1))).unwrap().typescript);
    }

    #[test]
    fn entitlement_checks() {
        let req = parse_request(&base()).unwrap();
        let free = Entitlements::free();
        assert_eq!(check_entitlements(&req, true, &free, 0).unwrap_err(), license::GUEST_ACTION_ERROR);
        assert_eq!(
            check_entitlements(&req, false, &free, 3).unwrap_err(),
            "Free plan is limited to 3 projects. Upgrade on the DevTune website to create more."
        );
        assert!(check_entitlements(&req, false, &free, 2).is_ok());
        let cms = parse_request(&with("cms", json!("decap"))).unwrap();
        assert_eq!(
            check_entitlements(&cms, false, &free, 0).unwrap_err(),
            "CMS project templates (Payload, Strapi, Decap) require a Pro license or an active trial."
        );
        let pro = Entitlements { premium_templates: true, max_projects: devflow_core::types::UNLIMITED, ..free };
        assert!(check_entitlements(&cms, false, &pro, 500).is_ok());
    }

    #[test]
    fn tooling_resolution() {
        let r = |v: Value| resolve_tooling(&parse_request(&v).unwrap());
        assert_eq!(r(base()).unwrap(), (PackageManager::Pnpm, "latest".into()));
        assert_eq!(r(without("packageManager")).unwrap().0, PackageManager::Npm);
        assert_eq!(r(with("packageManager", json!("deno"))).unwrap_err(), "Unsupported package manager.");
        assert_eq!(r(with("scaffoldVersion", json!(" 15.1 "))).unwrap().1, "15.1");
        assert_eq!(
            r(with("scaffoldVersion", json!("1 && calc"))).unwrap_err(),
            "Invalid stack version. Use a version or release tag such as latest, 15, 6.2.0, or canary."
        );
        let mut payload_bun = with("cms", json!("payload"));
        payload_bun["packageManager"] = json!("bun");
        assert_eq!(
            r(payload_bun).unwrap_err(),
            "Payload projects currently support npm, pnpm, or Yarn. Choose a supported manager."
        );
    }

    #[test]
    fn scaffold_command_lines() {
        use PackageManager::*;
        assert_eq!(vite_template("vite-vue", false), "vue");
        assert_eq!(vite_template("vite-vanilla", true), "vanilla-ts");
        assert_eq!(
            render_command(&next_scaffold_command(Npm, "my-app", &next_flags(true, false), "latest")),
            "npx --yes create-next-app@latest my-app --typescript --no-tailwind --eslint --app --no-src-dir --import-alias @/* --use-npm --yes"
        );
        assert_eq!(
            render_command(&vite_scaffold_command(Pnpm, "my-app", "react-ts", "6.2.0")),
            "pnpm dlx create-vite@6.2.0 my-app --template react-ts --no-interactive"
        );
        assert_eq!(
            render_command(&payload_scaffold_command(Yarn, "site", "latest")),
            "yarn create payload-app@latest -n site -t blank --db sqlite --db-connection-string file:./site.db --no-agent --use-yarn -y"
        );
        assert_eq!(
            render_command(&electron_scaffold_command(Npm, "app", "react-ts", "latest")),
            "npm create @quick-start/electron@latest app -- --template react-ts --skip"
        );
        // valid names/versions never need cmd.exe quoting
        for pm in PackageManager::ALL {
            let line = render_command(&strapi_scaffold_command(pm, "a.b_c-1", true, "5.0.0"));
            assert!(!line.contains('"'), "{line}");
        }
    }

    #[test]
    fn failure_mapping() {
        assert_eq!(run_failure(0, "i", "e"), None);
        assert_eq!(run_failure(130, "i", "e").unwrap().error.as_deref(), Some("i"));
        assert_eq!(run_failure(1, "i", "e").unwrap().error.as_deref(), Some("e"));
        let json = serde_json::to_value(ScaffoldResult::cancelled()).unwrap();
        assert_eq!(json, json!({ "ok": false, "error": "Installation cancelled", "cancelled": true }));
        let json = serde_json::to_value(ScaffoldResult::fail("x")).unwrap();
        assert_eq!(json, json!({ "ok": false, "error": "x" }));
    }

    #[test]
    fn input_and_cancel_when_idle() {
        assert_eq!(input(&json!("y\r")), json!({ "ok": false }));
        assert_eq!(input(&json!(5)), json!({ "ok": false }));
    }
}
