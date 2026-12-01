# devflow-sys — public API

Crate `devflow-sys` (`use devflow_sys::...`). Shared system helpers ported from
`electron/lib` (tools detection, package managers, Node version, framework
sniffing, scripts, ports / port owners, process stats, slugs). Windows is the
target; everything compiles elsewhere but OS-specific parts return empty/zero.

Depend on it with `devflow-sys.workspace = true`. All wire types serialize to the
exact JSON the renderer expects (camelCase, `Option` fields omitted when `None`).

Conventions:

* Async functions run child processes through `devflow_core::proc` (no console
  windows) and never fail — errors become `false` / `None` / empty / an error
  field, exactly like the TS versions.
* Functions that touch `devflow_core::store` (`check_port`, `get_port_status_overview`,
  `get_port_owner`, `list_occupied_ports`, `takeover_port`, `resolve_node_env`,
  `project_domain`, `validate_local_slug`) need the host installed (always true in the app).
* `takeover_port` may open a native confirm dialog; it does so on the blocking
  pool itself, so just `.await` it.

---

## IPC channels registered by `devflow_sys::register()`

| channel | args | result |
|---|---|---|
| `proxy:validateSlug` | `[slug: string, excludeProjectId?: string]` | `string \| null` (error message, null = valid) |
| `proxy:domain` | `[projectId: string]` | `string \| null` (`<slug>.<suffix>` when local domains are on) |
| `tools:detect` | `[]` | `ToolStatus[]` (in `TOOLS` order) |
| `ports:check` | `[port: number, excludeProjectId?: string]` | `PortCheck` |
| `ports:status` | `[]` | `PortStatusOverview` |
| `ports:owner` | `[port: number]` | `PortOwner \| null` |
| `ports:takeover` | `[port: number, opts?: { skipConfirm?: boolean }]` | `{ ok: boolean, error?: string }` |

Crate lifecycle (called by src-tauri): `pub fn register()`, `pub async fn start()` (no-op),
`pub async fn shutdown()` (no-op).

---

## `devflow_sys::types` (all re-exported at the crate root: `devflow_sys::ToolStatus`, …)

Enums (serde lowercase unless noted; all `Copy + Eq + Hash`, have `as_str()`; `Display` where noted):

```rust
pub enum PackageManager { Npm (default), Pnpm, Yarn, Bun }   // "npm" | "pnpm" | "yarn" | "bun"
impl PackageManager {
    pub const ALL: [PackageManager; 4];                       // npm, pnpm, yarn, bun
    pub fn as_str(self) -> &'static str;                      // also the executable name
    pub fn parse(s: &str) -> Option<Self>;                    // exact, case-sensitive
}  // + Display, FromStr<Err = String>
pub enum Framework { Next, Vite, React, Vue, Tailwind, Node, Electron, Unknown (default) }
impl Framework { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }  // + Display
pub enum NodeManager { System (default), Fnm, Nvm, Volta }  // "system" | "fnm" | "nvm" | "volta"
impl NodeManager { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }  // + Display
pub enum InstallScope { Auto, User, Machine }       // + as_str()
pub enum LogStream { Out, Err, Sys }                // "out" | "err" | "sys"
pub enum InstallPhase { Installing, Done, Error }
pub enum InstallMode { Install, Uninstall }
pub enum BuildIssueKind { NoBuildScript, DepsMissing, PmMissing, NodeMissing, PathMissing } // kebab-case: "no-build-script", …
```

Structs (`Serialize + Deserialize + Clone + Debug + PartialEq`; `?` = `Option`, omitted when `None`):

