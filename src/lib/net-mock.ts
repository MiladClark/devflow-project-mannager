/**
 * Browser-preview mock for the Network page (src/shared/network.ts → NetworkApi).
 * Simulates 3 adapters, a dozen apps with believable traffic, policies, rules
 * that really trigger (Steam's periodic download burst flips "Steam download
 * mode"), and the background engine in every state.
 *
 * Preview controls (persisted in localStorage, also on window.__devflowMock.net):
 *   devflow-mock-net-service = running | not-installed | stopped
 *   devflow-mock-net-backend = windivert | native
 */
import type {
  ActiveRule,
  AdapterTestResult,
  AppPolicy,
  EffectivePolicy,
  NetActionResult,
  NetAdapter,
  NetAppUsage,
  NetEngineStatus,
  NetRule,
  NetSettings,
  NetSnapshot,
  NetworkApi,
  ServiceState,
} from '../shared/network'

const SERVICE_KEY = 'devflow-mock-net-service'
const BACKEND_KEY = 'devflow-mock-net-backend'

const ETH = '{3c1d9a52-7e0b-4c51-9f2e-1a6b0c8d4e01}'
const WIFI = '{8a4f2e10-55c3-4b7a-a1d9-2f6e3b9c7d02}'
const CELL = '{d2b7c6e4-1f8a-4e3d-b5c2-9e0f1a2b3c03}'

const APP = {
  steam: 'c:\\program files (x86)\\steam\\steam.exe',
  chrome: 'c:\\program files\\google\\chrome\\application\\chrome.exe',
  discord: 'c:\\users\\dev\\appdata\\local\\discord\\app-1.0.9187\\discord.exe',
  spotify: 'c:\\users\\dev\\appdata\\roaming\\spotify\\spotify.exe',
  wu: 'c:\\windows\\system32\\svchost.exe',
  onedrive: 'c:\\program files\\microsoft onedrive\\onedrive.exe',
  code: 'c:\\users\\dev\\appdata\\local\\programs\\microsoft vs code\\code.exe',
  node: 'c:\\program files\\nodejs\\node.exe',
  teams: 'c:\\program files\\windowsapps\\msteams_24335.208.3315.1951_x64__8wekyb3d8bbwe\\ms-teams.exe',
  epic: 'c:\\program files (x86)\\epic games\\launcher\\portal\\binaries\\win64\\epicgameslauncher.exe',
  qbit: 'c:\\program files\\qbittorrent\\qbittorrent.exe',
  system: 'system',
  adobe: 'c:\\program files\\adobe\\adobe creative cloud\\acc\\creative cloud.exe',
} as const

type Profile = (t: number) => { down: number; up: number; conns: number }

const jitter = (base: number, pct = 0.35) => Math.max(0, base * (1 + (Math.random() * 2 - 1) * pct))
const wave = (t: number, period: number) => 0.5 + 0.5 * Math.sin((t / period) * Math.PI * 2)

/** Steam idles ~25 s, then pulls a game update at ~9–11 MB/s for ~30 s. */
const steamBursting = (t: number) => t % 55 >= 25

const PROFILES: Record<string, Profile> = {
  [APP.steam]: (t) =>
    steamBursting(t)
      ? { down: jitter(10_200_000, 0.12), up: jitter(160_000), conns: 46 }
      : { down: jitter(18_000), up: jitter(4_000), conns: 11 },
  [APP.chrome]: (t) => ({ down: jitter(300_000 + 1_900_000 * wave(t, 17) ** 3, 0.5), up: jitter(70_000, 0.6), conns: 58 }),
  [APP.discord]: () => ({ down: jitter(85_000), up: jitter(62_000), conns: 9 }),
  [APP.spotify]: (t) => ({ down: t % 30 < 6 ? jitter(320_000, 0.2) : jitter(6_000), up: jitter(1_800), conns: 6 }),
  [APP.wu]: (t) => ({ down: t % 80 < 24 ? jitter(2_600_000, 0.3) : jitter(3_000), up: jitter(2_000), conns: 7 }),
  [APP.onedrive]: () => ({ down: jitter(24_000), up: jitter(540_000, 0.45), conns: 4 }),
  [APP.code]: () => ({ down: jitter(12_000, 0.8), up: jitter(5_000, 0.8), conns: 5 }),
  [APP.node]: (t) => ({ down: t % 45 < 8 ? jitter(1_400_000, 0.4) : jitter(1_500, 0.8), up: jitter(3_000, 0.8), conns: 3 }),
  [APP.teams]: () => ({ down: jitter(190_000, 0.3), up: jitter(160_000, 0.3), conns: 14 }),
  [APP.epic]: () => ({ down: jitter(6_000, 0.6), up: jitter(1_200, 0.6), conns: 4 }),
  [APP.qbit]: () => ({ down: jitter(3_400_000, 0.15), up: jitter(780_000, 0.25), conns: 96 }),
  [APP.system]: () => ({ down: jitter(9_000, 0.6), up: jitter(4_000, 0.6), conns: 21 }),
}

