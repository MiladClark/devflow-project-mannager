/**
 * Browser-preview mock for the Containers page (Docker side of DataApi).
 *
 * A small, stateful in-memory Docker engine: containers with believable
 * details, actions with realistic delays and errors, compose projects, images,
 * volumes, networks, disk usage, random-walk stats, streaming logs, pull
 * progress and simulated `sh` sessions (via mock-shell).
 *
 * Preview control (persisted in localStorage, also on window.__devflowMock.docker):
 *   devflow-mock-docker = running | stopped | missing
 */
import type {
  ActionResult,
  ComposeProjectInfo,
  ContainerAction,
  ContainerDetail,
  ContainerState,
  ContainerStats,
  ContainerSummary,
  DataApi,
  DbEngine,
  DockerOverview,
  EnvVar,
  ImageInfo,
  MountInfo,
  NetworkInfo,
  PortBinding,
  PullProgress,
  VolumeInfo,
} from '../shared/data'
import type { CreateDbContainerOptions, DockerStatus, LogLine } from '../shared/types'
import { asciiTable, openMockShell } from './mock-shell'

export type DockerApi = Pick<
  DataApi,
  | 'dockerOverview'
  | 'dockerContainersAll'
  | 'dockerContainer'
  | 'dockerAction'
  | 'dockerStats'
  | 'dockerLogs'
  | 'dockerFollowLogs'
  | 'dockerShell'
  | 'dockerImages'
  | 'dockerRemoveImage'
  | 'dockerPull'
  | 'dockerVolumes'
  | 'dockerRemoveVolume'
  | 'dockerNetworks'
  | 'dockerComposeProjects'
  | 'dockerComposeAction'
  | 'dockerPrune'
  | 'onDockerChanged'
  | 'onDockerContainerLog'
  | 'onDockerPullProgress'
> & {
  dockerStatus(): Promise<DockerStatus>
  dockerLaunch(): Promise<{ ok: boolean; error?: string }>
  /** legacy Database-page API, simulated so "New database container" works in the preview */
  dockerCreateContainer(opts: CreateDbContainerOptions): Promise<{ ok: boolean; error?: string }>
  onDockerLog(cb: (line: LogLine) => void): () => void
}

export interface DockerMock {
  api: DockerApi
  /** state of a container by name (null = no such container / engine down) */
  containerState(name: string): ContainerState | null
  /** start a stopped container by name (Explorer "Start source") */
  startContainer(name: string): Promise<{ ok: boolean; error?: string }>
  /** engine reachable */
  running(): boolean
}

// ------------------------------------------------------------------ helpers

type EngineState = 'running' | 'stopped' | 'missing'
const ENGINE_KEY = 'devflow-mock-docker'
const ENGINE_VERSION = '27.3.1'
const MB = 1024 * 1024
const GB = 1024 * MB

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
const rnd = (min: number, max: number) => min + Math.random() * (max - min)
const pick = <T,>(arr: readonly T[]): T => arr[Math.floor(Math.random() * arr.length)]

function readEngine(): EngineState {
  try {
    const v = localStorage.getItem(ENGINE_KEY)
    return v === 'stopped' || v === 'missing' ? v : 'running'
  } catch {
    return 'running'
  }
}

function hash(s: string): number {
  let h = 2166136261
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i)
    h = Math.imul(h, 16777619)
  }
  return h >>> 0
}

/** deterministic 64-char hex id from a seed */
function hexId(seed: string): string {
  let out = ''
  let h = hash(seed)
  while (out.length < 64) {
    h = Math.imul(h ^ (h >>> 15), 2246822507) >>> 0
    h = Math.imul(h ^ (h >>> 13), 3266489909) >>> 0
    out += (h >>> 0).toString(16).padStart(8, '0')
  }
  return out.slice(0, 64)
}

/** docker's "About an hour" style durations */
function human(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000))
  if (s < 1) return 'Less than a second'
  if (s < 60) return `${s} seconds`
  const m = Math.floor(s / 60)
  if (m === 1) return 'About a minute'
  if (m < 60) return `${m} minutes`
  const h = Math.floor(s / 3600)
  if (h === 1) return 'About an hour'
  if (h < 48) return `${h} hours`
  const d = Math.floor(h / 24)
  if (d < 14) return `${d} days`
  if (d < 60) return `${Math.floor(d / 7)} weeks`
  return `${Math.floor(d / 30)} months`
}

const port = (host: number | null, container: number, protocol = 'tcp'): PortBinding => ({
  hostIp: host == null ? null : '0.0.0.0',
  hostPort: host,
  containerPort: container,
  protocol,
})

const env = (key: string, value: string): EnvVar => ({ key, value, secret: /PASSWORD|TOKEN|SECRET|KEY/i.test(key) })

const volMount = (source: string, destination: string, rw = true): MountInfo => ({ type: 'volume', source, destination, mode: rw ? 'z' : 'ro', rw })
const bindMount = (source: string, destination: string, rw = true): MountInfo => ({ type: 'bind', source, destination, mode: rw ? 'rw' : 'ro', rw })

type Kind = 'postgres' | 'mysql' | 'mariadb' | 'redis' | 'mongo' | 'web' | 'api' | 'worker' | 'mailpit' | 'minio'

interface MockContainer {
  d: ContainerDetail
  kind: Kind
  /** writable layer size */
  sizeBytes: number
  memLimit: number
  cpuBase: number
  memBase: number
  /** has a HEALTHCHECK */
  healthcheck: boolean
  /** stays unhealthy whatever happens (shop-api) */
  sick?: boolean
  restartCount: number
  stats: { cpu: number; mem: number; rx: number; tx: number; br: number; bw: number; pids: number }
  logs: LogLine[]
}

interface Template {
  name: string
  image: string
  kind: Kind
  state: ContainerState
  ports: PortBinding[]
  engine: DbEngine | null
  compose?: { project: string; service: string; number?: number }
  networks: string[]
  healthcheck?: boolean
  sick?: boolean
  command: string
  entrypoint: string
  workingDir?: string
  env: EnvVar[]
  mounts: MountInfo[]
  extraLabels?: Record<string, string>
  restartPolicy: string
  platform?: string
  createdAgo: number
  startedAgo?: number
  finishedAgo?: number
  exitCode?: number | null
  sizeBytes: number
  memLimit: number
  cpuBase: number
  memBase: number
}

const NOW = Date.now()
const HOUR = 3_600_000
const DAY = 24 * HOUR

const SHOP_FILE = 'C:\\dev\\shop\\docker-compose.yml'
const SHOP_DIR = 'C:\\dev\\shop'

