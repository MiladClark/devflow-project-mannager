/**
 * Release build for the Tauri (Rust) app.
 *
 *   node scripts/package-tauri.mjs [--out-dir release] [--require-windivert] [--skip-build]
 *
 * Steps:
 *   1. cargo build --release -p devflow-netd  → src-tauri/resources/devflow-netd.exe
 *      (the privileged network-control service, bundled next to the app)
 *   2. check WinDivert.dll + WinDivert64.sys in src-tauri/resources/
 *      (`npm run fetch:windivert` downloads them; without them the app still
 *      works but per-app limits/routing/live stats are unavailable)
 *   3. tauri build (NSIS installer)                — skipped with --skip-build
 *   4. Authenticode-sign app exe + helper + installer when signing env is set
 *   5. collect into <out-dir>:
 *        DevFlow-Manager-Setup-<ver>.exe   installer (auto-update target)
 *        latest.yml / beta.yml             update feed read by the in-app updater
 *        devflow-<ver>-win-x64.zip         portable build
 *        manifest.json, manifest-setup.json  checksums for the DevTune release API
 */
import { createHash } from 'node:crypto'
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import os from 'node:os'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { signWindowsFiles } from './sign-windows.mjs'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const args = process.argv.slice(2)
const arg = (name, fallback) => {
  const i = args.indexOf(name)
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback
}
const has = (name) => args.includes(name)

const pkg = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'))
const version = pkg.version
const channel = version.includes('-') ? version.split('-', 2)[1].split('.', 1)[0] : 'latest'
const outDir = path.resolve(root, arg('--out-dir', 'release'))
const resources = path.join(root, 'src-tauri', 'resources')
const targetRelease = path.join(root, 'target', 'release')

function run(cmd, cmdArgs, opts = {}) {
  console.log(`\n> ${cmd} ${cmdArgs.join(' ')}`)
  const r = spawnSync(cmd, cmdArgs, { cwd: root, stdio: 'inherit', shell: process.platform === 'win32', ...opts })
  if (r.status !== 0) {
    console.error(`\n✖ ${cmd} exited with ${r.status}`)
    process.exit(r.status ?? 1)
  }
}

function sha(file, algo, enc) {
  return createHash(algo).update(readFileSync(file)).digest(enc)
}

// 1. network service helper
if (!has('--skip-build')) {
  run('cargo', ['build', '--release', '-p', 'devflow-netd'])
}
mkdirSync(resources, { recursive: true })
const netd = path.join(targetRelease, 'devflow-netd.exe')
if (!existsSync(netd)) {
  console.error(`Missing ${netd} — cargo build failed?`)
  process.exit(1)
}
copyFileSync(netd, path.join(resources, 'devflow-netd.exe'))

// 2. WinDivert driver files
const windivert = ['WinDivert.dll', 'WinDivert64.sys']
const missing = windivert.filter((f) => !existsSync(path.join(resources, f)))
if (missing.length) {
  const msg = `WinDivert files missing in src-tauri/resources: ${missing.join(', ')} (run: npm run fetch:windivert)`
  if (has('--require-windivert')) {
    console.error(`✖ ${msg}`)
    process.exit(1)
  }
  console.warn(`⚠ ${msg}\n  The build will work, but per-app limits/routing/live per-app stats will be unavailable.`)
}

// sign the helper before it is bundled (the installer embeds it)
signWindowsFiles([path.join(resources, 'devflow-netd.exe')])

// 3. tauri build
if (!has('--skip-build')) {
  run('npx', ['tauri', 'build', '--bundles', 'nsis'])
}

// 4. collect
const nsisDir = path.join(targetRelease, 'bundle', 'nsis')
const installer = existsSync(nsisDir) ? readdirSync(nsisDir).find((f) => /setup\.exe$/i.test(f)) : null
if (!installer) {
  console.error(`No NSIS installer found in ${nsisDir}`)
  process.exit(1)
}
rmSync(outDir, { recursive: true, force: true })
mkdirSync(outDir, { recursive: true })

const setupName = `DevFlow-Manager-Setup-${version}.exe`
const setupPath = path.join(outDir, setupName)
copyFileSync(path.join(nsisDir, installer), setupPath)
signWindowsFiles([setupPath])

// update feed (electron-updater compatible shape, read by crates/account)
const setupSha512 = sha(setupPath, 'sha512', 'base64')
const setupSize = statSync(setupPath).size
const feed = [
  `version: ${version}`,
  'files:',
  `  - url: ${setupName}`,
  `    sha512: ${setupSha512}`,
  `    size: ${setupSize}`,
  `path: ${setupName}`,
  `sha512: ${setupSha512}`,
  `releaseDate: '${new Date().toISOString()}'`,
  '',
].join('\n')
writeFileSync(path.join(outDir, `${channel}.yml`), feed)

writeFileSync(
  path.join(outDir, 'manifest-setup.json'),
  JSON.stringify(
    { platform: 'windows-setup', version, fileName: setupName, sha256: sha(setupPath, 'sha256', 'hex'), sizeBytes: setupSize },
    null,
    2,
  ),
)

// portable zip: app exe + helper + driver files side by side
const stage = path.join(os.tmpdir(), `devflow-portable-${version}`)
rmSync(stage, { recursive: true, force: true })
mkdirSync(stage, { recursive: true })
// tauri.conf.json `mainBinaryName` renames the release exe; fall back to the cargo name
const appExe = ['DevFlow Manager.exe', 'devflow-manager.exe']
  .map((f) => path.join(targetRelease, f))
  .find((f) => existsSync(f))
if (!appExe) {
  console.error(`No app executable found in ${targetRelease}`)
  process.exit(1)
}
copyFileSync(appExe, path.join(stage, 'DevFlow Manager.exe'))
for (const f of readdirSync(resources)) {
  if (f === 'README.txt') continue
  copyFileSync(path.join(resources, f), path.join(stage, f))
}
const zipName = `devflow-${version}-win-x64.zip`
const zipPath = path.join(outDir, zipName)
run('powershell', [
  '-NoProfile',
  '-Command',
  `"Compress-Archive -Path '${stage.replace(/'/g, "''")}\\*' -DestinationPath '${zipPath.replace(/'/g, "''")}' -Force"`,
])
rmSync(stage, { recursive: true, force: true })
writeFileSync(
  path.join(outDir, 'manifest.json'),
  JSON.stringify(
    {
      version,
      fileName: zipName,
      sha256: sha(zipPath, 'sha256', 'hex'),
      sizeBytes: statSync(zipPath).size,
      releasedAt: new Date().toISOString(),
    },
    null,
    2,
  ),
)

console.log(`\n✔ Release ${version} ready in ${outDir}`)
for (const f of readdirSync(outDir)) console.log(`  ${f}  (${(statSync(path.join(outDir, f)).size / 1048576).toFixed(2)} MB)`)
