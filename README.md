<div align="center">

<img src="build/icon.png" alt="DevFlow Manager" width="120" />

# DevFlow Manager

### Your local dev world — projects, databases, containers, servers and network — in one calm cockpit.

A fast, native Windows desktop app (Rust + Tauri) that replaces a dozen terminal tabs,
database clients, Docker dashboards and SSH windows: discover and run projects, watch
them live, explore every database, manage containers on this machine or on your
servers, and decide exactly how every app uses the internet.

[![Latest Release](https://img.shields.io/github/v/release/MiladClark/devflow-project-mannager?label=download&style=for-the-badge)](https://github.com/MiladClark/devflow-project-mannager/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=for-the-badge&logo=windows)](https://github.com/MiladClark/devflow-project-mannager/releases/latest)
[![Website](https://img.shields.io/badge/website-devtune.app-6366F1?style=for-the-badge)](https://devtune.app)

<br />

![Built with Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-backend-000000?logo=rust&logoColor=white)
![React](https://img.shields.io/badge/React-19-61DAFB?logo=react&logoColor=black)
![TypeScript](https://img.shields.io/badge/TypeScript-7-3178C6?logo=typescript&logoColor=white)
![Vite](https://img.shields.io/badge/Vite-8-646CFF?logo=vite&logoColor=white)
![Tailwind CSS](https://img.shields.io/badge/Tailwind-4-38BDF8?logo=tailwindcss&logoColor=white)

<br />

**🌐 English** · [فارسی 🇮🇷](#-فارسی--persian)

</div>

<a id="english"></a>

---

## ✨ Highlights

| | |
| --- | --- |
| ⚡ **Native & light** | Rewritten from Electron to **Rust + Tauri 2** — a ~7 MB installer, low memory, fast start. |
| 🗃️ **Data Explorer** | Every database on your machine and your servers in one tree — Postgres, MySQL/MariaDB, SQLite, MongoDB, Redis. |
| 🐳 **Containers** | Full Docker management with live logs, stats and shells — locally or on a remote server. |
| 🛰️ **Remote servers** | SSH into your VPS: databases through tunnels, remote Docker, a terminal and a live server dashboard. |
| 🌐 **Network control** | Per-app speed limits, blocking, choosing which internet each app uses, and automatic rules. |
| 🎨 **Eight themes** | Including **Clark Floor** (liquid glass) and **Calm** (eye-friendly) — light, dark or follow Windows. |

> **Note** — DevFlow is **Windows-only** (Windows 10 / 11).

<br />

<div align="center">

_Add your screenshots here_

<!-- ![Dashboard](docs/screenshot-dashboard.png) -->
<!-- ![Data Explorer](docs/screenshot-explorer.png) -->
<!-- ![Network control](docs/screenshot-network.png) -->

</div>

---

## 🚀 Features

### 🗂️ Projects
- **Auto-discovery** — scan any folder and DevFlow finds every project inside it.
- **Framework detection** — Next.js, Payload, Strapi, Vite, React (CRA), Vue, Electron, Node and Tailwind.
- **Smart defaults** — package manager (npm / pnpm / yarn / bun), Node version (fnm / nvm / volta), run & build scripts and default port.
- **Per-project settings** — preferred port, Node version, pinned scripts, env vars, Compose file, local HTTPS domain (`my-app.test`).

### ▶️ Run & monitor
- Start / stop / restart dev servers with one click and stream their output live.
- The chosen port is honoured with **every** package manager (npm, pnpm, yarn, bun).
- **Real-time CPU & memory** per project, port ownership with **one-click takeover**, **auto-start** on launch _(Pro)_.
- **System Health** — dependency, audit and engine checks per project.

### 💻 Integrated terminal
- A real terminal on Windows **ConPTY** + xterm.js — PowerShell, Git Bash or cmd, in tabs, per project.
- The same terminal powers container shells, database clients and SSH sessions.

### 🧱 New projects & Build
- **Scaffolder** for Next.js, Vite, Payload, Strapi, Electron … with opt-in add-ons: Prettier, ESLint, React Router, Lucide, Zustand, TanStack Query, Vitest and a Decap CMS admin.
- **Build & Setup wizard** — eligibility checks, targets, packaged artifacts with checksums and manifests _(Pro)_.
- **App & Tools** — detect, install and uninstall common dev tools (winget / npm) and control local database services.

### 🗃️ Data Explorer
- **One tree for every database** — Docker containers (credentials read from the container), Windows services, saved connections, SQLite files inside your projects, and databases on your **remote servers**.
- **Engines** — PostgreSQL, MySQL, MariaDB, SQLite, MongoDB and Redis.
- **Browse** databases → schemas → tables / views / collections / keyspaces with sizes and row counts.
- **Data grid** — virtualized for large tables, server-side sort, filters and search, typed cells (JSON, binary, dates), copy as text / JSON / CSV / SQL.
- **Inline editing** by primary key with a pending-changes review and the exact SQL shown before it runs.
- **SQL editor** — CodeMirror with schema-aware completion, run all or the current statement, cancel, multiple result sets, errors highlighted in place, history and snippets.
- **Structure & DDL**, **users & privileges**, create database / user, export to CSV / JSON / SQL.
- **Redis key browser** and **MongoDB document browser**; open `psql` / `mysql` / `mongosh` / `redis-cli` in one click.
- **Safety first** — per-source **read-only** mode, and `DROP` / `TRUNCATE` / `DELETE` or `UPDATE` without `WHERE` never run until you confirm.

### 🐳 Containers
- **Every container**, grouped by Compose project, with state, health, ports (click to open) and live CPU / memory.
- **Container detail** — live logs with search, stats charts, environment (secrets masked), mounts, labels and a **shell inside the container**.
- **Images** (pull with progress), **volumes**, **networks**, **Compose stacks** (up / down / restart), disk usage and safe prune.
- **Open in Explorer** for any database container; switch the whole page to a **remote server's Docker** in one click.

### 🛰️ Remote servers (SSH)
- **Server manager** — add a VPS once (key, password or SSH agent); secrets are encrypted with Windows DPAPI.
- **Host-key verification** — confirm the server's fingerprint on first connect; a changed key is blocked with a clear warning, and **no password is ever sent to an untrusted server**.
- **Databases through SSH tunnels** — no database port has to be exposed to the internet.
- **Remote Docker**, an **SSH terminal**, and a **live dashboard**: CPU, load, memory, disks, network, systemd services (start / stop / restart), processes and journal logs.
- **Production servers are read-only by default.**

### 🌐 Network control
- **Every app's traffic, live** — download / upload speed, totals and connections, plus every adapter with speed, latency and internet status.
- **Adapters** — turn Ethernet / Wi-Fi / cellular / VPN on and off, choose the primary connection, run a speed test.
- **Per-app policies** — block an app, cap its download and upload, set its bandwidth priority, and pin it to a specific connection when several are attached (with automatic fallback).
- **Rules & automation** — change things automatically: when an app downloads faster than X for N seconds, on a schedule, while a game is running, when a connection loses internet, or after a data cap.
  _Example: Steam stays on the light connection while you play and moves to the fast one as soon as a big update starts._
- Powered by **devflow-netd**, a small background service installed once with an administrator prompt. Full control uses the signed **WinDivert** driver; without it, a built-in Windows mode still provides live stats, blocking and upload limits.

### 🎛️ Everyday comfort
- **Command palette** (`Ctrl+K`), global search and a full shortcut sheet (`Ctrl+/`).
- **Env editor**, unified **Logs**, **Git panel**, saved **Connections** applied straight into `.env`, **Docker / Compose** per project.
- **Open in VS Code / Cursor** (or your own editor command).
- **Account menu** in the header — plan, quick appearance and app settings, update check, sign in / out.
- System **tray**, desktop **notifications**, close-to-tray, launch at sign-in, start minimized.

### 🔄 Updates
- **Automatic, verified updates** — the installer is downloaded in the background, its **SHA-512** is checked against the release feed, and the app updates in place and reopens.
- Users of the old Electron version (0.1.x) are migrated automatically — projects, settings and license are kept.

---

## 🎨 Themes

| Theme | Character |
| --- | --- |
| **Clark Floor** _(default)_ | Liquid glass — translucent, blurred surfaces over a slowly moving aurora. |
| **Calm** | Low-glare neutrals for long sessions: soft charcoal or warm paper, a muted blue accent. |
| **Ocean · Violet · Emerald · Sunset · Rose · Graphite** | Classic accent themes. |

Every theme has **Light**, **Dark** and **System** (follows Windows) modes, with text colours chosen for WCAG AA contrast.

---

## ⌨️ Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+K` / `Ctrl+Shift+P` | Command palette |
| `Ctrl+/` | All shortcuts |
| `Ctrl+1 … 9` | Jump to a page (Dashboard … Containers) |
| `Ctrl+,` | Settings |
| `Ctrl+Enter` · `Ctrl+Shift+Enter` | Explorer: run query · run selection / statement |
| `Ctrl+T` · `Ctrl+W` · `Ctrl+PgUp/PgDn` | Explorer: new query tab · close tab · switch tabs |
| `Ctrl+S` | Explorer: apply edits / save snippet |

---

## 🛡️ Security & privacy

- **Secrets stay on your PC**, encrypted with Windows DPAPI (database passwords you choose to remember, SSH passwords and key passphrases).
- **No secret on any command line** — shells and clients receive passwords through the environment or prompt for them.
- **SSH host keys are pinned** (full key, SHA-2 only) and verified on every connection; the terminal uses Windows' own OpenSSH locked to the same key.
- **Tunnels listen on `127.0.0.1` only** and refuse connections from other Windows users.
- **Read-only modes** for databases and servers, and confirmation for every destructive action.
- Bound parameters and quoted identifiers everywhere — values are never pasted into SQL.

---

## 📥 Download & install

Grab the latest build from the [**Releases page**](https://github.com/MiladClark/devflow-project-mannager/releases/latest):

| Download | Best for |
| --- | --- |
| **Setup installer** (`DevFlow-Manager-Setup-x.y.z.exe`) | Normal install — Start-menu & desktop shortcuts, **automatic updates**. |
| **Portable** (`devflow-x.y.z-win-x64.zip`) | No install — unzip and run `DevFlow Manager.exe`; update by replacing the folder. |

**Requirements:** Windows 10 or 11 (WebView2 is included in Windows 11 and installed automatically on Windows 10).
Optional: **Docker Desktop** for containers, the built-in **OpenSSH client** for SSH terminals.

> ℹ️ Builds are currently **unsigned**, so Windows SmartScreen may warn on first launch — choose **More info → Run anyway**.

---

## 🔐 Plans

DevFlow requires a **free DevTune account**. Signing in unlocks the free tier; a Pro license lifts the limits and enables premium features.

| | **Guest** (signed out) | **Free** | **Pro** |
| --- | :---: | :---: | :---: |
| Browse the UI | ✅ | ✅ | ✅ |
| Use any feature | ❌ | ✅ | ✅ |
| Projects | — | 3 | Unlimited |
| Devices | — | 1 | Unlimited |
| Terminal sessions | — | 1 | Unlimited |
| Build & Setup, Health Audit | — | ❌ | ✅ |
| Cloud backup, Export/Import | — | ❌ | ✅ |
| Auto-start, Custom themes, Premium templates | — | ❌ | ✅ |
| Team mode, Shared templates, API, Webhooks | — | ❌ | ✅ |

Manage your plan at **[devtune.app](https://devtune.app)**.

---

## 🧰 Troubleshooting

| Symptom | Fix |
| --- | --- |
| Network page says **Basic mode** | The WinDivert driver is missing or was blocked by antivirus. Live stats, blocking and upload limits still work; download limits and choosing a connection per app need the driver. |
| **Containers** says Docker is not running | Start Docker Desktop (there's a button on the page). |
| A server needs **sudo** to control a service | DevFlow shows the exact command and opens a terminal on the server. |
| Explorer asks for a **password** | Enter it once and tick *Remember* — it's stored encrypted for next time. |
| SmartScreen warning on install | Builds are unsigned for now: **More info → Run anyway**. |

---

## 🛠️ Tech stack

| Layer | Tech |
| --- | --- |
| Shell | **Tauri 2** — WebView2, custom frameless window, tray, notifications |
| Backend | **Rust** workspace on **tokio** — 15 crates (`crates/` + `src-tauri/`) |
| Databases | `tokio-postgres`, `mysql_async`, `rusqlite`, `mongodb`, `redis` |
| Docker | **bollard** (Docker Engine API; remote engines over an SSH-forwarded socket) |
| SSH | **russh** (tunnels, exec) + Windows OpenSSH for terminals |
| Network engine | **devflow-netd** service — WinDivert 2.2, or ETW + Windows QoS + Windows Firewall |
| UI | **React 19**, **React Router 7**, **Tailwind CSS 4**, **Zustand 5**, **Recharts 3**, **CodeMirror 6**, **Lucide** |
| Terminal | **portable-pty** (ConPTY) + **@xterm/xterm** |
| Build | **Vite 8** (Rolldown), **TypeScript 7**, **Cargo**, Tauri NSIS bundler |
| Updates | Rust updater + per-user NSIS via GitHub Releases (`latest.yml`); policy from the DevTune API |

---

## 👩‍💻 Development

**Requirements:** Node.js 22+, npm, and Rust (stable, MSVC — install with `rustup`). Docker Desktop for the integration tests.

```bash
# install dependencies
npm install

# run the app in dev (Vite + Tauri with hot reload; Rust rebuilds on change)
npm run dev

# renderer only, in a browser, with a realistic mock backend
npm run dev:web

# type-check + all Rust tests
npm run typecheck
npm test

# release build (NSIS installer + portable zip + update feed into release/)
npm run package
```

### Handy scripts

| Script | What it does |
| --- | --- |
| `npm run dev` | Launch the app with hot reload. |
| `npm run dev:web` | Preview the renderer in a browser with the mock API (no Rust needed). |
| `npm test` | All Rust unit tests (`cargo test --workspace`). |
| `cargo test -p <crate> -- --ignored` | Real-engine integration tests (Docker: Postgres, MariaDB, Redis, Mongo, SSH). |
| `npm run package` | Build `devflow-netd` + the Tauri installer, portable zip and `latest.yml` into `release/`. |
| `npm run fetch:windivert` | Verify the bundled WinDivert driver files (re-download with `--force`). |
| `npx tauri icon <png>` | Regenerate app icons. |

---

## 🏗️ Architecture

```
src-tauri/           # Tauri shell: window, tray, toasts, installer hooks, the ipc_invoke command
crates/              # Rust backend (Cargo workspace)
├── core/            #   host trait, event bus, IPC registry, store, process helpers
├── sys/             #   tools, package managers, node versions, ports, process stats
├── projects/        #   projects, editor, env files, backup, connections, git
├── runner/          #   dev servers, logs, terminals (ConPTY), health, compose, stats
├── scaffold/        #   new-project scaffolder, tool installs, db services
├── build/           #   Build & Setup wizard backend
├── account/         #   licensing/OAuth, updater, local HTTPS proxy
├── data/            #   Data Explorer: Postgres / MySQL / SQLite / Mongo / Redis drivers
├── docker/          #   Containers: Docker Engine API, logs, stats, shells, compose
├── remote/          #   SSH: host keys, tunnels, exec, server dashboard
├── net/ netsys/     #   network control (app side) + Windows networking helpers
├── netproto/        #   network types + service pipe protocol
└── netd/            #   devflow-netd: privileged service (WinDivert / ETW engine, rules)

src/                 # renderer (React)
├── pages/           # Dashboard, Projects, Explorer, Containers, Servers, Network, …
├── components/      # UI building blocks (data/, containers/, servers/, network/, …)
├── state/           # Zustand stores
├── shared/          # contracts shared with Rust (types, data, network, remote)
└── lib/             # tauri-bridge, ipc + browser mocks, theme, nav, …
```

The renderer talks to Rust through **one** command — `ipc_invoke(channel, args)` — wrapped by
`src/lib/tauri-bridge.ts` as `window.api`. A test fails if any renderer call has no Rust
handler. Routes are **code-split**, so heavy screens (charts, terminal, SQL editor) load
only when opened. More in [`docs/RUST_PORT.md`](docs/RUST_PORT.md).

---

## 📦 Releasing

Releases are fully automated. Bump the version, push a matching tag, and GitHub Actions
builds, publishes and registers the update:

```bash
# 1. bump "version" in package.json and Cargo.toml (e.g. 0.3.0 → 0.3.1)
# 2. tag it to match and push
git tag v0.3.1
git push origin v0.3.1
```

CI builds `devflow-netd`, the NSIS Setup and the portable zip together with `latest.yml`,
verifies the update feed (SHA-512 + size), publishes one GitHub Release and registers it with
the DevTune API. Installed copies pick the update up automatically.

<br />

<div align="center">

Made with ⚡ by **[DevTune](https://devtune.app)**

</div>

<br />

---
---

<br />

<div dir="rtl" align="right">

<a id="-فارسی--persian"></a>

# 🇮🇷 فارسی — Persian

<div align="center">

## DevFlow Manager

### دنیای توسعه‌ی شما — پروژه‌ها، دیتابیس‌ها، کانتینرها، سرورها و شبکه — در یک کابینِ کنترلِ آرام.

</div>

یک اپ دسکتاپِ سریع و بومی برای ویندوز (Rust + Tauri) که جای ده‌ها تب ترمینال، کلاینت
دیتابیس، داشبورد داکر و پنجره‌ی SSH را می‌گیرد: پروژه‌ها را پیدا و اجرا کنید، زنده ببینید،
همه‌ی دیتابیس‌ها را باز کنید، کانتینرهای همین سیستم یا سرورهایتان را مدیریت کنید و دقیقاً
تعیین کنید هر برنامه چطور از اینترنت استفاده کند.

> **توجه** — DevFlow فقط برای **ویندوز** است (ویندوز ۱۰ / ۱۱).

---

## ✨ نکات برجسته

| | |
| --- | --- |
| ⚡ **بومی و سبک** | بازنویسی از Electron به **Rust + Tauri 2** — نصب‌کننده‌ی حدود ۷ مگابایتی، مصرف رم کم، اجرای سریع. |
| 🗃️ **Data Explorer** | همه‌ی دیتابیس‌های سیستم و سرورها در یک درخت — Postgres، MySQL/MariaDB، SQLite، MongoDB، Redis. |
| 🐳 **Containers** | مدیریت کامل داکر با لاگ، آمار و شلِ زنده — روی همین سیستم یا روی سرور. |
| 🛰️ **سرورهای ریموت** | اتصال SSH به VPS: دیتابیس‌ها از طریق تونل، داکرِ سرور، ترمینال و داشبوردِ زنده. |
| 🌐 **کنترل شبکه** | محدودیت سرعت، مسدودسازی، انتخاب اینترنت برای هر اپ و قوانینِ خودکار. |
| 🎨 **هشت تم** | از جمله **Clark Floor** (شیشه‌ی مایع) و **Calm** (چشم‌نواز) — روشن، تیره یا هماهنگ با ویندوز. |

---

## 🚀 امکانات

### 🗂️ پروژه‌ها
- **کشف خودکار** — هر پوشه‌ای را اسکن کنید تا همه‌ی پروژه‌های داخلش پیدا شوند.
- **تشخیص فریم‌ورک** — Next.js، Payload، Strapi، Vite، React (CRA)، Vue، Electron، Node و Tailwind.
- **پیش‌فرض‌های هوشمند** — پکیج‌منیجر (npm / pnpm / yarn / bun)، نسخه‌ی Node (fnm / nvm / volta)، اسکریپت‌های اجرا و بیلد و پورتِ پیش‌فرض.
- **تنظیمات هر پروژه** — پورت دلخواه، نسخه‌ی Node، اسکریپت‌های سنجاق‌شده، متغیرهای محیطی، فایل Compose، دامنه‌ی HTTPS محلی (`my-app.test`).

### ▶️ اجرا و مانیتور
- استارت / استاپ / ری‌استارتِ سرورهای dev با یک کلیک و خروجیِ زنده.
- پورتِ انتخابی با **همه‌ی** پکیج‌منیجرها (npm، pnpm، yarn، bun) رعایت می‌شود.
- **CPU و RAM لحظه‌ای** هر پروژه، مالکِ پورت با **پس‌گرفتنِ یک‌کلیکی**، **اجرای خودکار** هنگام باز شدن _(Pro)_.
- **System Health** — بررسی وابستگی‌ها، audit و engineها برای هر پروژه.

### 💻 ترمینال یکپارچه
- ترمینالِ واقعی روی **ConPTY** ویندوز + xterm.js — PowerShell، Git Bash یا cmd، با تب، برای هر پروژه.
- همین ترمینال برای شلِ کانتینرها، کلاینت‌های دیتابیس و نشست‌های SSH هم استفاده می‌شود.

### 🧱 پروژه‌ی جدید و بیلد
- **ساختِ پروژه** برای Next.js، Vite، Payload، Strapi، Electron و… با افزونه‌های اختیاری: Prettier، ESLint، React Router، Lucide، Zustand، TanStack Query، Vitest و پنل ادمین Decap CMS.
- **ویزارد Build & Setup** — بررسی شرایط، تارگت‌ها، خروجی پکیج‌شده با checksum و manifest _(Pro)_.
- **App & Tools** — تشخیص، نصب و حذفِ ابزارهای رایج (winget / npm) و کنترلِ سرویس‌های دیتابیسِ محلی.

### 🗃️ Data Explorer
- **یک درخت برای همه‌ی دیتابیس‌ها** — کانتینرهای داکر (رمز از خودِ کانتینر خوانده می‌شود)، سرویس‌های ویندوز، اتصال‌های ذخیره‌شده، فایل‌های SQLite داخل پروژه‌ها و دیتابیس‌های **سرورهای ریموت**.
- **موتورها** — PostgreSQL، MySQL، MariaDB، SQLite، MongoDB و Redis.
- **مرور** دیتابیس‌ها ← اسکیماها ← جدول‌ها / ویوها / کالکشن‌ها / keyspaceها با حجم و تعداد ردیف.
- **گرید داده** — مجازی‌سازی‌شده برای جدول‌های بزرگ، مرتب‌سازی، فیلتر و جستجو سمت سرور، سلول‌های نوع‌دار (JSON، باینری، تاریخ)، کپی به‌صورت متن / JSON / CSV / SQL.
- **ویرایشِ درجا** بر اساس کلید اصلی، با مرورِ تغییرات و نمایشِ دقیقِ SQL قبل از اجرا.
- **ادیتور SQL** — CodeMirror با تکمیلِ خودکار از روی اسکیما، اجرای کل یا دستورِ جاری، توقف، چند نتیجه، نمایشِ خطا در محلِ خودش، تاریخچه و snippetها.
- **ساختار و DDL**، **کاربران و دسترسی‌ها**، ساختِ دیتابیس / کاربر، خروجی CSV / JSON / SQL.
- **مرورگرِ کلیدهای Redis** و **اسنادِ MongoDB**؛ باز کردنِ `psql` / `mysql` / `mongosh` / `redis-cli` با یک کلیک.
- **ایمنی** — حالتِ **فقط‌خواندنی** برای هر منبع؛ `DROP` / `TRUNCATE` / `DELETE` یا `UPDATE` بدون `WHERE` تا تأیید نکنید اجرا نمی‌شوند.

### 🐳 Containers
- **همه‌ی کانتینرها**، گروه‌بندی‌شده بر اساس پروژه‌ی Compose، با وضعیت، سلامت، پورت‌ها (قابل کلیک) و CPU / رم زنده.
- **جزئیاتِ کانتینر** — لاگِ زنده با جستجو، نمودارِ آمار، متغیرها (رمزها پنهان)، mountها، labelها و **شل داخل کانتینر**.
- **ایمیج‌ها** (pull با نوار پیشرفت)، **ولوم‌ها**، **شبکه‌ها**، **استک‌های Compose** (up / down / restart)، مصرف دیسک و پاک‌سازیِ امن.
- **باز کردن در Explorer** برای هر کانتینرِ دیتابیس؛ تغییرِ کلِ صفحه به **داکرِ یک سرورِ ریموت** با یک کلیک.

### 🛰️ سرورهای ریموت (SSH)
- **مدیریتِ سرورها** — یک بار VPS را اضافه کنید (کلید، رمز یا SSH agent)؛ رمزها با DPAPI ویندوز رمزنگاری می‌شوند.
- **تأییدِ کلیدِ سرور** — در اولین اتصال اثر انگشت را تأیید کنید؛ کلیدِ تغییرکرده با هشدارِ واضح مسدود می‌شود و **رمز هرگز به سرورِ تأییدنشده فرستاده نمی‌شود**.
- **دیتابیس‌ها از طریق SSH Tunnel** — لازم نیست پورتِ دیتابیس روی اینترنت باز باشد.
- **داکرِ سرور**، **ترمینال SSH** و **داشبوردِ زنده**: CPU، load، رم، دیسک‌ها، شبکه، سرویس‌های systemd (start / stop / restart)، پروسه‌ها و لاگ‌ها.
- **سرورهای Production به‌طور پیش‌فرض فقط‌خواندنی هستند.**

### 🌐 کنترل شبکه
- **ترافیکِ زنده‌ی هر اپ** — سرعت دانلود / آپلود، مجموع مصرف و اتصال‌ها، به‌علاوه‌ی همه‌ی آداپتورها با سرعت، تأخیر و وضعیتِ اینترنت.
- **آداپتورها** — روشن / خاموش کردنِ Ethernet / Wi-Fi / سیم‌کارت / VPN، انتخابِ اینترنتِ اصلی، تستِ سرعت.
- **سیاستِ هر اپ** — مسدودسازی، محدودیتِ دانلود و آپلود، اولویتِ پهنای باند و انتخابِ اینترنتِ مشخص وقتی چند اینترنت وصل است (با سوییچِ خودکار هنگامِ قطعی).
- **قوانین و اتوماسیون** — تغییرِ خودکار: وقتی اپ بیش از X برای N ثانیه دانلود می‌کند، طبقِ زمان‌بندی، هنگامِ اجرای یک بازی، وقتی اینترنتی قطع می‌شود یا بعد از سقفِ حجم.
  _مثال: استیم هنگامِ بازی روی اینترنتِ سبک می‌ماند و به‌محضِ شروعِ یک آپدیتِ بزرگ به اینترنتِ قوی منتقل می‌شود._
- مبتنی بر **devflow-netd**، یک سرویسِ کوچکِ پس‌زمینه که یک بار با تأییدِ مدیر نصب می‌شود. کنترلِ کامل از درایورِ امضاشده‌ی **WinDivert** استفاده می‌کند؛ بدونِ آن، حالتِ داخلیِ ویندوز همچنان آمارِ زنده، مسدودسازی و محدودیتِ آپلود را فراهم می‌کند.

### 🎛️ راحتیِ روزمره
- **Command Palette** (`Ctrl+K`)، جستجوی سراسری و فهرستِ کاملِ میان‌برها (`Ctrl+/`).
- **ادیتور Env**، **لاگ‌های** یکپارچه، **پنل Git**، **Connections** ذخیره‌شده که مستقیم در `.env` اعمال می‌شوند، **Docker / Compose** برای هر پروژه.
- **باز کردن در VS Code / Cursor** (یا دستورِ ادیتورِ دلخواه).
- **منوی حساب کاربری** در هدر — پلن، تنظیماتِ سریعِ ظاهر و اپ، بررسیِ آپدیت، ورود / خروج.
- **tray** سیستم، **اعلان‌ها**، بستن به tray، اجرا هنگامِ ورود به ویندوز، شروعِ مینیمایز.

### 🔄 آپدیت
- **آپدیتِ خودکار و تأییدشده** — نصب‌کننده در پس‌زمینه دانلود، **SHA-512** آن با فیدِ ریلیز مقایسه، و اپ درجا آپدیت و دوباره باز می‌شود.
- کاربرانِ نسخه‌ی قدیمیِ Electron (0.1.x) خودکار منتقل می‌شوند — پروژه‌ها، تنظیمات و لایسنس حفظ می‌شوند.

---

## 🎨 تم‌ها

| تم | ویژگی |
| --- | --- |
| **Clark Floor** _(پیش‌فرض)_ | شیشه‌ی مایع — سطح‌های نیمه‌شفاف و بلور روی شفقِ آرام و متحرک. |
| **Calm** | رنگ‌های خنثی و کم‌خیرگی برای کارِ طولانی: زغالیِ نرم یا کاغذیِ گرم، با رنگِ اصلیِ آبیِ آرام. |
| **Ocean · Violet · Emerald · Sunset · Rose · Graphite** | تم‌های رنگیِ کلاسیک. |

هر تم حالت‌های **روشن**، **تیره** و **System** (هماهنگ با ویندوز) دارد و رنگِ متن‌ها برای کنتراستِ استانداردِ WCAG AA انتخاب شده است.

---

## ⌨️ میان‌برهای کیبورد

| میان‌بر | کار |
| --- | --- |
| `Ctrl+K` / `Ctrl+Shift+P` | Command Palette |
| `Ctrl+/` | همه‌ی میان‌برها |
| `Ctrl+1 … 9` | رفتن به صفحه‌ها (Dashboard … Containers) |
| `Ctrl+,` | تنظیمات |
| `Ctrl+Enter` · `Ctrl+Shift+Enter` | Explorer: اجرای کوئری · اجرای انتخاب / دستورِ جاری |
| `Ctrl+T` · `Ctrl+W` · `Ctrl+PgUp/PgDn` | Explorer: تبِ کوئریِ جدید · بستنِ تب · جابه‌جایی بینِ تب‌ها |
| `Ctrl+S` | Explorer: اعمالِ تغییرات / ذخیره‌ی snippet |

---

## 🛡️ امنیت و حریم خصوصی

- **رمزها روی همین سیستم می‌مانند** و با DPAPI ویندوز رمزنگاری می‌شوند (رمزهای دیتابیسِ «به‌خاطرسپرده»، رمزهای SSH و passphrase کلیدها).
- **هیچ رمزی در خطِ فرمان قرار نمی‌گیرد** — شل‌ها و کلاینت‌ها رمز را از محیط می‌گیرند یا خودشان می‌پرسند.
- **کلیدِ سرورهای SSH پین می‌شود** (کلیدِ کامل، فقط SHA-2) و در هر اتصال بررسی می‌شود؛ ترمینال از OpenSSHِ خودِ ویندوز با همان کلید استفاده می‌کند.
- **تونل‌ها فقط روی `127.0.0.1`** گوش می‌دهند و اتصالِ کاربرانِ دیگرِ ویندوز را رد می‌کنند.
- **حالت‌های فقط‌خواندنی** برای دیتابیس‌ها و سرورها و تأیید برای هر کارِ خطرناک.
- پارامترهای bind‌شده و شناسه‌های quoteشده در همه‌جا — مقدارها هرگز مستقیم در SQL چسبانده نمی‌شوند.

---

## 📥 دانلود و نصب

آخرین نسخه را از [**صفحه‌ی Releases**](https://github.com/MiladClark/devflow-project-mannager/releases/latest) بگیرید:

| دانلود | مناسب برای |
| --- | --- |
| **نصب‌کننده** (`DevFlow-Manager-Setup-x.y.z.exe`) | نصبِ معمولی — شورت‌کاتِ استارت‌منو و دسکتاپ، **آپدیتِ خودکار**. |
| **پرتابل** (`devflow-x.y.z-win-x64.zip`) | بدونِ نصب — unzip کنید و `DevFlow Manager.exe` را اجرا کنید؛ برای آپدیت پوشه را جایگزین کنید. |

**نیازمندی‌ها:** ویندوز ۱۰ یا ۱۱ (WebView2 در ویندوز ۱۱ هست و روی ویندوز ۱۰ خودکار نصب می‌شود).
اختیاری: **Docker Desktop** برای کانتینرها و **OpenSSH Client** داخلیِ ویندوز برای ترمینالِ SSH.

> ℹ️ بیلدها فعلاً **امضا نشده‌اند**، پس SmartScreen ممکن است بارِ اول هشدار بدهد — **More info → Run anyway** را بزنید.

---

## 🔐 پلن‌ها

استفاده از DevFlow نیازمندِ یک **حسابِ رایگانِ DevTune** است. با ورود، پلنِ رایگان باز می‌شود؛ لایسنسِ Pro محدودیت‌ها را برمی‌دارد و امکاناتِ ویژه را فعال می‌کند.

| | **مهمان** (خارج‌شده) | **رایگان** | **Pro** |
| --- | :---: | :---: | :---: |
| دیدنِ رابطِ کاربری | ✅ | ✅ | ✅ |
| استفاده از هر امکان | ❌ | ✅ | ✅ |
| پروژه‌ها | — | ۳ | نامحدود |
| دستگاه‌ها | — | ۱ | نامحدود |
| نشست‌های ترمینال | — | ۱ | نامحدود |
| Build & Setup، Health Audit | — | ❌ | ✅ |
| بکاپِ ابری، Export/Import | — | ❌ | ✅ |
| اجرای خودکار، تمِ سفارشی، قالبِ پرمیوم | — | ❌ | ✅ |
| حالتِ تیمی، قالبِ اشتراکی، API، Webhooks | — | ❌ | ✅ |

پلن را در **[devtune.app](https://devtune.app)** مدیریت کنید.

---

## 🧰 رفع مشکل

| مشکل | راه‌حل |
| --- | --- |
| صفحه‌ی شبکه **Basic mode** نشان می‌دهد | درایور WinDivert نیست یا آنتی‌ویروس آن را بسته. آمارِ زنده، مسدودسازی و محدودیتِ آپلود کار می‌کنند؛ محدودیتِ دانلود و انتخابِ اینترنت برای هر اپ به درایور نیاز دارد. |
| **Containers** می‌گوید داکر اجرا نیست | Docker Desktop را اجرا کنید (دکمه‌اش در همان صفحه هست). |
| کنترلِ یک سرویس روی سرور **sudo** می‌خواهد | DevFlow دستورِ دقیق را نشان می‌دهد و ترمینالِ سرور را باز می‌کند. |
| Explorer **رمز** می‌خواهد | یک بار وارد کنید و *Remember* را بزنید — رمزنگاری‌شده ذخیره می‌شود. |
| هشدارِ SmartScreen هنگامِ نصب | بیلدها فعلاً امضا نشده‌اند: **More info → Run anyway**. |

---

## 🛠️ تک‌استک

| لایه | فناوری |
| --- | --- |
| پوسته | **Tauri 2** — WebView2، پنجره‌ی frameless سفارشی، tray، اعلان‌ها |
| بک‌اند | ورک‌اسپیسِ **Rust** روی **tokio** — ۱۵ crate (`crates/` + `src-tauri/`) |
| دیتابیس‌ها | `tokio-postgres`، `mysql_async`، `rusqlite`، `mongodb`، `redis` |
| داکر | **bollard** (Docker Engine API؛ موتورهای ریموت از طریق سوکتِ فوروارد‌شده با SSH) |
| SSH | **russh** (تونل، اجرای دستور) + OpenSSHِ ویندوز برای ترمینال |
| موتور شبکه | سرویسِ **devflow-netd** — WinDivert 2.2 یا ETW + QoS ویندوز + فایروال ویندوز |
| رابط | **React 19**، **React Router 7**، **Tailwind CSS 4**، **Zustand 5**، **Recharts 3**، **CodeMirror 6**، **Lucide** |
| ترمینال | **portable-pty** (ConPTY) + **@xterm/xterm** |
| بیلد | **Vite 8** (Rolldown)، **TypeScript 7**، **Cargo**، باندلرِ NSIS تائوری |
| آپدیت | آپدیت‌کننده‌ی Rust و NSIS کاربرمحور روی GitHub Releases (`latest.yml`)؛ سیاست از API دیوتیون |

---

## 👩‍💻 توسعه

**نیازمندی‌ها:** Node.js نسخه‌ی ۲۲ به بالا، npm و Rust (stable با MSVC — نصب با `rustup`). Docker Desktop برای تست‌های یکپارچه.

```bash
# نصبِ وابستگی‌ها
npm install

# اجرای اپ در حالت dev (Vite + Tauri با hot reload؛ Rust با هر تغییر دوباره بیلد می‌شود)
npm run dev

# فقط رابط، در مرورگر، با بک‌اندِ شبیه‌سازی‌شده‌ی واقع‌گرایانه
npm run dev:web

# بررسیِ تایپ + همه‌ی تست‌های Rust
npm run typecheck
npm test

# بیلدِ ریلیز (نصب‌کننده‌ی NSIS + زیپ پرتابل + فیدِ آپدیت در release/)
npm run package
```

### اسکریپت‌های کاربردی

| اسکریپت | کارش |
| --- | --- |
| `npm run dev` | اجرای اپ با hot reload. |
| `npm run dev:web` | پیش‌نمایشِ رابط در مرورگر با API شبیه‌سازی‌شده (بدون نیاز به Rust). |
| `npm test` | همه‌ی تست‌های واحدِ Rust (`cargo test --workspace`). |
| `cargo test -p <crate> -- --ignored` | تست‌های یکپارچه با موتورهای واقعی (داکر: Postgres، MariaDB، Redis، Mongo، SSH). |
| `npm run package` | بیلدِ `devflow-netd`، نصب‌کننده‌ی تائوری، زیپ پرتابل و `latest.yml` در `release/`. |
| `npm run fetch:windivert` | بررسیِ فایل‌های درایورِ WinDivertِ همراهِ پروژه (دانلودِ دوباره با `--force`). |
| `npx tauri icon <png>` | بازسازیِ آیکون‌های اپ. |

---

## 🏗️ معماری

```
src-tauri/           # پوسته‌ی تائوری: پنجره، tray، اعلان‌ها، هوک‌های نصب‌کننده، فرمانِ ipc_invoke
crates/              # بک‌اندِ Rust (ورک‌اسپیسِ Cargo)
├── core/            #   رابطِ میزبان، گذرگاهِ رویداد، رجیستریِ IPC، استور، پروسه‌ها
├── sys/             #   ابزارها، پکیج‌منیجرها، نسخه‌ی نود، پورت‌ها، آمارِ پروسه
├── projects/        #   پروژه‌ها، ادیتور، env، بکاپ، اتصال‌ها، گیت
├── runner/          #   سرورهای dev، لاگ، ترمینال‌ها (ConPTY)، سلامت، compose، آمار
├── scaffold/        #   ساختِ پروژه‌ی جدید، نصبِ ابزار، سرویس‌های دیتابیس
├── build/           #   بک‌اندِ Build & Setup
├── account/         #   لایسنس/OAuth، آپدیت‌کننده، پراکسیِ HTTPS محلی
├── data/            #   Data Explorer: درایورهای Postgres / MySQL / SQLite / Mongo / Redis
├── docker/          #   Containers: Docker Engine API، لاگ، آمار، شل، compose
├── remote/          #   SSH: کلیدِ سرور، تونل‌ها، اجرای دستور، داشبوردِ سرور
├── net/ netsys/     #   کنترلِ شبکه (سمتِ اپ) + کمکی‌های شبکه‌ی ویندوز
├── netproto/        #   انواعِ شبکه + پروتکلِ پایپِ سرویس
└── netd/            #   devflow-netd: سرویسِ دسترسی‌بالا (موتورِ WinDivert / ETW، قوانین)

src/                 # renderer (ری‌اکت)
├── pages/           # Dashboard، Projects، Explorer، Containers، Servers، Network، …
├── components/      # اجزای رابط (data/، containers/، servers/، network/، …)
├── state/           # استورهای Zustand
├── shared/          # قراردادهای مشترک با Rust (types، data، network، remote)
└── lib/             # tauri-bridge، ipc + شبیه‌سازهای مرورگر، theme، nav، …
```

رابط فقط از طریقِ **یک** فرمان — `ipc_invoke(channel, args)` — با Rust صحبت می‌کند که در
`src/lib/tauri-bridge.ts` به‌صورتِ `window.api` در دسترس است. اگر هر فراخوانیِ رابط
handlerی در Rust نداشته باشد، یک تست بیلد را متوقف می‌کند. مسیرها **code-split** شده‌اند تا
صفحه‌های سنگین (نمودار، ترمینال، ادیتور SQL) فقط هنگامِ باز شدن لود شوند. توضیحِ بیشتر در
[`docs/RUST_PORT.md`](docs/RUST_PORT.md).

---

## 📦 انتشار

انتشار کاملاً خودکار است. نسخه را بالا ببرید، تگِ متناظر را push کنید و GitHub Actions بیلد،
منتشر و ثبت می‌کند:

```bash
# ۱. مقدارِ "version" را در package.json و Cargo.toml بالا ببرید (مثلاً 0.3.0 → 0.3.1)
# ۲. تگِ متناظر را بزنید و push کنید
git tag v0.3.1
git push origin v0.3.1
```

CI سرویسِ `devflow-netd`، Setupِ NSIS و زیپِ پرتابل را همراه با `latest.yml` می‌سازد، فیدِ
آپدیت را بررسی می‌کند (SHA-512 و حجم)، یک GitHub Release منتشر و آن را در API دیوتیون ثبت
می‌کند. نسخه‌های نصب‌شده آپدیت را خودکار دریافت می‌کنند.

<br />

<div align="center">

ساخته‌شده با ⚡ توسطِ **[DevTune](https://devtune.app)**

</div>

</div>