```rust
pub struct OkResult { pub ok: bool, pub error: Option<String> }           // { ok, error? }
impl OkResult { pub fn success() -> Self; pub fn fail(error: impl Into<String>) -> Self; }

pub struct ToolStatus { pub id: String, pub installed: bool, pub version: Option<String> }
pub struct ToolInstallOptions { pub version: Option<String>, pub scope: Option<InstallScope>, pub force: Option<bool> } // Default
pub struct LogLine { pub ts: u64, pub stream: LogStream, pub text: String }
impl LogLine { pub fn now(stream: LogStream, text: impl Into<String>) -> Self; }   // ts = now_ms()
pub struct InstallState {
    pub tool_id: String, pub phase: InstallPhase, pub mode: Option<InstallMode>,
    pub options: Option<ToolInstallOptions>, pub lines: Vec<LogLine>, pub error: Option<String>,
    pub started_at: u64, pub finished_at: Option<u64>, pub status: Option<ToolStatus>,
}
pub struct BuildIssue {
    pub kind: BuildIssueKind, pub message: String, pub package_manager: Option<PackageManager>,
    pub can_install_deps: Option<bool>, pub tool_id: Option<String>,
}
pub struct SystemStats { pub cpu: f64, pub mem_used: u64, pub mem_total: u64, pub uptime: u64 } // Copy, Default
pub struct ProjectStats { pub cpu: f64, pub mem: u64 }                                           // Copy, Default
pub struct PortCheck { pub port: u16, pub free: bool, pub reserved: bool, pub used_by_project: Option<String> }
pub struct OccupiedPortInfo { pub port: u16, pub pid: u32, pub process_name: String, pub managed_project_name: Option<String> }
pub struct PortStatusOverview { pub reserved: Vec<u16>, pub occupied: Vec<OccupiedPortInfo> }    // Default
pub struct PortOwner {
    pub port: u16, pub pid: u32, pub process_name: String, pub managed_project_id: Option<String>,
    pub managed_project_name: Option<String>, pub killable: bool, pub reason: Option<String>,
}
pub struct ProjectScript { pub name: String, pub command: String, pub hidden: Option<bool> }
```

---

## `devflow_sys::env` — PATH / environment for spawning tools

```rust
pub fn refreshed_path() -> String                       // user + machine PATH (registry, via PowerShell) + process PATH; cached. BLOCKING on first call.
pub fn invalidate_path()                                // forget the cached PATH (call after installing a tool)
pub fn install_env() -> HashMap<String, String>         // installEnv(): process env + refreshed PATH + NO_COLOR/CI/npm_config_* quiet settings
pub fn detect_env() -> HashMap<String, String>          // detectEnv(): install_env() with %APPDATA%\npm prepended to PATH
pub fn detect_path() -> String                          // PATH value of detect_env()
pub fn expand_env(p: &str, env: &HashMap<String, String>) -> String   // expand %NAME% (env, case-insensitive, then process env, else "")
pub fn which(cmd: &str) -> Option<String>               // first match on the detect PATH honoring PATHEXT (no process spawned)
```

## `devflow_sys::slug` — local HTTPS domain helpers

```rust
pub fn https_port() -> u16                                                   // 8443 on Windows
pub fn sanitize_slug(name: &str) -> String                                   // "My App!" → "my-app" (≤48 chars, never empty → "app")
pub fn project_domain(project_id: &str) -> Option<String>                    // "<slug>.<suffix>" when local domains are enabled
pub fn validate_local_slug(slug: &str, exclude_project_id: Option<&str>) -> Option<String>  // None = valid, else error message
```

## `devflow_sys::tooldefs` — Apps & Tools catalog (`src/shared/tools.ts`)