const META: Record<string, { name: string; exe: string; path: string; todayDown: number; todayUp: number; pids: number[] }> = {
  [APP.steam]: { name: 'Steam', exe: 'steam.exe', path: 'C:\\Program Files (x86)\\Steam\\steam.exe', todayDown: 14.2e9, todayUp: 210e6, pids: [8124] },
  [APP.chrome]: { name: 'Google Chrome', exe: 'chrome.exe', path: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', todayDown: 3.1e9, todayUp: 420e6, pids: [5120, 5188, 6012] },
  [APP.discord]: { name: 'Discord', exe: 'Discord.exe', path: 'C:\\Users\\dev\\AppData\\Local\\Discord\\app-1.0.9187\\Discord.exe', todayDown: 640e6, todayUp: 380e6, pids: [9344] },
  [APP.spotify]: { name: 'Spotify', exe: 'Spotify.exe', path: 'C:\\Users\\dev\\AppData\\Roaming\\Spotify\\Spotify.exe', todayDown: 410e6, todayUp: 12e6, pids: [10220] },
  [APP.wu]: { name: 'Windows Update', exe: 'svchost.exe', path: 'C:\\Windows\\System32\\svchost.exe', todayDown: 1.8e9, todayUp: 9e6, pids: [1404] },
  [APP.onedrive]: { name: 'OneDrive', exe: 'OneDrive.exe', path: 'C:\\Program Files\\Microsoft OneDrive\\OneDrive.exe', todayDown: 120e6, todayUp: 2.4e9, pids: [7712] },
  [APP.code]: { name: 'Visual Studio Code', exe: 'Code.exe', path: 'C:\\Users\\dev\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe', todayDown: 96e6, todayUp: 31e6, pids: [11480] },
  [APP.node]: { name: 'Node.js', exe: 'node.exe', path: 'C:\\Program Files\\nodejs\\node.exe', todayDown: 780e6, todayUp: 18e6, pids: [12904, 13020] },
  [APP.teams]: { name: 'Microsoft Teams', exe: 'ms-teams.exe', path: 'C:\\Program Files\\WindowsApps\\MSTeams_24335.208.3315.1951_x64__8wekyb3d8bbwe\\ms-teams.exe', todayDown: 920e6, todayUp: 610e6, pids: [6640] },
  [APP.epic]: { name: 'Epic Games Launcher', exe: 'EpicGamesLauncher.exe', path: 'C:\\Program Files (x86)\\Epic Games\\Launcher\\Portal\\Binaries\\Win64\\EpicGamesLauncher.exe', todayDown: 64e6, todayUp: 8e6, pids: [4420] },
  [APP.qbit]: { name: 'qBittorrent', exe: 'qbittorrent.exe', path: 'C:\\Program Files\\qBittorrent\\qbittorrent.exe', todayDown: 6.7e9, todayUp: 1.9e9, pids: [3388] },
  [APP.system]: { name: 'System', exe: 'System', path: '', todayDown: 52e6, todayUp: 21e6, pids: [4] },
  [APP.adobe]: { name: 'Creative Cloud', exe: 'Creative Cloud.exe', path: 'C:\\Program Files\\Adobe\\Adobe Creative Cloud\\ACC\\Creative Cloud.exe', todayDown: 0, todayUp: 0, pids: [] },
}

function readPref<T extends string>(key: string, allowed: readonly T[], fallback: T): T {
  try {
    const v = localStorage.getItem(key) as T | null
    return v && allowed.includes(v) ? v : fallback
  } catch {
    return fallback
  }
}

function writePref(key: string, value: string) {
  try {
    localStorage.setItem(key, value)
  } catch {
    /* ignore */
  }
}

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))

