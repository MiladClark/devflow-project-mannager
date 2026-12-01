/**
 * Remote hosts (SSH) — contract shared by crates/remote (Rust) and the UI.
 * Everything goes over SSH: databases through local port forwards (tunnels),
 * Docker through a forwarded /var/run/docker.sock, terminals through ssh.exe.
 * camelCase JSON; bytes; ms since the Unix epoch.
 */

export type RemoteAuth = 'key' | 'password' | 'agent'
export type HostEnvironment = 'production' | 'staging' | 'development'

export interface RemoteHost {
  id: string
  name: string
  host: string
  /** SSH port (22) */
  port: number
  user: string
  auth: RemoteAuth
  /** private key file for auth = 'key' */
  keyPath: string | null
  /** a password (auth=password) or key passphrase is stored, DPAPI-encrypted */
  hasSecret: boolean
  environment: HostEnvironment
  /** writes (DB edits, container actions, service control) are refused; default true for production */
  readOnly: boolean
  tags: string[]
  /** pinned host key (SHA256:… fingerprint) — set when the user trusts it on first connect */
  hostKeyFingerprint: string | null
  hostKeyAlgorithm: string | null
  createdAt: number
  lastConnectedAt: number | null
  /** detected on connect: `uname -sr` + /etc/os-release PRETTY_NAME */
  os: string | null
  /** docker CLI/socket available on the host (null = not checked yet) */
  dockerAvailable: boolean | null
}

/** what the UI sends to create/update a host (secret only when changed) */
export interface RemoteHostInput {
  id?: string | null
  name: string
  host: string
  port: number
  user: string
  auth: RemoteAuth
  keyPath?: string | null
  /** password or key passphrase; undefined = keep the stored one; '' = clear it */
  secret?: string
  environment: HostEnvironment
  readOnly: boolean
  tags: string[]
}

export type HostConnState = 'disconnected' | 'connecting' | 'connected' | 'error'

export interface HostStatus {
  id: string
  state: HostConnState
  latencyMs: number | null
  error: string | null
  /** active local port forwards */
  tunnels: TunnelInfo[]
  connectedAt: number | null
}

export interface TunnelInfo {
  /** 127.0.0.1:<localPort> → <remoteTarget> */
  localPort: number
  /** "10.0.0.5:5432" or "unix:/var/run/docker.sock" */
  remoteTarget: string
  /** what uses it, e.g. "data:remote:<hostId>:docker:pg" or "docker" */
  purpose: string
  openedAt: number
}

export interface HostKeyInfo {
  algorithm: string
  /** "SHA256:…" */
  fingerprint: string
  /** we have a pinned key for this host */
  known: boolean
  /** pinned key differs from the presented one — possible MITM; never auto-accept */
  changed: boolean
}

export interface RemoteTestResult {
  ok: boolean
  error?: string
  latencyMs?: number
  /** always returned when the server presented a key (even if auth then failed) */
  hostKey?: HostKeyInfo
  /** the key is unknown/changed: show it and call remoteTrustHostKey before connecting */
  needsHostKeyTrust?: boolean
  os?: string | null
  dockerAvailable?: boolean | null
}

export interface ActionResult {
  ok: boolean
  error?: string
}

// ---------------------------------------------------------------- phase 3: server dashboard

export interface DiskUsage {
  mount: string
  fs: string
  totalBytes: number
  usedBytes: number
}

export interface HostMetrics {
  ts: number
  cpuPercent: number
  cpuCores: number
  /** 1 / 5 / 15 minute load averages */
  load: [number, number, number]
  memTotalBytes: number
  memUsedBytes: number
  swapTotalBytes: number
  swapUsedBytes: number
  disks: DiskUsage[]
  uptimeSecs: number
  /** bytes/s across non-loopback interfaces, from the previous sample */
  netRxRate: number
  netTxRate: number
  processCount: number
}

export type RemoteServiceState = 'running' | 'stopped' | 'failed' | 'other'

export interface RemoteService {
  /** systemd unit, e.g. "nginx.service" */
  name: string
  description: string
  state: RemoteServiceState
  /** systemd sub-state, e.g. "running", "dead", "exited" */
  subState: string
  /** enabled at boot */
  enabled: boolean | null
  /** recognised database engine for this unit (postgresql, mysql/mariadb, mongod, redis) */
  engine: 'postgres' | 'mysql' | 'mariadb' | 'mongodb' | 'redis' | null
}

export interface RemoteProcess {
  pid: number
  user: string
  cpuPercent: number
  memPercent: number
  rssBytes: number
  command: string
}

export interface ServiceActionResult extends ActionResult {
  /** the action needs root and passwordless sudo is not configured — open a terminal instead */
  needsSudo?: boolean
}

/** a log line from journalctl (or a log file) */
export interface RemoteLogLine {
  ts: number
  unit: string | null
  priority: number | null
  text: string
}

// ---------------------------------------------------------------- window.api additions

export interface RemoteApi {
  remoteHosts(): Promise<RemoteHost[]>
  remoteSaveHost(input: RemoteHostInput): Promise<ActionResult & { host?: RemoteHost }>
  remoteDeleteHost(id: string): Promise<ActionResult>
  /** pick a private key file (OpenSSH/PEM) */
  remotePickKey(): Promise<string | null>
  /** test an unsaved or saved host; reports the host key for first-use trust */
  remoteTest(input: RemoteHostInput): Promise<RemoteTestResult>
  /** pin this fingerprint for the host (first use or after a deliberate key change) */
  remoteTrustHostKey(id: string, fingerprint: string): Promise<ActionResult>
  remoteConnect(id: string): Promise<HostStatus>
  remoteDisconnect(id: string): Promise<HostStatus>
  remoteStatus(): Promise<HostStatus[]>
  /** interactive SSH session in the app terminal (ssh.exe in a PTY) */
  remoteTerminal(id: string): Promise<{ ok: boolean; sessionId?: string; error?: string }>
  // phase 3
  remoteMetrics(id: string): Promise<HostMetrics>
  remoteServices(id: string): Promise<RemoteService[]>
  remoteServiceAction(id: string, unit: string, action: 'start' | 'stop' | 'restart'): Promise<ServiceActionResult>
  remoteProcesses(id: string): Promise<RemoteProcess[]>
  remoteLogs(id: string, unit: string | null, lines: number): Promise<RemoteLogLine[]>
  // phase 2 — which Docker engine the Containers workspace (all docker:* calls) talks to
  /** null = this computer */
  dockerContext(): Promise<string | null>
  dockerSetContext(hostId: string | null): Promise<ActionResult>
  onRemoteStatus(cb: (status: HostStatus) => void): () => void
  onDockerContextChanged(cb: (hostId: string | null) => void): () => void
}
