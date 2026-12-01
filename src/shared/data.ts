/**
 * Data workspace — Explorer (databases) + Containers (Docker) contract.
 * Mirrored in Rust by crates/data (explorer) and crates/docker (containers).
 * camelCase JSON; sizes in bytes; times in ms since the Unix epoch.
 */

import type { DockerStatus, LogLine } from './types'

// ============================================================ explorer

export type DbEngine = 'postgres' | 'mysql' | 'mariadb' | 'sqlite' | 'mongodb' | 'redis'
/** where a source was discovered */
export type SourceOrigin = 'docker' | 'service' | 'connection' | 'file' | 'remote'
export type SourceStatus = 'running' | 'stopped' | 'unknown'

export interface DataSource {
  /**
   * stable id: `docker:<containerName>`, `service:<serviceName>`, `conn:<connectionId>`, `file:<sha1(path)>`;
   * on a remote host: `remote:<hostId>:docker:<containerName>` / `remote:<hostId>:service:<unit>`
   */
  id: string
  engine: DbEngine
  origin: SourceOrigin
  name: string
  host: string | null
  port: number | null
  user: string | null
  /** a password is known (container env, saved connection, or remembered credentials) */
  hasPassword: boolean
  /** default database to open */
  database: string | null
  /** SQLite file path */
  filePath: string | null
  status: SourceStatus
  version: string | null
  containerId: string | null
  containerName: string | null
  image: string | null
  serviceName: string | null
  connectionId: string | null
  /** DevFlow projects that use this source (connections, compose files, sqlite inside the project) */
  projectIds: string[]
  /** a stopped container / service can be started from the UI */
  canStart: boolean
  /** user marked it read-only — every write is refused by the backend */
  readOnly: boolean
  /** remote host (src/shared/remote.ts) this source lives on, reached through an SSH tunnel; null/absent = this computer */
  hostId?: string | null
}

export interface SourceCredentials {
  user?: string | null
  password?: string | null
  database?: string | null
  /** keep them (DPAPI-encrypted) for next time */
  remember?: boolean
}

export interface ConnectResult {
  ok: boolean
  error?: string
  /** authentication failed / no password known — ask the user */
  needsCredentials?: boolean
  serverVersion?: string
  latencyMs?: number
}

export interface DbInfo {
  name: string
  sizeBytes: number | null
  tableCount: number | null
  owner: string | null
  encoding: string | null
  /** postgres/template*, mysql/information_schema/performance_schema/sys, mongo admin/local/config */
  isSystem: boolean
}

export type ObjectKind = 'table' | 'view' | 'materialized-view' | 'collection' | 'keyspace'

export interface DbObject {
  /** null for engines without schemas (MySQL uses the database, SQLite 'main', Mongo null) */
  schema: string | null
  name: string
  kind: ObjectKind
  rowsEstimate: number | null
  sizeBytes: number | null
  comment: string | null
}

export interface SchemaNode {
  /** '' when the engine has no schema level */
  name: string
  objects: DbObject[]
}

export interface ColumnInfo {
  name: string
  dataType: string
  nullable: boolean
  defaultValue: string | null
  isPrimaryKey: boolean
  isUnique: boolean
  isAutoIncrement: boolean
  comment: string | null
  ordinal: number
}

export interface IndexInfo {
  name: string
  columns: string[]
  unique: boolean
  primary: boolean
  method: string | null
}

export interface ForeignKeyInfo {
  name: string
  columns: string[]
  refSchema: string | null
  refTable: string
  refColumns: string[]
  onDelete: string | null
  onUpdate: string | null
}

export interface TableStructure {
  object: DbObject
  columns: ColumnInfo[]
  indexes: IndexInfo[]
  foreignKeys: ForeignKeyInfo[]
  primaryKey: string[]
  /** CREATE statement when the engine can produce it */
  ddl: string | null
}

