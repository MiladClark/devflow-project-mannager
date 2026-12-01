/**
 * Fetch the official WinDivert 2.2.2 runtime for devflow-netd (the network
 * control service) and place it in src-tauri/resources/:
 *
 *   WinDivert.dll, WinDivert64.sys   (x64 build from WinDivert-2.2.2-A.zip)
 *   WinDivert-LICENSE.txt            (LGPLv3 / GPLv2 — must ship with the binaries)
 *
 * MANUAL step — run it yourself when you want to (re)fetch the files; it is not
 * wired into any build script:
 *
 *   node scripts/fetch-windivert.mjs            # download, verify pinned SHA-256, copy
 *   node scripts/fetch-windivert.mjs --no-pin   # print hashes but do not enforce the pins
 *
 * NOTE: Microsoft Defender may quarantine the official zip as
 * "Misleading:Win32/Malgent!AMTB" (packet-diversion tools are a common
 * detection target). If the download disappears or extraction fails, allow the
 * file in Windows Security → Protection history and run the script again.
 * The driver itself is EV-signed (Sectigo) and timestamped; the pins below
 * are the hashes of the official v2.2.2 release files.
 *
 * Without these files the service still works with its "native" backend
 * (ETW stats + QoS upload limits + firewall blocking); WinDivert adds download
 * limits and per-app connection routing.
 *
 * Node 24, no dependencies. Extraction uses PowerShell's Expand-Archive.
 */
import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const VERSION = '2.2.2'
const URL = `https://github.com/basil00/WinDivert/releases/download/v${VERSION}/WinDivert-${VERSION}-A.zip`

/** SHA-256 of the official release files (v2.2.2-A). */
const PINS = {
  zip: '63cb41763bb4b20f600b6de04e991a9c2be73279e317d4d82f237b150c5f3f15',
  'WinDivert.dll': 'c1e060ee19444a259b2162f8af0f3fe8c4428a1c6f694dce20de194ac8d7d9a2',
  'WinDivert64.sys': '8da085332782708d8767bcace5327a6ec7283c17cfb85e40b03cd2323a90ddc2',
  'WinDivert-LICENSE.txt': '14a0cb5214d536e4fdae6aa3f5696f981eeda106cd026e9794bba489ee79d628',
}

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const dest = path.join(root, 'src-tauri', 'resources')
const enforcePins = !process.argv.includes('--no-pin')

function sha256(file) {
  return createHash('sha256').update(readFileSync(file)).digest('hex')
}

function fail(message) {
  console.error(`fetch-windivert: ${message}`)
  process.exit(1)
}

function check(name, file) {
  const hash = sha256(file)
  const pin = PINS[name]
  const ok = hash === pin
  console.log(`${ok ? 'ok  ' : 'DIFF'} ${name.padEnd(22)} sha256 ${hash}`)
  if (!ok && enforcePins) fail(`${name}: hash does not match the pinned official release (${pin}); use --no-pin to override`)
  return hash
}

// The two runtime files are committed to the repo (official v2.2.2 binaries,
// LGPL-3.0, license alongside). Microsoft Defender flags the release ZIP
// itself (it bundles sample tools), which breaks downloads on CI runners and
// dev machines — so when the committed files are present and match the pins,
// verify them and stop here; the download is only a fallback.
const runtime = ['WinDivert.dll', 'WinDivert64.sys']
if (runtime.every((f) => existsSync(path.join(dest, f))) && !process.argv.includes('--force')) {
  for (const f of runtime) check(f, path.join(dest, f))
  console.log('fetch-windivert: committed driver files verified — nothing to download (use --force to re-download).')
  process.exit(0)
}

if (process.platform !== 'win32') fail('Windows only (uses PowerShell Expand-Archive).')

const tmp = mkdtempSync(path.join(os.tmpdir(), 'windivert-'))
try {
  const zip = path.join(tmp, `WinDivert-${VERSION}-A.zip`)
  console.log(`downloading ${URL}`)
  const res = await fetch(URL, { redirect: 'follow' })
  if (!res.ok) fail(`download failed: HTTP ${res.status} ${res.statusText}`)
  writeFileSync(zip, Buffer.from(await res.arrayBuffer()))
  if (!existsSync(zip)) fail('the downloaded zip vanished — probably quarantined by Microsoft Defender (see the note at the top).')
  check('zip', zip)

  const out = path.join(tmp, 'x')
  const ps = (s) => `'${s.replaceAll("'", "''")}'`
  try {
    execFileSync(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', `Expand-Archive -LiteralPath ${ps(zip)} -DestinationPath ${ps(out)} -Force`],
      { stdio: 'inherit', windowsHide: true },
    )
  } catch (e) {
    fail(`Expand-Archive failed (${e.message}). If Defender removed files, allow them and retry.`)
  }

  const base = path.join(out, `WinDivert-${VERSION}-A`)
  const files = [
    ['WinDivert.dll', path.join(base, 'x64', 'WinDivert.dll')],
    ['WinDivert64.sys', path.join(base, 'x64', 'WinDivert64.sys')],
    ['WinDivert-LICENSE.txt', path.join(base, 'LICENSE')],
  ]
  for (const [name, src] of files) {
    if (!existsSync(src)) fail(`${path.relative(out, src)} missing from the archive (quarantined?)`)
    check(name, src)
  }

  mkdirSync(dest, { recursive: true })
  for (const [name, src] of files) {
    copyFileSync(src, path.join(dest, name))
  }
  console.log(`\ncopied to ${path.relative(root, dest)}:`)
  for (const [name] of files) {
    console.log(`  ${name.padEnd(22)} sha256 ${sha256(path.join(dest, name))}`)
  }
} finally {
  rmSync(tmp, { recursive: true, force: true })
}