export function createNetworkMock(): NetworkApi {
  let service: ServiceState = readPref(SERVICE_KEY, ['running', 'not-installed', 'stopped'] as const, 'running')
  let backend: 'windivert' | 'native' = readPref(BACKEND_KEY, ['windivert', 'native'] as const, 'windivert')

  const now = Date.now()
  const adapters: NetAdapter[] = [
    {
      id: ETH,
      index: 12,
      alias: 'Ethernet',
      description: 'Intel(R) Ethernet Controller I225-V',
      kind: 'ethernet',
      status: 'up',
      enabled: true,
      mac: '3C-7C-3F-A1-22-9E',
      ipv4: ['192.168.1.42'],
      ipv6: ['fe80::8d1c:2e4f:9a1b:6c3d'],
      gateways: ['192.168.1.1'],
      dns: ['1.1.1.1', '1.0.0.1'],
      linkSpeedBps: 1_000_000_000,
      mtu: 1500,
      metric: 25,
      autoMetric: true,
      isDefaultRoute: true,
      hasGateway: true,
      ssid: null,
      signal: null,
      rxBytes: 48.2e9,
      txBytes: 3.9e9,
      rxRate: 0,
      txRate: 0,
      internet: 'ok',
      latencyMs: 11.8,
    },
    {
      id: WIFI,
      index: 18,
      alias: 'Wi-Fi',
      description: 'Intel(R) Wi-Fi 6E AX211 160MHz',
      kind: 'wifi',
      status: 'up',
      enabled: true,
      mac: '70-A8-D3-5E-11-4B',
      ipv4: ['192.168.1.57'],
      ipv6: ['fe80::41a2:7bc0:3e19:d4f8'],
      gateways: ['192.168.1.1'],
      dns: ['192.168.1.1'],
      linkSpeedBps: 866_700_000,
      mtu: 1500,
      metric: 35,
      autoMetric: true,
      isDefaultRoute: false,
      hasGateway: true,
      ssid: 'Homenet-5G',
      signal: 78,
      rxBytes: 9.6e9,
      txBytes: 1.2e9,
      rxRate: 0,
      txRate: 0,
      internet: 'ok',
      latencyMs: 23.4,
    },
    {
      id: CELL,
      index: 24,
      alias: 'Cellular',
      description: 'HUAWEI Mobile Broadband USB 4G Modem',
      kind: 'cellular',
      status: 'up',
      enabled: true,
      mac: '0C-5B-8F-27-64-10',
      ipv4: ['10.84.17.203'],
      ipv6: [],
      gateways: ['10.84.17.1'],
      dns: ['10.84.0.10', '10.84.0.11'],
      linkSpeedBps: 150_000_000,
      mtu: 1430,
      metric: 55,
      autoMetric: true,
      isDefaultRoute: false,
      hasGateway: true,
      ssid: null,
      signal: 64,
      rxBytes: 1.4e9,
      txBytes: 0.2e9,
      rxRate: 0,
      txRate: 0,
      internet: 'ok',
      latencyMs: 47.6,
    },
  ]

  const policies = new Map<string, AppPolicy>([
    [
      APP.qbit,
      { appId: APP.qbit, name: 'qBittorrent', path: META[APP.qbit].path, blocked: false, limitDown: 2_000_000, limitUp: 500_000, adapterId: WIFI, fallback: true, priority: 'low', updatedAt: now - 86_400_000 },
    ],
    [
      APP.teams,
      { appId: APP.teams, name: 'Microsoft Teams', path: META[APP.teams].path, blocked: false, limitDown: null, limitUp: null, adapterId: ETH, fallback: true, priority: 'high', updatedAt: now - 3 * 86_400_000 },
    ],
    [
      APP.adobe,
      { appId: APP.adobe, name: 'Creative Cloud', path: META[APP.adobe].path, blocked: true, limitDown: null, limitUp: null, adapterId: null, fallback: true, updatedAt: now - 7 * 86_400_000 },
    ],
  ])

  let rules: NetRule[] = [
    {
      id: 'rule-steam',
      name: 'Steam download mode',
      enabled: true,
      appIds: [APP.steam],
      triggers: [{ type: 'appActivity', metric: 'down', op: 'above', rate: 2_000_000, forSecs: 5 }],
      match: 'all',
      actions: [{ type: 'route', adapterId: ETH }],
      releaseAfterSecs: 60,
      priority: 0,
      createdAt: now - 12 * 86_400_000,
      lastTriggeredAt: now - 47 * 60_000,
    },
    {
      id: 'rule-night',
      name: 'Night downloads',
      enabled: true,
      appIds: [APP.steam, APP.epic, APP.wu, APP.qbit],
      triggers: [{ type: 'schedule', days: [0, 1, 2, 3, 4, 5, 6], from: '01:00', to: '07:00' }],
      match: 'all',
      actions: [
        { type: 'route', adapterId: ETH },
        { type: 'limit', down: null, up: null },
      ],
      releaseAfterSecs: 0,
      priority: 1,
      createdAt: now - 9 * 86_400_000,
      lastTriggeredAt: now - 15 * 3_600_000,
    },
    {
      id: 'rule-failover',
      name: 'Failover to 4G',
      enabled: true,
      appIds: [],
      triggers: [{ type: 'adapterState', adapterId: ETH, state: 'no-internet' }],
      match: 'any',
      actions: [{ type: 'route', adapterId: CELL }],
      releaseAfterSecs: 30,
      priority: 2,
      createdAt: now - 4 * 86_400_000,
      lastTriggeredAt: now - 3 * 86_400_000,
    },
  ]

  let settings: NetSettings = { monitorAlways: false, resetOnSwitch: true, probeIntervalSecs: 15 }

  const totals = new Map<string, { todayDown: number; todayUp: number; totalDown: number; totalUp: number }>()
  for (const [id, m] of Object.entries(META)) {
    totals.set(id, { todayDown: m.todayDown, todayUp: m.todayUp, totalDown: m.todayDown * 6.2, totalUp: m.todayUp * 5.4 })
  }
  /** seconds each app has sustained its current rate condition (for appActivity) */
  const sustain = new Map<string, number>()
  const releaseAt = new Map<string, number>()
  const activeSince = new Map<string, number>()
  let tick = 0
  let lastApps: NetAppUsage[] = []
  let lastActive: ActiveRule[] = []

  const statsListeners = new Set<(s: NetSnapshot) => void>()
  const statusListeners = new Set<(s: NetEngineStatus) => void>()
  let watchers = 0
  let timer: ReturnType<typeof setInterval> | null = null

  const running = () => service === 'running'
  const full = () => running() && backend === 'windivert'

  function status(): NetEngineStatus {
    const on = running()
    return {
      platformSupported: true,
      service,
      serviceVersion: service === 'not-installed' ? null : '0.2.0',
      serviceOutdated: false,
      driver: !on ? 'unknown' : backend === 'windivert' ? 'ok' : 'error',
      driverError:
        on && backend === 'native'
          ? 'WinDivert64.sys could not be loaded (Access is denied). It may have been quarantined by your antivirus.'
          : null,
      engineMode: !on ? 'off' : backend === 'windivert' ? 'intercept' : 'sniff',
      helperFound: true,
      helperPath: 'C:\\Program Files\\DevFlow Manager\\devflow-netd.exe',
      elevated: false,
      capabilities: {
        monitor: true,
        block: on,
        limit: on,
        route: full(),
        adapters: on,
        limitDownload: full(),
        backend: on ? backend : null,
      },
      message: null,
    }
  }

  function emitStatus() {
    const s = status()
    statusListeners.forEach((l) => l(s))
  }

  function scheduleActive(rule: NetRule, d = new Date()): boolean {
    const trig = rule.triggers.find((t) => t.type === 'schedule')
    if (!trig || trig.type !== 'schedule') return false
    const mins = d.getHours() * 60 + d.getMinutes()
    const [fh, fm] = trig.from.split(':').map(Number)
    const [th, tm] = trig.to.split(':').map(Number)
    const from = fh * 60 + fm
    const to = th * 60 + tm
    const inWindow = from <= to ? mins >= from && mins < to : mins >= from || mins < to
    return inWindow && trig.days.includes(d.getDay())
  }

  /** evaluate one trigger for a rule against this tick's raw rates */
  function triggerMatches(rule: NetRule, ti: number, raw: Map<string, { down: number; up: number }>): boolean {
    const t = rule.triggers[ti]
    switch (t.type) {
      case 'always':
        return true
      case 'schedule':
        return scheduleActive({ ...rule, triggers: [t] })
      case 'processRunning':
        return Object.values(META).some((m) => m.exe.toLowerCase() === t.exe.trim().toLowerCase() && m.pids.length > 0)
      case 'adapterState': {
        const a = adapters.find((x) => x.id === t.adapterId)
        if (!a) return false
        if (t.state === 'down') return a.status !== 'up'
        if (t.state === 'up') return a.status === 'up'
        return a.status === 'up' && a.internet === 'none'
      }
      case 'dataUsage': {
        if (t.scope === 'adapter') {
          const a = adapters.find((x) => x.id === t.adapterId)
          return !!a && (t.period === 'day' ? a.rxBytes * 0.04 : a.rxBytes * 0.3) > t.overBytes
        }
        const ids = rule.appIds.length ? rule.appIds : [...totals.keys()]
        const used = ids.reduce((n, id) => n + (totals.get(id)?.todayDown ?? 0) + (totals.get(id)?.todayUp ?? 0), 0)
        return (t.period === 'day' ? used : used * 9) > t.overBytes
      }
      case 'appActivity': {
        const ids = rule.appIds.length ? rule.appIds : [...raw.keys()]
        const rate = ids.reduce((n, id) => {
          const r = raw.get(id)
          if (!r) return n
          return n + (t.metric === 'down' ? r.down : t.metric === 'up' ? r.up : r.down + r.up)
        }, 0)
        const cond = t.op === 'above' ? rate > t.rate : rate < t.rate
        const key = `${rule.id}:${ti}`
        const secs = cond ? (sustain.get(key) ?? 0) + 1 : 0
        sustain.set(key, secs)
        return secs >= t.forSecs
      }
    }
  }

  function evaluateRules(raw: Map<string, { down: number; up: number }>, nowMs: number): ActiveRule[] {
    if (!running()) {
      activeSince.clear()
      return []
    }
    const active: ActiveRule[] = []
    for (const rule of [...rules].sort((a, b) => a.priority - b.priority)) {
      if (!rule.enabled) {
        activeSince.delete(rule.id)
        releaseAt.delete(rule.id)
        continue
      }
      const results = rule.triggers.map((_, i) => triggerMatches(rule, i, raw))
      const matched = rule.triggers.length > 0 && (rule.match === 'all' ? results.every(Boolean) : results.some(Boolean))
      if (matched) {
        releaseAt.set(rule.id, nowMs + rule.releaseAfterSecs * 1000)
        if (!activeSince.has(rule.id)) {
          activeSince.set(rule.id, nowMs)
          rule.lastTriggeredAt = nowMs
        }
      }
      const holding = (releaseAt.get(rule.id) ?? 0) > nowMs
      if (matched || holding) {
        const apps = rule.appIds.length ? rule.appIds.filter((id) => raw.has(id)) : [...raw.keys()]
        active.push({ id: rule.id, apps, since: activeSince.get(rule.id) ?? nowMs })
      } else {
        activeSince.delete(rule.id)
      }
    }
    for (const r of rules) {
      const a = active.find((x) => x.id === r.id)
      r.active = !!a
      r.activeApps = a?.apps ?? []
    }
    return active
  }

  function effectiveFor(appId: string, active: ActiveRule[]): EffectivePolicy | null {
    if (!running()) return null
    const p = policies.get(appId)
    const eff: EffectivePolicy = {
      blocked: p?.blocked ?? false,
      limitDown: full() ? (p?.limitDown ?? null) : null,
      limitUp: p?.limitUp ?? null,
      adapterId: full() ? (p?.adapterId ?? null) : null,
      source: p ? ['policy'] : [],
    }
    for (const a of active) {
      if (!a.apps.includes(appId)) continue
      const rule = rules.find((r) => r.id === a.id)
      if (!rule) continue
      for (const act of rule.actions) {
        if (act.type === 'route' && full()) eff.adapterId = act.adapterId
        if (act.type === 'limit') {
          if (act.down !== undefined && full()) eff.limitDown = act.down
          if (act.up !== undefined) eff.limitUp = act.up
        }
        if (act.type === 'block') eff.blocked = true
        if (act.type === 'allow') eff.blocked = false
      }
      eff.source.push(`rule:${rule.id}`)
    }
    // pinned adapter went down → fall back to Windows' choice
    if (eff.adapterId) {
      const a = adapters.find((x) => x.id === eff.adapterId)
      if (!a || a.status !== 'up') {
        if (p?.fallback !== false) {
          eff.adapterId = null
          eff.source.push('fallback')
        }
      }
    }
    return eff
  }

  function defaultAdapter(): NetAdapter | undefined {
    return adapters.find((a) => a.isDefaultRoute && a.status === 'up') ?? adapters.find((a) => a.status === 'up')
  }

  function buildSnapshot(): NetSnapshot {
    tick++
    const nowMs = Date.now()
    const raw = new Map<string, { down: number; up: number; conns: number }>()
    for (const [id, prof] of Object.entries(PROFILES)) raw.set(id, prof(tick))

    const active = evaluateRules(raw, nowMs)
    const fallbackAdapter = defaultAdapter()
    const adapterLoad = new Map<string, { down: number; up: number }>(adapters.map((a) => [a.id, { down: 0, up: 0 }]))
    const anyUp = !!fallbackAdapter

    const apps: NetAppUsage[] = []
    for (const [id, meta] of Object.entries(META)) {
      const r = raw.get(id)
      const isRunning = meta.pids.length > 0 && !!r
      const eff = effectiveFor(id, active)
      let down = r?.down ?? 0
      let up = r?.up ?? 0
      if (!anyUp || eff?.blocked) {
        down = 0
        up = 0
      }
      if (eff?.limitDown != null) down = Math.min(down, eff.limitDown * (0.94 + Math.random() * 0.05))
      if (eff?.limitUp != null) up = Math.min(up, eff.limitUp * (0.92 + Math.random() * 0.07))
      const carrier = (eff?.adapterId && adapters.find((a) => a.id === eff.adapterId && a.status === 'up')) || fallbackAdapter
      const usedAdapters: string[] = []
      if (carrier && (down > 0 || up > 0 || isRunning)) {
        usedAdapters.push(carrier.id)
        const l = adapterLoad.get(carrier.id)!
        l.down += down
        l.up += up
      }
      // Chrome keeps a few sockets on Wi-Fi (Windows picks per destination)
      if (id === APP.chrome && !eff?.adapterId && adapters.find((a) => a.id === WIFI)?.status === 'up' && carrier?.id !== WIFI) {
        usedAdapters.push(WIFI)
      }
      const tot = totals.get(id)!
      tot.todayDown += down
      tot.todayUp += up
      tot.totalDown += down
      tot.totalUp += up
      // without the engine only connection counts are known
      const local = !running()
      apps.push({
        id,
        name: meta.name,
        path: meta.path,
        exe: meta.exe,
        pids: meta.pids,
        connections: isRunning && !eff?.blocked ? Math.max(1, Math.round(jitter(r!.conns, 0.12))) : 0,
        remoteHosts: isRunning ? Math.max(1, Math.round((r?.conns ?? 0) * 0.6)) : 0,
        rateDown: local ? 0 : down,
        rateUp: local ? 0 : up,
        totalDown: tot.totalDown,
        totalUp: tot.totalUp,
        todayDown: tot.todayDown,
        todayUp: tot.todayUp,
        adapters: usedAdapters,
        lastSeen: isRunning ? nowMs : nowMs - 2 * 86_400_000,
        running: isRunning,
        effective: eff,
      })
    }

    for (const a of adapters) {
      const l = adapterLoad.get(a.id)!
      const live = a.status === 'up'
      a.rxRate = live ? l.down + jitter(2_500, 0.8) : 0
      a.txRate = live ? l.up + jitter(1_200, 0.8) : 0
      a.rxBytes += a.rxRate
      a.txBytes += a.txRate
      if (live && tick % 3 === 0 && a.latencyMs != null) {
        const base = a.kind === 'ethernet' ? 11.5 : a.kind === 'wifi' ? 22 : 46
        a.latencyMs = Math.round(jitter(base, 0.18) * 10) / 10
      }
      if (live && a.kind === 'wifi' && tick % 4 === 0) a.signal = Math.round(Math.min(96, Math.max(55, (a.signal ?? 78) + (Math.random() * 6 - 3))))
    }

    lastApps = apps
    lastActive = active
    return {
      ts: nowMs,
      adapters: adapters.map((a) => ({ id: a.id, rxRate: a.rxRate, txRate: a.txRate, rxBytes: a.rxBytes, txBytes: a.txBytes, status: a.status })),
      apps,
      totalDown: adapters.reduce((n, a) => n + a.rxRate, 0),
      totalUp: adapters.reduce((n, a) => n + a.txRate, 0),
      activeRules: active,
      source: running() ? 'service' : 'local',
    }
  }

  function ensureTimer() {
    if (watchers > 0 && !timer) {
      const push = () => {
        const snap = buildSnapshot()
        statsListeners.forEach((l) => l(snap))
      }
      push()
      timer = setInterval(push, 1000)
    } else if (watchers <= 0 && timer) {
      clearInterval(timer)
      timer = null
    }
  }

  const needsEngine = (what: string): NetActionResult => ({
    ok: false,
    needsService: true,
    error: `${what} needs the DevFlow network engine. Install or start it first.`,
  })

  function setService(next: ServiceState) {
    service = next
    writePref(SERVICE_KEY, next === 'starting' ? 'running' : next)
    emitStatus()
  }

  function setBackend(next: 'windivert' | 'native') {
    backend = next
    writePref(BACKEND_KEY, next)
    emitStatus()
  }

  if (typeof window !== 'undefined') {
    const w = window as unknown as { __devflowMock?: Record<string, unknown> }
    w.__devflowMock = { ...(w.__devflowMock ?? {}), net: { setService, setBackend, status } }
  }

  // build one sample so netApps() has data before anyone watches
  buildSnapshot()

  const api: NetworkApi = {
    netStatus: async () => status(),
    netInstallService: async () => {
      // the real call shows a Windows UAC prompt here
      setService('starting')
      await wait(1800)
      setService('running')
      return { ok: true }
    },
    netUninstallService: async () => {
      await wait(600)
      setService('not-installed')
      return { ok: true }
    },
    netStartService: async () => {
      if (service === 'not-installed') return { ok: false, error: 'The network engine is not installed.', needsService: true }
      setService('starting')
      await wait(1200)
      setService('running')
      return { ok: true }
    },
    netAdapters: async () => adapters.map((a) => ({ ...a, ipv4: [...a.ipv4], gateways: [...a.gateways], dns: [...a.dns] })),
    netSetAdapterEnabled: async (id, enabled) => {
      if (!running()) return needsEngine('Turning adapters on or off')
      const a = adapters.find((x) => x.id === id)
      if (!a) return { ok: false, error: 'Adapter not found' }
      await wait(900)
      a.enabled = enabled
      a.status = enabled ? 'up' : 'disabled'
      if (!enabled) {
        a.rxRate = 0
        a.txRate = 0
        if (a.isDefaultRoute) {
          a.isDefaultRoute = false
          const next = adapters.filter((x) => x.status === 'up').sort((x, y) => (x.metric ?? 99) - (y.metric ?? 99))[0]
          if (next) next.isDefaultRoute = true
        }
      } else if (!adapters.some((x) => x.isDefaultRoute) || adapters.every((x) => x.autoMetric)) {
        // automatic metrics: Windows prefers the lowest-metric connected adapter
        const best = adapters.filter((x) => x.status === 'up').sort((x, y) => (x.metric ?? 99) - (y.metric ?? 99))[0]
        adapters.forEach((x) => (x.isDefaultRoute = x === best))
      }
      return { ok: true }
    },
    netSetPrimaryAdapter: async (id) => {
      if (!running()) return needsEngine('Changing the primary connection')
      await wait(500)
      if (id === null) {
        for (const a of adapters) {
          a.autoMetric = true
          a.metric = a.kind === 'ethernet' ? 25 : a.kind === 'wifi' ? 35 : 55
        }
        const best = adapters.filter((a) => a.status === 'up').sort((x, y) => (x.metric ?? 99) - (y.metric ?? 99))[0]
        adapters.forEach((a) => (a.isDefaultRoute = a === best))
        return { ok: true }
      }
      const target = adapters.find((a) => a.id === id)
      if (!target || target.status !== 'up') return { ok: false, error: 'That connection is not connected.' }
      for (const a of adapters) {
        a.isDefaultRoute = a.id === id
        a.autoMetric = false
        a.metric = a.id === id ? 5 : (a.metric ?? 50) < 10 ? 50 : a.metric
      }
      return { ok: true }
    },
    netTestAdapter: async (id): Promise<AdapterTestResult> => {
      const a = adapters.find((x) => x.id === id)
      await wait(2600)
      if (!a || a.status !== 'up') return { ok: false, latencyMs: null, downBps: null, error: 'The adapter is not connected.' }
      const mbps = a.kind === 'ethernet' ? jitter(480, 0.1) : a.kind === 'wifi' ? jitter(310, 0.15) : jitter(42, 0.25)
      return { ok: true, latencyMs: Math.round(jitter(a.latencyMs ?? 20, 0.1) * 10) / 10, downBps: (mbps * 1e6) / 8, error: null }
    },
    netApps: async () => lastApps.map((a) => ({ ...a })),
    netAppIcon: async () => null,
    netPolicies: async () => [...policies.values()].map((p) => ({ ...p })),
    netSetPolicy: async (policy) => {
      await wait(250)
      policies.set(policy.appId, { ...policy, updatedAt: Date.now() })
      if (!META[policy.appId]) {
        META[policy.appId] = { name: policy.name ?? policy.path.split('\\').pop() ?? policy.appId, exe: policy.path.split('\\').pop() ?? '', path: policy.path, todayDown: 0, todayUp: 0, pids: [] }
        totals.set(policy.appId, { todayDown: 0, todayUp: 0, totalDown: 0, totalUp: 0 })
      }
      return running() ? { ok: true } : { ok: true, needsService: true }
    },
    netClearPolicy: async (appId) => {
      await wait(200)
      policies.delete(appId)
      return { ok: true }
    },
    netRules: async () =>
      rules.map((r) => {
        const a = lastActive.find((x) => x.id === r.id)
        return { ...r, active: !!a, activeApps: a?.apps ?? [] }
      }),
    netSaveRule: async (rule) => {
      await wait(250)
      const id = rule.id || `rule-${Date.now().toString(36)}`
      const existing = rules.find((r) => r.id === id)
      const saved: NetRule = {
        ...rule,
        id,
        createdAt: existing?.createdAt ?? rule.createdAt ?? Date.now(),
        priority: existing?.priority ?? rules.length,
        active: existing?.active ?? false,
        activeApps: existing?.activeApps ?? [],
        lastTriggeredAt: existing?.lastTriggeredAt,
      }
      rules = existing ? rules.map((r) => (r.id === id ? saved : r)) : [...rules, saved]
      return running() ? { ok: true, rule: saved } : { ok: true, rule: saved, needsService: true }
    },
    netDeleteRule: async (id) => {
      await wait(150)
      rules = rules.filter((r) => r.id !== id)
      rules.forEach((r, i) => (r.priority = i))
      return { ok: true }
    },
    netReorderRules: async (ids) => {
      const byId = new Map(rules.map((r) => [r.id, r]))
      rules = ids.map((id) => byId.get(id)).filter((r): r is NetRule => !!r)
      rules.forEach((r, i) => (r.priority = i))
      return { ok: true }
    },
    netSettings: async () => ({ ...settings }),
    netUpdateSettings: async (patch) => {
      settings = { ...settings, ...patch }
      return { ...settings }
    },
    netResetConnections: async () => {
      if (!running()) return needsEngine('Resetting connections')
      await wait(700)
      return { ok: true }
    },
    netPickApp: async () => {
      // stands in for the native .exe picker
      await wait(300)
      const path = 'C:\\Program Files\\Battle.net\\Battle.net.exe'
      return { path, appId: path.toLowerCase(), name: 'Battle.net' }
    },
    netWatch: async (on) => {
      watchers = Math.max(0, watchers + (on ? 1 : -1))
      ensureTimer()
    },
    onNetStats: (cb) => {
      statsListeners.add(cb)
      return () => statsListeners.delete(cb)
    },
    onNetStatus: (cb) => {
      statusListeners.add(cb)
      return () => statusListeners.delete(cb)
    },
  }
  return api
}
