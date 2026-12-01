# Rust (Tauri 2) backend — architecture & conventions

DevFlow runs on **Tauri 2** with a Rust backend. The React renderer (`src/`) talks
to it through the same `window.api` surface the Electron preload used to expose.
The former Electron main process (`electron/`, last present in commit `52e272a`)
was ported crate by crate; use that history as the behavioural reference when in
doubt.

```
Cargo.toml              workspace (shared dependency versions in [workspace.dependencies])
src-tauri/              Tauri shell: window, tray, toasts, host impl, the ipc_invoke command
crates/core             devflow-core   host trait, event bus, IPC registry, store, license snapshot, proc helpers
crates/sys              devflow-sys    shared system helpers (tools detection, package managers, node version,
                                       framework sniffing, ports/port owners, process stats, scripts, slugs)
crates/projects         devflow-projects  projects/editor/scan/env files/backup/connections/git/autostart
crates/runner           devflow-runner    runner, dev processes, terminal (PTY), health, compose, system stats
crates/scaffold         devflow-scaffold  new-project scaffolder, tool install/uninstall, db services, docker
crates/build            devflow-build     Build & Setup wizard backend
crates/account          devflow-account   licensing/OAuth, update check + updater, local HTTPS proxy
crates/netproto         devflow-netproto  network-control types + service pipe protocol
crates/netsys           devflow-netsys    Windows networking helpers (adapters, socket tables, firewall…)
crates/net              devflow-net       network-control IPC handlers (app side, unprivileged)
crates/netd             devflow-netd      privileged Windows service: WinDivert engine, rules, firewall
```

## How a renderer call reaches Rust

`src/lib/tauri-bridge.ts` installs `window.api` with the **same method names and
argument order** as the old `electron/preload.ts`. Every method calls
`invoke('ipc_invoke', { channel, args })` → `devflow_core::call(channel, args)` →
the handler registered for that channel. Events: Rust calls
`devflow_core::emit!("runner:log", project_id, line)`; the renderer callback
receives `(projectId, line)` — same as `webContents.send(channel, ...args)`.

**Keep every channel name, argument order and result shape identical to the
TypeScript implementation** (git history: `electron/ipc/*.ts`; types in `src/shared/types.ts`).
The renderer must keep working unchanged. JSON field names are camelCase
(`#[serde(rename_all = "camelCase")]`). Optional TS fields → `Option<T>` with
`#[serde(skip_serializing_if = "Option::is_none")]` where the renderer checks
`=== undefined`. JS `undefined` arguments arrive as `null`.

## Feature crate shape

Each feature crate exposes exactly these (already stubbed in `src/lib.rs`; keep
the signatures — `src-tauri/src/main.rs` calls them):

```rust
pub fn register();            // register IPC handlers + event subscriptions (sync, before the window opens)
pub async fn start();         // background work after the window exists (pollers, servers, auto-start)
pub async fn shutdown();      // stop child processes / servers on quit (bounded, ~8 s total for all crates)
```

Registering handlers (`devflow_core::registry`):

```rust
use devflow_core::{handle, handle_blocking, Args, json};
handle("projects:list", |_a: Args| async move { Ok(store::projects()) });
handle("runner:start", |a: Args| async move { let id: String = a.get(0)?; Ok(start_project(&id).await) });
handle_blocking("projects:scan", |_a| { /* blocking IO, native dialogs */ Ok(json!({ "ok": true })) });
```

* `Err(String)` rejects the renderer promise — use it only where the TS handler
  threw. Where TS returned `{ ok: false, error }`, return that object.
* Native dialogs (`host().pick_folder`, `confirm`, …) BLOCK — only call them from
  `handle_blocking` or `tokio::task::spawn_blocking`.
* Crate-to-crate calls go through the registry so crates never depend on each
  other: `devflow_core::call("runner:start", vec![json!(id)]).await`. Channels
  meant only for that are named `internal:<crate>.<fn>`, listed below.