```rust
pub enum ToolCategory { Runtime, Vcs, Database, Container, Editor, Terminal, Utility }   // Serialize lowercase
pub struct DirPrefix { pub dir: &'static str, pub prefix: &'static str }
pub struct ToolDef {                                   // Copy; Serialize camelCase
    pub id: &'static str, pub name: &'static str, pub description: &'static str,
    pub category: ToolCategory,
    pub winget: Option<&'static str>,                  // winget package id
    pub install_cmd: Option<&'static str>,             // e.g. "npm install -g pnpm" (overrides winget)
    pub url: &'static str,
    pub cmd: Option<&'static str>,                     // CLI probed with --version
    pub version_args: Option<&'static [&'static str]>,
    pub paths: Option<&'static [&'static str]>,        // %VAR% allowed; expand with env::expand_env
    pub dir_prefix: Option<DirPrefix>,
}
impl ToolDef { pub fn version_args_or_default(&self) -> &'static [&'static str]; }   // versionArgs ?? ["--version"]
pub struct ToolCategoryInfo { pub key: ToolCategory, pub label: &'static str, pub blurb: &'static str }

pub static TOOLS: &[ToolDef]                           // 21 tools, same order as TS
pub static TOOL_CATEGORIES: &[ToolCategoryInfo]        // 7 categories, same order as TS
pub fn find_tool(id: &str) -> Option<&'static ToolDef>
pub fn install_command_for(t: &ToolDef) -> Option<String>     // installCmd, else "winget install --id <id> -e"
pub fn uninstall_command_for(t: &ToolDef) -> Option<String>   // "npm uninstall -g <pkg>" for npm-global tools, else "winget uninstall --id <id> -e"
pub fn is_safe_version_token(s: &str) -> bool                 // /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/
pub fn normalize_tool_install_options(value: &serde_json::Value) -> Option<ToolInstallOptions>
    // null → Some(default); non-object/array or any invalid field → None.
    // TS caller error string for None: "Invalid install options. Version may only contain letters, numbers, dots, dashes, and underscores."
```

## `devflow_sys::tools` — tool detection + the `run` helper (`electron/lib/tools.ts`, detection half)

```rust
pub const DEFAULT_RUN_TIMEOUT: Duration                 // 8000 ms
pub struct ExecResult { pub code: i32, pub stdout: String, pub stderr: String, pub timed_out: bool }
    // code: exit code; 1 when killed by the timeout (Node's `err.code ?? 1`); -1 when the process could not be spawned
impl ExecResult {
    pub fn ok(&self) -> bool;                           // code == 0
    pub fn output(&self) -> &str;                       // stdout || stderr
}
pub fn shell_line(cmd: &str, args: &[&str]) -> String   // cmd.exe line; each piece through proc::quote_cmd_arg
pub async fn detect_env_async() -> HashMap<String, String>   // env::detect_env() on the blocking pool
pub async fn run(cmd: &str, args: &[&str]) -> ExecResult
    // via `cmd.exe /d /s /c` (resolves .cmd shims), env = detect_env(), cwd = home dir, timeout 8 s
pub async fn run_with(cmd: &str, args: &[&str], timeout: Duration,
                      env: Option<&HashMap<String, String>>, cwd: Option<&Path>) -> ExecResult
    // env None → detect_env(); cwd None → home dir. Pass `Some(&env::install_env())` for installers.
pub fn path_exists(p: impl AsRef<Path>) -> bool         // accessSync semantics (GetFileAttributesW): true for app-execution aliases
pub const VERSION_PATTERN: &str                         // [0-9]+\.[0-9]+(?:\.[0-9]+)?  (VERSION_RE)
pub fn version_re() -> &'static Regex
pub fn extract_version(text: &str) -> Option<String>    // first VERSION_RE match
pub async fn detect_tool(t: &ToolDef) -> ToolStatus     // cmd --version → paths (+ --version) → dirPrefix folder scan
pub async fn detect_tool_with_env(t: &ToolDef, env: &HashMap<String, String>) -> ToolStatus
pub async fn detect_tools() -> Vec<ToolStatus>          // invalidate_path() first; ≤5 probes at a time; TOOLS order
```

## `devflow_sys::pm_adapter` — package-manager command builders (`packageManagerAdapter.ts`)