const TEMPLATES: Template[] = [
  {
    name: 'postgres-main',
    image: 'postgres:16-alpine',
    kind: 'postgres',
    state: 'running',
    ports: [port(5432, 5432)],
    engine: 'postgres',
    networks: ['bridge'],
    healthcheck: true,
    command: 'postgres',
    entrypoint: 'docker-entrypoint.sh',
    env: [
      env('POSTGRES_USER', 'postgres'),
      env('POSTGRES_PASSWORD', 'devflow-pg-2026'),
      env('POSTGRES_DB', 'app_db'),
      env('PGDATA', '/var/lib/postgresql/data'),
      env('PATH', '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin'),
      env('LANG', 'en_US.utf8'),
      env('PG_MAJOR', '16'),
      env('PG_VERSION', '16.6'),
    ],
    mounts: [volMount('pgdata', '/var/lib/postgresql/data'), bindMount('C:\\dev\\my-next-app\\db\\init', '/docker-entrypoint-initdb.d', false)],
    restartPolicy: 'unless-stopped',
    createdAgo: 12 * DAY,
    startedAgo: 5 * HOUR + 12 * 60_000,
    sizeBytes: 63 * 1024,
    memLimit: 2 * GB,
    cpuBase: 1.8,
    memBase: 148 * MB,
  },
  {
    name: 'mysql-dev',
    image: 'mysql:8.4',
    kind: 'mysql',
    state: 'running',
    ports: [port(3306, 3306), port(null, 33060)],
    engine: 'mysql',
    networks: ['bridge'],
    command: 'mysqld',
    entrypoint: 'docker-entrypoint.sh',
    env: [
      env('MYSQL_ROOT_PASSWORD', 'secret'),
      env('MYSQL_DATABASE', 'shop'),
      env('MYSQL_MAJOR', '8.4'),
      env('MYSQL_VERSION', '8.4.3-1.el9'),
      env('MYSQL_SHELL_VERSION', '8.4.3-1.el9'),
      env('PATH', '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin'),
    ],
    mounts: [volMount('mysql-data', '/var/lib/mysql')],
    restartPolicy: 'always',
    createdAgo: 34 * DAY,
    startedAgo: 2 * DAY + 3 * HOUR,
    sizeBytes: 2.4 * MB,
    memLimit: 2 * GB,
    cpuBase: 0.9,
    memBase: 412 * MB,
  },
  {
    name: 'redis-cache',
    image: 'redis:7.4-alpine',
    kind: 'redis',
    state: 'running',
    ports: [port(6379, 6379)],
    engine: 'redis',
    networks: ['bridge'],
    command: 'redis-server --appendonly yes --save 300 100',
    entrypoint: 'docker-entrypoint.sh',
    env: [env('REDIS_VERSION', '7.4.1'), env('REDIS_PASSWORD', 'r3dis-dev'), env('PATH', '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin')],
    mounts: [volMount('redis-data', '/data')],
    restartPolicy: 'unless-stopped',
    createdAgo: 9 * DAY,
    startedAgo: 5 * HOUR + 11 * 60_000,
    sizeBytes: 12 * 1024,
    memLimit: 512 * MB,
    cpuBase: 0.4,
    memBase: 14 * MB,
  },
  {
    name: 'mongo-local',
    image: 'mongo:7.0',
    kind: 'mongo',
    state: 'running',
    ports: [port(27017, 27017)],
    engine: 'mongodb',
    networks: ['bridge'],
    command: 'mongod --bind_ip_all',
    entrypoint: 'docker-entrypoint.sh',
    env: [
      env('MONGO_INITDB_ROOT_USERNAME', 'root'),
      env('MONGO_INITDB_ROOT_PASSWORD', 'mongo-dev-pass'),
      env('MONGO_MAJOR', '7.0'),
      env('MONGO_VERSION', '7.0.15'),
      env('GLIBC_TUNABLES', 'glibc.pthread.rseq=0'),
    ],
    mounts: [volMount('mongo-data', '/data/db'), volMount('mongo-config', '/data/configdb')],
    restartPolicy: 'unless-stopped',
    createdAgo: 21 * DAY,
    startedAgo: 26 * HOUR,
    platform: 'linux/amd64',
    sizeBytes: 1.1 * MB,
    memLimit: 2 * GB,
    cpuBase: 1.2,
    memBase: 236 * MB,
  },
  {
    name: 'pg-legacy',
    image: 'postgres:13',
    kind: 'postgres',
    state: 'exited',
    ports: [port(5433, 5432)],
    engine: 'postgres',
    networks: ['bridge'],
    command: 'postgres',
    entrypoint: 'docker-entrypoint.sh',
    env: [env('POSTGRES_PASSWORD', 'legacy'), env('POSTGRES_DB', 'crm_legacy'), env('PG_MAJOR', '13'), env('PG_VERSION', '13.18-1.pgdg120+1')],
    mounts: [volMount('pg13-data', '/var/lib/postgresql/data')],
    restartPolicy: 'no',
    createdAgo: 120 * DAY,
    startedAgo: 4 * DAY,
    finishedAgo: 3 * DAY,
    exitCode: 0,
    sizeBytes: 41 * 1024,
    memLimit: 2 * GB,
    cpuBase: 1,
    memBase: 96 * MB,
  },
  {
    name: 'shop-web-1',
    image: 'node:20-alpine',
    kind: 'web',
    state: 'running',
    ports: [port(3000, 3000)],
    engine: null,
    compose: { project: 'shop', service: 'web' },
    networks: ['shop_default'],
    command: 'npm run dev -- --host 0.0.0.0',
    entrypoint: 'docker-entrypoint.sh',
    workingDir: '/app',
    env: [env('NODE_ENV', 'development'), env('API_URL', 'http://api:8080'), env('NEXT_PUBLIC_STRIPE_KEY', 'pk_test_51NzQ…'), env('NODE_VERSION', '20.18.1'), env('YARN_VERSION', '1.22.22')],
    mounts: [bindMount(`${SHOP_DIR}\\web`, '/app'), volMount('shop_node_modules', '/app/node_modules')],
    restartPolicy: 'unless-stopped',
    createdAgo: 3 * DAY,
    startedAgo: 2 * HOUR + 40 * 60_000,
    sizeBytes: 38 * MB,
    memLimit: 2 * GB,
    cpuBase: 4.5,
    memBase: 290 * MB,
  },
  {
    name: 'shop-api-1',
    image: 'shop-api:latest',
    kind: 'api',
    state: 'running',
    ports: [port(8080, 8080)],
    engine: null,
    compose: { project: 'shop', service: 'api' },
    networks: ['shop_default'],
    healthcheck: true,
    sick: true,
    command: 'node dist/server.js',
    entrypoint: 'docker-entrypoint.sh',
    workingDir: '/srv/api',
    env: [
      env('PORT', '8080'),
      env('DATABASE_URL', 'mysql://shop:shop-pass@db:3306/shop'),
      env('REDIS_URL', 'redis://redis:6379'),
      env('JWT_SECRET', 'b6f1c0e2-dev-only'),
      env('API_TOKEN', 'sk_live_9c2f…redacted'),
      env('LOG_LEVEL', 'info'),
    ],
    mounts: [bindMount(`${SHOP_DIR}\\api\\.env`, '/srv/api/.env', false)],
    restartPolicy: 'on-failure:5',
    createdAgo: 3 * DAY,
    startedAgo: 2 * HOUR + 39 * 60_000,
    sizeBytes: 4.2 * MB,
    memLimit: 512 * MB,
    cpuBase: 2.2,
    memBase: 118 * MB,
  },
  {
    name: 'shop-db-1',
    image: 'mariadb:11.4',
    kind: 'mariadb',
    state: 'running',
    ports: [port(3307, 3306)],
    engine: 'mariadb',
    compose: { project: 'shop', service: 'db' },
    networks: ['shop_default'],
    healthcheck: true,
    command: 'mariadbd',
    entrypoint: 'docker-entrypoint.sh',
    env: [
      env('MARIADB_ROOT_PASSWORD', 'shop-root'),
      env('MARIADB_DATABASE', 'shop'),
      env('MARIADB_USER', 'shop'),
      env('MARIADB_PASSWORD', 'shop-pass'),
      env('MARIADB_VERSION', '1:11.4.4+maria~ubu2404'),
    ],
    mounts: [volMount('shop_db-data', '/var/lib/mysql'), bindMount(`${SHOP_DIR}\\db\\seed.sql`, '/docker-entrypoint-initdb.d/seed.sql', false)],
    restartPolicy: 'unless-stopped',
    createdAgo: 3 * DAY,
    startedAgo: 2 * HOUR + 41 * 60_000,
    sizeBytes: 1.6 * MB,
    memLimit: 2 * GB,
    cpuBase: 0.7,
    memBase: 188 * MB,
  },
  {
    name: 'shop-worker-1',
    image: 'shop-api:latest',
    kind: 'worker',
    state: 'exited',
    ports: [],
    engine: null,
    compose: { project: 'shop', service: 'worker' },
    networks: ['shop_default'],
    command: 'node dist/worker.js',
    entrypoint: 'docker-entrypoint.sh',
    workingDir: '/srv/api',
    env: [env('QUEUE_URL', 'amqp://guest:guest@rabbitmq:5672'), env('DATABASE_URL', 'mysql://shop:shop-pass@db:3306/shop'), env('CONCURRENCY', '4')],
    mounts: [],
    restartPolicy: 'no',
    createdAgo: 3 * DAY,
    startedAgo: 2 * HOUR + 2 * 60_000,
    finishedAgo: 2 * HOUR,
    exitCode: 1,
    sizeBytes: 180 * 1024,
    memLimit: 512 * MB,
    cpuBase: 3,
    memBase: 92 * MB,
  },
  {
    name: 'mailpit',
    image: 'axllent/mailpit:latest',
    kind: 'mailpit',
    state: 'paused',
    ports: [port(8025, 8025), port(1025, 1025)],
    engine: null,
    networks: ['bridge'],
    command: '',
    entrypoint: '/mailpit',
    env: [env('MP_MAX_MESSAGES', '5000'), env('MP_SMTP_AUTH_ACCEPT_ANY', '1')],
    mounts: [],
    restartPolicy: 'unless-stopped',
    createdAgo: 16 * DAY,
    startedAgo: 2 * DAY,
    sizeBytes: 8 * MB,
    memLimit: 512 * MB,
    cpuBase: 0.2,
    memBase: 21 * MB,
  },
  {
    name: 'minio',
    image: 'minio/minio:latest',
    kind: 'minio',
    state: 'restarting',
    ports: [port(9000, 9000), port(9001, 9001)],
    engine: null,
    networks: ['bridge'],
    command: 'server /data --console-address :9001',
    entrypoint: '/usr/bin/docker-entrypoint.sh',
    env: [env('MINIO_ROOT_USER', 'minioadmin'), env('MINIO_ROOT_PASSWORD', 'minioadmin'), env('MINIO_ACCESS_KEY_FILE', 'access_key')],
    mounts: [bindMount('D:\\minio-data', '/data')],
    restartPolicy: 'always',
    createdAgo: 6 * DAY,
    startedAgo: 12_000,
    finishedAgo: 14_000,
    exitCode: 1,
    sizeBytes: 0,
    memLimit: 2 * GB,
    cpuBase: 0.5,
    memBase: 60 * MB,
  },
]

const COMPOSE_PROJECTS: { name: string; configFiles: string[]; projectId: string | null; workingDir: string }[] = [
  { name: 'shop', configFiles: [SHOP_FILE], projectId: 'mock-1', workingDir: SHOP_DIR },
]

function ipFor(name: string, network: string): string {
  const base = network === 'bridge' ? '172.17.0.' : network === 'shop_default' ? '172.19.0.' : '172.20.0.'
  return base + (2 + (hash(name) % 40))
}

// ------------------------------------------------------------------ log generators

function iso(ts: number) {
  return new Date(ts).toISOString()
}
function pgTs(ts: number) {
  return iso(ts).replace('T', ' ').replace('Z', ' UTC')
}
function syslogTs(ts: number) {
  const d = new Date(ts)
  const mon = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'][d.getUTCMonth()]
  return `${String(d.getUTCDate()).padStart(2, '0')} ${mon} ${d.getUTCFullYear()} ${iso(ts).slice(11, 23)}`
}

const PATHS = ['/', '/products', '/products/42', '/cart', '/api/products?page=2', '/api/cart', '/_next/static/chunks/main.js', '/api/auth/session', '/checkout']