/**
 * One cell. Scalars come as JSON scalars; values JSON cannot carry losslessly
 * are tagged: bigints beyond 2^53 and decimals as `{ $type:'number', value }`,
 * binary as hex preview, dates/timestamps as ISO text, JSON documents as text.
 */
export type CellValue =
  | string
  | number
  | boolean
  | null
  | { $type: 'number' | 'json' | 'binary' | 'date' | 'objectId' | 'unsupported'; value: string }

export interface ResultColumn {
  name: string
  dataType: string | null
}

export type FilterOp = 'eq' | 'neq' | 'lt' | 'lte' | 'gt' | 'gte' | 'like' | 'ilike' | 'isNull' | 'notNull' | 'in'

export interface RowFilter {
  column: string
  op: FilterOp
  /** for `in`: comma-separated */
  value?: string | null
}

export interface RowsRequest {
  offset: number
  limit: number
  orderBy?: string | null
  orderDir?: 'asc' | 'desc'
  filters?: RowFilter[]
  /** quick search across text columns */
  search?: string | null
}

export interface RowsResult {
  columns: ResultColumn[]
  rows: CellValue[][]
  /** exact count when cheap, else null (UI shows "≈ rowsEstimate") */
  total: number | null
  tookMs: number
  primaryKey: string[]
  /** rows can be edited (table with a primary key, source not read-only) */
  editable: boolean
  reasonNotEditable: string | null
}

export interface QueryOptions {
  /** cap rows returned per result set (default 1000) */
  maxRows?: number
  /** the user confirmed a destructive statement flagged earlier */
  confirmDestructive?: boolean
}

export interface QueryResultSet {
  statement: string
  columns: ResultColumn[]
  rows: CellValue[][]
  rowsAffected: number | null
  tookMs: number
  /** more rows existed than maxRows */
  truncated: boolean
  notice: string | null
}

export interface QueryResult {
  ok: boolean
  sets: QueryResultSet[]
  error?: { message: string; position: number | null; code: string | null }
  /** a DROP / TRUNCATE / DELETE-or-UPDATE-without-WHERE was detected and NOT run — confirm and resend with confirmDestructive */
  needsConfirmation?: { reason: string; statements: string[] }
}

export interface RowEdit {
  kind: 'update' | 'insert' | 'delete'
  /** primary-key values identifying the row (update/delete) */
  key?: Record<string, CellValue>
  /** column → new value (update/insert) */
  values?: Record<string, CellValue>
}

export interface EditResult {
  ok: boolean
  affected: number
  error?: string
  /** the statements that were executed (shown in the UI history) */
  sql?: string[]
}

export interface DbUser {
  name: string
  host: string | null
  superuser: boolean
  canLogin: boolean
  roles: string[]
  /** human-readable grants, e.g. "ALL on app_db", "SELECT on public.*" */
  privileges: string[]
}

export interface NewDbUser {
  name: string
  password: string
  /** database to grant on; null = no grant */
  database: string | null
  access: 'all' | 'readwrite' | 'readonly'
}

export interface ServerInfo {
  engine: DbEngine
  version: string
  uptimeSecs: number | null
  connections: number | null
  maxConnections: number | null
  dataSizeBytes: number | null
  /** notable settings / stats as label → value */
  details: { label: string; value: string }[]
}

export type ExportFormat = 'csv' | 'json' | 'sql'

export interface ActionResult {
  ok: boolean
  error?: string
}

// ---- Redis
export type RedisType = 'string' | 'hash' | 'list' | 'set' | 'zset' | 'stream' | 'other'

export interface RedisKey {
  key: string
  type: RedisType
  /** seconds; null = no expiry */
  ttl: number | null
}

export interface RedisScan {
  keys: RedisKey[]
  cursor: string
  done: boolean
}

export interface RedisValue {
  key: string
  type: RedisType
  ttl: number | null
  /** string → string; hash → Record; list/set → string[]; zset → {member,score}[]; stream → {id, fields}[] */
  value: unknown
  /** value was cut to the first N items/bytes */
  truncated: boolean
}

