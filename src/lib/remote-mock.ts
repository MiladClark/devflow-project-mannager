/**
 * Browser-preview mock for remote hosts over SSH (src/shared/remote.ts →
 * RemoteApi) plus the Docker engines that live on them.
 *
 *  - Production VPS (read-only, key auth): Docker (traefik + app stack +
 *    redis), PostgreSQL 16 as a systemd service, a failed backup unit
 *  - Staging (password auth, writable): Docker (web/api/mysql/mailhog),
 *    redis-server service; service control needs sudo except for app units
 *  - Legacy DB server: its pinned host key no longer matches — the connect
 *    flow must show the MITM warning before anything else works
 *  - hosts added in the preview present an unknown key → first-use trust
 *
 * Status events, believable live metrics, journald logs, processes, an
 * `ssh` terminal, local port forwards (tunnels) and docker context switching.
 */
import type {
  ActionResult as DataActionResult,
  ContainerAction,
  ContainerDetail,
  ContainerState,
  ContainerStats,
  ContainerSummary,
  DataSource,
  DbEngine,
  EnvVar,
  ImageInfo,
  MountInfo,
  NetworkInfo,
  PortBinding,
  PullProgress,
  VolumeInfo,
} from '../shared/data'
import type {
  HostKeyInfo,
  HostMetrics,
  HostStatus,
  RemoteApi,
  RemoteHost,
  RemoteHostInput,
  RemoteLogLine,
  RemoteProcess,
  RemoteService,
  TunnelInfo,
} from '../shared/remote'
import type { LogLine } from '../shared/types'
import type { DockerApi } from './docker-mock'
import { asciiTable, openMockShell } from './mock-shell'

const NOW = Date.now()
const MIN = 60_000
const HOUR = 3_600_000
const DAY = 24 * HOUR
const MB = 1024 * 1024
const GB = 1024 * MB

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
const rnd = (a: number, b: number) => a + Math.random() * (b - a)
const pick = <T,>(arr: readonly T[]): T => arr[Math.floor(Math.random() * arr.length)]
const hex = (n: number) => Array.from({ length: n }, () => Math.floor(Math.random() * 16).toString(16)).join('')
const fp = () => `SHA256:${btoa(String.fromCharCode(...Array.from({ length: 32 }, () => Math.floor(Math.random() * 256)))).replace(/=+$/, '')}`

// ================================================================ hosts

interface HostSim {
  host: RemoteHost
  /** the key the server presents right now */
  presentedKey: { algorithm: string; fingerprint: string }
  status: HostStatus
  cores: number
  memTotal: number
  swapTotal: number
  disks: { mount: string; fs: string; totalBytes: number; usedBytes: number }[]
  bootedAt: number
  metrics: { cpu: number; mem: number; swap: number; load: [number, number, number]; rx: number; tx: number; procs: number }
  services: RemoteService[]
  /** units the SSH user may control without a sudo password */
  sudoFree: (unit: string) => boolean
  /** password the mock accepts for auth=password ('any' = any non-empty one) */
  password?: string
  /** the secret saved in DevFlow (undefined = the seeded one, if hasSecret) — preview: one containing "wrong" is rejected */
  storedSecret?: string
  /** remote Docker containers (null = no docker on this host) */
  docker: RemoteContainerSpec[] | null
  /** Explorer sources living on the host */
  sources: RemoteSourceSpec[]
  logs: RemoteLogLine[]
}

export interface RemoteSourceSpec {
  kind: 'docker' | 'service'
  /** container name / systemd unit */
  ref: string
  engine: DbEngine
  /** server profile in data-mock */
  profile: 'remote-pg' | 'remote-mysql' | 'remote-maria' | 'redis'
  database: string | null
  user: string | null
  port: number
  version: string
}

interface RemoteContainerSpec {
  name: string
  image: string
  kind: 'proxy' | 'web' | 'api' | 'worker' | 'redis' | 'mysql' | 'postgres' | 'mail' | 'cron' | 'admin'
  state: ContainerState
  ports: PortBinding[]
  engine: DbEngine | null
  compose?: { project: string; service: string }
  health?: 'healthy' | 'unhealthy' | null
  command: string
  env: [string, string][]
  mounts: MountInfo[]
  memLimit: number
  cpuBase: number
  memBase: number
  createdAgo: number
  startedAgo?: number
  exitCode?: number
}

const port = (host: number | null, container: number, hostIp: string | null = '0.0.0.0'): PortBinding => ({ hostIp: host == null ? null : hostIp, hostPort: host, containerPort: container, protocol: 'tcp' })
const vol = (source: string, destination: string): MountInfo => ({ type: 'volume', source, destination, mode: 'z', rw: true })
const bind = (source: string, destination: string, rw = false): MountInfo => ({ type: 'bind', source, destination, mode: rw ? 'rw' : 'ro', rw })
const svc = (name: string, description: string, state: RemoteService['state'], subState: string, enabled: boolean | null = true, engine: RemoteService['engine'] = null): RemoteService => ({ name, description, state, subState, enabled, engine })

