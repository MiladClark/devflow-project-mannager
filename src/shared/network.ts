/**
 * Network control — renderer types. Mirrors crates/netproto/src/lib.rs
 * (camelCase JSON). Rates are bytes/second, sizes are bytes, times are ms
 * since the Unix epoch.
 */

export type AdapterKind = 'ethernet' | 'wifi' | 'cellular' | 'vpn' | 'virtual' | 'loopback' | 'other'
export type AdapterStatus = 'up' | 'down' | 'disabled' | 'unknown'
export type InternetState = 'ok' | 'none' | 'unknown'

export interface NetAdapter {
  /** Interface GUID — stable id used by policies and rules */
  id: string
  index: number
  alias: string
  description: string
  kind: AdapterKind
  status: AdapterStatus
  /** administrative state (false = disabled) */
  enabled: boolean
  mac: string | null
  ipv4: string[]
  ipv6: string[]
  gateways: string[]
  dns: string[]
  linkSpeedBps: number | null
  mtu: number | null
  /** IPv4 interface metric — lower is preferred by Windows */
  metric: number | null
  autoMetric: boolean
  /** carries the system default route right now */
  isDefaultRoute: boolean
  hasGateway: boolean
  ssid: string | null
  /** Wi-Fi signal 0–100 */
  signal: number | null
  rxBytes: number
  txBytes: number
  rxRate: number
  txRate: number
  internet: InternetState
  latencyMs: number | null
}

export interface AdapterTraffic {
  id: string
  rxRate: number
  txRate: number
  rxBytes: number
  txBytes: number
  status: AdapterStatus
}

export interface EffectivePolicy {
  blocked: boolean
  limitDown: number | null
  limitUp: number | null
  adapterId: string | null
  /** 'policy' | 'rule:<id>' | 'fallback' */
  source: string[]
}

export interface NetAppUsage {
  /** normalized exe path (lowercase) or 'system' */
  id: string
  name: string
  path: string
  exe: string
  pids: number[]
  connections: number
  remoteHosts: number
  rateDown: number
  rateUp: number
  totalDown: number
  totalUp: number
  todayDown: number
  todayUp: number
  /** adapter ids carrying this app's traffic */
  adapters: string[]
  lastSeen: number
  running: boolean
  effective: EffectivePolicy | null
}

export type Priority = 'low' | 'normal' | 'high'

export interface AppPolicy {
  appId: string
  name?: string | null
  path: string
  blocked: boolean
  /** bytes/s, null = unlimited */
  limitDown?: number | null
  limitUp?: number | null
  /** pin new connections to this adapter id, null = Windows decides */
  adapterId?: string | null
  /** fall back to the system default if the pinned adapter is down */
  fallback: boolean
  priority?: Priority
  updatedAt?: number
}

export type RateMetric = 'down' | 'up' | 'total'

export type RuleTrigger =
  | { type: 'always' }
  /** days: 0 = Sunday … 6 = Saturday; from/to "HH:MM" local time (from > to wraps midnight) */
  | { type: 'schedule'; days: number[]; from: string; to: string }
  /** the rule's apps sustain a rate above/below `rate` bytes/s for `forSecs` seconds */
  | { type: 'appActivity'; metric: RateMetric; op: 'above' | 'below'; rate: number; forSecs: number }
  | { type: 'processRunning'; exe: string }
  | { type: 'adapterState'; adapterId: string; state: 'down' | 'up' | 'no-internet' }
  | { type: 'dataUsage'; scope: 'app' | 'adapter'; adapterId?: string | null; period: 'day' | 'month'; overBytes: number }

export type RuleAction =
  | { type: 'route'; adapterId: string }
  | { type: 'limit'; down?: number | null; up?: number | null }
  | { type: 'block' }
  | { type: 'allow' }

export interface NetRule {
  id: string
  name: string
  enabled: boolean
  /** normalized exe paths; empty = every app */
  appIds: string[]
  triggers: RuleTrigger[]
  match: 'all' | 'any'
  actions: RuleAction[]
  /** stay active this long after the triggers stop matching */
  releaseAfterSecs: number
  /** lower runs first; later rules override earlier ones */
  priority: number
  createdAt: number
  // runtime, filled by the backend
  active?: boolean
  activeApps?: string[]
  lastTriggeredAt?: number
}