## Core APIs (crates/core)

* `devflow_core::host::host()` — `data_dir()` (= `%APPDATA%\DevFlow Manager`, the
  Electron userData folder, so existing files carry over), `resource_dir()`,
  `exe_path()`, `app_version()`, `is_packaged()`, `pick_folder/pick_file/save_file`,
  `confirm(kind,title,msg,ok,cancel) -> bool`, `message`, `open_path`, `open_url`,
  `reveal_path`, `clipboard_write`, `notify(title, body, route)`,
  `window_focused()`, `show_window(route)`, `set_login_item(enabled, hidden)`,
  `quit()`, `exit_now(code)`.
* `devflow_core::store::*` — `projects()`, `project(id)`, `add_project`,
  `update_project(id, &patch_map)`, `mutate_project(id, |p| …)`, `remove_project`,
  `activity()`, `settings()`, `update_settings(&patch)`, `connections()` (raw JSON),
  `save_connection(v)`, `remove_connection(id)`, `health_summaries()`,
  `set_health_summary`, `build_config/save_build_config/reset_build_config`,
  `recent_build_paths/add_recent_build_path`, `last_build_at/set_last_build_at`,
  `ext_get(key)/ext_set(key, v)` for new top-level keys, `snapshot()/replace_all(v)`.
* `devflow_core::types::{Project, AppSettings, ActivityEvent, ActivityLevel, Entitlements, UNLIMITED}`.
* `devflow_core::activity(level, title, msg)` — store + broadcast `activity:event`.
* `devflow_core::emit!(channel, a, b, …)`, `devflow_core::subscribe(channel, |args| …)`.
* `devflow_core::license::{entitlements(), is_guest(), server_url(), GUEST_ACTION_ERROR, publish(snapshot)}`
  — the account crate publishes; everyone else reads. "Infinity" counts are `UNLIMITED` (1_000_000).
* `devflow_core::runtime::{set_running_pid, running_dev_pids, set_flag, flag}`.
* `devflow_core::proc` — `command(prog)` / `std_command(prog)` (no console window),
  `shell_command(line)` (raw `cmd.exe /d /s /c "line"`; use for `npm run dev` style
  strings and `.cmd` shims), `output(cmd, timeout).await`, `run(prog, args, cwd, timeout).await`,
  `run_blocking(…)`, `kill_tree(pid)`, `pid_alive(pid)`, `quote_cmd_arg(s)`, `decode(bytes)`.
* `devflow_core::{now_ms(), new_id()}`.

## Internal channels (crate-to-crate)

| channel | owner | args → result |
|---|---|---|
| `internal:projects.importFromPath` | projects | `[dir]` → `{ ok, project?, error? }` |
| `internal:proxy.register` | account | `[projectId, port]` → `{ ok, url?, error? }` |
| `internal:proxy.unregister` | account | `[projectId]` → `null` |
| `internal:runner.stopAllForQuit` | runner | `[]` → `null` (stops every child, awaited by the updater) |
| `runner:start` / `runner:stop` / `runner:getRuntime` / `runner:stopAll` | runner | as the renderer uses them (tray + autostart call these) |

## Rules

* Windows is the target. Use `#[cfg(windows)]` where needed but the workspace
  must still `cargo check` on Windows (no need to support macOS/Linux builds).
* No console windows: always build processes via `devflow_core::proc`.
* Shared dependency versions live in the root `Cargo.toml` `[workspace.dependencies]`;
  add new ones there and reference them with `dep.workspace = true`. Edit ONLY your
  own crate's files (+ adding a line to `[workspace.dependencies]`).
* Check with `cargo check -p <your-crate>` and test with `cargo test -p <your-crate>`.
  Other crates may be mid-edit by someone else — never "fix" files you don't own.
* Port behaviour faithfully (timeouts, regexes, edge cases, error strings). Where
  Node/Electron APIs have no direct equivalent, pick the closest Windows behaviour
  and leave a short comment.