function logLine(kind: Kind, ts: number, name: string): LogLine {
  const r = Math.random()
  const out = (text: string): LogLine => ({ ts, stream: 'out', text })
  const err = (text: string): LogLine => ({ ts, stream: 'err', text })
  switch (kind) {
    case 'postgres': {
      const pid = 40 + Math.floor(Math.random() * 900)
      if (r < 0.32) return err(`${pgTs(ts)} [${pid}] LOG:  connection received: host=172.17.0.1 port=${50000 + Math.floor(Math.random() * 9000)}`)
      if (r < 0.6) return err(`${pgTs(ts)} [${pid}] LOG:  connection authorized: user=postgres database=${pick(['app_db', 'app_db', 'analytics'])} application_name=${pick(['devflow', 'psql', 'prisma'])}`)
      if (r < 0.75) return err(`${pgTs(ts)} [${pid}] LOG:  disconnection: session time: 0:00:0${Math.floor(Math.random() * 9)}.${Math.floor(Math.random() * 900) + 100} user=postgres database=app_db host=172.17.0.1`)
      if (r < 0.85) return err(`${pgTs(ts)} [27] LOG:  checkpoint starting: time`)
      if (r < 0.93) return err(`${pgTs(ts)} [27] LOG:  checkpoint complete: wrote ${Math.floor(Math.random() * 80) + 3} buffers (0.${Math.floor(Math.random() * 9)}%); 0 WAL file(s) added, 0 removed, 0 recycled; write=0.${Math.floor(Math.random() * 900) + 100} s`)
      if (r < 0.97) return err(`${pgTs(ts)} [${pid}] ERROR:  relation "sessions" does not exist at character 15`)
      return err(`${pgTs(ts)} [${pid}] STATEMENT:  SELECT * FROM sessions WHERE token = $1`)
    }
    case 'mysql':
    case 'mariadb': {
      const thread = Math.floor(Math.random() * 400) + 8
      const label = kind === 'mysql' ? 'mysqld' : 'mariadbd'
      if (r < 0.4) return err(`${iso(ts)} ${thread} [Warning] [MY-010055] [Server] IP address '172.${kind === 'mysql' ? 17 : 19}.0.1' could not be resolved: Name or service not known`)
      if (r < 0.75) return err(`${iso(ts)} ${thread} [Note] [MY-010914] [Server] Aborted connection ${thread} to db: 'shop' user: '${kind === 'mysql' ? 'root' : 'shop'}' host: '172.17.0.1' (Got an error reading communication packets).`)
      if (r < 0.9) return out(`${iso(ts)} 0 [Note] InnoDB: Buffer pool(s) dump completed at ${iso(ts).slice(11, 19)}`)
      return out(`${iso(ts)} 0 [Note] ${label}: ready for connections. Version: '${kind === 'mysql' ? '8.4.3' : '11.4.4-MariaDB-ubu2404'}'  socket: '/run/mysqld/mysqld.sock'  port: 3306`)
    }
    case 'redis': {
      if (r < 0.35) return out(`1:M ${syslogTs(ts)} * 100 changes in 300 seconds. Saving...`)
      if (r < 0.6) return out(`1:M ${syslogTs(ts)} * Background saving started by pid ${Math.floor(Math.random() * 800) + 20}`)
      if (r < 0.85) return out(`${Math.floor(Math.random() * 800) + 20}:C ${syslogTs(ts)} * DB saved on disk`)
      return out(`1:M ${syslogTs(ts)} * Background saving terminated with success`)
    }
    case 'mongo': {
      const conn = Math.floor(Math.random() * 300) + 1
      const msg = pick([
        `{"t":{"$date":"${iso(ts)}"},"s":"I",  "c":"NETWORK",  "id":22943,   "ctx":"listener","msg":"Connection accepted","attr":{"remote":"172.17.0.1:${50000 + conn}","uuid":{"uuid":{"$uuid":"${hexId(String(ts)).slice(0, 8)}-${hexId(String(conn)).slice(0, 4)}-4c1a-9f3e-${hexId(name).slice(0, 12)}"}},"connectionId":${conn},"connectionCount":${(conn % 9) + 2}}}`,
        `{"t":{"$date":"${iso(ts)}"},"s":"I",  "c":"NETWORK",  "id":51800,   "ctx":"conn${conn}","msg":"client metadata","attr":{"remote":"172.17.0.1:${50000 + conn}","client":"conn${conn}","doc":{"driver":{"name":"nodejs","version":"6.10.0"},"platform":"Node.js v20.18.1, LE"}}}`,
        `{"t":{"$date":"${iso(ts)}"},"s":"I",  "c":"NETWORK",  "id":22944,   "ctx":"conn${conn}","msg":"Connection ended","attr":{"remote":"172.17.0.1:${50000 + conn}","connectionId":${conn},"connectionCount":${conn % 9}}}`,
        `{"t":{"$date":"${iso(ts)}"},"s":"I",  "c":"WTCHKPT",  "id":22430,   "ctx":"Checkpointer","msg":"WiredTiger message","attr":{"message":{"ts_sec":${Math.floor(ts / 1000)},"category":"WT_VERB_CHECKPOINT_PROGRESS","msg":"saving checkpoint snapshot min: ${conn * 17}, snapshot max: ${conn * 17}"}}}`,
      ])
      return out(msg)
    }
    case 'web': {
      const path = pick(PATHS)
      const status = r < 0.88 ? 200 : r < 0.95 ? 304 : 404
      if (r > 0.97) return err(` ⚠ Fast Refresh had to perform a full reload when ./components/Cart.tsx changed.`)
      return out(` GET ${path} ${status} in ${Math.floor(Math.random() * 180) + 4}ms`)
    }
    case 'api': {
      const id = hexId(String(ts + r)).slice(0, 8)
      if (r < 0.45) return err(`${iso(ts)} ERROR [redis] connect ECONNREFUSED 172.19.0.5:6379 — retrying in 2000ms (attempt ${Math.floor(Math.random() * 40) + 3})`)
      if (r < 0.7) return out(`${iso(ts)} WARN  [health] GET /health 503 ${Math.floor(Math.random() * 6) + 1}ms req=${id} reason="redis unavailable"`)
      return out(`${iso(ts)} INFO  [http] ${pick(['GET', 'GET', 'POST', 'PATCH'])} ${pick(['/v1/products', '/v1/orders', '/v1/cart/items', '/v1/users/me'])} ${pick([200, 200, 201, 401])} ${Math.floor(Math.random() * 90) + 3}ms req=${id}`)
    }
    case 'worker':
      return out(`${iso(ts)} INFO  [worker] processed job ${Math.floor(Math.random() * 90000)} in ${Math.floor(Math.random() * 400) + 20}ms`)
    case 'mailpit':
      return out(`time="${iso(ts)}" level=info msg="[smtpd] message received from noreply@shop.test via 172.17.0.1:${50000 + Math.floor(Math.random() * 9000)} (${Math.floor(Math.random() * 40) + 2} kB)"`)
    case 'minio':
      return err(`ERROR Unable to use the drive /data: drive path full or access denied: Invalid arguments specified (restarting in 1s)`)
  }
}