export interface NetSettings {
  monitorAlways: boolean
  resetOnSwitch: boolean
  probeIntervalSecs: number
}

export type ServiceState = 'not-installed' | 'stopped' | 'starting' | 'running' | 'unknown'
export type DriverState = 'ok' | 'missing' | 'error' | 'unknown'
export type EngineMode = 'intercept' | 'sniff' | 'off'

export interface NetCapabilities {
  monitor: boolean
  block: boolean
  /** some bandwidth limiting is available (upload at least) */
  limit: boolean
  route: boolean
  adapters: boolean
  /** download limiting available (needs the WinDivert backend) */
  limitDownload: boolean
  /**
   * 'windivert' = full control; 'native' = Windows-only features (live stats,
   * blocking, upload limits — no per-app routing or download limits, e.g. when
   * the WinDivert driver is missing or blocked by antivirus); null = engine off
   */
  backend: 'windivert' | 'native' | null
}

export interface NetEngineStatus {
  platformSupported: boolean
  service: ServiceState
  serviceVersion: string | null
  serviceOutdated: boolean
  driver: DriverState
  driverError: string | null
  engineMode: EngineMode
  helperFound: boolean
  helperPath: string | null
  /** the UI process itself is elevated */
  elevated: boolean
  capabilities: NetCapabilities
  message: string | null
}

export interface ActiveRule {
  id: string
  apps: string[]
  since: number
}

/** `net:stats` payload, pushed every second while watched */
export interface NetSnapshot {
  ts: number
  adapters: AdapterTraffic[]
  apps: NetAppUsage[]
  totalDown: number
  totalUp: number
  activeRules: ActiveRule[]
  /** 'service' = full per-app rates; 'local' = connection counts only */
  source: 'service' | 'local'
}

export interface NetActionResult {
  ok: boolean
  error?: string
  /** the action needs the network service to be installed/running */
  needsService?: boolean
}

export interface AdapterTestResult {
  ok: boolean
  latencyMs: number | null
  downBps: number | null
  error: string | null
}

/** window.api additions for the Network page */
export interface NetworkApi {
  netStatus(): Promise<NetEngineStatus>
  /** installs + starts the background service (shows a Windows UAC prompt) */
  netInstallService(): Promise<NetActionResult>
  netUninstallService(): Promise<NetActionResult>
  netStartService(): Promise<NetActionResult>
  netAdapters(): Promise<NetAdapter[]>
  netSetAdapterEnabled(id: string, enabled: boolean): Promise<NetActionResult>
  /** make an adapter Windows' preferred route; null = automatic */
  netSetPrimaryAdapter(id: string | null): Promise<NetActionResult>
  /** latency + short download test through one adapter */
  netTestAdapter(id: string): Promise<AdapterTestResult>
  netApps(): Promise<NetAppUsage[]>
  /** data:image/png;base64,… or null */
  netAppIcon(path: string): Promise<string | null>
  netPolicies(): Promise<AppPolicy[]>
  netSetPolicy(policy: AppPolicy): Promise<NetActionResult>
  netClearPolicy(appId: string): Promise<NetActionResult>
  netRules(): Promise<NetRule[]>
  netSaveRule(rule: NetRule): Promise<NetActionResult & { rule?: NetRule }>
  netDeleteRule(id: string): Promise<NetActionResult>
  netReorderRules(ids: string[]): Promise<NetActionResult>
  netSettings(): Promise<NetSettings>
  netUpdateSettings(patch: Partial<NetSettings>): Promise<NetSettings>
  /** drop an app's open connections so a new adapter/limit applies immediately */
  netResetConnections(appId: string): Promise<NetActionResult>
  /** browse for an .exe to add a policy for an app that is not running */
  netPickApp(): Promise<{ path: string; appId: string; name: string } | null>
  /** start/stop the 1 s `net:stats` stream (ref-counted per caller) */
  netWatch(on: boolean): Promise<void>
  onNetStats(cb: (snap: NetSnapshot) => void): () => void
  onNetStatus(cb: (status: NetEngineStatus) => void): () => void
}