// ---- MongoDB
export interface MongoFindRequest {
  /** Extended JSON filter, e.g. {"status":"active"} */
  filter: string
  sort?: string | null
  projection?: string | null
  skip: number
  limit: number
}

export interface MongoFindResult {
  /** relaxed Extended JSON, pretty-printed */
  docs: string[]
  total: number | null
  tookMs: number
}

// ============================================================ containers (Docker)

export interface PortBinding {
  hostIp: string | null
  hostPort: number | null
  containerPort: number
  protocol: string
}

export type ContainerState = 'running' | 'exited' | 'paused' | 'restarting' | 'created' | 'dead' | 'removing'

export interface ContainerSummary {
  id: string
  name: string
  image: string
  state: ContainerState
  /** docker's human status, e.g. "Up 3 hours (healthy)" */
  status: string
  createdAt: number
  ports: PortBinding[]
  composeProject: string | null
  composeService: string | null
  /** recognised database image → can be opened in the Explorer */
  engine: DbEngine | null
  /** Explorer source id when engine != null */
  sourceId: string | null
  networks: string[]
  health: 'healthy' | 'unhealthy' | 'starting' | null
}

export interface EnvVar {
  key: string
  value: string
  /** looks like a secret (PASSWORD, TOKEN, SECRET, KEY) — UI masks it */
  secret: boolean
}

export interface MountInfo {
  type: string
  source: string
  destination: string
  mode: string
  rw: boolean
}

export interface ContainerDetail extends ContainerSummary {
  command: string
  entrypoint: string
  workingDir: string
  env: EnvVar[]
  mounts: MountInfo[]
  labels: Record<string, string>
  restartPolicy: string
  ipAddresses: Record<string, string>
  startedAt: number | null
  finishedAt: number | null
  exitCode: number | null
  platform: string | null
}

export interface ContainerStats {
  id: string
  cpuPercent: number
  memBytes: number
  memLimitBytes: number
  netRxBytes: number
  netTxBytes: number
  blockReadBytes: number
  blockWriteBytes: number
  pids: number
}

export type ContainerAction = 'start' | 'stop' | 'restart' | 'pause' | 'unpause' | 'kill' | 'remove'

export interface ImageInfo {
  id: string
  repoTags: string[]
  sizeBytes: number
  createdAt: number
  /** containers using it */
  containers: number
  dangling: boolean
}

export interface VolumeInfo {
  name: string
  driver: string
  mountpoint: string
  createdAt: number | null
  /** container names using it */
  usedBy: string[]
  sizeBytes: number | null
}

export interface NetworkInfo {
  id: string
  name: string
  driver: string
  scope: string
  subnet: string | null
  gateway: string | null
  containers: string[]
}

export interface ComposeProjectInfo {
  name: string
  /** e.g. "running(3)" */
  status: string
  configFiles: string[]
  /** DevFlow project whose folder contains the compose file */
  projectId: string | null
}

export interface DockerDiskUsage {
  imagesBytes: number
  containersBytes: number
  volumesBytes: number
  buildCacheBytes: number
  reclaimableBytes: number
}

export interface DockerOverview {
  status: DockerStatus
  containers: number
  running: number
  images: number
  volumes: number
  networks: number
  disk: DockerDiskUsage | null
}

export interface PullProgress {
  image: string
  /** 0–100 when known */
  percent: number | null
  status: string
  done: boolean
  error: string | null
}

/** shell session result (a PTY in the existing terminal system — render with the Terminal component) */
export interface ShellResult {
  ok: boolean
  sessionId?: string
  error?: string
}

// ============================================================ window.api additions