function bootLines(kind: Kind, ts: number): LogLine[] {
  const L = (text: string, stream: LogLine['stream'] = 'out', dt = 0): LogLine => ({ ts: ts + dt, stream, text })
  switch (kind) {
    case 'postgres':
      return [
        L('PostgreSQL Database directory appears to contain a database; Skipping initialization'),
        L(`${pgTs(ts + 40)} [1] LOG:  starting PostgreSQL 16.6 on x86_64-pc-linux-musl, compiled by gcc (Alpine 14.2.0) 14.2.0, 64-bit`, 'err', 40),
        L(`${pgTs(ts + 42)} [1] LOG:  listening on IPv4 address "0.0.0.0", port 5432`, 'err', 42),
        L(`${pgTs(ts + 43)} [1] LOG:  listening on IPv6 address "::", port 5432`, 'err', 43),
        L(`${pgTs(ts + 48)} [1] LOG:  listening on Unix socket "/var/run/postgresql/.s.PGSQL.5432"`, 'err', 48),
        L(`${pgTs(ts + 61)} [24] LOG:  database system was shut down at ${pgTs(ts - 600_000)}`, 'err', 61),
        L(`${pgTs(ts + 70)} [1] LOG:  database system is ready to accept connections`, 'err', 70),
      ]
    case 'mysql':
      return [
        L(`${iso(ts)} [Note] [Entrypoint]: Entrypoint script for MySQL Server 8.4.3-1.el9 started.`),
        L(`${iso(ts + 300)} 0 [System] [MY-015015] [Server] MySQL Server - start.`, 'err', 300),
        L(`${iso(ts + 900)} 1 [System] [MY-013576] [InnoDB] InnoDB initialization has started.`, 'err', 900),
        L(`${iso(ts + 1400)} 1 [System] [MY-013577] [InnoDB] InnoDB initialization has ended.`, 'err', 1400),
        L(`${iso(ts + 1900)} 0 [System] [MY-011323] [Server] X Plugin ready for connections. Bind-address: '::' port: 33060, socket: /var/run/mysqld/mysqlx.sock`, 'err', 1900),
        L(`${iso(ts + 1910)} 0 [System] [MY-010931] [Server] /usr/sbin/mysqld: ready for connections. Version: '8.4.3'  socket: '/var/run/mysqld/mysqld.sock'  port: 3306  MySQL Community Server - GPL.`, 'err', 1910),
      ]
    case 'mariadb':
      return [
        L(`${iso(ts)} 00:00:00+00:00 [Note] [Entrypoint]: Entrypoint script for MariaDB Server 1:11.4.4+maria~ubu2404 started.`),
        L(`${iso(ts + 500)} 0 [Note] Starting MariaDB 11.4.4-MariaDB-ubu2404 source revision as process 1`, 'err', 500),
        L(`${iso(ts + 800)} 0 [Note] InnoDB: Completed initialization of buffer pool`, 'err', 800),
        L(`${iso(ts + 1300)} 0 [Note] mariadbd: ready for connections.`, 'err', 1300),
        L(`Version: '11.4.4-MariaDB-ubu2404'  socket: '/run/mysqld/mysqld.sock'  port: 3306  mariadb.org binary distribution`, 'err', 1301),
      ]
    case 'redis':
      return [
        L(`1:C ${syslogTs(ts)} # WARNING Memory overcommit must be enabled! Without it, a background save or replication may fail under low memory condition.`),
        L(`1:C ${syslogTs(ts + 1)} * oO0OoO0OoO0Oo Redis is starting oO0OoO0OoO0Oo`, 'out', 1),
        L(`1:C ${syslogTs(ts + 2)} * Redis version=7.4.1, bits=64, commit=00000000, modified=0, pid=1, just started`, 'out', 2),
        L(`1:M ${syslogTs(ts + 9)} * Server initialized`, 'out', 9),
        L(`1:M ${syslogTs(ts + 30)} * DB loaded from append only file: 0.012 seconds`, 'out', 30),
        L(`1:M ${syslogTs(ts + 31)} * Ready to accept connections tcp`, 'out', 31),
      ]
    case 'mongo':
      return [
        L(`{"t":{"$date":"${iso(ts)}"},"s":"I",  "c":"CONTROL",  "id":23285,   "ctx":"main","msg":"Automatically disabling TLS 1.0, to force-enable TLS 1.0 specify --sslDisabledProtocols 'none'"}`),
        L(`{"t":{"$date":"${iso(ts + 20)}"},"s":"I",  "c":"CONTROL",  "id":4615611, "ctx":"initandlisten","msg":"MongoDB starting","attr":{"pid":1,"port":27017,"dbPath":"/data/db","architecture":"64-bit","host":"mongo-local"}}`, 'out', 20),
        L(`{"t":{"$date":"${iso(ts + 30)}"},"s":"I",  "c":"CONTROL",  "id":23403,   "ctx":"initandlisten","msg":"Build Info","attr":{"buildInfo":{"version":"7.0.15","gitVersion":"95d9b1c4a7…"}}}`, 'out', 30),
        L(`{"t":{"$date":"${iso(ts + 900)}"},"s":"I",  "c":"NETWORK",  "id":23016,   "ctx":"listener","msg":"Waiting for connections","attr":{"port":27017,"ssl":"off"}}`, 'out', 900),
      ]
    case 'web':
      return [
        L('> shop-web@0.4.0 dev'),
        L('> next dev --host 0.0.0.0', 'out', 1),
        L('', 'out', 2),
        L('  ▲ Next.js 15.0.3', 'out', 900),
        L('  - Local:        http://localhost:3000', 'out', 901),
        L('  - Network:      http://0.0.0.0:3000', 'out', 902),
        L(' ✓ Starting...', 'out', 903),
        L(' ✓ Ready in 2.4s', 'out', 3300),
        L(' ○ Compiling / ...', 'out', 4100),
        L(' ✓ Compiled / in 3.1s (1203 modules)', 'out', 7200),
      ]
    case 'api':
      return [
        L(`${iso(ts)} INFO  [boot] shop-api v2.3.1 starting (node v20.18.1, pid 1)`),
        L(`${iso(ts + 120)} INFO  [db] connected to mysql://db:3306/shop (pool 10)`, 'out', 120),
        L(`${iso(ts + 140)} ERROR [redis] connect ECONNREFUSED 172.19.0.5:6379`, 'err', 140),
        L(`${iso(ts + 160)} INFO  [http] listening on :8080`, 'out', 160),
      ]
    case 'worker':
      return [
        L(`${iso(ts)} INFO  [worker] shop-worker v2.3.1 starting with concurrency=4`),
        L(`${iso(ts + 80)} INFO  [queue] connecting to amqp://rabbitmq:5672`, 'out', 80),
      ]
    case 'mailpit':
      return [
        L(`time="${iso(ts)}" level=info msg="[smtpd] starting on [::]:1025 (no encryption)"`),
        L(`time="${iso(ts + 2)}" level=info msg="[http] starting on [::]:8025"`, 'out', 2),
        L(`time="${iso(ts + 3)}" level=info msg="[http] accessible via http://localhost:8025/"`, 'out', 3),
      ]
    case 'minio':
      return [
        L(`MinIO Object Storage Server`),
        L(`Copyright: 2015-2026 MinIO, Inc.`, 'out', 1),
        L(`License: GNU AGPLv3 - https://www.gnu.org/licenses/agpl-3.0.html`, 'out', 2),
        L(`Version: RELEASE.2024-11-07T00-52-20Z (go1.23.3 linux/amd64)`, 'out', 3),
      ]
  }
}

function crashLines(kind: Kind, ts: number): LogLine[] {
  if (kind === 'worker') {
    return [
      { ts, stream: 'err', text: `${iso(ts)} ERROR [queue] connect ECONNREFUSED 172.19.0.7:5672` },
      { ts: ts + 1, stream: 'err', text: 'Error: connect ECONNREFUSED 172.19.0.7:5672' },
      { ts: ts + 2, stream: 'err', text: '    at TCPConnectWrap.afterConnect [as oncomplete] (node:net:1607:16) {' },
      { ts: ts + 3, stream: 'err', text: "  errno: -111,\n  code: 'ECONNREFUSED',\n  syscall: 'connect',\n  address: '172.19.0.7',\n  port: 5672\n}" },
      { ts: ts + 4, stream: 'err', text: 'Node.js v20.18.1' },
    ]
  }
  if (kind === 'postgres') {
    return [
      { ts, stream: 'err', text: `${pgTs(ts)} [1] LOG:  received fast shutdown request` },
      { ts: ts + 4, stream: 'err', text: `${pgTs(ts + 4)} [1] LOG:  aborting any active transactions` },
      { ts: ts + 40, stream: 'err', text: `${pgTs(ts + 40)} [26] LOG:  shutting down` },
      { ts: ts + 90, stream: 'err', text: `${pgTs(ts + 90)} [1] LOG:  database system is shut down` },
    ]
  }
  return [{ ts, stream: 'sys', text: 'Received SIGTERM, shutting down' }]
}

// ------------------------------------------------------------------ factory