function makeHosts(): HostSim[] {
  const prodKey = { algorithm: 'ssh-ed25519', fingerprint: 'SHA256:q3Vt0bJx9wqgk1E4m8yZ7sPj2Lr6Nf0HcYuWd5TaKvE' }
  const stageKey = { algorithm: 'ecdsa-sha2-nistp256', fingerprint: 'SHA256:Lk2mW9p0QeR7tYb3ZcV1xN8sJ4hG6fD5aU0iO2eXyPq' }
  const legacyOld = 'SHA256:8hJd3kLq0WmZp5Rt2Yx7Vb9Nc4Fg6Hs1Ae0Uo3Ik2Tw'
  const legacyNew = { algorithm: 'ssh-rsa', fingerprint: 'SHA256:Zx9Qw2Er4Ty6Ui8Op0As1Df3Gh5Jk7Lm9Nb2Vc4Xz6' }

  const prod: HostSim = {
    host: {
      id: 'h-prod',
      name: 'Production VPS',
      host: '203.0.113.10',
      port: 22,
      user: 'deploy',
      auth: 'key',
      keyPath: 'C:\\Users\\dev\\.ssh\\id_ed25519',
      hasSecret: false,
      environment: 'production',
      readOnly: true,
      tags: ['hetzner', 'fsn1', 'acme'],
      hostKeyFingerprint: prodKey.fingerprint,
      hostKeyAlgorithm: prodKey.algorithm,
      createdAt: NOW - 120 * DAY,
      lastConnectedAt: NOW - 2 * DAY - 3 * HOUR,
      os: 'Ubuntu 24.04.1 LTS · Linux 6.8.0-49-generic',
      dockerAvailable: true,
    },
    presentedKey: prodKey,
    status: { id: 'h-prod', state: 'disconnected', latencyMs: null, error: null, tunnels: [], connectedAt: null },
    cores: 4,
    memTotal: 8 * GB,
    swapTotal: 2 * GB,
    disks: [
      { mount: '/', fs: 'ext4', totalBytes: 76 * GB, usedBytes: 41.3 * GB },
      { mount: '/var/lib/docker', fs: 'xfs', totalBytes: 196 * GB, usedBytes: 88.2 * GB },
      { mount: '/boot', fs: 'ext4', totalBytes: 1.9 * GB, usedBytes: 0.31 * GB },
    ],
    bootedAt: NOW - 37 * DAY - 5 * HOUR,
    metrics: { cpu: 18, mem: 5.1 * GB, swap: 0.21 * GB, load: [0.62, 0.71, 0.66], rx: 410_000, tx: 1_900_000, procs: 214 },
    services: [
      svc('postgresql@16-main.service', 'PostgreSQL Cluster 16-main', 'running', 'running', true, 'postgres'),
      svc('docker.service', 'Docker Application Container Engine', 'running', 'running'),
      svc('containerd.service', 'containerd container runtime', 'running', 'running'),
      svc('ssh.service', 'OpenBSD Secure Shell server', 'running', 'running'),
      svc('cron.service', 'Regular background program processing daemon', 'running', 'running'),
      svc('fail2ban.service', 'Fail2Ban Service', 'running', 'running'),
      svc('prometheus-node-exporter.service', 'Prometheus exporter for machine metrics', 'running', 'running'),
      svc('acme-backup.service', 'Nightly pg_dump to object storage', 'failed', 'failed', true),
      svc('ufw.service', 'Uncomplicated firewall', 'other', 'exited'),
      svc('unattended-upgrades.service', 'Unattended Upgrades Shutdown', 'running', 'running'),
      svc('systemd-journald.service', 'Journal Service', 'running', 'running', null),
      svc('snapd.service', 'Snap Daemon', 'stopped', 'dead', false),
    ],
    sudoFree: () => false,
    docker: [
      { name: 'traefik', image: 'traefik:v3.2', kind: 'proxy', state: 'running', ports: [port(80, 80), port(443, 443)], engine: null, compose: { project: 'acme', service: 'traefik' }, command: 'traefik --providers.docker --entrypoints.web.address=:80 --entrypoints.websecure.address=:443', env: [['TRAEFIK_LOG_LEVEL', 'INFO'], ['CF_DNS_API_TOKEN', 'cf_9d1b7e5a42c0f3e8b6a1d2c4']], mounts: [bind('/var/run/docker.sock', '/var/run/docker.sock'), vol('acme_letsencrypt', '/letsencrypt')], memLimit: 512 * MB, cpuBase: 0.8, memBase: 64 * MB, createdAgo: 21 * DAY, startedAgo: 21 * DAY },
      { name: 'acme-web-1', image: 'ghcr.io/acme/web:2.14.0', kind: 'web', state: 'running', ports: [port(null, 3000)], engine: null, compose: { project: 'acme', service: 'web' }, health: 'healthy', command: 'node server.js', env: [['NODE_ENV', 'production'], ['NEXTAUTH_SECRET', 'q9VwX2kPz7Ls4Rt8Yb1Nc6Fm'], ['API_URL', 'http://api:8080']], mounts: [], memLimit: 1 * GB, cpuBase: 4.5, memBase: 310 * MB, createdAgo: 3 * DAY, startedAgo: 3 * DAY },
      { name: 'acme-api-1', image: 'ghcr.io/acme/api:2.14.0', kind: 'api', state: 'running', ports: [port(null, 8080)], engine: null, compose: { project: 'acme', service: 'api' }, health: 'healthy', command: '/app/api serve', env: [['DATABASE_URL', 'postgresql://acme:Pr0d-db-S3cret@172.17.0.1:5432/acme_production'], ['REDIS_URL', 'redis://redis:6379/0'], ['JWT_SECRET', 'b3f1c9d2a8e7']], mounts: [], memLimit: 1 * GB, cpuBase: 7, memBase: 220 * MB, createdAgo: 3 * DAY, startedAgo: 3 * DAY },
      { name: 'acme-worker-1', image: 'ghcr.io/acme/api:2.14.0', kind: 'worker', state: 'running', ports: [], engine: null, compose: { project: 'acme', service: 'worker' }, command: '/app/api worker --queues=default,mail', env: [['REDIS_URL', 'redis://redis:6379/0']], mounts: [], memLimit: 512 * MB, cpuBase: 2, memBase: 140 * MB, createdAgo: 3 * DAY, startedAgo: 3 * DAY },
      { name: 'redis-prod', image: 'redis:7.4-alpine', kind: 'redis', state: 'running', ports: [port(6379, 6379, '127.0.0.1')], engine: 'redis', compose: { project: 'acme', service: 'redis' }, health: 'healthy', command: 'redis-server --appendonly yes --maxmemory 512mb', env: [], mounts: [vol('acme_redis', '/data')], memLimit: 768 * MB, cpuBase: 0.9, memBase: 96 * MB, createdAgo: 21 * DAY, startedAgo: 21 * DAY },
      { name: 'pg-backup-1', image: 'prodrigestivill/postgres-backup-local:16', kind: 'cron', state: 'exited', ports: [], engine: null, command: '/backup.sh', env: [['POSTGRES_PASSWORD', 'Pr0d-db-S3cret']], mounts: [vol('acme_backups', '/backups')], memLimit: 256 * MB, cpuBase: 0, memBase: 0, createdAgo: 40 * DAY, startedAgo: 9 * HOUR, exitCode: 1 },
    ],
    sources: [
      { kind: 'service', ref: 'postgresql@16-main.service', engine: 'postgres', profile: 'remote-pg', database: 'acme_production', user: 'acme', port: 5432, version: '16.6' },
      { kind: 'docker', ref: 'redis-prod', engine: 'redis', profile: 'redis', database: null, user: null, port: 6379, version: '7.4.1' },
    ],
    logs: [],
  }

  const staging: HostSim = {
    host: {
      id: 'h-stage',
      name: 'Staging',
      host: '198.51.100.24',
      port: 2222,
      user: 'ubuntu',
      auth: 'password',
      keyPath: null,
      hasSecret: true,
      environment: 'staging',
      readOnly: false,
      tags: ['digitalocean', 'acme'],
      hostKeyFingerprint: stageKey.fingerprint,
      hostKeyAlgorithm: stageKey.algorithm,
      createdAt: NOW - 64 * DAY,
      lastConnectedAt: NOW - 25 * MIN,
      os: 'Debian GNU/Linux 12 (bookworm) · Linux 6.1.0-28-amd64',
      dockerAvailable: true,
    },
    presentedKey: stageKey,
    // the preview starts with staging already connected
    status: { id: 'h-stage', state: 'connected', latencyMs: 31, error: null, tunnels: [], connectedAt: NOW - 25 * MIN },
    cores: 2,
    memTotal: 4 * GB,
    swapTotal: 1 * GB,
    disks: [{ mount: '/', fs: 'ext4', totalBytes: 58 * GB, usedBytes: 49.6 * GB }],
    bootedAt: NOW - 6 * DAY - 2 * HOUR,
    metrics: { cpu: 9, mem: 2.6 * GB, swap: 0.4 * GB, load: [0.31, 0.27, 0.22], rx: 120_000, tx: 260_000, procs: 131 },
    services: [
      svc('redis-server.service', 'Advanced key-value store', 'running', 'running', true, 'redis'),
      svc('nginx.service', 'A high performance web server and a reverse proxy server', 'running', 'running'),
      svc('docker.service', 'Docker Application Container Engine', 'running', 'running'),
      svc('ssh.service', 'OpenBSD Secure Shell server', 'running', 'running'),
      svc('cron.service', 'Regular background program processing daemon', 'running', 'running'),
      svc('app-preview-cleanup.service', 'Delete preview deployments older than 7 days', 'stopped', 'dead', true),
      svc('postfix.service', 'Postfix Mail Transport Agent', 'failed', 'failed', true),
    ],
    sudoFree: (unit) => unit.startsWith('app-'),
    password: 'any',
    docker: [
      { name: 'staging-web', image: 'ghcr.io/acme/web:2.15.0-rc.2', kind: 'web', state: 'running', ports: [port(3000, 3000)], engine: null, compose: { project: 'acme-staging', service: 'web' }, command: 'node server.js', env: [['NODE_ENV', 'staging'], ['NEXTAUTH_SECRET', 'staging-secret-123']], mounts: [], memLimit: 768 * MB, cpuBase: 3, memBase: 260 * MB, createdAgo: 2 * HOUR, startedAgo: 2 * HOUR },
      { name: 'staging-api', image: 'ghcr.io/acme/api:2.15.0-rc.2', kind: 'api', state: 'running', ports: [port(8080, 8080)], engine: null, compose: { project: 'acme-staging', service: 'api' }, health: 'unhealthy', command: '/app/api serve', env: [['DATABASE_URL', 'mysql://acme:staging@staging-mysql:3306/acme_staging']], mounts: [], memLimit: 768 * MB, cpuBase: 5, memBase: 190 * MB, createdAgo: 2 * HOUR, startedAgo: 2 * HOUR },
      { name: 'staging-mysql', image: 'mysql:8.4', kind: 'mysql', state: 'running', ports: [port(3306, 3306, '127.0.0.1')], engine: 'mysql', compose: { project: 'acme-staging', service: 'db' }, health: 'healthy', command: 'mysqld', env: [['MYSQL_ROOT_PASSWORD', 'staging-root-pw'], ['MYSQL_DATABASE', 'acme_staging']], mounts: [vol('acme-staging_mysql', '/var/lib/mysql')], memLimit: 1.5 * GB, cpuBase: 1.6, memBase: 420 * MB, createdAgo: 30 * DAY, startedAgo: 6 * DAY },
      { name: 'mailhog', image: 'mailhog/mailhog:v1.0.1', kind: 'mail', state: 'running', ports: [port(8025, 8025), port(1025, 1025)], engine: null, command: 'MailHog', env: [], mounts: [], memLimit: 128 * MB, cpuBase: 0.1, memBase: 14 * MB, createdAgo: 30 * DAY, startedAgo: 6 * DAY },
      { name: 'adminer', image: 'adminer:4', kind: 'admin', state: 'exited', ports: [port(8081, 8080)], engine: null, command: 'php -S [::]:8080 -t /var/www/html', env: [], mounts: [], memLimit: 128 * MB, cpuBase: 0, memBase: 0, createdAgo: 12 * DAY, startedAgo: 12 * DAY, exitCode: 0 },
    ],
    sources: [
      { kind: 'docker', ref: 'staging-mysql', engine: 'mysql', profile: 'remote-mysql', database: 'acme_staging', user: 'root', port: 3306, version: '8.4.3' },
      { kind: 'service', ref: 'redis-server.service', engine: 'redis', profile: 'redis', database: null, user: null, port: 6379, version: '7.0.15' },
    ],
    logs: [],
  }

  const legacy: HostSim = {
    host: {
      id: 'h-legacy',
      name: 'Legacy DB server',
      host: '192.0.2.50',
      port: 22,
      user: 'root',
      auth: 'agent',
      keyPath: null,
      hasSecret: false,
      environment: 'development',
      readOnly: false,
      tags: ['on-prem'],
      hostKeyFingerprint: legacyOld,
      hostKeyAlgorithm: 'ssh-rsa',
      createdAt: NOW - 400 * DAY,
      lastConnectedAt: NOW - 46 * DAY,
      os: 'CentOS Linux 7 (Core) · Linux 3.10.0-1160.119.1.el7',
      dockerAvailable: false,
    },
    presentedKey: legacyNew,
    status: { id: 'h-legacy', state: 'disconnected', latencyMs: null, error: null, tunnels: [], connectedAt: null },
    cores: 8,
    memTotal: 32 * GB,
    swapTotal: 8 * GB,
    disks: [
      { mount: '/', fs: 'xfs', totalBytes: 50 * GB, usedBytes: 21 * GB },
      { mount: '/var/lib/mysql', fs: 'xfs', totalBytes: 500 * GB, usedBytes: 431 * GB },
    ],
    bootedAt: NOW - 412 * DAY,
    metrics: { cpu: 31, mem: 22 * GB, swap: 1.2 * GB, load: [2.4, 2.1, 1.9], rx: 2_400_000, tx: 900_000, procs: 302 },
    services: [
      svc('mariadb.service', 'MariaDB 10.5 database server', 'running', 'running', true, 'mariadb'),
      svc('sshd.service', 'OpenSSH server daemon', 'running', 'running'),
      svc('crond.service', 'Command Scheduler', 'running', 'running'),
      svc('httpd.service', 'The Apache HTTP Server', 'stopped', 'dead', false),
    ],
    sudoFree: () => true,
    docker: null,
    sources: [{ kind: 'service', ref: 'mariadb.service', engine: 'mariadb', profile: 'remote-maria', database: 'legacy_erp', user: 'root', port: 3306, version: '10.5.22' }],
    logs: [],
  }
  return [prod, staging, legacy]
}