```rust
pub struct PackageManagerCommand { pub executable: String, pub args: Vec<String> }   // Serialize camelCase
impl PackageManagerCommand {
    pub fn new<S: Into<String>>(executable: impl Into<String>, args: impl IntoIterator<Item = S>) -> Self;
    pub fn arg_refs(&self) -> Vec<&str>;
    pub fn render(&self) -> String;                     // = render_command(self)
}
pub struct PackageManagerMeta { pub id: PackageManager, pub name: &'static str, pub description: &'static str, pub tool_id: Option<&'static str> }
pub static PACKAGE_MANAGERS: &[PackageManagerMeta]      // npm, pnpm, yarn, bun

pub fn is_package_manager(value: &serde_json::Value) -> bool          // "npm" | "pnpm" | "yarn" | "bun"
pub fn normalize_scaffold_version(value: &serde_json::Value) -> Option<String>  // null/"" → "latest"; safe token → trimmed; else None
pub fn package_manager_meta(pm: PackageManager) -> &'static PackageManagerMeta
pub fn package_manager_executable(pm: PackageManager) -> &'static str
pub fn install_dependencies_command(pm: PackageManager) -> PackageManagerCommand   // <pm> install
pub fn add_packages_command(pm: PackageManager, packages: &[&str], dev: bool) -> PackageManagerCommand
    // npm install [--save-dev] … | pnpm add [--save-dev] … | yarn add [--dev] … | bun add [--dev] …
pub fn run_script_command(pm: PackageManager, script: &str) -> PackageManagerCommand  // yarn <s> | <pm> run <s>
pub fn create_package_command(pm: PackageManager, creator_name: &str, creator_version: &str, args: &[String]) -> PackageManagerCommand
    // npx --yes c@v … | pnpm dlx c@v … | bunx c@v … | yarn create <c without "create-">@v …
pub fn next_scaffold_command(pm: PackageManager, name: &str, flags: &[&str], creator_version: &str) -> PackageManagerCommand
pub fn vite_scaffold_command(pm: PackageManager, name: &str, template: &str, creator_version: &str) -> PackageManagerCommand
pub fn payload_scaffold_command(pm: PackageManager, name: &str, creator_version: &str) -> PackageManagerCommand
pub fn strapi_scaffold_command(pm: PackageManager, name: &str, typescript: bool, creator_version: &str) -> PackageManagerCommand
pub fn electron_scaffold_command(pm: PackageManager, name: &str, template: &str, creator_version: &str) -> PackageManagerCommand
    // (TS default creatorVersion = "latest": pass "latest" explicitly)
pub fn outdated_command(pm: PackageManager, yarn_major: Option<u32>) -> Option<PackageManagerCommand>  // None for Yarn ≥ 2
pub fn audit_command(pm: PackageManager, yarn_major: Option<u32>) -> PackageManagerCommand              // yarn npm audit --json for Yarn ≥ 2
pub fn quote_arg(arg: &str) -> String                   // bare if /^[A-Za-z0-9_@%+=:,./\\*-]+$/, else "…" with \" escapes
pub fn render_command(spec: &PackageManagerCommand) -> String
```

## `devflow_sys::pkgmanager` — resolution + preflight (`pkgmanager.ts`)

```rust
pub fn resolve_package_manager(dir: &Path) -> PackageManager
    // package.json "packageManager" prefix (pnpm/yarn/bun/npm) → bun.lockb|bun.lock → pnpm-lock.yaml → yarn.lock → npm
pub fn pm_run(pm: PackageManager, script: &str) -> String    // "npm run dev", "yarn dev", …
pub fn pm_install(pm: PackageManager) -> String              // "<pm> install"
pub fn pm_tool_id(pm: PackageManager) -> Option<&'static str> // None for npm
pub async fn command_exists(cmd: &str) -> bool               // tools::run(cmd, ["--version"]) exits 0
pub async fn preflight(project: &devflow_core::types::Project, need_build_script: bool) -> Option<BuildIssue>
    // first blocker: path-missing → node-missing (toolId "node") → pm-missing → deps-missing (canInstallDeps) → no-build-script
```

## `devflow_sys::node_version` — Node version selection (`nodeVersion.ts`)