export function createDockerMock(): DockerMock {
  let engine: EngineState = readEngine()
  const containers = new Map<string, MockContainer>()
  const changed = new Set<() => void>()
  const logListeners = new Set<(id: string, line: LogLine) => void>()
  const pullListeners = new Set<(p: PullProgress) => void>()
  const createLogListeners = new Set<(line: LogLine) => void>()
  const followers = new Map<string, { count: number; timer: ReturnType<typeof setTimeout> | null }>()
  const health = new Map<string, ReturnType<typeof setTimeout>>()
  let buildCacheBytes = 1.38 * GB
  let emitTimer: ReturnType<typeof setTimeout> | null = null

  const images: ImageInfo[] = [
    { id: 'sha256:' + hexId('img-postgres16'), repoTags: ['postgres:16-alpine'], sizeBytes: 276 * MB, createdAt: NOW - 18 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-postgres13'), repoTags: ['postgres:13'], sizeBytes: 419 * MB, createdAt: NOW - 140 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-mysql'), repoTags: ['mysql:8.4', 'mysql:lts'], sizeBytes: 603 * MB, createdAt: NOW - 40 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-redis'), repoTags: ['redis:7.4-alpine'], sizeBytes: 45.7 * MB, createdAt: NOW - 25 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-mongo'), repoTags: ['mongo:7.0'], sizeBytes: 812 * MB, createdAt: NOW - 30 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-mariadb'), repoTags: ['mariadb:11.4'], sizeBytes: 407 * MB, createdAt: NOW - 22 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-node20'), repoTags: ['node:20-alpine'], sizeBytes: 137 * MB, createdAt: NOW - 14 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-shop-api'), repoTags: ['shop-api:latest'], sizeBytes: 318 * MB, createdAt: NOW - 3 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-mailpit'), repoTags: ['axllent/mailpit:latest'], sizeBytes: 31.4 * MB, createdAt: NOW - 60 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-minio'), repoTags: ['minio/minio:latest'], sizeBytes: 172 * MB, createdAt: NOW - 24 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-ghost'), repoTags: ['ghost:5'], sizeBytes: 581 * MB, createdAt: NOW - 95 * DAY, containers: 0, dangling: false },
    { id: 'sha256:' + hexId('img-dangling-1'), repoTags: ['<none>:<none>'], sizeBytes: 318 * MB, createdAt: NOW - 5 * DAY, containers: 0, dangling: true },
    { id: 'sha256:' + hexId('img-dangling-2'), repoTags: ['<none>:<none>'], sizeBytes: 296 * MB, createdAt: NOW - 9 * DAY, containers: 0, dangling: true },
  ]

  const volumes: Omit<VolumeInfo, 'usedBy'>[] = [
    { name: 'pgdata', driver: 'local', mountpoint: '/var/lib/docker/volumes/pgdata/_data', createdAt: NOW - 12 * DAY, sizeBytes: 182 * MB },
    { name: 'mysql-data', driver: 'local', mountpoint: '/var/lib/docker/volumes/mysql-data/_data', createdAt: NOW - 34 * DAY, sizeBytes: 211 * MB },
    { name: 'redis-data', driver: 'local', mountpoint: '/var/lib/docker/volumes/redis-data/_data', createdAt: NOW - 9 * DAY, sizeBytes: 3.2 * MB },
    { name: 'mongo-data', driver: 'local', mountpoint: '/var/lib/docker/volumes/mongo-data/_data', createdAt: NOW - 21 * DAY, sizeBytes: 344 * MB },
    { name: 'mongo-config', driver: 'local', mountpoint: '/var/lib/docker/volumes/mongo-config/_data', createdAt: NOW - 21 * DAY, sizeBytes: 64 * 1024 },
    { name: 'pg13-data', driver: 'local', mountpoint: '/var/lib/docker/volumes/pg13-data/_data', createdAt: NOW - 120 * DAY, sizeBytes: 96 * MB },
    { name: 'shop_db-data', driver: 'local', mountpoint: '/var/lib/docker/volumes/shop_db-data/_data', createdAt: NOW - 3 * DAY, sizeBytes: 158 * MB },
    { name: 'shop_node_modules', driver: 'local', mountpoint: '/var/lib/docker/volumes/shop_node_modules/_data', createdAt: NOW - 3 * DAY, sizeBytes: 412 * MB },
    { name: hexId('anon-vol-1'), driver: 'local', mountpoint: `/var/lib/docker/volumes/${hexId('anon-vol-1')}/_data`, createdAt: NOW - 44 * DAY, sizeBytes: 27 * MB },
    { name: hexId('anon-vol-2'), driver: 'local', mountpoint: `/var/lib/docker/volumes/${hexId('anon-vol-2')}/_data`, createdAt: NOW - 71 * DAY, sizeBytes: 1.4 * MB },
  ]

  const networks: Omit<NetworkInfo, 'containers'>[] = [
    { id: hexId('net-bridge'), name: 'bridge', driver: 'bridge', scope: 'local', subnet: '172.17.0.0/16', gateway: '172.17.0.1' },
    { id: hexId('net-host'), name: 'host', driver: 'host', scope: 'local', subnet: null, gateway: null },
    { id: hexId('net-none'), name: 'none', driver: 'null', scope: 'local', subnet: null, gateway: null },
    { id: hexId('net-shop'), name: 'shop_default', driver: 'bridge', scope: 'local', subnet: '172.19.0.0/16', gateway: '172.19.0.1' },
  ]

  // ---------------------------------------------------------- construction

  function build(t: Template, createdAt?: number): MockContainer {
    const id = hexId(`ctr-${t.name}-${createdAt ?? 0}`)
    const created = createdAt ?? NOW - t.createdAgo
    const startedAt = t.startedAgo != null ? NOW - t.startedAgo : null
    const finishedAt = t.finishedAgo != null ? NOW - t.finishedAgo : null
    const labels: Record<string, string> = {
      'org.opencontainers.image.source': `https://hub.docker.com/_/${t.image.split(':')[0]}`,
      'org.opencontainers.image.title': t.image.split(':')[0],
      'org.opencontainers.image.version': t.image.split(':')[1] ?? 'latest',
      'desktop.docker.io/wsl-distro': 'Ubuntu',
      ...(t.extraLabels ?? {}),
    }
    if (t.compose) {
      const proj = COMPOSE_PROJECTS.find((p) => p.name === t.compose!.project)
      Object.assign(labels, {
        'com.docker.compose.project': t.compose.project,
        'com.docker.compose.service': t.compose.service,
        'com.docker.compose.container-number': String(t.compose.number ?? 1),
        'com.docker.compose.oneoff': 'False',
        'com.docker.compose.version': '2.30.3',
        'com.docker.compose.project.config_files': proj?.configFiles.join(',') ?? '',
        'com.docker.compose.project.working_dir': proj?.workingDir ?? '',
        'com.docker.compose.depends_on': t.compose.service === 'api' ? 'db:service_healthy:false' : '',
        'com.docker.compose.image': 'sha256:' + hexId(`img-${t.image}`),
      })
    }
    const ipAddresses: Record<string, string> = {}
    for (const n of t.networks) ipAddresses[n] = ipFor(t.name, n)
    const c: MockContainer = {
      kind: t.kind,
      sizeBytes: t.sizeBytes,
      memLimit: t.memLimit,
      cpuBase: t.cpuBase,
      memBase: t.memBase,
      healthcheck: !!t.healthcheck,
      sick: t.sick,
      restartCount: t.state === 'restarting' ? 14 : 0,
      stats: { cpu: t.cpuBase, mem: t.memBase, rx: rnd(20, 400) * MB, tx: rnd(5, 120) * MB, br: rnd(10, 200) * MB, bw: rnd(5, 90) * MB, pids: t.kind === 'postgres' ? 7 : t.kind === 'web' ? 23 : t.kind === 'mongo' ? 34 : 4 },
      logs: [],
      d: {
        id,
        name: t.name,
        image: t.image,
        state: t.state,
        status: '',
        createdAt: created,
        ports: t.ports,
        composeProject: t.compose?.project ?? null,
        composeService: t.compose?.service ?? null,
        engine: t.engine,
        sourceId: t.engine ? `docker:${t.name}` : null,
        networks: [...t.networks],
        health: t.healthcheck && (t.state === 'running' || t.state === 'paused') ? (t.sick ? 'unhealthy' : 'healthy') : null,
        command: t.command,
        entrypoint: t.entrypoint,
        workingDir: t.workingDir ?? '/',
        env: t.env,
        mounts: t.mounts,
        labels,
        restartPolicy: t.restartPolicy,
        ipAddresses,
        startedAt,
        finishedAt,
        exitCode: t.exitCode ?? (t.state === 'running' || t.state === 'paused' ? 0 : null),
        platform: t.platform ?? 'linux/amd64',
      },
    }
    // log history: boot burst + steady traffic up to now (or until it stopped)
    const startTs = startedAt ?? created
    const endTs = t.state === 'exited' || t.state === 'dead' ? (finishedAt ?? NOW) : NOW
    const logs: LogLine[] = [...bootLines(t.kind, startTs)]
    const steady = t.kind === 'worker' ? 30 : t.kind === 'minio' ? 25 : 420
    const span = Math.max(60_000, endTs - startTs - 10_000)
    const stamps = Array.from({ length: steady }, () => startTs + 10_000 + Math.random() * span).sort((a, b) => a - b)
    for (const ts of stamps) logs.push(logLine(t.kind, ts, t.name))
    if (t.state === 'exited') logs.push(...crashLines(t.kind, endTs - 120))
    c.logs = logs
    return c
  }

  for (const t of TEMPLATES) {
    const c = build(t)
    containers.set(c.d.id, c)
  }

  // ---------------------------------------------------------- derived

  function statusOf(c: MockContainer): string {
    const d = c.d
    const now = Date.now()
    switch (d.state) {
      case 'running': {
        const h = d.health === 'healthy' ? ' (healthy)' : d.health === 'unhealthy' ? ' (unhealthy)' : d.health === 'starting' ? ' (health: starting)' : ''
        return `Up ${human(now - (d.startedAt ?? now))}${h}`
      }
      case 'paused':
        return `Up ${human(now - (d.startedAt ?? now))} (Paused)`
      case 'restarting':
        return `Restarting (${d.exitCode ?? 1}) ${human(now - (d.finishedAt ?? now))} ago`
      case 'exited':
        return `Exited (${d.exitCode ?? 0}) ${human(now - (d.finishedAt ?? now))} ago`
      case 'created':
        return 'Created'
      case 'dead':
        return 'Dead'
      case 'removing':
        return 'Removal In Progress'
    }
  }

  function summary(c: MockContainer): ContainerSummary {
    const d = c.d
    return {
      id: d.id,
      name: d.name,
      image: d.image,
      state: d.state,
      status: statusOf(c),
      createdAt: d.createdAt,
      ports: d.ports,
      composeProject: d.composeProject,
      composeService: d.composeService,
      engine: d.engine,
      sourceId: d.sourceId,
      networks: [...d.networks],
      health: d.health,
    }
  }

  function detail(c: MockContainer): ContainerDetail {
    return { ...c.d, status: statusOf(c), networks: [...c.d.networks], env: [...c.d.env], mounts: [...c.d.mounts], labels: { ...c.d.labels }, ipAddresses: { ...c.d.ipAddresses } }
  }

  const all = () => Array.from(containers.values())
  const isUp = (c: MockContainer) => c.d.state === 'running' || c.d.state === 'paused' || c.d.state === 'restarting'
  const byName = (name: string) => all().find((c) => c.d.name === name)

  function find(idOrName: string): MockContainer | undefined {
    if (containers.has(idOrName)) return containers.get(idOrName)
    return all().find((c) => c.d.name === idOrName || c.d.id.startsWith(idOrName))
  }

  function imageRefCount(img: ImageInfo): number {
    return all().filter((c) => img.repoTags.includes(c.d.image)).length
  }

  function volumeUsers(name: string): string[] {
    return all()
      .filter((c) => c.d.mounts.some((m) => m.type === 'volume' && m.source === name))
      .map((c) => c.d.name)
  }

  // ---------------------------------------------------------- events

  function emitChanged() {
    if (emitTimer) return
    emitTimer = setTimeout(() => {
      emitTimer = null
      changed.forEach((cb) => cb())
    }, 60)
  }

  function pushLog(c: MockContainer, line: LogLine) {
    c.logs.push(line)
    if (c.logs.length > 12_000) c.logs.splice(0, c.logs.length - 10_000)
    logListeners.forEach((cb) => cb(c.d.id, line))
  }

  function scheduleFollow(id: string) {
    const f = followers.get(id)
    if (!f || f.count <= 0) return
    f.timer = setTimeout(
      () => {
        const c = containers.get(id)
        const ff = followers.get(id)
        if (!c || !ff || ff.count <= 0) return
        if (c.d.state === 'running' || c.d.state === 'restarting') {
          const burst = c.kind === 'web' || c.kind === 'api' ? (Math.random() < 0.25 ? 3 : 1) : 1
          for (let i = 0; i < burst; i++) pushLog(c, logLine(c.kind, Date.now(), c.d.name))
        }
        scheduleFollow(id)
      },
      rnd(700, 1500),
    )
  }

  function settleHealth(c: MockContainer) {
    const prev = health.get(c.d.id)
    if (prev) clearTimeout(prev)
    if (!c.healthcheck) {
      c.d.health = null
      return
    }
    c.d.health = 'starting'
    health.set(
      c.d.id,
      setTimeout(() => {
        health.delete(c.d.id)
        if (c.d.state !== 'running') return
        c.d.health = c.sick ? 'unhealthy' : 'healthy'
        emitChanged()
      }, 3500),
    )
  }

  // ---------------------------------------------------------- engine gate

  function daemonError(): Error {
    return new Error(
      engine === 'missing'
        ? 'Docker is not installed (docker.exe not found in PATH)'
        : 'Cannot connect to the Docker daemon at npipe:////./pipe/docker_engine. Is the docker daemon running?',
    )
  }
  function gate() {
    if (engine !== 'running') throw daemonError()
  }
  async function gated<T>(fn: () => T | Promise<T>, delay = rnd(60, 160)): Promise<T> {
    await wait(delay)
    gate()
    return fn()
  }

  // ---------------------------------------------------------- actions

  async function act(c: MockContainer, action: ContainerAction): Promise<ActionResult> {
    const d = c.d
    const name = d.name
    const now = () => Date.now()
    const sys = (text: string) => pushLog(c, { ts: now(), stream: 'sys', text })
    switch (action) {
      case 'start': {
        if (d.state === 'running') return { ok: true }
        if (d.state === 'paused') return { ok: false, error: `Error response from daemon: cannot start a paused container, try unpause instead` }
        await wait(rnd(600, 1000))
        if (c.kind === 'worker') {
          // the worker crashes again — its queue is still down
          d.state = 'running'
          d.startedAt = now()
          emitChanged()
          for (const l of bootLines(c.kind, now())) pushLog(c, l)
          setTimeout(() => {
            if (d.state !== 'running') return
            for (const l of crashLines(c.kind, now())) pushLog(c, l)
            d.state = 'exited'
            d.exitCode = 1
            d.finishedAt = now()
            emitChanged()
          }, 2500)
          return { ok: true }
        }
        d.state = 'running'
        d.startedAt = now()
        d.exitCode = 0
        for (const l of bootLines(c.kind, now())) pushLog(c, l)
        settleHealth(c)
        emitChanged()
        return { ok: true }
      }
      case 'stop': {
        if (d.state === 'exited' || d.state === 'created' || d.state === 'dead') return { ok: true }
        await wait(rnd(800, 1300))
        for (const l of crashLines(c.kind === 'worker' ? 'web' : c.kind, now())) pushLog(c, l)
        d.state = 'exited'
        d.exitCode = c.kind === 'web' || c.kind === 'api' ? 137 : 0
        d.finishedAt = now()
        d.health = null
        c.restartCount = 0
        emitChanged()
        return { ok: true }
      }
      case 'restart': {
        if (d.state === 'paused') return { ok: false, error: `Error response from daemon: Cannot restart container ${name}: cannot restart a paused container` }
        await wait(rnd(1100, 1600))
        sys('Received SIGTERM, restarting')
        d.state = 'running'
        d.startedAt = now()
        d.exitCode = 0
        if (c.kind === 'minio') {
          d.state = 'restarting'
          d.finishedAt = now()
          d.exitCode = 1
          emitChanged()
          return { ok: true }
        }
        for (const l of bootLines(c.kind, now())) pushLog(c, l)
        settleHealth(c)
        emitChanged()
        return { ok: true }
      }
      case 'pause': {
        if (d.state !== 'running') return { ok: false, error: `Error response from daemon: container ${name} is not running` }
        await wait(rnd(200, 400))
        d.state = 'paused'
        emitChanged()
        return { ok: true }
      }
      case 'unpause': {
        if (d.state !== 'paused') return { ok: false, error: `Error response from daemon: container ${name} is not paused` }
        await wait(rnd(200, 400))
        d.state = 'running'
        if (c.healthcheck && !d.health) settleHealth(c)
        emitChanged()
        return { ok: true }
      }
      case 'kill': {
        if (d.state !== 'running' && d.state !== 'restarting' && d.state !== 'paused')
          return { ok: false, error: `Error response from daemon: cannot kill container: ${name}: container ${d.id.slice(0, 12)} is not running` }
        await wait(rnd(150, 300))
        sys('Killed (SIGKILL)')
        d.state = 'exited'
        d.exitCode = 137
        d.finishedAt = now()
        d.health = null
        emitChanged()
        return { ok: true }
      }
      case 'remove': {
        if (d.state === 'running' || d.state === 'paused' || d.state === 'restarting')
          return {
            ok: false,
            error: `Error response from daemon: cannot remove container "/${name}": container is ${d.state}: stop the container before removing or force remove`,
          }
        await wait(rnd(300, 600))
        containers.delete(d.id)
        const f = followers.get(d.id)
        if (f?.timer) clearTimeout(f.timer)
        followers.delete(d.id)
        emitChanged()
        return { ok: true }
      }
    }
  }

  // ---------------------------------------------------------- shell

  function shellFor(c: MockContainer, shell: string): { banner: string; prompt: string; respond: (line: string) => string | null | 'exit' } {
    const d = c.d
    const alpine = /alpine|redis|mailpit|minio/.test(d.image)
    const host = d.id.slice(0, 12)
    const prompt = shell === 'bash' ? `\x1b[32mroot@${host}\x1b[0m:\x1b[34m${d.workingDir}\x1b[0m# ` : `${d.workingDir === '/' ? '/' : d.workingDir} # `
    const procs = [
      ['1', 'root', '0:02', d.command || d.entrypoint],
      ['42', 'root', '0:00', shell],
      ['48', 'root', '0:00', 'ps'],
    ]
    const respond = (raw: string): string | null | 'exit' => {
      const line = raw.trim()
      if (!line) return null
      const [cmd, ...args] = line.split(/\s+/)
      switch (cmd) {
        case 'exit':
        case 'logout':
          return 'exit'
        case 'pwd':
          return d.workingDir
        case 'whoami':
          return 'root'
        case 'hostname':
          return host
        case 'id':
          return 'uid=0(root) gid=0(root) groups=0(root)'
        case 'date':
          return new Date().toUTCString()
        case 'uname':
          return args.includes('-a') ? `Linux ${host} 5.15.167.4-microsoft-standard-WSL2 #1 SMP Tue Nov 5 00:21:55 UTC 2024 x86_64 Linux` : 'Linux'
        case 'echo':
          return args.join(' ').replace(/^["']|["']$/g, '')
        case 'env':
        case 'printenv':
          return d.env.map((e) => `${e.key}=${e.value}`).join('\n') + `\nHOSTNAME=${host}\nHOME=/root`
        case 'ls': {
          if (args.some((a) => a.startsWith('/data') || a.includes('/var/lib'))) return 'base  global  pg_wal  pg_xact  postgresql.conf  postmaster.pid'
          if (d.workingDir !== '/') return 'Dockerfile  dist  node_modules  package.json  src  tsconfig.json'
          return 'bin    dev    etc    home   lib    media  mnt    opt    proc   root   run    sbin   srv    sys    tmp    usr    var'
        }
        case 'ps':
          return ['PID   USER     TIME  COMMAND', ...procs.map((p) => `${p[0].padStart(5)} ${p[1].padEnd(8)} ${p[2].padStart(5)} ${p[3]}`)].join('\n')
        case 'df':
          return 'Filesystem                Size      Used Available Use% Mounted on\noverlay                1006.9G     48.2G    907.4G   5% /\ntmpfs                    64.0M         0     64.0M   0% /dev'
        case 'cat':
          if (args[0] === '/etc/os-release')
            return alpine
              ? 'NAME="Alpine Linux"\nID=alpine\nVERSION_ID=3.20.3\nPRETTY_NAME="Alpine Linux v3.20"'
              : 'PRETTY_NAME="Debian GNU/Linux 12 (bookworm)"\nNAME="Debian GNU/Linux"\nVERSION_ID="12"\nID=debian'
          return `cat: can't open '${args[0] ?? ''}': No such file or directory`
        case 'clear':
          return '\x1b[2J\x1b[H'
        case 'psql':
          if (c.kind !== 'postgres') return `${shell}: psql: not found`
          if (args.includes('-c'))
            return asciiTable(
              ['datname', 'size'],
              [
                ['postgres', '7.5 MB'],
                ['app_db', '184 MB'],
                ['analytics', '61 MB'],
              ],
            )
          return 'psql (16.6)\nType "help" for help.\n\n\x1b[90m(interactive psql is simulated — try: psql -c "\\l")\x1b[0m'
        case 'mysql':
        case 'mariadb':
          if (c.kind !== 'mysql' && c.kind !== 'mariadb') return `${shell}: ${cmd}: not found`
          return '+--------------------+\n| Database           |\n+--------------------+\n| information_schema |\n| mysql              |\n| performance_schema |\n| shop               |\n| sys                |\n+--------------------+\n5 rows in set (0.00 sec)'
        case 'redis-cli':
          if (c.kind !== 'redis') return `${shell}: redis-cli: not found`
          if (args[0]?.toLowerCase() === 'ping') return 'PONG'
          if (args[0]?.toLowerCase() === 'dbsize') return '(integer) 318'
          if (args[0]?.toLowerCase() === 'info') return '# Server\nredis_version:7.4.1\nredis_mode:standalone\nos:Linux 5.15.167.4-microsoft-standard-WSL2 x86_64\nuptime_in_seconds:18731'
          return '\x1b[90m(simulated) try: redis-cli ping | dbsize | info\x1b[0m'
        case 'mongosh':
          if (c.kind !== 'mongo') return `${shell}: mongosh: not found`
          return "[ { name: 'admin', sizeOnDisk: 40960 }, { name: 'analytics', sizeOnDisk: 1843200 }, { name: 'blog', sizeOnDisk: 4521984 }, { name: 'config', sizeOnDisk: 110592 }, { name: 'local', sizeOnDisk: 73728 } ]"
        case 'help':
          return 'Simulated shell (browser preview). Try: ls, pwd, env, ps, whoami, df -h, uname -a, cat /etc/os-release' + (c.d.engine ? `, ${c.kind === 'postgres' ? 'psql -c "\\l"' : c.kind === 'redis' ? 'redis-cli ping' : c.kind === 'mongo' ? 'mongosh' : 'mysql -e "show databases"'}` : '') + ', exit'
        default:
          return `${shell}: ${cmd}: not found`
      }
    }
    return {
      banner: `\x1b[90m# docker exec -it ${d.name} ${shell}   (browser preview — simulated shell, type "help")\x1b[0m`,
      prompt,
      respond,
    }
  }

  // ---------------------------------------------------------- compose

  function composeStatus(name: string): string {
    const list = all().filter((c) => c.d.composeProject === name)
    if (!list.length) return ''
    const counts = new Map<string, number>()
    for (const c of list) counts.set(c.d.state, (counts.get(c.d.state) ?? 0) + 1)
    return Array.from(counts.entries())
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([s, n]) => `${s}(${n})`)
      .join(', ')
  }

  async function compose(name: string, action: 'up' | 'down' | 'restart' | 'stop'): Promise<ActionResult> {
    const proj = COMPOSE_PROJECTS.find((p) => p.name === name)
    if (!proj) return { ok: false, error: `no configuration file provided: project "${name}" not found` }
    const list = all().filter((c) => c.d.composeProject === name)
    switch (action) {
      case 'up': {
        await wait(rnd(900, 1500))
        if (!networks.some((n) => n.name === `${name}_default`))
          networks.push({ id: hexId(`net-${name}-${Date.now()}`), name: `${name}_default`, driver: 'bridge', scope: 'local', subnet: '172.19.0.0/16', gateway: '172.19.0.1' })
        const templates = TEMPLATES.filter((t) => t.compose?.project === name)
        for (const t of templates) {
          let c = list.find((x) => x.d.name === t.name)
          if (!c) {
            c = build({ ...t, state: 'created', startedAgo: undefined, finishedAgo: undefined, exitCode: null }, Date.now())
            c.logs = []
            containers.set(c.d.id, c)
          }
          if (c.d.state !== 'running') await act(c, c.d.state === 'paused' ? 'unpause' : 'start')
        }
        emitChanged()
        return { ok: true }
      }
      case 'stop':
        await Promise.all(list.filter((c) => c.d.state === 'running' || c.d.state === 'restarting').map((c) => act(c, 'stop')))
        return { ok: true }
      case 'restart':
        await Promise.all(list.map((c) => act(c, c.d.state === 'paused' ? 'unpause' : 'restart')))
        return { ok: true }
      case 'down': {
        for (const c of list) {
          if (c.d.state === 'running' || c.d.state === 'paused' || c.d.state === 'restarting') await act(c, 'kill')
          containers.delete(c.d.id)
        }
        const idx = networks.findIndex((n) => n.name === `${name}_default`)
        if (idx >= 0) networks.splice(idx, 1)
        emitChanged()
        return { ok: true }
      }
    }
  }

  // ---------------------------------------------------------- pull

  async function pull(raw: string): Promise<ActionResult> {
    const image = raw.trim().includes(':') || raw.trim().includes('@') ? raw.trim() : `${raw.trim()}:latest`
    if (!raw.trim()) return { ok: false, error: 'invalid reference format: repository name must have at least one component' }
    if (!/^[a-z0-9][a-z0-9._/-]*(:[\w.-]+|@sha256:[a-f0-9]+)?$/.test(image))
      return { ok: false, error: `invalid reference format: repository name (${raw.trim()}) must be lowercase` }
    const emit = (p: Partial<PullProgress>) => pullListeners.forEach((cb) => cb({ image, percent: null, status: '', done: false, error: null, ...p }))
    const repo = image.split(':')[0]
    emit({ status: `Pulling from ${repo.includes('/') ? repo : `library/${repo}`}` })
    await wait(500)
    if (image.includes('doesnotexist')) {
      await wait(500)
      const error = `pull access denied for ${repo}, repository does not exist or may require 'docker login': denied: requested access to the resource is denied`
      emit({ status: 'Failed', done: true, error })
      return { ok: false, error }
    }
    emit({ status: 'Pulling fs layer', percent: 0 })
    let pct = 0
    while (pct < 100) {
      await wait(rnd(140, 260))
      pct = Math.min(100, pct + rnd(5, 13))
      emit({ status: pct < 82 ? `Downloading  ${((pct / 100) * 87.4).toFixed(1)}MB/87.4MB` : 'Extracting', percent: Math.round(pct) })
    }
    await wait(300)
    const digest = `sha256:${hexId(image + Date.now())}`
    emit({ status: `Digest: ${digest}`, percent: 100 })
    await wait(200)
    const existing = images.find((i) => i.repoTags.includes(image))
    if (existing) {
      existing.createdAt = Date.now() - 2 * DAY
      emit({ status: `Status: Image is up to date for ${image}`, percent: 100, done: true })
    } else {
      images.unshift({ id: digest, repoTags: [image], sizeBytes: Math.round(rnd(30, 600)) * MB, createdAt: Date.now() - rnd(1, 30) * DAY, containers: 0, dangling: false })
      emit({ status: `Status: Downloaded newer image for ${image}`, percent: 100, done: true })
    }
    emitChanged()
    return { ok: true }
  }

  // ---------------------------------------------------------- create (legacy Database-page flow)

  async function createDb(opts: CreateDbContainerOptions): Promise<{ ok: boolean; error?: string }> {
    if (engine !== 'running') return { ok: false, error: daemonError().message }
    const log = (text: string, stream: LogLine['stream'] = 'out') => createLogListeners.forEach((cb) => cb({ ts: Date.now(), stream, text }))
    const name = opts.name.trim()
    if (all().some((c) => c.d.name === name))
      return { ok: false, error: `docker: Error response from daemon: Conflict. The container name "/${name}" is already in use.` }
    const clash = all().find((c) => isUp(c) && c.d.ports.some((p) => p.hostPort === opts.hostPort))
    if (clash)
      return {
        ok: false,
        error: `docker: Error response from daemon: driver failed programming external connectivity on endpoint ${name}: Bind for 0.0.0.0:${opts.hostPort} failed: port is already allocated.`,
      }
    const pg = opts.kind === 'postgres'
    const image = pg ? 'postgres:16' : 'mysql:8.4'
    log(`$ docker run -d --name ${name} -p ${opts.hostPort}:${pg ? 5432 : 3306} -v ${name}-data:${pg ? '/var/lib/postgresql/data' : '/var/lib/mysql'} ${image}`, 'sys')
    await wait(400)
    const haveImage = images.some((i) => i.repoTags.includes(image))
    if (!haveImage) {
      log(`Unable to find image '${image}' locally`, 'err')
      log(`${image.split(':')[1]}: Pulling from library/${image.split(':')[0]}`)
      for (const layer of ['2d429b9e73a6', '9b1039c85176', 'b8ad8fd9e7ad', '0da4ab9e1a5e']) {
        await wait(rnd(250, 450))
        log(`${layer}: Pull complete`)
      }
      log(`Digest: sha256:${hexId(image).slice(0, 64)}`)
      log(`Status: Downloaded newer image for ${image}`)
      images.unshift({ id: 'sha256:' + hexId(`img-${image}`), repoTags: [image], sizeBytes: (pg ? 435 : 603) * MB, createdAt: Date.now() - 6 * DAY, containers: 0, dangling: false })
    }
    await wait(500)
    const base = TEMPLATES.find((t) => t.name === (pg ? 'postgres-main' : 'mysql-dev'))!
    const c = build(
      {
        ...base,
        name,
        image,
        state: 'running',
        ports: [port(opts.hostPort, pg ? 5432 : 3306)],
        env: pg
          ? [env('POSTGRES_PASSWORD', opts.password), env('POSTGRES_USER', 'postgres'), env('PG_MAJOR', '16')]
          : [env('MYSQL_ROOT_PASSWORD', opts.password), env('MYSQL_MAJOR', '8.4')],
        mounts: [volMount(`${name}-data`, pg ? '/var/lib/postgresql/data' : '/var/lib/mysql')],
        restartPolicy: 'unless-stopped',
        createdAgo: 0,
        startedAgo: 0,
        healthcheck: false,
      },
      Date.now(),
    )
    c.d.createdAt = Date.now()
    c.d.startedAt = Date.now()
    c.logs = bootLines(c.kind, Date.now())
    containers.set(c.d.id, c)
    volumes.push({ name: `${name}-data`, driver: 'local', mountpoint: `/var/lib/docker/volumes/${name}-data/_data`, createdAt: Date.now(), sizeBytes: 48 * MB })
    log(c.d.id)
    log(`Container ${name} is up on localhost:${opts.hostPort}`, 'sys')
    emitChanged()
    return { ok: true }
  }

  // ---------------------------------------------------------- preview control

  function setState(next: EngineState) {
    engine = next
    try {
      localStorage.setItem(ENGINE_KEY, next)
    } catch {
      /* ignore */
    }
    emitChanged()
  }

  if (typeof window !== 'undefined') {
    const w = window as unknown as { __devflowMock?: Record<string, unknown> }
    w.__devflowMock = { ...(w.__devflowMock ?? {}), docker: { setState, state: () => engine } }
  }

  const status = (): DockerStatus => ({
    installed: engine !== 'missing',
    running: engine === 'running',
    version: engine === 'missing' ? undefined : ENGINE_VERSION,
  })

  // ---------------------------------------------------------- api

  const api: DockerApi = {
    dockerStatus: async () => {
      await wait(80)
      return status()
    },
    dockerLaunch: async () => {
      await wait(300)
      if (engine === 'missing') return { ok: false, error: 'Docker Desktop is not installed. Install it from App and Tools.' }
      if (engine === 'running') return { ok: true }
      setTimeout(() => setState('running'), 4000)
      return { ok: true }
    },
    dockerOverview: async () => {
      await wait(rnd(80, 160))
      const st = status()
      if (!st.running) return { status: st, containers: 0, running: 0, images: 0, volumes: 0, networks: 0, disk: null }
      const list = all()
      const imagesBytes = images.reduce((s, i) => s + i.sizeBytes, 0)
      const containersBytes = list.reduce((s, c) => s + c.sizeBytes, 0)
      const volumesBytes = volumes.reduce((s, v) => s + (v.sizeBytes ?? 0), 0)
      const reclaimable =
        images.filter((i) => imageRefCount(i) === 0).reduce((s, i) => s + i.sizeBytes, 0) +
        list.filter((c) => c.d.state === 'exited' || c.d.state === 'created' || c.d.state === 'dead').reduce((s, c) => s + c.sizeBytes, 0) +
        volumes.filter((v) => volumeUsers(v.name).length === 0).reduce((s, v) => s + (v.sizeBytes ?? 0), 0) +
        buildCacheBytes
      const o: DockerOverview = {
        status: st,
        containers: list.length,
        running: list.filter((c) => c.d.state === 'running').length,
        images: images.length,
        volumes: volumes.length,
        networks: networks.length,
        disk: { imagesBytes, containersBytes, volumesBytes, buildCacheBytes, reclaimableBytes: reclaimable },
      }
      return o
    },
    dockerContainersAll: () => gated(() => all().sort((a, b) => b.d.createdAt - a.d.createdAt).map(summary)),
    dockerContainer: (id) =>
      gated(() => {
        const c = find(id)
        if (!c) throw new Error(`Error response from daemon: No such container: ${id}`)
        return detail(c)
      }),
    dockerAction: async (id, action) => {
      await wait(40)
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      const c = find(id)
      if (!c) return { ok: false, error: `Error response from daemon: No such container: ${id}` }
      return act(c, action)
    },
    dockerStats: () =>
      gated(() => {
        const out: ContainerStats[] = []
        for (const c of all()) {
          if (c.d.state !== 'running' && c.d.state !== 'paused') continue
          const s = c.stats
          if (c.d.state === 'running') {
            const spike = Math.random() < 0.06 ? rnd(8, 30) : 0
            s.cpu = Math.max(0.05, Math.min(400, s.cpu * 0.7 + c.cpuBase * (0.3 + Math.random() * 0.9) + spike * (c.cpuBase / 2)))
            s.mem = Math.max(c.memBase * 0.6, Math.min(c.memLimit * 0.95, s.mem + (c.memBase - s.mem) * 0.08 + (Math.random() - 0.48) * c.memBase * 0.03))
            s.rx += rnd(0.5, 40) * 1024 * (c.cpuBase + 0.3)
            s.tx += rnd(0.2, 25) * 1024 * (c.cpuBase + 0.3)
            if (Math.random() < 0.3) s.bw += rnd(4, 600) * 1024
            if (Math.random() < 0.15) s.br += rnd(4, 300) * 1024
            if (Math.random() < 0.05) s.pids = Math.max(1, s.pids + (Math.random() < 0.5 ? -1 : 1))
          } else {
            s.cpu = 0
          }
          out.push({
            id: c.d.id,
            cpuPercent: Math.round(s.cpu * 100) / 100,
            memBytes: Math.round(s.mem),
            memLimitBytes: c.memLimit,
            netRxBytes: Math.round(s.rx),
            netTxBytes: Math.round(s.tx),
            blockReadBytes: Math.round(s.br),
            blockWriteBytes: Math.round(s.bw),
            pids: s.pids,
          })
        }
        return out
      }, 30),
    dockerLogs: (id, tail) =>
      gated(() => {
        const c = find(id)
        if (!c) throw new Error(`Error response from daemon: No such container: ${id}`)
        const n = Math.max(0, Math.floor(tail))
        return n > 0 ? c.logs.slice(-n) : [...c.logs]
      }, rnd(120, 260)),
    dockerFollowLogs: async (id, on) => {
      const c = find(id)
      if (!c) return
      const key = c.d.id
      const f = followers.get(key) ?? { count: 0, timer: null }
      f.count = Math.max(0, f.count + (on ? 1 : -1))
      followers.set(key, f)
      if (on && f.count === 1) scheduleFollow(key)
      if (f.count === 0) {
        if (f.timer) clearTimeout(f.timer)
        followers.delete(key)
      }
    },
    dockerShell: async (id, shell) => {
      await wait(rnd(250, 450))
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      const c = find(id)
      if (!c) return { ok: false, error: `Error response from daemon: No such container: ${id}` }
      if (c.d.state === 'paused') return { ok: false, error: `Error response from daemon: Container ${c.d.id.slice(0, 12)} is paused, unpause the container before exec` }
      if (c.d.state !== 'running') return { ok: false, error: `Error response from daemon: container ${c.d.id.slice(0, 12)} is not running` }
      const sh = shell || 'sh'
      if (sh === 'bash' && /alpine|redis|mailpit|minio/.test(c.d.image))
        return { ok: false, error: 'OCI runtime exec failed: exec failed: unable to start container process: exec: "bash": executable file not found in $PATH: unknown' }
      return { ok: true, sessionId: openMockShell(shellFor(c, sh)) }
    },
    dockerImages: () =>
      gated(() =>
        images.map((i) => ({ ...i, repoTags: [...i.repoTags], containers: imageRefCount(i) })).sort((a, b) => b.createdAt - a.createdAt),
      ),
    dockerRemoveImage: async (id, force) => {
      await wait(rnd(300, 600))
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      const idx = images.findIndex((i) => i.id === id || i.id.replace('sha256:', '').startsWith(id.replace('sha256:', '')) || i.repoTags.includes(id))
      if (idx < 0) return { ok: false, error: `Error response from daemon: No such image: ${id}` }
      const img = images[idx]
      const users = all().filter((c) => img.repoTags.includes(c.d.image))
      const runningUser = users.find((c) => c.d.state === 'running' || c.d.state === 'paused' || c.d.state === 'restarting')
      if (users.length && !force)
        return {
          ok: false,
          error: `Error response from daemon: conflict: unable to remove repository reference "${img.repoTags[0]}" (must force) - container ${users[0].d.id.slice(0, 12)} is using its referenced image ${img.id.slice(7, 19)}`,
        }
      if (runningUser)
        return {
          ok: false,
          error: `Error response from daemon: conflict: unable to delete ${img.id.slice(7, 19)} (cannot be forced) - image is being used by running container ${runningUser.d.id.slice(0, 12)}`,
        }
      images.splice(idx, 1)
      emitChanged()
      return { ok: true }
    },
    dockerPull: async (image) => {
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      return pull(image)
    },
    dockerVolumes: () => gated(() => volumes.map((v) => ({ ...v, usedBy: volumeUsers(v.name) }))),
    dockerRemoveVolume: async (name) => {
      await wait(rnd(250, 500))
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      const idx = volumes.findIndex((v) => v.name === name)
      if (idx < 0) return { ok: false, error: `Error response from daemon: get ${name}: no such volume` }
      const users = all().filter((c) => c.d.mounts.some((m) => m.type === 'volume' && m.source === name))
      if (users.length) return { ok: false, error: `Error response from daemon: remove ${name}: volume is in use - [${users.map((c) => c.d.id).join(', ')}]` }
      volumes.splice(idx, 1)
      emitChanged()
      return { ok: true }
    },
    dockerNetworks: () =>
      gated(() =>
        networks.map((n) => ({
          ...n,
          containers: all()
            .filter((c) => c.d.networks.includes(n.name) && (c.d.state === 'running' || c.d.state === 'paused' || c.d.state === 'restarting'))
            .map((c) => c.d.name),
        })),
      ),
    dockerComposeProjects: () =>
      gated(() =>
        COMPOSE_PROJECTS.map(
          (p): ComposeProjectInfo => ({ name: p.name, status: composeStatus(p.name), configFiles: [...p.configFiles], projectId: p.projectId }),
        ),
      ),
    dockerComposeAction: async (name, action) => {
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      return compose(name, action)
    },
    dockerPrune: async (what) => {
      await wait(rnd(700, 1200))
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      let reclaimed = 0
      if (what === 'containers') {
        for (const c of all()) {
          if (c.d.state === 'exited' || c.d.state === 'created' || c.d.state === 'dead') {
            reclaimed += c.sizeBytes
            containers.delete(c.d.id)
          }
        }
      } else if (what === 'images') {
        for (let i = images.length - 1; i >= 0; i--) {
          if (images[i].dangling && imageRefCount(images[i]) === 0) {
            reclaimed += images[i].sizeBytes
            images.splice(i, 1)
          }
        }
      } else if (what === 'volumes') {
        // like the backend (`all=false`): only unused *anonymous* volumes — named ones are never pruned
        for (let i = volumes.length - 1; i >= 0; i--) {
          if (volumeUsers(volumes[i].name).length === 0 && /^[a-f0-9]{48,64}$/.test(volumes[i].name)) {
            reclaimed += volumes[i].sizeBytes ?? 0
            volumes.splice(i, 1)
          }
        }
      } else {
        reclaimed = buildCacheBytes
        buildCacheBytes = 0
      }
      emitChanged()
      return { ok: true, reclaimedBytes: Math.round(reclaimed) }
    },
    onDockerChanged: (cb) => {
      changed.add(cb)
      return () => changed.delete(cb)
    },
    onDockerContainerLog: (cb) => {
      logListeners.add(cb)
      return () => logListeners.delete(cb)
    },
    onDockerPullProgress: (cb) => {
      pullListeners.add(cb)
      return () => pullListeners.delete(cb)
    },
    dockerCreateContainer: (opts) => createDb(opts),
    onDockerLog: (cb) => {
      createLogListeners.add(cb)
      return () => createLogListeners.delete(cb)
    },
  }

  // minio keeps crash-looping while the engine runs
  setInterval(() => {
    if (engine !== 'running') return
    for (const c of all()) {
      if (c.kind !== 'minio' || c.d.state !== 'restarting') continue
      c.restartCount++
      c.d.finishedAt = Date.now()
      pushLog(c, logLine('minio', Date.now(), c.d.name))
    }
  }, 6000)

  return {
    api,
    running: () => engine === 'running',
    containerState: (name) => (engine === 'running' ? (byName(name)?.d.state ?? null) : null),
    startContainer: async (name) => {
      if (engine !== 'running') return { ok: false, error: daemonError().message }
      const c = byName(name)
      if (!c) return { ok: false, error: `Error response from daemon: No such container: ${name}` }
      if (c.d.state === 'paused') return act(c, 'unpause')
      return act(c, 'start')
    },
  }
}