// ================================================================ journald

const LOG_TEMPLATES: Record<string, { p: number; t: string }[]> = {
  postgresql: [
    { p: 6, t: 'LOG:  checkpoint starting: time' },
    { p: 6, t: 'LOG:  checkpoint complete: wrote 412 buffers (2.5%); 0 WAL file(s) added, 0 removed, 1 recycled' },
    { p: 6, t: 'LOG:  connection authorized: user=acme database=acme_production application_name=acme-api' },
    { p: 4, t: 'WARNING:  could not open statistics file "pg_stat_tmp/global.stat": Operation not permitted' },
    { p: 3, t: 'ERROR:  duplicate key value violates unique constraint "users_email_key"' },
    { p: 6, t: 'LOG:  automatic vacuum of table "acme_production.public.events": index scans: 1' },
  ],
  docker: [
    { p: 6, t: 'level=info msg="ignoring event" container=7f3a… module=libcontainerd namespace=moby topic=/tasks/delete' },
    { p: 6, t: 'level=info msg="Container health status changed" status=healthy' },
    { p: 4, t: 'level=warning msg="Health check for container returned non-zero exit code"' },
  ],
  ssh: [
    { p: 6, t: 'Accepted publickey for deploy from 198.51.100.77 port 52144 ssh2: ED25519 SHA256:yH2…' },
    { p: 6, t: 'pam_unix(sshd:session): session opened for user deploy(uid=1000) by (uid=0)' },
    { p: 5, t: 'Invalid user admin from 45.83.64.12 port 40322' },
    { p: 5, t: 'Connection closed by authenticating user root 185.224.128.9 port 33092 [preauth]' },
  ],
  fail2ban: [
    { p: 5, t: 'NOTICE  [sshd] Ban 45.83.64.12' },
    { p: 6, t: 'INFO    [sshd] Found 185.224.128.9 - 2026-12-01 09:12:44' },
  ],
  backup: [
    { p: 6, t: 'Starting Nightly pg_dump to object storage...' },
    { p: 3, t: 'pg_dump: error: connection to server at "127.0.0.1", port 5432 failed: FATAL:  password authentication failed for user "backup"' },
    { p: 3, t: 'acme-backup.service: Main process exited, code=exited, status=1/FAILURE' },
    { p: 4, t: 'acme-backup.service: Failed with result \'exit-code\'.' },
  ],
  cron: [{ p: 6, t: '(root) CMD (test -x /usr/sbin/anacron || ( cd / && run-parts --report /etc/cron.daily ))' }],
  nginx: [
    { p: 6, t: 'nginx: [notice] signal process started' },
    { p: 4, t: '[warn] 1201#1201: *8812 an upstream response is buffered to a temporary file' },
  ],
  redis: [
    { p: 6, t: '* Background saving started by pid 2190' },
    { p: 6, t: '* DB saved on disk' },
    { p: 6, t: '* 10 changes in 300 seconds. Saving...' },
  ],
  postfix: [
    { p: 3, t: 'fatal: parameter inet_interfaces: no local interface found for 10.0.0.7' },
    { p: 3, t: 'postfix.service: Failed with result \'exit-code\'.' },
  ],
  mariadb: [
    { p: 6, t: '[Note] InnoDB: Buffer pool(s) load completed at 241130 11:04:12' },
    { p: 4, t: '[Warning] Aborted connection 41201 to db: \'legacy_erp\' user: \'erp\' host: \'10.0.0.21\' (Got timeout reading communication packets)' },
  ],
  kernel: [{ p: 6, t: 'EXT4-fs (sda1): mounted filesystem with ordered data mode' }],
}

function templatesFor(unit: string) {
  const u = unit.toLowerCase()
  if (u.startsWith('postgresql')) return LOG_TEMPLATES.postgresql
  if (u.startsWith('docker') || u.startsWith('containerd')) return LOG_TEMPLATES.docker
  if (u.startsWith('ssh')) return LOG_TEMPLATES.ssh
  if (u.startsWith('fail2ban')) return LOG_TEMPLATES.fail2ban
  if (u.startsWith('acme-backup')) return LOG_TEMPLATES.backup
  if (u.startsWith('cron') || u.startsWith('crond')) return LOG_TEMPLATES.cron
  if (u.startsWith('nginx') || u.startsWith('httpd')) return LOG_TEMPLATES.nginx
  if (u.startsWith('redis')) return LOG_TEMPLATES.redis
  if (u.startsWith('postfix')) return LOG_TEMPLATES.postfix
  if (u.startsWith('mariadb')) return LOG_TEMPLATES.mariadb
  return LOG_TEMPLATES.kernel
}

function seedLogs(h: HostSim) {
  const units = h.services.map((s) => s.name)
  const out: RemoteLogLine[] = []
  for (let i = 0; i < 700; i++) {
    const unit = i % 9 === 0 ? 'acme-backup.service' : pick(units)
    if (!h.services.some((s) => s.name === unit)) continue
    const tpl = pick(templatesFor(unit))
    out.push({ ts: NOW - (700 - i) * 47_000 - Math.floor(Math.random() * 40_000), unit, priority: tpl.p, text: tpl.t })
  }
  h.logs = out
}

// ================================================================ remote docker engine

interface RCont {
  spec: RemoteContainerSpec
  id: string
  state: ContainerState
  startedAt: number | null
  finishedAt: number | null
  exitCode: number | null
  stats: { cpu: number; mem: number; rx: number; tx: number; br: number; bw: number; pids: number }
  logs: LogLine[]
}

function dockerLogLine(kind: RemoteContainerSpec['kind'], ts: number): LogLine {
  const out = (text: string): LogLine => ({ ts, stream: 'out', text })
  const err = (text: string): LogLine => ({ ts, stream: 'err', text })
  switch (kind) {
    case 'proxy':
      return out(`${pick(['198.51.100.7', '203.0.113.99', '192.0.2.14'])} - - [${new Date(ts).toUTCString()}] "GET ${pick(['/', '/api/health', '/dashboard', '/_next/static/app.js'])} HTTP/2.0" ${pick([200, 200, 200, 304, 404])} ${Math.floor(rnd(200, 90_000))} "-" "Mozilla/5.0" ${Math.floor(rnd(1, 80))}ms`)
    case 'web':
      return out(`${pick(['GET', 'GET', 'POST'])} ${pick(['/', '/dashboard', '/settings', '/api/auth/session'])} ${pick([200, 200, 302])} in ${Math.floor(rnd(8, 240))}ms`)
    case 'api':
      return Math.random() < 0.1 ? err(`level=error msg="upstream timeout" route=/v1/reports took=${Math.floor(rnd(5000, 9000))}ms`) : out(`level=info msg="request" method=${pick(['GET', 'POST', 'PATCH'])} path=/v1/${pick(['orders', 'users/me', 'invoices', 'health'])} status=${pick([200, 200, 201, 204])} dur=${Math.floor(rnd(2, 90))}ms`)
    case 'worker':
      return out(`level=info msg="job done" queue=${pick(['default', 'mail'])} job=${pick(['SendInvoiceEmail', 'RefreshExchangeRates', 'PruneSessions'])} took=${Math.floor(rnd(40, 900))}ms`)
    case 'redis':
      return out(`1:M ${new Date(ts).toUTCString().slice(5, 25)} * ${pick(['10 changes in 300 seconds. Saving...', 'Background saving started by pid 412', 'DB saved on disk'])}`)
    case 'mysql':
      return err(`${new Date(ts).toISOString()} ${Math.floor(rnd(10, 90))} [Warning] [MY-010055] [Server] IP address '172.18.0.1' could not be resolved`)
    case 'mail':
      return out(`[SMTP 172.18.0.3:${Math.floor(rnd(40000, 60000))}] Received message from <noreply@acme.dev>`)
    default:
      return out('done')
  }
}