```rust
pub fn parse_engines_node(project_path: &Path) -> Option<String>   // engines.node → major ("18"), raw trimmed if not coercible
pub struct DetectedNodeManagers { pub system: bool, pub fnm: bool, pub nvm: bool, pub volta: bool }  // Copy, Serialize
impl DetectedNodeManagers { pub fn has(&self, m: NodeManager) -> bool; }
pub async fn detect_node_managers() -> DetectedNodeManagers        // `where fnm|nvm|volta` (process env), concurrently
pub fn pick_manager(project_manager: Option<&str>, preferred: &str, detected: &DetectedNodeManagers) -> NodeManager
    // project.nodeManager (≠system, detected) → settings.preferredNodeManager (≠auto/system, detected) → fnm → nvm → volta → System
pub struct NodeEnv { pub env: BTreeMap<String, String>, pub prefix: String, pub warning: Option<String> }  // Default, Serialize
pub fn node_env_for(manager: NodeManager, version: &str, installed_system_node: &str) -> NodeEnv
    // fnm: {FNM_VERSION}, "fnm exec --using <v> -- "; nvm: {NVM_VERSION}, "nvm use <v> && "; volta: {VOLTA_NODE}, "";
    // system: warning "System Node v<installed> may not satisfy engines.node (<v>). Install fnm or set a version manager." when unsatisfied
pub async fn resolve_node_env(project: &devflow_core::types::Project) -> NodeEnv
    // version = project.nodeVersion ?? engines.node; none → NodeEnv::default(). Reads store settings.
pub fn wrap_command(prefix: &str, cmd: &str) -> String              // prefix + cmd

pub mod semver {                                                    // npm-semver compatible subset
    pub struct Version { pub major: u64, pub minor: u64, pub patch: u64, /* prerelease */ }
    impl Version { pub fn new(major: u64, minor: u64, patch: u64) -> Self; pub fn has_prerelease(&self) -> bool; pub fn compare(&self, o: &Self) -> Ordering; }
    pub fn parse(v: &str) -> Option<Version>                        // strict, optional leading "v"
    pub fn coerce(raw: &str) -> Option<Version>                     // semver.coerce
    pub fn satisfies(version: &str, range: &str) -> bool            // semver.satisfies (||, hyphen, x-ranges, ~, ^, comparators)
}
```

## `devflow_sys::framework` — framework sniffing + package.json view (`frameworkSniff.ts`)

```rust
pub struct PackageJsonLike {                            // lenient: wrong-typed sections become empty
    pub name: Option<String>,
    pub scripts: serde_json::Map<String, Value>,
    pub dependencies: serde_json::Map<String, Value>,
    pub dev_dependencies: serde_json::Map<String, Value>,
    pub engines_node: Option<String>,
    pub package_manager: Option<String>,
}
impl PackageJsonLike {
    pub fn from_value(v: &Value) -> Self;
    pub fn read(dir: &Path) -> Option<Self>;            // <dir>/package.json; None if missing/invalid JSON
    pub fn has_dep(&self, name: &str) -> bool;          // {...dependencies, ...devDependencies}[name] is truthy
    pub fn has_script(&self, name: &str) -> bool;       // scripts[name] is truthy
    pub fn script(&self, name: &str) -> Option<&str>;
}
pub fn js_truthy(v: &Value) -> bool
pub fn read_package_json(dir: &Path) -> Option<Value>   // JSON.parse of <dir>/package.json
pub struct FrameworkSniffResult { pub framework: Framework, pub frameworks: Vec<String>, pub default_port: u16, pub output_dir: String }
pub fn sniff_framework(pkg: &PackageJsonLike) -> FrameworkSniffResult
```

## `devflow_sys::scripts` — package.json scripts (`scripts.ts`)

```rust
pub const HIDDEN_SCRIPTS: [&str; 4]                     // ["dev", "start", "build", "develop"]
pub fn list_project_scripts(project_path: &Path, include_hidden: bool) -> Vec<ProjectScript>
    // command = pm_run(resolved pm, name); hidden = Some(bool); sorted by locale_compare; [] if no/invalid package.json
pub fn script_command(project_path: &Path, script_name: &str) -> Option<String>   // None if script missing/empty
pub fn locale_compare(a: &str, b: &str) -> Ordering     // ICU-root-like String.localeCompare for identifiers
```

## `devflow_sys::ports` — port availability (`ports.ts`)

```rust
pub fn probe(port: u16, ip: IpAddr) -> bool             // bind+close succeeds
pub async fn is_port_free(port: u16) -> bool            // both 127.0.0.1 and ::1 bindable
pub fn is_port_free_sync(port: u16) -> bool
pub fn port_usage<'a>(port: u16, reserved_ports: &[u16],
                      projects: impl IntoIterator<Item = (&'a str, &'a str, u16)>,  // (id, name, preferredPort ?? defaultPort)
                      exclude_project_id: Option<&str>) -> (bool /*reserved*/, Option<String> /*other project name*/)
pub async fn check_port(port: u16, exclude_project_id: Option<&str>) -> PortCheck
pub async fn get_port_status_overview() -> PortStatusOverview
```