export interface DataApi {
  // explorer — sources & sessions
  dataSources(): Promise<DataSource[]>
  /** rescan Docker / services / connections / SQLite files */
  dataRescan(): Promise<DataSource[]>
  dataAddSqlite(): Promise<DataSource | null>
  dataConnect(sourceId: string, creds?: SourceCredentials): Promise<ConnectResult>
  dataDisconnect(sourceId: string): Promise<void>
  dataForgetCredentials(sourceId: string): Promise<ActionResult>
  dataSetReadOnly(sourceId: string, readOnly: boolean): Promise<ActionResult>
  dataStartSource(sourceId: string): Promise<ActionResult>
  dataServerInfo(sourceId: string): Promise<ServerInfo>
  // structure
  dataDatabases(sourceId: string): Promise<DbInfo[]>
  dataSchema(sourceId: string, database: string): Promise<SchemaNode[]>
  dataStructure(sourceId: string, database: string, schema: string | null, object: string): Promise<TableStructure>
  // data
  dataRows(sourceId: string, database: string, schema: string | null, object: string, req: RowsRequest): Promise<RowsResult>
  dataEdit(sourceId: string, database: string, schema: string | null, object: string, edits: RowEdit[]): Promise<EditResult>
  dataQuery(sourceId: string, database: string, sql: string, opts?: QueryOptions): Promise<QueryResult>
  dataCancel(sourceId: string): Promise<ActionResult>
  dataExport(sourceId: string, database: string, schema: string | null, object: string, format: ExportFormat): Promise<ActionResult & { path?: string; rows?: number }>
  // admin
  dataCreateDatabase(sourceId: string, name: string): Promise<ActionResult>
  dataDropDatabase(sourceId: string, name: string): Promise<ActionResult>
  dataUsers(sourceId: string): Promise<DbUser[]>
  dataCreateUser(sourceId: string, user: NewDbUser): Promise<ActionResult>
  /** psql / mysql / mongosh / redis-cli inside the container, or a local client */
  dataOpenShell(sourceId: string, database?: string | null): Promise<ShellResult>
  // redis
  dataRedisScan(sourceId: string, db: number, pattern: string, cursor: string, count: number): Promise<RedisScan>
  dataRedisGet(sourceId: string, db: number, key: string): Promise<RedisValue>
  dataRedisDelete(sourceId: string, db: number, keys: string[]): Promise<ActionResult & { deleted?: number }>
  // mongo
  dataMongoFind(sourceId: string, database: string, collection: string, req: MongoFindRequest): Promise<MongoFindResult>

  // containers
  dockerOverview(): Promise<DockerOverview>
  dockerContainersAll(): Promise<ContainerSummary[]>
  dockerContainer(id: string): Promise<ContainerDetail>
  dockerAction(id: string, action: ContainerAction): Promise<ActionResult>
  dockerStats(): Promise<ContainerStats[]>
  dockerLogs(id: string, tail: number): Promise<LogLine[]>
  /** live log stream → onDockerContainerLog; ref-counted per container */
  dockerFollowLogs(id: string, on: boolean): Promise<void>
  /** interactive shell (sh/bash) inside a running container */
  dockerShell(id: string, shell?: string | null): Promise<ShellResult>
  dockerImages(): Promise<ImageInfo[]>
  dockerRemoveImage(id: string, force: boolean): Promise<ActionResult>
  dockerPull(image: string): Promise<ActionResult>
  dockerVolumes(): Promise<VolumeInfo[]>
  dockerRemoveVolume(name: string): Promise<ActionResult>
  dockerNetworks(): Promise<NetworkInfo[]>
  dockerComposeProjects(): Promise<ComposeProjectInfo[]>
  dockerComposeAction(name: string, action: 'up' | 'down' | 'restart' | 'stop'): Promise<ActionResult>
  dockerPrune(what: 'containers' | 'images' | 'volumes' | 'build-cache'): Promise<ActionResult & { reclaimedBytes?: number }>
  /** containers/images/volumes changed (from `docker events`) — refetch */
  onDockerChanged(cb: () => void): () => void
  onDockerContainerLog(cb: (containerId: string, line: LogLine) => void): () => void
  onDockerPullProgress(cb: (p: PullProgress) => void): () => void
}