function createRemoteDocker(sim: HostSim, connected: () => boolean): DockerApi & { containerState(name: string): ContainerState | null } {
  const changed = new Set<() => void>()
  const logL = new Set<(id: string, line: LogLine) => void>()
  const pullL = new Set<(p: PullProgress) => void>()
  const followers = new Map<string, { count: number; timer: ReturnType<typeof setInterval> }>()
  const conts = new Map<string, RCont>()
  for (const s of sim.docker ?? []) {
    const id = `${sim.host.id.replace(/\W/g, '')}${hex(56)}`.slice(0, 64)
    conts.set(id, {
      spec: s,
      id,
      state: s.state,
      startedAt: s.startedAgo != null ? NOW - s.startedAgo : null,
      finishedAt: s.state === 'exited' ? NOW - (s.startedAgo ?? HOUR) + 40_000 : null,
      exitCode: s.exitCode ?? (s.state === 'exited' ? 0 : null),
      stats: { cpu: s.cpuBase, mem: s.memBase, rx: rnd(50, 900) * MB, tx: rnd(20, 400) * MB, br: rnd(10, 300) * MB, bw: rnd(10, 200) * MB, pids: s.kind === 'web' ? 18 : s.kind === 'mysql' ? 38 : 6 },
      logs: Array.from({ length: 160 }, (_, i) => dockerLogLine(s.kind, NOW - (160 - i) * 9000)),
    })
  }
  const images: ImageInfo[] = [...new Set((sim.docker ?? []).map((s) => s.image))].map((img, i) => ({
    id: `sha256:${hex(64)}`,
    repoTags: [img],
    sizeBytes: [142, 318, 512, 46, 603, 21, 88][i % 7] * MB,
    createdAt: NOW - (i + 2) * 6 * DAY,
    containers: 0,
    dangling: false,
  }))
  images.push({ id: `sha256:${hex(64)}`, repoTags: ['<none>:<none>'], sizeBytes: 301 * MB, createdAt: NOW - 9 * DAY, containers: 0, dangling: true })
  const volumes: Omit<VolumeInfo, 'usedBy'>[] = [...new Set((sim.docker ?? []).flatMap((s) => s.mounts.filter((m) => m.type === 'volume').map((m) => m.source)))].map((name, i) => ({
    name,
    driver: 'local',
    mountpoint: `/var/lib/docker/volumes/${name}/_data`,
    createdAt: NOW - (20 + i * 7) * DAY,
    sizeBytes: [1.8 * GB, 96 * MB, 3.1 * GB, 410 * MB][i % 4],
  }))
  const projects = [...new Set((sim.docker ?? []).map((s) => s.compose?.project).filter(Boolean) as string[])]
  const networks: Omit<NetworkInfo, 'containers'>[] = [
    { id: hex(64), name: 'bridge', driver: 'bridge', scope: 'local', subnet: '172.17.0.0/16', gateway: '172.17.0.1' },
    { id: hex(64), name: 'host', driver: 'host', scope: 'local', subnet: null, gateway: null },
    { id: hex(64), name: 'none', driver: 'null', scope: 'local', subnet: null, gateway: null },
    ...projects.map((p, i) => ({ id: hex(64), name: `${p}_default`, driver: 'bridge', scope: 'local', subnet: `172.${18 + i}.0.0/16`, gateway: `172.${18 + i}.0.1` })),
  ]

  const emit = () => changed.forEach((cb) => cb())
  const label = `${sim.host.name} (${sim.host.user}@${sim.host.host})`
  const gate = () => {
    if (!connected()) throw new Error(`Not connected to ${label} — connect the server first`)
    if (!sim.docker) throw new Error(`docker: command not found on ${sim.host.name} — Docker isn't installed there (or ${sim.host.user} can't reach /var/run/docker.sock)`)
  }
  const gated = async <T,>(fn: () => T, ms = rnd(120, 280)): Promise<T> => {
    await wait(ms) // SSH round-trip
    gate()
    return fn()
  }
  const readOnlyErr = () => ({ ok: false, error: `${sim.host.name} is read-only in DevFlow — container changes are refused. Turn off read-only in the server settings to allow them.` })
  const find = (id: string) => conts.get(id) ?? [...conts.values()].find((c) => c.spec.name === id || c.id.startsWith(id))
  const statusOf = (c: RCont) => {
    if (c.state === 'running') {
      const up = Date.now() - (c.startedAt ?? Date.now())
      const d = Math.floor(up / DAY)
      const h = Math.floor(up / HOUR)
      return `Up ${d >= 2 ? `${d} days` : h >= 1 ? `${h} hours` : `${Math.max(1, Math.floor(up / MIN))} minutes`}${c.spec.health ? ` (${c.spec.health})` : ''}`
    }
    if (c.state === 'exited') return `Exited (${c.exitCode ?? 0}) ${Math.max(1, Math.floor((Date.now() - (c.finishedAt ?? Date.now())) / HOUR))} hours ago`
    return c.state
  }
  const summary = (c: RCont): ContainerSummary => ({
    id: c.id,
    name: c.spec.name,
    image: c.spec.image,
    state: c.state,
    status: statusOf(c),
    createdAt: NOW - c.spec.createdAgo,
    ports: c.spec.ports,
    composeProject: c.spec.compose?.project ?? null,
    composeService: c.spec.compose?.service ?? null,
    engine: c.spec.engine,
    sourceId: c.spec.engine ? `remote:${sim.host.id}:docker:${c.spec.name}` : null,
    networks: c.spec.compose ? [`${c.spec.compose.project}_default`] : ['bridge'],
    health: c.state === 'running' ? (c.spec.health ?? null) : null,
  })
  const detail = (c: RCont): ContainerDetail => {
    const s = summary(c)
    const env: EnvVar[] = c.spec.env.map(([key, value]) => ({ key, value, secret: /PASSWORD|TOKEN|SECRET|KEY/i.test(key) || /:\/\/[^:]+:[^@]+@/.test(value) }))
    env.push({ key: 'PATH', value: '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin', secret: false })
    const labels: Record<string, string> = { 'org.opencontainers.image.source': `https://${c.spec.image.split(':')[0]}` }
    if (c.spec.compose)
      Object.assign(labels, {
        'com.docker.compose.project': c.spec.compose.project,
        'com.docker.compose.service': c.spec.compose.service,
        'com.docker.compose.project.config_files': `/srv/${c.spec.compose.project}/docker-compose.yml`,
        'com.docker.compose.project.working_dir': `/srv/${c.spec.compose.project}`,
        'com.docker.compose.version': '2.29.7',
      })
    return {
      ...s,
      command: c.spec.command,
      entrypoint: 'docker-entrypoint.sh',
      workingDir: '/app',
      env,
      mounts: c.spec.mounts,
      labels,
      restartPolicy: 'unless-stopped',
      ipAddresses: Object.fromEntries(s.networks.map((n, i) => [n, `172.${18 + i}.0.${4 + (c.spec.name.length % 30)}`])),
      startedAt: c.startedAt,
      finishedAt: c.finishedAt,
      exitCode: c.exitCode,
      platform: 'linux/amd64',
    }
  }

  async function act(c: RCont, action: ContainerAction): Promise<DataActionResult> {
    if (sim.host.readOnly) return readOnlyErr()
    await wait(rnd(500, 1100))
    const sys = (text: string) => {
      const line: LogLine = { ts: Date.now(), stream: 'sys', text }
      c.logs.push(line)
      logL.forEach((cb) => cb(c.id, line))
    }
    switch (action) {
      case 'start':
      case 'unpause':
        c.state = 'running'
        if (action === 'start') c.startedAt = Date.now()
        sys(`Container ${action === 'start' ? 'started' : 'resumed'} on ${sim.host.name}`)
        break
      case 'stop':
      case 'kill':
        c.state = 'exited'
        c.finishedAt = Date.now()
        c.exitCode = action === 'kill' ? 137 : 0
        sys(action === 'kill' ? 'Killed (SIGKILL)' : 'Received SIGTERM, shutting down')
        break
      case 'restart':
        c.state = 'running'
        c.startedAt = Date.now()
        sys('Restarted')
        break
      case 'pause':
        if (c.state !== 'running') return { ok: false, error: `Error response from daemon: Container ${c.spec.name} is not running` }
        c.state = 'paused'
        break
      case 'remove':
        if (c.state === 'running') return { ok: false, error: `Error response from daemon: cannot remove container "/${c.spec.name}": container is running: stop the container before removing or force remove` }
        conts.delete(c.id)
        break
    }
    emit()
    return { ok: true }
  }

  const api = {
    containerState: (name: string) => (connected() && sim.docker ? ([...conts.values()].find((c) => c.spec.name === name)?.state ?? null) : null),
    dockerStatus: async () => {
      await wait(120)
      return { installed: sim.docker != null, running: connected() && sim.docker != null, version: sim.docker ? '27.4.1' : undefined }
    },
    dockerLaunch: async () => ({
      ok: false,
      error: connected()
        ? sim.docker
          ? `Docker on ${sim.host.name} is managed by systemd — run "sudo systemctl start docker" in the server terminal.`
          : `Docker isn't installed on ${sim.host.name}.`
        : `Connect to ${sim.host.name} first.`,
    }),
    dockerOverview: async () => {
      await wait(rnd(140, 260))
      const st = { installed: sim.docker != null, running: connected() && sim.docker != null, version: sim.docker ? '27.4.1' : undefined }
      if (!connected()) throw new Error(`Not connected to ${label} — connect the server first`)
      if (!st.running) return { status: st, containers: 0, running: 0, images: 0, volumes: 0, networks: 0, disk: null }
      const list = [...conts.values()]
      const imagesBytes = images.reduce((n, i) => n + i.sizeBytes, 0)
      const volumesBytes = volumes.reduce((n, v) => n + (v.sizeBytes ?? 0), 0)
      return {
        status: st,
        containers: list.length,
        running: list.filter((c) => c.state === 'running').length,
        images: images.length,
        volumes: volumes.length,
        networks: networks.length,
        disk: { imagesBytes, containersBytes: list.length * 31 * MB, volumesBytes, buildCacheBytes: 640 * MB, reclaimableBytes: 301 * MB + 640 * MB },
      }
    },
    dockerContainersAll: () => gated(() => [...conts.values()].map(summary)),
    dockerContainer: (id: string) =>
      gated(() => {
        const c = find(id)
        if (!c) throw new Error(`Error response from daemon: No such container: ${id}`)
        return detail(c)
      }),
    dockerAction: async (id: string, action: ContainerAction) => {
      try {
        gate()
      } catch (e) {
        return { ok: false, error: (e as Error).message }
      }
      const c = find(id)
      if (!c) return { ok: false, error: `Error response from daemon: No such container: ${id}` }
      return act(c, action)
    },
    dockerStats: () =>
      gated(() => {
        const out: ContainerStats[] = []
        for (const c of conts.values()) {
          if (c.state !== 'running') continue
          const s = c.stats
          s.cpu = Math.max(0.05, s.cpu * 0.7 + c.spec.cpuBase * (0.3 + Math.random() * 0.9))
          s.mem = Math.max(c.spec.memBase * 0.6, Math.min(c.spec.memLimit * 0.95, s.mem + (c.spec.memBase - s.mem) * 0.08 + (Math.random() - 0.48) * c.spec.memBase * 0.03))
          s.rx += rnd(1, 60) * 1024 * (c.spec.cpuBase + 0.3)
          s.tx += rnd(1, 90) * 1024 * (c.spec.cpuBase + 0.3)
          s.bw += Math.random() < 0.3 ? rnd(4, 500) * 1024 : 0
          out.push({ id: c.id, cpuPercent: Math.round(s.cpu * 100) / 100, memBytes: Math.round(s.mem), memLimitBytes: c.spec.memLimit, netRxBytes: Math.round(s.rx), netTxBytes: Math.round(s.tx), blockReadBytes: Math.round(s.br), blockWriteBytes: Math.round(s.bw), pids: s.pids })
        }
        return out
      }, 60),
    dockerLogs: (id: string, tail: number) =>
      gated(() => {
        const c = find(id)
        if (!c) throw new Error(`Error response from daemon: No such container: ${id}`)
        return tail > 0 ? c.logs.slice(-tail) : [...c.logs]
      }),
    dockerFollowLogs: async (id: string, on: boolean) => {
      const c = find(id)
      if (!c) return
      const f = followers.get(c.id)
      if (on) {
        if (f) f.count++
        else
          followers.set(c.id, {
            count: 1,
            timer: setInterval(() => {
              if (c.state !== 'running' || !connected()) return
              const line = dockerLogLine(c.spec.kind, Date.now())
              c.logs.push(line)
              if (c.logs.length > 5000) c.logs.splice(0, 1000)
              logL.forEach((cb) => cb(c.id, line))
            }, rnd(800, 1600)),
          })
      } else if (f && --f.count <= 0) {
        clearInterval(f.timer)
        followers.delete(c.id)
      }
    },
    dockerShell: async (id: string) => {
      try {
        gate()
      } catch (e) {
        return { ok: false, error: (e as Error).message }
      }
      const c = find(id)
      if (!c) return { ok: false, error: `No such container: ${id}` }
      if (c.state !== 'running') return { ok: false, error: `Container ${c.spec.name} is not running` }
      await wait(400)
      return {
        ok: true,
        sessionId: openMockShell({
          banner: `\x1b[90m# docker exec -it ${c.spec.name} sh   (on ${sim.host.name} via SSH)\x1b[0m`,
          prompt: `/app # `,
          respond: (line) => {
            const l = line.trim()
            if (!l) return null
            if (l === 'exit') return 'exit'
            if (l === 'hostname') return c.id.slice(0, 12)
            if (l === 'whoami') return 'root'
            if (l === 'env') return c.spec.env.map(([k, v]) => `${k}=${v}`).join('\n')
            if (l === 'ps') return 'PID   USER     TIME  COMMAND\n    1 root      0:42 ' + c.spec.command
            return `sh: ${l.split(' ')[0]}: not found`
          },
        }),
      }
    },
    dockerImages: () =>
      gated(() =>
        images.map((img) => ({ ...img, containers: [...conts.values()].filter((c) => img.repoTags.includes(c.spec.image)).length })),
      ),
    dockerRemoveImage: async (id: string) => {
      if (sim.host.readOnly) return readOnlyErr()
      await wait(400)
      const i = images.findIndex((x) => x.id === id)
      if (i === -1) return { ok: false, error: `No such image: ${id}` }
      if ([...conts.values()].some((c) => images[i].repoTags.includes(c.spec.image))) return { ok: false, error: `conflict: unable to delete ${id.slice(7, 19)} (cannot be forced) - image is being used by a container` }
      images.splice(i, 1)
      emit()
      return { ok: true }
    },
    dockerPull: async (image: string) => {
      if (sim.host.readOnly) return readOnlyErr()
      gate()
      const steps = ['Pulling from ' + image.split(':')[0], 'Pulling fs layer', 'Downloading', 'Downloading', 'Extracting', 'Pull complete']
      for (let i = 0; i < steps.length; i++) {
        await wait(500)
        pullL.forEach((cb) => cb({ image, percent: Math.round(((i + 1) / steps.length) * 100), status: steps[i], done: i === steps.length - 1, error: null }))
      }
      images.unshift({ id: `sha256:${hex(64)}`, repoTags: [image], sizeBytes: rnd(30, 400) * MB, createdAt: Date.now(), containers: 0, dangling: false })
      emit()
      return { ok: true }
    },
    dockerVolumes: () =>
      gated(() =>
        volumes.map((v) => ({ ...v, usedBy: [...conts.values()].filter((c) => c.spec.mounts.some((m) => m.source === v.name)).map((c) => c.spec.name) })),
      ),
    dockerRemoveVolume: async (name: string) => {
      if (sim.host.readOnly) return readOnlyErr()
      await wait(300)
      if ([...conts.values()].some((c) => c.spec.mounts.some((m) => m.source === name))) return { ok: false, error: `Error response from daemon: remove ${name}: volume is in use` }
      const i = volumes.findIndex((v) => v.name === name)
      if (i >= 0) volumes.splice(i, 1)
      emit()
      return { ok: true }
    },
    dockerNetworks: () => gated(() => networks.map((n) => ({ ...n, containers: [...conts.values()].filter((c) => summary(c).networks.includes(n.name)).map((c) => c.spec.name) }))),
    dockerComposeProjects: () =>
      gated(() =>
        projects.map((p) => {
          const list = [...conts.values()].filter((c) => c.spec.compose?.project === p)
          const up = list.filter((c) => c.state === 'running').length
          return { name: p, status: up === list.length ? `running(${up})` : `running(${up}), exited(${list.length - up})`, configFiles: [`/srv/${p}/docker-compose.yml`], projectId: null }
        }),
      ),
    dockerComposeAction: async (name: string, action: 'up' | 'down' | 'restart' | 'stop') => {
      if (sim.host.readOnly) return readOnlyErr()
      for (const c of conts.values()) if (c.spec.compose?.project === name) await act(c, action === 'up' ? 'start' : action === 'down' ? 'stop' : action)
      return { ok: true }
    },
    dockerPrune: async () => {
      if (sim.host.readOnly) return readOnlyErr()
      await wait(900)
      const i = images.findIndex((x) => x.dangling)
      if (i >= 0) images.splice(i, 1)
      emit()
      return { ok: true, reclaimedBytes: 301 * MB }
    },
    onDockerChanged: (cb: () => void) => {
      changed.add(cb)
      return () => changed.delete(cb)
    },
    onDockerContainerLog: (cb: (id: string, line: LogLine) => void) => {
      logL.add(cb)
      return () => logL.delete(cb)
    },
    onDockerPullProgress: (cb: (p: PullProgress) => void) => {
      pullL.add(cb)
      return () => pullL.delete(cb)
    },
    dockerCreateContainer: async () =>
      sim.host.readOnly
        ? readOnlyErr()
        : { ok: false, error: `Create database containers on ${sim.host.name} from its compose file (docker compose up) — the quick-create dialog only targets this computer.` },
    onDockerLog: () => () => {},
  }
  return api as unknown as DockerApi & { containerState(name: string): ContainerState | null }
}