## `devflow_sys::port_owner` — port owners + takeover (`portOwner.ts`)

```rust
pub const SYSTEM_PROCESSES: [&str; 15]                  // lowercase names never killed
pub fn is_system_process(name: &str) -> bool
pub fn parse_netstat_listening(out: &str) -> BTreeMap<u16, u32>   // `netstat -ano -p TCP` → port → first PID
pub async fn listening_port_map() -> BTreeMap<u16, u32> // runs netstat (10 s timeout); IPv4 TCP only, as in TS
pub async fn listening_pids(port: u16) -> Vec<u32>      // 0 or 1 PID
pub fn process_name(pid: u32) -> String                 // image name ("node.exe"), "unknown" if not running
pub fn killability(pid: u32, name: &str, managed: bool) -> (bool, Option<String>)   // (killable, reason) with TS messages
pub async fn get_port_owner(port: u16) -> Option<PortOwner>        // uses runtime::running_dev_pids() + store
pub async fn list_occupied_ports() -> Vec<OccupiedPortInfo>        // ascending by port
pub async fn takeover_port(port: u16, skip_confirm: bool) -> OkResult
    // errors: owner.reason | "Process cannot be terminated." | "Cancelled." | "Port <n> is still in use after terminating the process."
```

## `devflow_sys::stats` — system + process-tree stats (`stats.ts`)

Process data comes from one `NtQuerySystemInformation` call (~3 ms, no child
process) — the same numbers `Win32_Process` reports. Cheap enough for a 2.5 s poller.

```rust
pub struct ProcInfo {                                   // Serialize camelCase
    pub pid: u32, pub parent_pid: u32,
    pub name: String,                                   // image name as tasklist shows it ("System", "System Idle Process" for 0)
    pub working_set_size: u64,                          // bytes
    pub user_time: u64, pub kernel_time: u64,           // 100 ns units (WMI UserModeTime / KernelModeTime)
}
impl ProcInfo { pub fn cpu_time(&self) -> u64; }        // user + kernel
pub fn query_processes() -> Vec<ProcInfo>               // whole process table (sync, fast); [] on failure
pub fn process_command_line(pid: u32) -> Option<String> // Win32_Process.CommandLine equivalent; None if gone/inaccessible
pub fn process_names() -> HashMap<u32, String>
pub fn cpu_count() -> usize                             // logical CPUs (os.cpus().length || 1)
pub fn get_system_stats() -> SystemStats                // CPU % since previous call (global state), mem bytes, uptime secs
pub fn tree_pids(procs: &[ProcInfo], root: u32) -> HashSet<u32>    // root + descendants
pub fn find_owning_roots_in(procs: &[ProcInfo], pids: &[u32], root_pids: &[u32]) -> HashMap<u32, u32>
pub async fn find_owning_roots(pids: &[u32], root_pids: &[u32]) -> HashMap<u32, u32>  // pid → first root whose tree contains it
pub struct TreeSampler { /* prev CPU times */ }         // Default
impl TreeSampler {
    pub fn new() -> Self;
    pub fn reset(&mut self);
    pub fn sample(&mut self, procs: &[ProcInfo], root_pids: &[u32], now_ms: u64, cores: usize) -> HashMap<u32, ProjectStats>;
}
pub async fn get_process_tree_stats(root_pids: &[u32]) -> HashMap<u32, ProjectStats>
    // per root PID: CPU % of all cores since the previous call (first call 0), memory = Σ working sets.
    // Uses a process-global TreeSampler; empty input resets it. (Use your own TreeSampler for an independent poller.)
```

Typical stats poll (runner): `let sys = stats::get_system_stats(); let pids = devflow_core::runtime::running_dev_pids();
let per = stats::get_process_tree_stats(&pids.values().copied().collect::<Vec<_>>()).await;` then map back
project id → `per[&pid]` and `emit!("system:stats", sys, per_project)`.