// ================================================================ the mock

export interface RemoteSourceDef {
  source: Omit<DataSource, 'status' | 'readOnly'> & { readOnly: boolean }
  profile: RemoteSourceSpec['profile']
  hostId: string
}

export interface RemoteMock {
  api: RemoteApi
  /** host the Containers workspace talks to (null = this computer) */
  context(): string | null
  docker(hostId: string): DockerApi
  engines(): DockerApi[]
  connected(hostId: string): boolean
  host(hostId: string): RemoteHost | undefined
  /** Explorer sources on every saved host */
  sources(): RemoteSourceDef[]
  openTunnel(hostId: string, remoteTarget: string, purpose: string): void
  closeTunnel(hostId: string, purpose: string): void
}

export function createRemoteMock(): RemoteMock {
  const sims = makeHosts()
  sims.forEach(seedLogs)
  const statusL = new Set<(s: HostStatus) => void>()
  /** keys presented to tests of not-yet-saved hosts (host:port → key) */
  const pendingKeys = new Map<string, { algorithm: string; fingerprint: string }>()
  const ctxL = new Set<(id: string | null) => void>()
  let ctx: string | null = null
  const engines = new Map<string, ReturnType<typeof createRemoteDocker>>()
  const simOf = (id: string) => sims.find((s) => s.host.id === id)
  const isConnected = (id: string) => simOf(id)?.status.state === 'connected'
  const engineFor = (id: string) => {
    let e = engines.get(id)
    const sim = simOf(id)
    if (!e && sim) {
      e = createRemoteDocker(sim, () => isConnected(id))
      engines.set(id, e)
    }
    return e
  }
  sims.forEach((s) => engineFor(s.host.id))

  const emit = (sim: HostSim) => {
    const st = { ...sim.status, tunnels: [...sim.status.tunnels] }
    statusL.forEach((cb) => cb(st))
  }
  const setStatus = (sim: HostSim, patch: Partial<HostStatus>) => {
    sim.status = { ...sim.status, ...patch }
    emit(sim)
  }

  // live metrics + new journal lines + latency jitter
  setInterval(() => {
    for (const sim of sims) {
      const m = sim.metrics
      const base = sim.host.id === 'h-legacy' ? 30 : sim.host.id === 'h-prod' ? 17 : 8
      m.cpu = Math.max(1, Math.min(99, m.cpu * 0.6 + (base + rnd(-6, 14) + (Math.random() < 0.06 ? rnd(20, 50) : 0)) * 0.4))
      m.mem = Math.max(sim.memTotal * 0.25, Math.min(sim.memTotal * 0.94, m.mem + (Math.random() - 0.5) * 60 * MB))
      const l1 = Math.max(0.02, (m.cpu / 100) * sim.cores * rnd(0.7, 1.2))
      m.load = [Math.round(l1 * 100) / 100, Math.round((m.load[1] * 0.92 + l1 * 0.08) * 100) / 100, Math.round((m.load[2] * 0.98 + l1 * 0.02) * 100) / 100]
      m.rx = Math.max(2000, m.rx * 0.7 + rnd(0.3, 1.5) * (sim.host.id === 'h-prod' ? 420_000 : 110_000) * 0.3)
      m.tx = Math.max(2000, m.tx * 0.7 + rnd(0.3, 1.8) * (sim.host.id === 'h-prod' ? 1_800_000 : 240_000) * 0.3)
      m.procs = Math.max(80, m.procs + Math.round(rnd(-3, 3)))
      if (isConnected(sim.host.id)) {
        const unit = pick(sim.services.filter((s) => s.state === 'running')).name
        const tpl = pick(templatesFor(unit))
        sim.logs.push({ ts: Date.now(), unit, priority: tpl.p, text: tpl.t })
        if (sim.logs.length > 3000) sim.logs.splice(0, 500)
        if (Math.random() < 0.25) setStatus(sim, { latencyMs: Math.round(rnd(18, 46)) })
      }
    }
  }, 3000)

  const hostKeyOf = (sim: HostSim): HostKeyInfo => ({
    algorithm: sim.presentedKey.algorithm,
    fingerprint: sim.presentedKey.fingerprint,
    known: sim.host.hostKeyFingerprint != null,
    changed: sim.host.hostKeyFingerprint != null && sim.host.hostKeyFingerprint !== sim.presentedKey.fingerprint,
  })

  const sha1Error = (host: string) =>
    `Host key algorithm not supported: ${host} only offers ssh-rsa host keys signed with SHA-1, which DevFlow refuses. Add an ed25519 or ecdsa host key on the server (sudo ssh-keygen -A, then restart sshd).`
  const inputFromSim = (sim: HostSim): RemoteHostInput => ({ ...sim.host, secret: undefined })
  /** auth=password: no / an empty / a "wrong" password is rejected (input.secret undefined = the stored one) */
  const loginError = (input: RemoteHostInput, sim: HostSim | undefined): string | null => {
    if (input.auth !== 'password') return null
    const secret = input.secret !== undefined ? input.secret : sim?.storedSecret ?? (sim?.host.hasSecret ? 'seeded' : undefined)
    if (!secret || /wrong/i.test(secret)) return `${input.user}@${input.host.trim()}: Permission denied (publickey,password).`
    return null
  }

  // a preview window helper to play with the trust flow
  if (typeof window !== 'undefined') {
    const w = window as unknown as { __devflowMock?: Record<string, unknown> }
    w.__devflowMock = { ...(w.__devflowMock ?? {}), remote: { rotateHostKey: (id: string) => { const s = simOf(id); if (s) s.presentedKey = { algorithm: 'ssh-ed25519', fingerprint: fp() } } } }
  }

  const terminalFor = (sim: HostSim) => {
    const short = sim.host.name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '')
    return openMockShell({
      banner: `\x1b[90mssh ${sim.host.user}@${sim.host.host}${sim.host.port !== 22 ? ` -p ${sim.host.port}` : ''}\x1b[0m\nWelcome to ${sim.host.os?.split(' · ')[0] ?? 'Linux'}\n\n  System load:  ${sim.metrics.load[0]}   Processes: ${sim.metrics.procs}\n  Memory usage: ${Math.round((sim.metrics.mem / sim.memTotal) * 100)}%   Users logged in: 1\n\nLast login: ${new Date(sim.host.lastConnectedAt ?? NOW).toUTCString()} from 198.51.100.77`,
      prompt: `${sim.host.user}@${short}:~$ `,
      respond: (line) => {
        const [cmd, ...args] = line.trim().split(/\s+/)
        if (!cmd) return null
        switch (cmd) {
          case 'exit':
          case 'logout':
            return 'exit'
          case 'whoami':
            return sim.host.user
          case 'hostname':
            return short
          case 'uptime':
            return ` ${new Date().toTimeString().slice(0, 8)} up ${Math.floor((Date.now() - sim.bootedAt) / DAY)} days,  1 user,  load average: ${sim.metrics.load.join(', ')}`
          case 'uname':
            return sim.host.os?.split(' · ')[1] ?? 'Linux'
          case 'df':
            return asciiTable(['Filesystem', 'Size', 'Used', 'Mounted on'], sim.disks.map((d) => [d.fs, `${(d.totalBytes / GB).toFixed(0)}G`, `${(d.usedBytes / GB).toFixed(1)}G`, d.mount]))
          case 'free':
            return `               total        used\nMem:        ${(sim.memTotal / GB).toFixed(1)}Gi       ${(sim.metrics.mem / GB).toFixed(1)}Gi\nSwap:       ${(sim.swapTotal / GB).toFixed(1)}Gi       ${(sim.metrics.swap / GB).toFixed(1)}Gi`
          case 'docker':
            if (!sim.docker) return `-bash: docker: command not found`
            if (args[0] === 'ps') return asciiTable(['NAMES', 'IMAGE', 'STATUS'], sim.docker.map((d) => [d.name, d.image, d.state]))
            return 'Usage:  docker [OPTIONS] COMMAND'
          case 'systemctl':
            if (args[0] === 'status' && args[1]) {
              const s = sim.services.find((x) => x.name.startsWith(args[1]))
              return s ? `● ${s.name} - ${s.description}\n   Active: ${s.state === 'running' ? 'active (running)' : s.state === 'failed' ? 'failed (Result: exit-code)' : 'inactive (dead)'}` : `Unit ${args[1]}.service could not be found.`
            }
            return asciiTable(['UNIT', 'ACTIVE', 'SUB'], sim.services.map((s) => [s.name, s.state === 'running' ? 'active' : s.state === 'failed' ? 'failed' : 'inactive', s.subState]))
          case 'sudo':
            return sim.sudoFree(args.join(' ')) || sim.host.user === 'root' ? '' : `[sudo] password for ${sim.host.user}: \nsudo: a password is required`
          case 'ls':
            return 'backups  deploy.sh  docker-compose.yml  logs'
          case 'pwd':
            return sim.host.user === 'root' ? '/root' : `/home/${sim.host.user}`
          default:
            return `-bash: ${cmd}: command not found`
        }
      },
    })
  }

  const api: RemoteApi = {
    remoteHosts: async () => {
      await wait(120)
      return sims.map((s) => ({ ...s.host, tags: [...s.host.tags] }))
    },
    remoteSaveHost: async (input: RemoteHostInput) => {
      await wait(250)
      if (!input.name.trim() || !input.host.trim() || !input.user.trim()) return { ok: false, error: 'Name, host and user are required' }
      if (!(input.port > 0 && input.port < 65536)) return { ok: false, error: 'Port must be between 1 and 65535' }
      if (input.auth === 'key' && !input.keyPath) return { ok: false, error: 'Choose a private key file for key authentication' }
      const existing = input.id ? simOf(input.id) : undefined
      if (existing) {
        const hostChanged = existing.host.host !== input.host || existing.host.port !== input.port
        existing.host = {
          ...existing.host,
          name: input.name.trim(),
          host: input.host.trim(),
          port: input.port,
          user: input.user.trim(),
          auth: input.auth,
          keyPath: input.auth === 'key' ? (input.keyPath ?? null) : null,
          hasSecret: input.secret === undefined ? existing.host.hasSecret : input.secret !== '',
          environment: input.environment,
          readOnly: input.readOnly,
          tags: input.tags,
          // a different address is a different server: its key must be trusted again
          hostKeyFingerprint: hostChanged ? null : existing.host.hostKeyFingerprint,
          hostKeyAlgorithm: hostChanged ? null : existing.host.hostKeyAlgorithm,
        }
        if (input.secret !== undefined) existing.storedSecret = input.secret
        if (hostChanged) existing.presentedKey = pendingKeys.get(`${existing.host.host}:${existing.host.port}`) ?? { algorithm: 'ssh-ed25519', fingerprint: fp() }
        return { ok: true, host: { ...existing.host } }
      }
      const id = `h-${hex(8)}`
      const sim: HostSim = {
        host: {
          id,
          name: input.name.trim(),
          host: input.host.trim(),
          port: input.port,
          user: input.user.trim(),
          auth: input.auth,
          keyPath: input.auth === 'key' ? (input.keyPath ?? null) : null,
          hasSecret: !!input.secret,
          environment: input.environment,
          readOnly: input.readOnly,
          tags: input.tags,
          hostKeyFingerprint: null,
          hostKeyAlgorithm: null,
          createdAt: Date.now(),
          lastConnectedAt: null,
          os: null,
          dockerAvailable: null,
        },
        presentedKey: pendingKeys.get(`${input.host.trim()}:${input.port}`) ?? { algorithm: 'ssh-ed25519', fingerprint: fp() },
        status: { id, state: 'disconnected', latencyMs: null, error: null, tunnels: [], connectedAt: null },
        cores: 2,
        memTotal: 2 * GB,
        swapTotal: 0,
        disks: [{ mount: '/', fs: 'ext4', totalBytes: 25 * GB, usedBytes: 6.2 * GB }],
        bootedAt: Date.now() - 3 * DAY,
        metrics: { cpu: 4, mem: 0.7 * GB, swap: 0, load: [0.08, 0.05, 0.02], rx: 9000, tx: 14000, procs: 98 },
        services: [svc('ssh.service', 'OpenBSD Secure Shell server', 'running', 'running'), svc('cron.service', 'Regular background program processing daemon', 'running', 'running'), svc('nginx.service', 'A high performance web server', 'running', 'running')],
        sudoFree: () => false,
        password: 'any',
        storedSecret: input.secret,
        docker: null,
        sources: [],
        logs: [],
      }
      seedLogs(sim)
      sims.push(sim)
      engineFor(id)
      emit(sim)
      return { ok: true, host: { ...sim.host } }
    },
    remoteDeleteHost: async (id) => {
      await wait(200)
      const i = sims.findIndex((s) => s.host.id === id)
      if (i === -1) return { ok: false, error: 'Unknown host' }
      if (ctx === id) {
        ctx = null
        ctxL.forEach((cb) => cb(null))
      }
      setStatus(sims[i], { state: 'disconnected', tunnels: [], connectedAt: null })
      sims.splice(i, 1)
      engines.delete(id)
      return { ok: true }
    },
    remotePickKey: async () => {
      await wait(200)
      return 'C:\\Users\\dev\\.ssh\\id_ed25519'
    },
    remoteTest: async (input) => {
      await wait(rnd(700, 1200))
      if (!input.host.trim()) return { ok: false, error: 'Enter a host name or IP address' }
      if (/unreachable|timeout|10\.255\./i.test(input.host)) return { ok: false, error: `ssh: connect to host ${input.host} port ${input.port}: Connection timed out` }
      // preview: an address containing "sha1" plays a server that only offers ssh-rsa (SHA-1) host keys
      if (/sha1/i.test(input.host)) return { ok: false, error: sha1Error(input.host.trim()) }
      const sim = (input.id ? simOf(input.id) : undefined) ?? sims.find((s) => s.host.host === input.host.trim() && s.host.port === input.port)
      const addr = `${input.host.trim()}:${input.port}`
      if (!sim && !pendingKeys.has(addr)) pendingKeys.set(addr, { algorithm: 'ssh-ed25519', fingerprint: fp() })
      const hostKey: HostKeyInfo = sim ? hostKeyOf(sim) : { ...(pendingKeys.get(addr) as { algorithm: string; fingerprint: string }), known: false, changed: false }
      if (hostKey.changed)
        return { ok: false, error: `Host key verification failed — ${input.host.trim()} presented ${hostKey.algorithm} ${hostKey.fingerprint}, which doesn't match the trusted key. No credentials were sent.`, hostKey, needsHostKeyTrust: true }
      if (!hostKey.known && input.auth === 'password')
        // like the backend: never send a password to a server whose key isn't trusted (could be a MITM)
        return { ok: false, needsHostKeyTrust: true, hostKey, error: `The host key of ${input.host.trim()} isn't trusted yet, so DevFlow didn't send the password. Verify the fingerprint and trust it — the login is tested next.` }
      const denied = loginError(input, sim)
      if (denied) return { ok: false, error: denied, hostKey, ...(hostKey.known ? {} : { needsHostKeyTrust: true }) }
      // key / agent auth: the login is tested even before the key is trusted (no secret leaves the machine)
      return {
        ok: true,
        latencyMs: Math.round(rnd(18, 48)),
        hostKey,
        ...(hostKey.known ? {} : { needsHostKeyTrust: true }),
        os: sim?.host.os ?? 'Ubuntu 22.04.5 LTS · Linux 5.15.0-126-generic',
        dockerAvailable: sim ? sim.docker != null : false,
      }
    },
    remoteTrustHostKey: async (id, fingerprint) => {
      await wait(150)
      const sim = simOf(id)
      if (!sim) return { ok: false, error: 'Unknown host' }
      if (fingerprint !== sim.presentedKey.fingerprint) return { ok: false, error: 'The server now presents a different key than the one shown — test the connection again' }
      sim.host.hostKeyFingerprint = fingerprint
      sim.host.hostKeyAlgorithm = sim.presentedKey.algorithm
      return { ok: true }
    },
    remoteConnect: async (id) => {
      const sim = simOf(id)
      if (!sim) throw new Error('Unknown host')
      if (sim.status.state === 'connected') return { ...sim.status }
      setStatus(sim, { state: 'connecting', error: null })
      await wait(rnd(700, 1300))
      if (/sha1/i.test(sim.host.host)) {
        setStatus(sim, { state: 'error', error: sha1Error(sim.host.host) })
        return { ...sim.status }
      }
      const key = hostKeyOf(sim)
      if (!key.known || key.changed) {
        setStatus(sim, {
          state: 'error',
          error: key.changed
            ? `Host key verification failed — ${sim.host.host} presented ${key.algorithm} ${key.fingerprint}, which doesn't match the trusted key. This could be a man-in-the-middle attack.`
            : `The host key of ${sim.host.host} isn't trusted yet — test the connection and verify it first.`,
        })
        return { ...sim.status }
      }
      const denied = loginError(inputFromSim(sim), sim)
      if (denied) {
        // the backend gives up after repeated auth failures — a permanent error, not an endless "connecting"
        setStatus(sim, { state: 'error', error: `${denied} Authentication failed 3 times — DevFlow stopped retrying. Check the user and password in the server settings.` })
        return { ...sim.status }
      }
      sim.host.lastConnectedAt = Date.now()
      if (!sim.host.os) sim.host.os = 'Ubuntu 22.04.5 LTS · Linux 5.15.0-126-generic'
      if (sim.host.dockerAvailable == null) sim.host.dockerAvailable = sim.docker != null
      setStatus(sim, { state: 'connected', latencyMs: Math.round(rnd(18, 46)), error: null, connectedAt: Date.now() })
      engines.get(id) && engineChanged(id)
      return { ...sim.status }
    },
    remoteDisconnect: async (id) => {
      const sim = simOf(id)
      if (!sim) throw new Error('Unknown host')
      await wait(200)
      setStatus(sim, { state: 'disconnected', latencyMs: null, error: null, tunnels: [], connectedAt: null })
      engineChanged(id)
      return { ...sim.status }
    },
    remoteStatus: async () => sims.map((s) => ({ ...s.status, tunnels: [...s.status.tunnels] })),
    remoteTerminal: async (id) => {
      const sim = simOf(id)
      if (!sim) return { ok: false, error: 'Unknown host' }
      const key = hostKeyOf(sim)
      if (!key.known || key.changed) return { ok: false, error: key.changed ? 'Host key verification failed — verify the new key before opening a terminal.' : 'Trust the server’s host key first (Test connection).' }
      await wait(500)
      return { ok: true, sessionId: terminalFor(sim) }
    },
    remoteMetrics: async (id) => {
      const sim = simOf(id)
      if (!sim) throw new Error('Unknown host')
      if (!isConnected(id)) throw new Error(`Not connected to ${sim.host.name}`)
      await wait(rnd(60, 140))
      const m = sim.metrics
      const out: HostMetrics = {
        ts: Date.now(),
        cpuPercent: Math.round(m.cpu * 10) / 10,
        cpuCores: sim.cores,
        load: m.load,
        memTotalBytes: sim.memTotal,
        memUsedBytes: Math.round(m.mem),
        swapTotalBytes: sim.swapTotal,
        swapUsedBytes: Math.round(m.swap),
        disks: sim.disks.map((d) => ({ ...d, usedBytes: Math.round(d.usedBytes + rnd(-2, 2) * MB) })),
        uptimeSecs: Math.floor((Date.now() - sim.bootedAt) / 1000),
        netRxRate: Math.round(m.rx),
        netTxRate: Math.round(m.tx),
        processCount: m.procs,
      }
      return out
    },
    remoteServices: async (id) => {
      const sim = simOf(id)
      if (!sim) throw new Error('Unknown host')
      if (!isConnected(id)) throw new Error(`Not connected to ${sim.host.name}`)
      await wait(rnd(200, 400))
      return sim.services.map((s) => ({ ...s }))
    },
    remoteServiceAction: async (id, unit, action) => {
      const sim = simOf(id)
      if (!sim) return { ok: false, error: 'Unknown host' }
      if (!isConnected(id)) return { ok: false, error: `Not connected to ${sim.host.name}` }
      if (sim.host.readOnly) return { ok: false, error: `${sim.host.name} is read-only in DevFlow — service control is refused. Turn off read-only in the server settings to allow it.` }
      await wait(rnd(500, 900))
      if (sim.host.user !== 'root' && !sim.sudoFree(unit))
        return { ok: false, needsSudo: true, error: `Failed to ${action} ${unit}: Interactive authentication required. "sudo systemctl ${action} ${unit}" needs a password for ${sim.host.user}.` }
      const s = sim.services.find((x) => x.name === unit)
      if (!s) return { ok: false, error: `Unit ${unit} not found.` }
      if (action === 'stop') Object.assign(s, { state: 'stopped', subState: 'dead' })
      else Object.assign(s, { state: 'running', subState: 'running' })
      sim.logs.push({ ts: Date.now(), unit, priority: 6, text: `${action === 'stop' ? 'Stopped' : action === 'restart' ? 'Restarted' : 'Started'} ${s.description}.` })
      return { ok: true }
    },
    remoteProcesses: async (id) => {
      const sim = simOf(id)
      if (!sim) throw new Error('Unknown host')
      if (!isConnected(id)) throw new Error(`Not connected to ${sim.host.name}`)
      await wait(rnd(150, 300))
      const procs: RemoteProcess[] = []
      const add = (user: string, command: string, cpu: number, rss: number) =>
        procs.push({ pid: 300 + Math.floor(Math.random() * 60000), user, cpuPercent: Math.round(Math.max(0, cpu + rnd(-cpu * 0.5, cpu * 0.6)) * 10) / 10, memPercent: Math.round((rss / sim.memTotal) * 1000) / 10, rssBytes: Math.round(rss), command })
      add('root', '/sbin/init', 0.1, 12 * MB)
      add('root', 'sshd: /usr/sbin/sshd -D [listener] 0 of 10-100 startups', 0.1, 8 * MB)
      add(sim.host.user, `sshd: ${sim.host.user}@notty`, 0.3, 6 * MB)
      add('root', '/lib/systemd/systemd-journald', 0.4, 64 * MB)
      for (const s of sim.services.filter((x) => x.state === 'running')) {
        if (s.engine === 'postgres') {
          add('postgres', '/usr/lib/postgresql/16/bin/postgres -D /var/lib/postgresql/16/main', 2.1, 180 * MB)
          for (let i = 0; i < 6; i++) add('postgres', `postgres: 16/main: acme acme_production 172.18.0.${4 + i}(5${i}212) idle`, 0.6, 24 * MB)
          add('postgres', 'postgres: 16/main: checkpointer', 0.1, 14 * MB)
          add('postgres', 'postgres: 16/main: autovacuum launcher', 0.1, 9 * MB)
        } else if (s.engine === 'redis') add('redis', '/usr/bin/redis-server 127.0.0.1:6379', 0.7, 48 * MB)
        else if (s.engine === 'mariadb') add('mysql', '/usr/sbin/mariadbd --basedir=/usr', 24, 18 * GB)
        else if (s.name.startsWith('docker')) add('root', '/usr/bin/dockerd -H fd:// --containerd=/run/containerd/containerd.sock', 1.2, 96 * MB)
        else if (s.name.startsWith('nginx')) add('www-data', 'nginx: worker process', 0.4, 12 * MB)
        else if (s.name.startsWith('fail2ban')) add('root', '/usr/bin/python3 /usr/bin/fail2ban-server -xf start', 0.3, 38 * MB)
      }
      for (const c of sim.docker ?? []) {
        if (c.state !== 'running') continue
        add('root', `/usr/bin/containerd-shim-runc-v2 -namespace moby -id ${hex(12)}`, 0.1, 9 * MB)
        add(c.kind === 'mysql' ? '999' : 'root', c.command, c.cpuBase, c.memBase)
      }
      return procs.sort((a, b) => b.cpuPercent - a.cpuPercent)
    },
    remoteLogs: async (id, unit, lines) => {
      const sim = simOf(id)
      if (!sim) throw new Error('Unknown host')
      if (!isConnected(id)) throw new Error(`Not connected to ${sim.host.name}`)
      await wait(rnd(200, 450))
      const list = unit ? sim.logs.filter((l) => l.unit === unit) : sim.logs
      return list.slice(-Math.max(1, lines))
    },
    dockerContext: async () => ctx,
    dockerSetContext: async (hostId) => {
      await wait(150)
      if (hostId == null) {
        const prev = ctx ? simOf(ctx) : undefined
        if (prev) closeTunnelFn(prev.host.id, 'docker')
        ctx = null
        ctxL.forEach((cb) => cb(null))
        return { ok: true }
      }
      const sim = simOf(hostId)
      if (!sim) return { ok: false, error: 'Unknown host' }
      if (!isConnected(hostId)) return { ok: false, error: `Connect to ${sim.host.name} first` }
      if (!sim.docker) return { ok: false, error: `Docker isn't available on ${sim.host.name} (docker: command not found)` }
      if (ctx && ctx !== hostId) closeTunnelFn(ctx, 'docker')
      ctx = hostId
      openTunnelFn(hostId, 'unix:/var/run/docker.sock', 'docker')
      ctxL.forEach((cb) => cb(hostId))
      return { ok: true }
    },
    onRemoteStatus: (cb) => {
      statusL.add(cb)
      return () => statusL.delete(cb)
    },
    onDockerContextChanged: (cb) => {
      ctxL.add(cb)
      return () => ctxL.delete(cb)
    },
  }

  function engineChanged(id: string) {
    // the remote engine's lists depend on the connection — nudge subscribers
    const e = engines.get(id)
    if (!e) return
    if (ctx === id && !isConnected(id)) {
      ctx = null
      ctxL.forEach((cb) => cb(null))
    }
  }

  function openTunnelFn(hostId: string, remoteTarget: string, purpose: string) {
    const sim = simOf(hostId)
    if (!sim || sim.status.tunnels.some((t) => t.purpose === purpose)) return
    const t: TunnelInfo = { localPort: 49152 + Math.floor(Math.random() * 15000), remoteTarget, purpose, openedAt: Date.now() }
    setStatus(sim, { tunnels: [...sim.status.tunnels, t] })
  }
  function closeTunnelFn(hostId: string, purpose: string) {
    const sim = simOf(hostId)
    if (!sim) return
    setStatus(sim, { tunnels: sim.status.tunnels.filter((t) => t.purpose !== purpose) })
  }

  return {
    api,
    context: () => ctx,
    docker: (hostId) => engineFor(hostId) as DockerApi,
    engines: () => [...engines.values()],
    connected: isConnected,
    host: (id) => simOf(id)?.host,
    sources: () =>
      sims.flatMap((sim) =>
        sim.sources.map((s) => {
          const id = `remote:${sim.host.id}:${s.kind}:${s.ref}`
          return {
            hostId: sim.host.id,
            profile: s.profile,
            source: {
              id,
              engine: s.engine,
              origin: 'remote' as const,
              name: s.kind === 'docker' ? s.ref : s.ref.replace(/\.service$/, ''),
              host: sim.host.host,
              port: s.port,
              user: s.user,
              hasPassword: true,
              database: s.database,
              filePath: null,
              version: s.version,
              containerId: null,
              containerName: s.kind === 'docker' ? s.ref : null,
              image: s.kind === 'docker' ? (sim.docker?.find((d) => d.name === s.ref)?.image ?? null) : null,
              serviceName: s.kind === 'service' ? s.ref : null,
              connectionId: null,
              projectIds: [],
              canStart: false,
              readOnly: sim.host.readOnly,
              hostId: sim.host.id,
            },
          }
        }),
      ),
    openTunnel: openTunnelFn,
    closeTunnel: closeTunnelFn,
  }
}
