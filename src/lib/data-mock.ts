/**
 * Browser-preview mock for the Data workspace Explorer (src/shared/data.ts →
 * DataApi). A small, stateful set of database servers so every Explorer screen
 * works outside the desktop app:
 *
 *  - Postgres (`postgres-main`, Docker) — app_db / ecom_prod with schemas,
 *    views, a materialized view, FKs, indexes and a few thousand rows
 *  - the same server reached through the saved connection `conn:conn-1`
 *    (marked read-only), and a stopped `pg-legacy` container
 *  - MySQL (`mysql-dev`, Docker), MySQL80 Windows service that needs
 *    credentials (any non-empty password works), a stopped MySQL57 service
 *  - MariaDB (`shop-db-1`, compose), SQLite (prisma dev.db), MongoDB, Redis
 *
 * SQL: SELECT (columns / WHERE / ORDER BY / LIMIT / count(*)), UPDATE/DELETE
 * with WHERE, INSERT, DDL acknowledgements, EXPLAIN, `select pg_sleep(n)` for
 * cancel testing, errors with positions, and DROP / TRUNCATE / un-WHERE'd
 * writes answered with needsConfirmation.
 */
import type {
  CellValue,
  ColumnInfo,
  ConnectResult,
  DataApi,
  DataSource,
  DbEngine,
  DbInfo,
  DbObject,
  DbUser,
  ForeignKeyInfo,
  IndexInfo,
  MongoFindRequest,
  ObjectKind,
  QueryResult,
  QueryResultSet,
  RedisKey,
  RedisType,
  RowFilter,
  RowsRequest,
  SchemaNode,
  ServerInfo,
  TableStructure,
} from '../shared/data'
import type { DbConnection } from '../shared/types'
import { createDockerMock, type DockerApi } from './docker-mock'
import { createRemoteMock, type RemoteMock } from './remote-mock'
import { asciiTable, openMockShell, wrapTerminal, type TermApiSlice } from './mock-shell'

// ================================================================ utilities

const NOW = Date.now()
const DAY = 86_400_000
const MB = 1024 * 1024

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
const jitter = (a: number, b: number) => a + Math.random() * (b - a)

function mulberry32(seed: number) {
  let a = seed >>> 0
  return () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}
type Rnd = () => number
const pick = <T,>(r: Rnd, arr: readonly T[]): T => arr[Math.floor(r() * arr.length)]
const int = (r: Rnd, a: number, b: number) => a + Math.floor(r() * (b - a + 1))
const hex = (r: Rnd, n: number) => Array.from({ length: n }, () => Math.floor(r() * 16).toString(16)).join('')
const uuid = (r: Rnd) => `${hex(r, 8)}-${hex(r, 4)}-4${hex(r, 3)}-${pick(r, ['8', '9', 'a', 'b'])}${hex(r, 3)}-${hex(r, 12)}`

const dec = (v: number, d = 2): CellValue => ({ $type: 'number', value: v.toFixed(d) })
const ts = (t: number): CellValue => ({ $type: 'date', value: new Date(t).toISOString() })
const day = (t: number): CellValue => ({ $type: 'date', value: new Date(t).toISOString().slice(0, 10) })
const json = (o: unknown): CellValue => ({ $type: 'json', value: JSON.stringify(o) })
const bin = (r: Rnd, bytes: number): CellValue => ({ $type: 'binary', value: `0x${hex(r, Math.min(bytes, 24) * 2).toUpperCase()}${bytes > 24 ? '…' : ''}` })

const FIRST = ['Ava', 'Liam', 'Noah', 'Emma', 'Olivia', 'Sara', 'Darius', 'Mina', 'Leo', 'Zoe', 'Arman', 'Nora', 'Kian', 'Yara', 'Omid', 'Lena', 'Hugo', 'Ines', 'Theo', 'Maya', 'Elias', 'Aria', 'Felix', 'Iris']
const LAST = ['Rahimi', 'Smith', 'Garcia', 'Müller', 'Rossi', 'Kim', 'Nguyen', 'Haddad', 'Novak', 'Silva', 'Kowalski', 'Tanaka', 'Moradi', 'Dubois', 'Larsen', 'Costa', 'Ahmadi', 'Fischer', 'Okafor', 'Ivanova']
const CITIES = ['Berlin', 'Tehran', 'Lisbon', 'Toronto', 'Austin', 'Tokyo', 'Oslo', 'Milan', 'Dubai', 'Seoul', 'Madrid', 'Vienna']
const ADJ = ['Classic', 'Pro', 'Ultra', 'Mini', 'Smart', 'Eco', 'Urban', 'Nordic', 'Studio', 'Fusion', 'Prime', 'Lite']
const NOUN = ['Backpack', 'Desk Lamp', 'Keyboard', 'Headphones', 'Water Bottle', 'Notebook', 'Sneakers', 'Monitor Arm', 'Mug', 'Jacket', 'Chair', 'Speaker', 'Mouse', 'Charger']
const CATS = ['Electronics', 'Home', 'Office', 'Outdoor', 'Apparel', 'Audio', 'Accessories', 'Kitchen', 'Fitness', 'Books', 'Toys', 'Beauty']
const EVENT_TYPES = ['page_view', 'sign_in', 'sign_out', 'add_to_cart', 'checkout_started', 'purchase', 'search', 'password_reset', 'api_call']
const LOREM = 'Lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore magna aliqua'.split(' ')

const sentence = (r: Rnd, n: number) => {
  const w = Array.from({ length: n }, () => pick(r, LOREM)).join(' ')
  return w.charAt(0).toUpperCase() + w.slice(1)
}
const email = (r: Rnd, first: string, last: string, i: number) =>
  `${first}.${last}${i}`.toLowerCase().normalize('NFD').replace(/[^a-z0-9.]/g, '') + `@${pick(r, ['example.com', 'mail.dev', 'acme.io', 'devtune.app'])}`

// ================================================================ model

interface MCol {
  name: string
  type: string
  nullable?: boolean
  def?: string | null
  pk?: boolean
  unique?: boolean
  auto?: boolean
  comment?: string
}

interface MTable {
  schema: string | null
  name: string
  kind: ObjectKind
  columns: MCol[]
  indexes: IndexInfo[]
  fks: ForeignKeyInfo[]
  count: number
  gen: (i: number, r: Rnd) => Record<string, CellValue>
  rows?: CellValue[][]
  comment?: string
  viewSql?: string
  /** row-count estimate differs from the exact count (UI shows ≈) */
  slowCount?: boolean
  seed: number
}

interface MDb {
  name: string
  owner: string | null
  encoding: string | null
  isSystem: boolean
  tables: MTable[]
  extraSize?: number
}

interface MServer {
  engine: DbEngine
  version: string
  startedAt: number
  maxConnections: number
  databases: MDb[]
  users: DbUser[]
}

const col = (name: string, type: string, o: Partial<Omit<MCol, 'name' | 'type'>> = {}): MCol => ({ name, type, ...o })

let seedSeq = 1
function table(
  schema: string | null,
  name: string,
  columns: MCol[],
  count: number,
  gen: MTable['gen'],
  extra: Partial<Pick<MTable, 'indexes' | 'fks' | 'kind' | 'comment' | 'viewSql' | 'slowCount'>> = {},
): MTable {
  const pkCols = columns.filter((c) => c.pk).map((c) => c.name)
  const indexes: IndexInfo[] = [
    ...(pkCols.length ? [{ name: `${name}_pkey`, columns: pkCols, unique: true, primary: true, method: 'btree' }] : []),
    ...columns.filter((c) => c.unique).map((c) => ({ name: `${name}_${c.name}_key`, columns: [c.name], unique: true, primary: false, method: 'btree' })),
    ...(extra.indexes ?? []),
  ]
  return { schema, name, kind: extra.kind ?? 'table', columns, indexes, fks: extra.fks ?? [], count, gen, comment: extra.comment, viewSql: extra.viewSql, slowCount: extra.slowCount, seed: seedSeq++ * 7919 }
}

const idx = (name: string, columns: string[], method: string | null = 'btree', unique = false): IndexInfo => ({ name, columns, unique, primary: false, method })
const fk = (name: string, columns: string[], refTable: string, refColumns: string[], refSchema: string | null = null, onDelete: string | null = 'NO ACTION'): ForeignKeyInfo => ({
  name,
  columns,
  refSchema,
  refTable,
  refColumns,
  onDelete,
  onUpdate: 'NO ACTION',
})

function rowsOf(t: MTable): CellValue[][] {
  if (!t.rows) {
    const r = mulberry32(t.seed)
    t.rows = Array.from({ length: t.count }, (_, i) => {
      const rec = t.gen(i, r)
      return t.columns.map((c) => (c.name in rec ? rec[c.name] : null))
    })
  }
  return t.rows
}

// ---------------------------------------------------------------- postgres: app_db

const USERS = 2400
const PRODUCTS = 180
const ORDERS = 3500

function pgAppDb(name = 'app_db'): MDb {
  const users = table(
    'public',
    'users',
    [
      col('id', 'bigint', { pk: true, auto: true, def: 'nextval(\'users_id_seq\'::regclass)' }),
      col('email', 'character varying(255)', { unique: true }),
      col('full_name', 'text'),
      col('role', 'text', { def: "'member'::text" }),
      col('is_active', 'boolean', { def: 'true' }),
      col('credits', 'numeric(10,2)', { def: '0' }),
      col('city', 'text', { nullable: true }),
      col('profile', 'jsonb', { nullable: true, comment: 'UI preferences + onboarding answers' }),
      col('avatar', 'bytea', { nullable: true }),
      col('created_at', 'timestamp with time zone', { def: 'now()' }),
      col('last_login_at', 'timestamp with time zone', { nullable: true }),
    ],
    USERS,
    (i, r) => {
      const first = pick(r, FIRST)
      const last = pick(r, LAST)
      const created = NOW - int(r, 5, 900) * DAY - int(r, 0, DAY)
      return {
        id: i + 1,
        email: email(r, first, last, i + 1),
        full_name: `${first} ${last}`,
        role: r() < 0.04 ? 'admin' : r() < 0.2 ? 'staff' : 'member',
        is_active: r() > 0.12,
        credits: dec(r() < 0.3 ? 0 : r() * 500),
        city: r() < 0.15 ? null : pick(r, CITIES),
        profile: r() < 0.25 ? null : json({ theme: pick(r, ['dark', 'light', 'system']), locale: pick(r, ['en-US', 'fa-IR', 'de-DE', 'pt-PT']), newsletter: r() > 0.5, onboarding: { step: int(r, 1, 5), done: r() > 0.4 } }),
        avatar: r() < 0.7 ? null : bin(r, 2048),
        created_at: ts(created),
        last_login_at: r() < 0.1 ? null : ts(created + int(r, 0, NOW - created)),
      }
    },
    { indexes: [idx('users_created_at_idx', ['created_at']), idx('users_profile_gin', ['profile'], 'gin')], comment: 'Registered accounts' },
  )

  const categories = table(
    'public',
    'categories',
    [col('id', 'integer', { pk: true, auto: true }), col('name', 'text'), col('slug', 'text', { unique: true }), col('parent_id', 'integer', { nullable: true })],
    CATS.length,
    (i) => ({ id: i + 1, name: CATS[i], slug: CATS[i].toLowerCase(), parent_id: i > 8 ? 1 : null }),
    { fks: [fk('categories_parent_id_fkey', ['parent_id'], 'categories', ['id'], 'public', 'SET NULL')] },
  )

  const products = table(
    'public',
    'products',
    [
      col('id', 'integer', { pk: true, auto: true }),
      col('sku', 'character varying(32)', { unique: true }),
      col('name', 'text'),
      col('category_id', 'integer'),
      col('price', 'numeric(10,2)'),
      col('stock', 'integer', { def: '0' }),
      col('tags', 'text[]', { nullable: true }),
      col('is_published', 'boolean', { def: 'false' }),
      col('created_at', 'timestamp with time zone', { def: 'now()' }),
    ],
    PRODUCTS,
    (i, r) => ({
      id: i + 1,
      sku: `SKU-${String(10000 + i * 7).padStart(6, '0')}`,
      name: `${pick(r, ADJ)} ${pick(r, NOUN)}`,
      category_id: int(r, 1, CATS.length),
      price: dec(4 + r() * 380),
      stock: r() < 0.08 ? 0 : int(r, 1, 900),
      tags: r() < 0.3 ? null : `{${Array.from({ length: int(r, 1, 3) }, () => pick(r, ['new', 'sale', 'eco', 'bestseller', 'limited'])).join(',')}}`,
      is_published: r() > 0.15,
      created_at: ts(NOW - int(r, 1, 700) * DAY),
    }),
    { fks: [fk('products_category_id_fkey', ['category_id'], 'categories', ['id'], 'public')], indexes: [idx('products_category_id_idx', ['category_id'])] },
  )

  const orders = table(
    'public',
    'orders',
    [
      col('id', 'bigint', { pk: true, auto: true }),
      col('user_id', 'bigint'),
      col('status', 'text', { def: "'pending'::text" }),
      col('total', 'numeric(12,2)'),
      col('currency', 'character(3)', { def: "'EUR'::bpchar" }),
      col('items', 'integer'),
      col('created_at', 'timestamp with time zone', { def: 'now()' }),
      col('shipped_at', 'timestamp with time zone', { nullable: true }),
      col('notes', 'text', { nullable: true }),
      col('metadata', 'jsonb', { nullable: true }),
    ],
    ORDERS,
    (i, r) => {
      const status = pick(r, ['pending', 'paid', 'paid', 'shipped', 'shipped', 'shipped', 'cancelled', 'refunded'])
      const created = NOW - int(r, 0, 400) * DAY - int(r, 0, DAY)
      return {
        id: 100000 + i,
        user_id: int(r, 1, USERS),
        status,
        total: dec(8 + r() * 640),
        currency: pick(r, ['EUR', 'EUR', 'USD', 'GBP']),
        items: int(r, 1, 7),
        created_at: ts(created),
        shipped_at: status === 'shipped' ? ts(created + int(r, 1, 5) * DAY) : null,
        notes: r() < 0.85 ? null : sentence(r, int(r, 4, 14)),
        metadata: r() < 0.5 ? null : json({ channel: pick(r, ['web', 'ios', 'android']), coupon: r() < 0.2 ? 'WELCOME10' : null, utm: { source: pick(r, ['google', 'newsletter', 'direct']) } }),
      }
    },
    {
      fks: [fk('orders_user_id_fkey', ['user_id'], 'users', ['id'], 'public', 'CASCADE')],
      indexes: [idx('orders_user_id_idx', ['user_id']), idx('orders_status_created_idx', ['status', 'created_at'])],
    },
  )

  const orderItems = table(
    'public',
    'order_items',
    [col('id', 'bigint', { pk: true, auto: true }), col('order_id', 'bigint'), col('product_id', 'integer'), col('quantity', 'integer'), col('unit_price', 'numeric(10,2)')],
    6200,
    (i, r) => ({ id: i + 1, order_id: 100000 + int(r, 0, ORDERS - 1), product_id: int(r, 1, PRODUCTS), quantity: int(r, 1, 4), unit_price: dec(4 + r() * 380) }),
    {
      fks: [
        fk('order_items_order_id_fkey', ['order_id'], 'orders', ['id'], 'public', 'CASCADE'),
        fk('order_items_product_id_fkey', ['product_id'], 'products', ['id'], 'public', 'RESTRICT'),
      ],
      indexes: [idx('order_items_order_id_idx', ['order_id'])],
    },
  )

  const events = table(
    'public',
    'events',
    [
      col('id', 'bigint', { pk: true, auto: true }),
      col('user_id', 'bigint', { nullable: true }),
      col('type', 'text'),
      col('payload', 'jsonb', { nullable: true }),
      col('ip', 'inet', { nullable: true }),
      col('user_agent', 'text', { nullable: true }),
      col('created_at', 'timestamp with time zone', { def: 'now()' }),
    ],
    5000,
    (i, r) => {
      const type = pick(r, EVENT_TYPES)
      return {
        id: 5_000_000 + i,
        user_id: r() < 0.2 ? null : int(r, 1, USERS),
        type,
        payload: type === 'page_view' ? json({ path: pick(r, ['/', '/pricing', '/docs', '/checkout', '/account']), ms: int(r, 40, 2200) }) : type === 'search' ? json({ q: pick(r, NOUN).toLowerCase() }) : null,
        ip: r() < 0.1 ? null : `${int(r, 10, 220)}.${int(r, 0, 255)}.${int(r, 0, 255)}.${int(r, 1, 254)}`,
        user_agent: r() < 0.3 ? null : pick(r, ['Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0', 'Mozilla/5.0 (Macintosh) Safari/18.1', 'okhttp/4.12.0', 'curl/8.9.1']),
        created_at: ts(NOW - i * 41_000 - int(r, 0, 40_000)),
      }
    },
    { indexes: [idx('events_created_at_brin', ['created_at'], 'brin'), idx('events_type_idx', ['type'])], slowCount: true, comment: 'Append-only analytics events' },
  )

  const activeUsers = table(
    'public',
    'active_users',
    [col('id', 'bigint'), col('email', 'character varying(255)'), col('full_name', 'text'), col('last_login_at', 'timestamp with time zone', { nullable: true })],
    0,
    () => ({}),
    { kind: 'view', viewSql: 'SELECT id, email, full_name, last_login_at\n  FROM users\n WHERE is_active AND last_login_at > now() - interval \'30 days\';' },
  )

  const dailyRevenue = table(
    'public',
    'daily_revenue',
    [col('day', 'date'), col('orders', 'bigint'), col('revenue', 'numeric')],
    90,
    (i, r) => ({ day: day(NOW - i * DAY), orders: int(r, 4, 60), revenue: dec(400 + r() * 9000) }),
    { kind: 'materialized-view', viewSql: "SELECT date_trunc('day', created_at)::date AS day, count(*) AS orders, sum(total) AS revenue\n  FROM orders\n WHERE status IN ('paid', 'shipped')\n GROUP BY 1;" },
  )

  const tokens = table(
    'auth',
    'refresh_tokens',
    [col('id', 'uuid', { pk: true, def: 'gen_random_uuid()' }), col('user_id', 'bigint'), col('token_hash', 'text'), col('expires_at', 'timestamp with time zone'), col('revoked', 'boolean', { def: 'false' })],
    320,
    (_i, r) => ({ id: uuid(r), user_id: int(r, 1, USERS), token_hash: `sha256:${hex(r, 40)}`, expires_at: ts(NOW + int(r, -10, 30) * DAY), revoked: r() < 0.1 }),
    { fks: [fk('refresh_tokens_user_id_fkey', ['user_id'], 'users', ['id'], 'public', 'CASCADE')] },
  )

  const audit = table(
    'auth',
    'audit_log',
    [col('at', 'timestamp with time zone'), col('actor', 'text'), col('action', 'text'), col('detail', 'jsonb', { nullable: true })],
    1500,
    (i, r) => ({ at: ts(NOW - i * 600_000), actor: pick(r, ['system', 'admin@devtune.app', 'cron', 'api']), action: pick(r, ['login', 'role.change', 'token.revoke', 'export', 'settings.update']), detail: r() < 0.5 ? null : json({ ip: `10.0.0.${int(r, 2, 250)}` }) }),
    { comment: 'No primary key on purpose (append-only)' },
  )

  // view rows are derived from users
  activeUsers.gen = () => ({})
  Object.defineProperty(activeUsers, 'rows', {
    get() {
      return rowsOf(users)
        .filter((row) => row[4] === true && row[10] != null)
        .slice(0, 900)
        .map((row) => [row[0], row[1], row[2], row[10]])
    },
    set() {},
    configurable: true,
  })
  activeUsers.count = 900

  return { name, owner: name === 'app_db' ? 'app' : 'acme', encoding: 'UTF8', isSystem: false, tables: [users, categories, products, orders, orderItems, events, activeUsers, dailyRevenue, tokens, audit], extraSize: 38 * MB }
}

function pgEcomDb(): MDb {
  const customers = table(
    'public',
    'customers',
    [col('id', 'integer', { pk: true, auto: true }), col('name', 'text'), col('email', 'text', { unique: true }), col('country', 'character(2)'), col('created_at', 'timestamp without time zone')],
    1200,
    (i, r) => {
      const f = pick(r, FIRST)
      const l = pick(r, LAST)
      return { id: i + 1, name: `${f} ${l}`, email: email(r, f, l, i), country: pick(r, ['DE', 'US', 'IR', 'PT', 'GB', 'FR', 'JP']), created_at: ts(NOW - int(r, 1, 1500) * DAY) }
    },
  )
  const invoices = table(
    'public',
    'invoices',
    [col('id', 'integer', { pk: true, auto: true }), col('customer_id', 'integer'), col('number', 'text', { unique: true }), col('amount', 'numeric(12,2)'), col('paid', 'boolean'), col('due_date', 'date')],
    2600,
    (i, r) => ({ id: i + 1, customer_id: int(r, 1, 1200), number: `INV-${2024 + (i % 3)}-${String(i + 1).padStart(5, '0')}`, amount: dec(20 + r() * 4000), paid: r() > 0.18, due_date: day(NOW + int(r, -200, 40) * DAY) }),
    { fks: [fk('invoices_customer_id_fkey', ['customer_id'], 'customers', ['id'], 'public')] },
  )
  return { name: 'ecom_prod', owner: 'postgres', encoding: 'UTF8', isSystem: false, tables: [customers, invoices], extraSize: 12 * MB }
}

const emptyDb = (name: string, owner: string | null, isSystem = false, extra = 7.6 * MB): MDb => ({ name, owner, encoding: 'UTF8', isSystem, tables: [], extraSize: extra })

const PG_USERS: DbUser[] = [
  { name: 'postgres', host: null, superuser: true, canLogin: true, roles: [], privileges: ['SUPERUSER', 'CREATEDB', 'CREATEROLE', 'REPLICATION'] },
  { name: 'app', host: null, superuser: false, canLogin: true, roles: ['app_rw'], privileges: ['ALL on app_db', 'USAGE on schema auth'] },
  { name: 'readonly', host: null, superuser: false, canLogin: true, roles: ['pg_read_all_data'], privileges: ['SELECT on app_db.public.*', 'SELECT on ecom_prod.public.*'] },
  { name: 'app_rw', host: null, superuser: false, canLogin: false, roles: [], privileges: ['SELECT, INSERT, UPDATE, DELETE on app_db.public.*'] },
  { name: 'replicator', host: null, superuser: false, canLogin: true, roles: [], privileges: ['REPLICATION'] },
]

// ---------------------------------------------------------------- mysql / mariadb

function myShopDb(name = 'shop'): MDb {
  const customers = table(
    'shop',
    'customers',
    [col('id', 'int', { pk: true, auto: true }), col('first_name', 'varchar(80)'), col('last_name', 'varchar(80)'), col('email', 'varchar(190)', { unique: true }), col('phone', 'varchar(32)', { nullable: true }), col('vip', 'tinyint(1)', { def: '0' }), col('created_at', 'datetime', { def: 'CURRENT_TIMESTAMP' })],
    900,
    (i, r) => {
      const f = pick(r, FIRST)
      const l = pick(r, LAST)
      return { id: i + 1, first_name: f, last_name: l, email: email(r, f, l, i), phone: r() < 0.3 ? null : `+49 15${int(r, 10, 99)} ${int(r, 100000, 999999)}`, vip: r() < 0.08, created_at: ts(NOW - int(r, 1, 800) * DAY) }
    },
  )
  const products = table(
    'shop',
    'products',
    [col('id', 'int', { pk: true, auto: true }), col('title', 'varchar(160)'), col('price', 'decimal(10,2)'), col('stock', 'int'), col('attributes', 'json', { nullable: true })],
    150,
    (i, r) => ({ id: i + 1, title: `${pick(r, ADJ)} ${pick(r, NOUN)}`, price: dec(3 + r() * 300), stock: int(r, 0, 500), attributes: r() < 0.4 ? null : json({ color: pick(r, ['black', 'white', 'sand', 'navy']), weight_g: int(r, 50, 3000) }) }),
  )
  const orders = table(
    'shop',
    'orders',
    [col('id', 'int', { pk: true, auto: true }), col('customer_id', 'int'), col('status', "enum('new','paid','shipped','cancelled')", { def: "'new'" }), col('total', 'decimal(12,2)'), col('placed_at', 'datetime')],
    2100,
    (i, r) => ({ id: i + 1, customer_id: int(r, 1, 900), status: pick(r, ['new', 'paid', 'shipped', 'shipped', 'cancelled']), total: dec(5 + r() * 500), placed_at: ts(NOW - int(r, 0, 365) * DAY) }),
    { fks: [fk('fk_orders_customer', ['customer_id'], 'customers', ['id'], 'shop')], indexes: [idx('idx_orders_status', ['status'], 'BTREE')] },
  )
  const lines = table(
    'shop',
    'order_lines',
    [col('order_id', 'int', { pk: true }), col('product_id', 'int', { pk: true }), col('qty', 'smallint'), col('price', 'decimal(10,2)')],
    4000,
    (i, r) => ({ order_id: Math.floor(i / 2) + 1, product_id: (i % 2) + 1 + int(r, 0, 70) * 2, qty: int(r, 1, 5), price: dec(3 + r() * 300) }),
    { fks: [fk('fk_lines_order', ['order_id'], 'orders', ['id'], 'shop', 'CASCADE'), fk('fk_lines_product', ['product_id'], 'products', ['id'], 'shop')] },
  )
  const totals = table(
    'shop',
    'v_customer_totals',
    [col('customer_id', 'int'), col('orders', 'bigint'), col('spent', 'decimal(34,2)')],
    300,
    (i, r) => ({ customer_id: i + 1, orders: int(r, 1, 12), spent: dec(r() * 2000) }),
    { kind: 'view', viewSql: 'select `o`.`customer_id` AS `customer_id`,count(0) AS `orders`,sum(`o`.`total`) AS `spent` from `shop`.`orders` `o` group by `o`.`customer_id`' },
  )
  if (name !== 'shop') for (const t of [customers, products, orders, lines, totals]) t.schema = name
  return { name, owner: null, encoding: 'utf8mb4', isSystem: false, tables: [customers, products, orders, lines, totals], extraSize: 9 * MB }
}

const MY_SYSTEM = (): MDb[] => [
  { ...emptyDb('information_schema', null, true, 0), encoding: 'utf8mb3' },
  { ...emptyDb('mysql', null, true, 2.4 * MB), encoding: 'utf8mb4' },
  { ...emptyDb('performance_schema', null, true, 0), encoding: 'utf8mb4' },
  { ...emptyDb('sys', null, true, 0.1 * MB), encoding: 'utf8mb4' },
]

const MY_USERS = (): DbUser[] => [
  { name: 'root', host: 'localhost', superuser: true, canLogin: true, roles: [], privileges: ['ALL PRIVILEGES ON *.* WITH GRANT OPTION'] },
  { name: 'root', host: '%', superuser: true, canLogin: true, roles: [], privileges: ['ALL PRIVILEGES ON *.*'] },
  { name: 'app', host: '%', superuser: false, canLogin: true, roles: [], privileges: ['SELECT, INSERT, UPDATE, DELETE ON `shop`.*'] },
  { name: 'mysql.sys', host: 'localhost', superuser: false, canLogin: false, roles: [], privileges: ['USAGE ON *.*'] },
]

function simpleDb(engine: DbEngine, dbName: string, schema: string | null, specs: { name: string; count: number }[]): MDb {
  const tables = specs.map((s) =>
    table(
      schema,
      s.name,
      [col('id', engine === 'postgres' ? 'integer' : 'int', { pk: true, auto: true }), col('name', engine === 'postgres' ? 'text' : 'varchar(120)'), col('status', engine === 'postgres' ? 'text' : 'varchar(20)'), col('amount', engine === 'postgres' ? 'numeric(10,2)' : 'decimal(10,2)', { nullable: true }), col('updated_at', engine === 'postgres' ? 'timestamp with time zone' : 'datetime')],
      s.count,
      (i, r) => ({ id: i + 1, name: `${pick(r, FIRST)} ${pick(r, LAST)}`, status: pick(r, ['open', 'won', 'lost', 'archived']), amount: r() < 0.2 ? null : dec(r() * 9000), updated_at: ts(NOW - int(r, 0, 300) * DAY) }),
    ),
  )
  return { name: dbName, owner: engine === 'postgres' ? 'postgres' : null, encoding: engine === 'postgres' ? 'UTF8' : 'utf8mb4', isSystem: false, tables, extraSize: 3 * MB }
}

function mariaInventory(): MDb {
  const warehouses = table('inventory', 'warehouses', [col('id', 'int', { pk: true, auto: true }), col('code', 'char(4)', { unique: true }), col('city', 'varchar(80)')], 8, (i, r) => ({ id: i + 1, code: `WH${String(i + 1).padStart(2, '0')}`, city: pick(r, CITIES) }))
  const items = table(
    'inventory',
    'stock_items',
    [col('id', 'int', { pk: true, auto: true }), col('warehouse_id', 'int'), col('sku', 'varchar(32)'), col('qty', 'int'), col('reserved', 'int', { def: '0' }), col('updated_at', 'timestamp')],
    1600,
    (i, r) => ({ id: i + 1, warehouse_id: int(r, 1, 8), sku: `SKU-${String(10000 + int(r, 0, 179) * 7).padStart(6, '0')}`, qty: int(r, 0, 2000), reserved: int(r, 0, 40), updated_at: ts(NOW - int(r, 0, 60) * DAY) }),
    { fks: [fk('fk_stock_wh', ['warehouse_id'], 'warehouses', ['id'], 'inventory')], indexes: [idx('idx_stock_sku', ['sku'], 'BTREE')] },
  )
  return { name: 'inventory', owner: null, encoding: 'utf8mb4', isSystem: false, tables: [warehouses, items], extraSize: 4 * MB }
}

// ---------------------------------------------------------------- sqlite

function sqliteMain(): MDb {
  const user = table('main', 'User', [col('id', 'INTEGER', { pk: true, auto: true }), col('email', 'TEXT', { unique: true }), col('name', 'TEXT', { nullable: true }), col('createdAt', 'DATETIME', { def: 'CURRENT_TIMESTAMP' })], 40, (i, r) => {
    const f = pick(r, FIRST)
    const l = pick(r, LAST)
    return { id: i + 1, email: email(r, f, l, i), name: r() < 0.2 ? null : `${f} ${l}`, createdAt: ts(NOW - int(r, 1, 90) * DAY) }
  })
  const post = table(
    'main',
    'Post',
    [col('id', 'INTEGER', { pk: true, auto: true }), col('title', 'TEXT'), col('content', 'TEXT', { nullable: true }), col('published', 'BOOLEAN', { def: 'false' }), col('authorId', 'INTEGER')],
    120,
    (i, r) => ({ id: i + 1, title: sentence(r, int(r, 3, 7)), content: r() < 0.2 ? null : sentence(r, int(r, 12, 40)), published: r() > 0.4, authorId: int(r, 1, 40) }),
    { fks: [fk('Post_authorId_fkey', ['authorId'], 'User', ['id'], null, 'CASCADE')] },
  )
  const migrations = table(
    'main',
    '_prisma_migrations',
    [col('id', 'TEXT', { pk: true }), col('checksum', 'TEXT'), col('finished_at', 'DATETIME', { nullable: true }), col('migration_name', 'TEXT'), col('applied_steps_count', 'INTEGER', { def: '0' })],
    6,
    (i, r) => ({ id: uuid(r), checksum: hex(r, 64), finished_at: ts(NOW - (6 - i) * 9 * DAY), migration_name: ['20260102_init', '20260119_add_posts', '20260201_post_published', '20260304_user_name', '20260410_indexes', '20260702_author_fk'][i], applied_steps_count: 1 }),
  )
  return { name: 'main', owner: null, encoding: 'UTF-8', isSystem: false, tables: [user, post, migrations], extraSize: 0.2 * MB }
}

// ---------------------------------------------------------------- servers

function makeServers() {
  const pgMain: MServer = {
    engine: 'postgres',
    version: 'PostgreSQL 16.4 on x86_64-pc-linux-musl',
    startedAt: NOW - 3 * DAY - 4 * 3600_000,
    maxConnections: 100,
    databases: [pgAppDb(), pgEcomDb(), emptyDb('postgres', 'postgres'), emptyDb('template0', 'postgres', true), emptyDb('template1', 'postgres', true)],
    users: PG_USERS.map((u) => ({ ...u })),
  }
  const pgLegacy: MServer = {
    engine: 'postgres',
    version: 'PostgreSQL 13.16 on x86_64-pc-linux-gnu',
    startedAt: NOW,
    maxConnections: 100,
    databases: [simpleDb('postgres', 'reports', 'public', [{ name: 'monthly_reports', count: 60 }, { name: 'report_runs', count: 340 }]), emptyDb('postgres', 'postgres'), emptyDb('template0', 'postgres', true), emptyDb('template1', 'postgres', true)],
    users: PG_USERS.slice(0, 2).map((u) => ({ ...u })),
  }
  const myDev: MServer = { engine: 'mysql', version: '8.4.3', startedAt: NOW - 9 * 3600_000, maxConnections: 151, databases: [myShopDb(), ...MY_SYSTEM()], users: MY_USERS() }
  const mySvc: MServer = {
    engine: 'mysql',
    version: '8.0.36',
    startedAt: NOW - 26 * DAY,
    maxConnections: 151,
    databases: [simpleDb('mysql', 'crm', 'crm', [{ name: 'contacts', count: 500 }, { name: 'companies', count: 120 }, { name: 'deals', count: 300 }]), ...MY_SYSTEM()],
    users: MY_USERS().slice(0, 2),
  }
  const my57: MServer = { engine: 'mysql', version: '5.7.44', startedAt: NOW, maxConnections: 151, databases: [simpleDb('mysql', 'legacy_app', 'legacy_app', [{ name: 'users', count: 200 }, { name: 'legacy_orders', count: 800 }]), ...MY_SYSTEM()], users: MY_USERS().slice(0, 1) }
  const maria: MServer = { engine: 'mariadb', version: '11.4.4-MariaDB-ubu2404', startedAt: NOW - 3 * DAY, maxConnections: 151, databases: [mariaInventory(), ...MY_SYSTEM().filter((d) => d.name !== 'sys')], users: MY_USERS().slice(0, 3) }
  const sqlite: MServer = { engine: 'sqlite', version: '3.46.1', startedAt: NOW, maxConnections: 1, databases: [sqliteMain()], users: [] }
  // servers living on remote hosts (reached through SSH tunnels)
  const remotePg: MServer = {
    engine: 'postgres',
    version: 'PostgreSQL 16.6 (Ubuntu 16.6-1.pgdg24.04+1) on x86_64-pc-linux-gnu',
    startedAt: NOW - 37 * DAY,
    maxConnections: 200,
    databases: [pgAppDb('acme_production'), emptyDb('postgres', 'postgres'), emptyDb('template0', 'postgres', true), emptyDb('template1', 'postgres', true)],
    users: [
      { name: 'postgres', host: null, superuser: true, canLogin: true, roles: [], privileges: ['SUPERUSER', 'CREATEDB', 'CREATEROLE', 'REPLICATION'] },
      { name: 'acme', host: null, superuser: false, canLogin: true, roles: [], privileges: ['ALL on acme_production'] },
      { name: 'backup', host: null, superuser: false, canLogin: true, roles: ['pg_read_all_data'], privileges: ['SELECT on acme_production.*'] },
    ],
  }
  const remoteMy: MServer = { engine: 'mysql', version: '8.4.3', startedAt: NOW - 6 * DAY, maxConnections: 151, databases: [myShopDb('acme_staging'), ...MY_SYSTEM()], users: MY_USERS() }
  const remoteMaria: MServer = {
    engine: 'mariadb',
    version: '10.5.22-MariaDB',
    startedAt: NOW - 412 * DAY,
    maxConnections: 500,
    databases: [simpleDb('mariadb', 'legacy_erp', 'legacy_erp', [{ name: 'invoices', count: 2400 }, { name: 'customers', count: 640 }, { name: 'articles', count: 900 }]), ...MY_SYSTEM().filter((d) => d.name !== 'sys')],
    users: MY_USERS().slice(0, 2),
  }
  return { pgMain, pgLegacy, myDev, mySvc, my57, maria, sqlite, remotePg, remoteMy, remoteMaria }
}

// ================================================================ redis

interface RKey {
  key: string
  type: RedisType
  ttl: number | null
  value: unknown
}

function makeRedis(): Record<number, RKey[]> {
  const r = mulberry32(4242)
  const db0: RKey[] = []
  for (let i = 0; i < 180; i++) {
    db0.push({ key: `session:${hex(r, 24)}`, type: 'string', ttl: int(r, 600, 86_400), value: JSON.stringify({ userId: int(r, 1, USERS), csrf: hex(r, 16), createdAt: new Date(NOW - int(r, 0, DAY)).toISOString(), ua: 'Chrome/131' }) })
  }
  for (let i = 1; i <= 60; i++) {
    const f = pick(r, FIRST)
    const l = pick(r, LAST)
    db0.push({ key: `user:${i}`, type: 'hash', ttl: null, value: { id: String(i), name: `${f} ${l}`, email: email(r, f, l, i), plan: pick(r, ['free', 'pro', 'team']), logins: String(int(r, 1, 400)) } })
  }
  for (let i = 1; i <= 90; i++) db0.push({ key: `cache:product:${i}`, type: 'string', ttl: int(r, 20, 300), value: JSON.stringify({ id: i, name: `${pick(r, ADJ)} ${pick(r, NOUN)}`, price: Number((4 + r() * 300).toFixed(2)) }) })
  db0.push({ key: 'queue:emails', type: 'list', ttl: null, value: Array.from({ length: 25 }, (_, i) => JSON.stringify({ to: `user${i}@example.com`, template: pick(r, ['welcome', 'receipt', 'reset']) })) })
  db0.push({ key: 'queue:webhooks', type: 'list', ttl: null, value: Array.from({ length: 140 }, (_, i) => `{"id":"wh_${i}","event":"order.${pick(r, ['created', 'paid', 'shipped'])}"}`) })
  db0.push({ key: 'tags:popular', type: 'set', ttl: null, value: ['sale', 'eco', 'new', 'bestseller', 'limited', 'gift'] })
  db0.push({ key: 'online:users', type: 'set', ttl: 120, value: Array.from({ length: 34 }, () => String(int(r, 1, USERS))) })
  db0.push({ key: 'leaderboard:weekly', type: 'zset', ttl: null, value: Array.from({ length: 50 }, (_, i) => ({ member: `user:${int(r, 1, 60)}`, score: 5000 - i * int(r, 20, 90) })) })
  db0.push({ key: 'events:orders', type: 'stream', ttl: null, value: Array.from({ length: 30 }, (_, i) => ({ id: `${NOW - (30 - i) * 60_000}-0`, fields: { order: String(100000 + i), status: pick(r, ['created', 'paid', 'shipped']), total: (8 + r() * 300).toFixed(2) } })) })
  db0.push({ key: 'config:feature-flags', type: 'hash', ttl: null, value: { newCheckout: 'true', darkModeDefault: 'false', betaExplorer: 'true', maxUploadMb: '25' } })
  db0.push({ key: 'counter:signups:today', type: 'string', ttl: 43_200, value: '137' })
  db0.push({ key: 'lock:cron:nightly', type: 'string', ttl: 1800, value: 'worker-3' })
  db0.sort((a, b) => (a.key < b.key ? -1 : 1))
  const db1: RKey[] = Array.from({ length: 24 }, (_, i) => ({ key: `rate:ip:10.0.${i}.${int(r, 2, 250)}`, type: 'string' as RedisType, ttl: int(r, 5, 60), value: String(int(r, 1, 120)) }))
  return { 0: db0, 1: db1 }
}

// ================================================================ mongo

interface MCollection {
  name: string
  docs: Record<string, unknown>[]
}

const oid = (r: Rnd, t: number) => ({ $oid: Math.floor(t / 1000).toString(16).padStart(8, '0') + hex(r, 16) })
const mdate = (t: number) => ({ $date: new Date(t).toISOString() })

function makeMongo(): Record<string, { collections: MCollection[]; isSystem: boolean }> {
  const r = mulberry32(777)
  const users = Array.from({ length: 80 }, (_, i) => {
    const f = pick(r, FIRST)
    const l = pick(r, LAST)
    const t = NOW - int(r, 1, 600) * DAY
    return { _id: oid(r, t), username: `${f}${l}`.toLowerCase(), name: { first: f, last: l }, email: email(r, f, l, i), roles: r() < 0.1 ? ['admin', 'editor'] : ['reader'], verified: r() > 0.2, createdAt: mdate(t) }
  })
  const posts = Array.from({ length: 250 }, (_, i) => {
    const t = NOW - int(r, 0, 500) * DAY
    const author = pick(r, users)
    return {
      _id: oid(r, t),
      slug: `post-${i + 1}`,
      title: sentence(r, int(r, 3, 8)),
      status: pick(r, ['published', 'published', 'draft', 'archived']),
      author: { _id: author._id, username: author.username },
      tags: Array.from({ length: int(r, 0, 3) }, () => pick(r, ['rust', 'react', 'docker', 'postgres', 'tauri', 'design'])),
      views: int(r, 0, 25_000),
      likes: int(r, 0, 900),
      publishedAt: mdate(t),
      seo: { description: sentence(r, 10), noindex: r() < 0.05 },
    }
  })
  const comments = Array.from({ length: 600 }, () => {
    const t = NOW - int(r, 0, 300) * DAY
    return { _id: oid(r, t), postId: pick(r, posts)._id, author: pick(r, users).username, body: sentence(r, int(r, 5, 25)), score: int(r, -3, 40), createdAt: mdate(t) }
  })
  const pageviews = Array.from({ length: 1200 }, (_, i) => {
    const t = NOW - i * 180_000
    return { _id: oid(r, t), path: pick(r, ['/', '/blog', '/blog/post-12', '/about', '/pricing']), referrer: r() < 0.5 ? null : pick(r, ['google.com', 'x.com', 'news.ycombinator.com']), country: pick(r, ['DE', 'US', 'IR', 'FR']), durationMs: int(r, 200, 90_000), at: mdate(t) }
  })
  return {
    blog: { isSystem: false, collections: [{ name: 'posts', docs: posts }, { name: 'users', docs: users }, { name: 'comments', docs: comments }] },
    analytics: { isSystem: false, collections: [{ name: 'pageviews', docs: pageviews }] },
    admin: { isSystem: true, collections: [{ name: 'system.version', docs: [{ _id: 'featureCompatibilityVersion', version: '7.0' }] }] },
    config: { isSystem: true, collections: [{ name: 'system.sessions', docs: [] }] },
    local: { isSystem: true, collections: [{ name: 'startup_log', docs: [] }] },
  }
}

// ================================================================ row filtering

function cellText(v: CellValue): string | null {
  if (v == null) return null
  if (typeof v === 'object') return v.value
  return String(v)
}

function cellNum(v: CellValue): number | null {
  const t = cellText(v)
  if (t == null) return null
  if (typeof v === 'boolean') return v ? 1 : 0
  const n = Number(t)
  if (Number.isFinite(n)) return n
  const d = Date.parse(t)
  return Number.isFinite(d) ? d : null
}

function compare(a: CellValue, b: CellValue): number {
  if (a == null && b == null) return 0
  if (a == null) return 1
  if (b == null) return -1
  const na = cellNum(a)
  const nb = cellNum(b)
  if (na != null && nb != null && typeof a !== 'string') return na - nb
  return (cellText(a) ?? '').localeCompare(cellText(b) ?? '')
}

function likeRe(pattern: string, ci: boolean): RegExp {
  const re = pattern.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/%/g, '.*').replace(/_/g, '.')
  return new RegExp(`^${re}$`, ci ? 'is' : 's')
}

function matchFilter(v: CellValue, f: RowFilter): boolean {
  const t = cellText(v)
  const val = f.value ?? ''
  switch (f.op) {
    case 'isNull':
      return v == null
    case 'notNull':
      return v != null
    case 'eq':
      if (typeof v === 'boolean') return String(v) === val.toLowerCase() || (val === '1') === v
      return t != null && (t === val || (cellNum(v) != null && cellNum(v) === Number(val) && val.trim() !== ''))
    case 'neq':
      return t == null || !(t === val || (cellNum(v) != null && cellNum(v) === Number(val)))
    case 'lt':
    case 'lte':
    case 'gt':
    case 'gte': {
      if (t == null) return false
      const n = Number(val)
      const c = cellNum(v) != null && Number.isFinite(n) && typeof v !== 'string' ? (cellNum(v) as number) - n : t.localeCompare(val)
      return f.op === 'lt' ? c < 0 : f.op === 'lte' ? c <= 0 : f.op === 'gt' ? c > 0 : c >= 0
    }
    case 'like':
      return t != null && likeRe(val, false).test(t)
    case 'ilike':
      return t != null && likeRe(val, true).test(t)
    case 'in':
      return t != null && val.split(',').map((s) => s.trim()).some((x) => x === t || (cellNum(v) != null && Number(x) === cellNum(v)))
    default:
      return true
  }
}

class MockError extends Error {}

// ================================================================ the mock

type ExplorerApi = Omit<DataApi, keyof ReturnType<typeof createDockerMock>['api']>

interface SourceDef {
  base: Omit<DataSource, 'status' | 'hasPassword' | 'readOnly'> & { hasPassword: boolean; readOnly: boolean }
  server: () => MServer | null
  /** current status (docker/service state) */
  status: () => DataSource['status']
  needsAuth?: boolean
  /** lives on a remote host: reachable only while the host is connected */
  hostId?: string
}

function createExplorerMock(docker: ReturnType<typeof createDockerMock>, base: { listConnections(): Promise<DbConnection[]> }, remote: RemoteMock): ExplorerApi {
  const S = makeServers()
  const redis = makeRedis()
  const mongo = makeMongo()
  const mongoStarted = NOW - 5 * DAY
  const services: Record<string, 'running' | 'stopped'> = { MySQL80: 'running', MySQL57: 'stopped' }
  const connected = new Set<string>()
  const remembered = new Set<string>()
  const readOnly = new Set<string>(['conn:conn-1'])
  const readOnlyInit = new Set<string>()
  const cancelled = new Set<string>()
  const extraServers = new Map<string, MServer>()
  let sqliteExtra: DataSource | null = null

  const knownDocker: Record<string, () => MServer | 'redis' | 'mongo'> = {
    'postgres-main': () => S.pgMain,
    'pg-legacy': () => S.pgLegacy,
    'mysql-dev': () => S.myDev,
    'shop-db-1': () => S.maria,
    'redis-cache': () => 'redis',
    'mongo-local': () => 'mongo',
  }
  const dockerProjects: Record<string, string[]> = { 'postgres-main': ['mock-1'], 'redis-cache': ['mock-1'], 'mongo-local': ['mock-2'], 'shop-db-1': ['mock-1'] }
  const dockerDefaults: Record<string, { user: string | null; db: string | null }> = {
    'postgres-main': { user: 'postgres', db: 'app_db' },
    'pg-legacy': { user: 'postgres', db: 'reports' },
    'mysql-dev': { user: 'root', db: 'shop' },
    'shop-db-1': { user: 'root', db: 'inventory' },
    'redis-cache': { user: null, db: null },
    'mongo-local': { user: 'root', db: 'blog' },
  }

  // ---------------------------------------------------------------- sources

  async function buildSources(): Promise<{ list: DataSource[]; defs: Map<string, SourceDef> }> {
    const defs = new Map<string, SourceDef>()
    const add = (d: SourceDef) => defs.set(d.base.id, d)

    // Docker — mirrors the docker mock (containers created in the preview show up too)
    let containers: Awaited<ReturnType<typeof docker.api.dockerContainersAll>> = []
    try {
      containers = docker.running() ? await docker.api.dockerContainersAll() : []
    } catch {
      containers = []
    }
    for (const c of containers) {
      if (!c.engine) continue
      const name = c.name
      const port = c.ports.find((p) => p.hostPort)?.hostPort ?? null
      const known = knownDocker[name]
      if (!known && !extraServers.has(name)) {
        extraServers.set(name, {
          engine: c.engine,
          version: c.engine === 'postgres' ? 'PostgreSQL 16.4' : '8.4.3',
          startedAt: Date.now(),
          maxConnections: 100,
          databases: c.engine === 'postgres' ? [emptyDb('postgres', 'postgres'), emptyDb('template0', 'postgres', true), emptyDb('template1', 'postgres', true)] : MY_SYSTEM(),
          users: c.engine === 'postgres' ? PG_USERS.slice(0, 1).map((u) => ({ ...u })) : MY_USERS().slice(0, 2),
        })
      }
      const srv = known ? known() : extraServers.get(name)!
      const defaults = dockerDefaults[name] ?? { user: c.engine === 'postgres' ? 'postgres' : 'root', db: c.engine === 'postgres' ? 'postgres' : null }
      const version = srv === 'redis' ? '7.4.1' : srv === 'mongo' ? '7.0.14' : srv.version.replace(/^PostgreSQL (\S+).*/, '$1').replace(/-MariaDB.*/, '')
      add({
        base: {
          id: c.sourceId ?? `docker:${name}`,
          engine: c.engine,
          origin: 'docker',
          name,
          host: '127.0.0.1',
          port,
          user: defaults.user,
          hasPassword: true,
          database: defaults.db,
          filePath: null,
          version,
          containerId: c.id,
          containerName: name,
          image: c.image,
          serviceName: null,
          connectionId: null,
          projectIds: dockerProjects[name] ?? [],
          canStart: c.state !== 'running',
          readOnly: false,
        },
        server: () => (srv === 'redis' || srv === 'mongo' ? null : srv),
        status: () => (docker.containerState(name) === 'running' ? 'running' : 'stopped'),
      })
    }

    // Windows services
    add({
      base: { id: 'service:MySQL80', engine: 'mysql', origin: 'service', name: 'MySQL80', host: '127.0.0.1', port: 3306, user: 'root', hasPassword: remembered.has('service:MySQL80'), database: null, filePath: null, version: '8.0.36', containerId: null, containerName: null, image: null, serviceName: 'MySQL80', connectionId: null, projectIds: [], canStart: false, readOnly: false },
      server: () => S.mySvc,
      status: () => services.MySQL80,
      needsAuth: true,
    })
    add({
      base: { id: 'service:MySQL57', engine: 'mysql', origin: 'service', name: 'MySQL57', host: '127.0.0.1', port: 3307, user: 'root', hasPassword: true, database: 'legacy_app', filePath: null, version: '5.7.44', containerId: null, containerName: null, image: null, serviceName: 'MySQL57', connectionId: null, projectIds: [], canStart: services.MySQL57 !== 'running', readOnly: false },
      server: () => S.my57,
      status: () => services.MySQL57,
    })

    // saved connections
    let conns: DbConnection[] = []
    try {
      conns = await base.listConnections()
    } catch {
      conns = []
    }
    for (const c of conns) {
      const id = `conn:${c.id}`
      const isMain = c.kind === 'postgres' && c.port === 5432
      add({
        base: { id, engine: c.kind, origin: 'connection', name: c.name, host: c.host, port: c.port, user: c.user, hasPassword: !!c.password, database: c.database || null, filePath: null, version: isMain ? '16.4' : null, containerId: null, containerName: null, image: null, serviceName: null, connectionId: c.id, projectIds: c.projectId ? [c.projectId] : [], canStart: false, readOnly: false },
        server: () => (isMain ? S.pgMain : c.kind === 'mysql' ? S.myDev : S.pgMain),
        status: () => (isMain ? (docker.containerState('postgres-main') === 'running' ? 'running' : 'stopped') : 'unknown'),
      })
    }

    // databases on remote hosts (SSH tunnels)
    for (const r of remote.sources()) {
      const hostId = r.hostId
      add({
        base: { ...r.source, hasPassword: true, readOnly: r.source.readOnly },
        server: () => (r.profile === 'remote-pg' ? S.remotePg : r.profile === 'remote-mysql' ? S.remoteMy : r.profile === 'remote-maria' ? S.remoteMaria : null),
        status: () => (remote.connected(hostId) ? 'running' : 'unknown'),
        hostId,
      })
      if (r.source.readOnly && !readOnlyInit.has(r.source.id)) {
        readOnlyInit.add(r.source.id)
        readOnly.add(r.source.id)
      }
    }

    // SQLite files found in projects
    add({
      base: { id: 'file:3f9a1c0e', engine: 'sqlite', origin: 'file', name: 'dev.db', host: null, port: null, user: null, hasPassword: false, database: 'main', filePath: 'C:\\dev\\my-next-app\\prisma\\dev.db', version: '3.46.1', containerId: null, containerName: null, image: null, serviceName: null, connectionId: null, projectIds: ['mock-1'], canStart: false, readOnly: false },
      server: () => S.sqlite,
      status: () => 'running',
    })
    if (sqliteExtra) {
      add({ base: { ...sqliteExtra, hasPassword: false, readOnly: false }, server: () => S.sqlite, status: () => 'running' })
    }

    const list: DataSource[] = []
    for (const d of defs.values()) {
      const status = d.status()
      list.push({
        ...d.base,
        status,
        canStart: status === 'stopped' && (d.base.origin === 'docker' || d.base.origin === 'service'),
        hasPassword: d.needsAuth ? remembered.has(d.base.id) : d.base.hasPassword,
        readOnly: readOnly.has(d.base.id),
      })
    }
    return { list, defs }
  }

  let cache: { list: DataSource[]; defs: Map<string, SourceDef> } | null = null
  async function sources() {
    cache = await buildSources()
    return cache
  }
  async function getDef(id: string): Promise<{ def: SourceDef; src: DataSource }> {
    const { list, defs } = cache ?? (await sources())
    let def = defs.get(id)
    let src = list.find((s) => s.id === id)
    if (!def || !src) {
      const fresh = await sources()
      def = fresh.defs.get(id)
      src = fresh.list.find((s) => s.id === id)
    }
    if (!def || !src) throw new MockError(`Unknown data source "${id}" — rescan sources.`)
    // status can change (container stopped from the Containers page)
    return { def, src: { ...src, status: def.status(), readOnly: readOnly.has(id) } }
  }

  function remoteGate(def: SourceDef): string | null {
    if (!def.hostId) return null
    if (remote.connected(def.hostId)) return null
    const h = remote.host(def.hostId)
    return `${h?.name ?? 'The server'} is not connected — connect the server (SSH) first`
  }

  async function ensureLive(id: string): Promise<{ def: SourceDef; src: DataSource }> {
    const r = await getDef(id)
    const gateMsg = remoteGate(r.def)
    if (gateMsg) {
      connected.delete(id)
      throw new MockError(gateMsg)
    }
    if (r.src.status === 'stopped') {
      connected.delete(id)
      throw new MockError(
        r.src.origin === 'docker'
          ? `could not connect to server: Connection refused — container "${r.src.containerName}" is not running`
          : `Can't connect to MySQL server on '127.0.0.1:${r.src.port}' (10061) — the ${r.src.serviceName} service is stopped`,
      )
    }
    if (r.def.needsAuth && !connected.has(id)) throw new MockError(`Access denied for user '${r.src.user}'@'localhost' — connect with credentials first`)
    connected.add(id)
    return r
  }

  async function sqlServer(id: string): Promise<{ srv: MServer; src: DataSource }> {
    const { def, src } = await ensureLive(id)
    const srv = def.server()
    if (!srv) throw new MockError(`${src.engine} does not support this operation`)
    return { srv, src }
  }

  function findDb(srv: MServer, name: string): MDb {
    const db = srv.databases.find((d) => d.name === name)
    if (!db) throw new MockError(srv.engine === 'postgres' ? `database "${name}" does not exist` : `Unknown database '${name}'`)
    return db
  }

  function findTable(db: MDb, schema: string | null, name: string): MTable {
    const t = db.tables.find((x) => x.name === name && (schema == null || x.schema == null || x.schema === schema || schema === ''))
    if (!t) throw new MockError(`relation "${schema ? `${schema}.` : ''}${name}" does not exist`)
    return t
  }

  function guardWrite(src: DataSource) {
    if (src.readOnly) throw new MockError(`"${src.name}" is read-only in DevFlow — turn off read-only to make changes`)
  }

  const dbSize = (db: MDb) => Math.round((db.extraSize ?? 0) + db.tables.reduce((n, t) => n + t.count * t.columns.length * 24, 0))

  function structureOf(engine: DbEngine, t: MTable): TableStructure {
    const columns: ColumnInfo[] = t.columns.map((c, i) => ({
      name: c.name,
      dataType: c.type,
      nullable: !!c.nullable,
      defaultValue: c.def ?? null,
      isPrimaryKey: !!c.pk,
      isUnique: !!c.unique,
      isAutoIncrement: !!c.auto,
      comment: c.comment ?? null,
      ordinal: i + 1,
    }))
    return { object: objectOf(t), columns, indexes: t.indexes, foreignKeys: t.fks, primaryKey: t.columns.filter((c) => c.pk).map((c) => c.name), ddl: ddlOf(engine, t) }
  }

  function objectOf(t: MTable): DbObject {
    return { schema: t.schema, name: t.name, kind: t.kind, rowsEstimate: t.slowCount ? Math.round(t.count * 1.04) : t.kind === 'view' ? null : t.count, sizeBytes: t.kind === 'view' ? null : t.count * t.columns.length * 24 + 16384, comment: t.comment ?? null }
  }

  function ddlOf(engine: DbEngine, t: MTable): string {
    const mysql = engine === 'mysql' || engine === 'mariadb'
    const q = (s: string) => (mysql ? `\`${s}\`` : engine === 'sqlite' && /^[a-z_][a-z0-9_]*$/.test(s) ? s : `"${s}"`.replace(/^"([a-z_][a-z0-9_]*)"$/, '$1'))
    const full = mysql || engine === 'sqlite' ? q(t.name) : `${t.schema}.${q(t.name)}`
    if (t.kind === 'view' || t.kind === 'materialized-view') {
      return `CREATE ${t.kind === 'materialized-view' ? 'MATERIALIZED VIEW' : mysql ? 'ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW' : 'VIEW'} ${full} AS\n${t.viewSql ?? 'SELECT 1'}`
    }
    const lines = t.columns.map((c) => {
      let l = `  ${q(c.name)} ${c.type}`
      if (mysql && c.auto) l += ' NOT NULL AUTO_INCREMENT'
      else if (!mysql && engine === 'postgres' && c.auto && c.type.includes('bigint')) l += ' GENERATED BY DEFAULT AS IDENTITY'
      if (!(mysql && c.auto)) l += c.nullable ? '' : ' NOT NULL'
      if (c.def && !(c.auto && engine === 'postgres')) l += ` DEFAULT ${c.def}`
      if (mysql && c.comment) l += ` COMMENT '${c.comment.replace(/'/g, "''")}'`
      return l
    })
    const pk = t.columns.filter((c) => c.pk).map((c) => q(c.name))
    if (pk.length) lines.push(mysql ? `  PRIMARY KEY (${pk.join(', ')})` : `  CONSTRAINT ${q(`${t.name}_pkey`)} PRIMARY KEY (${pk.join(', ')})`)
    for (const i of t.indexes.filter((x) => x.unique && !x.primary)) lines.push(mysql ? `  UNIQUE KEY ${q(i.name)} (${i.columns.map(q).join(', ')})` : `  CONSTRAINT ${q(i.name)} UNIQUE (${i.columns.map(q).join(', ')})`)
    if (mysql) for (const i of t.indexes.filter((x) => !x.unique && !x.primary)) lines.push(`  KEY ${q(i.name)} (${i.columns.map(q).join(', ')})`)
    for (const f of t.fks) lines.push(`  CONSTRAINT ${q(f.name)} FOREIGN KEY (${f.columns.map(q).join(', ')}) REFERENCES ${f.refSchema && !mysql && engine !== 'sqlite' ? `${f.refSchema}.` : ''}${q(f.refTable)} (${f.refColumns.map(q).join(', ')})${f.onDelete && f.onDelete !== 'NO ACTION' ? ` ON DELETE ${f.onDelete}` : ''}`)
    let out = `CREATE TABLE ${full} (\n${lines.join(',\n')}\n)`
    if (mysql) out += ` ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci${t.comment ? ` COMMENT='${t.comment}'` : ''};`
    else out += ';'
    if (!mysql) for (const i of t.indexes.filter((x) => !x.unique && !x.primary)) out += `\nCREATE INDEX ${q(i.name)} ON ${full}${engine === 'postgres' && i.method && i.method !== 'btree' ? ` USING ${i.method}` : ''} (${i.columns.map(q).join(', ')});`
    if (engine === 'postgres' && t.comment) out += `\nCOMMENT ON TABLE ${full} IS '${t.comment.replace(/'/g, "''")}';`
    return out
  }

  // ---------------------------------------------------------------- SQL

  interface Stmt {
    text: string
    offset: number
  }

  function splitStatements(sql: string): Stmt[] {
    const out: Stmt[] = []
    let start = 0
    let quote: string | null = null
    let lineComment = false
    for (let i = 0; i < sql.length; i++) {
      const ch = sql[i]
      if (lineComment) {
        if (ch === '\n') lineComment = false
        continue
      }
      if (quote) {
        if (ch === quote) quote = null
        continue
      }
      if (ch === '-' && sql[i + 1] === '-') {
        lineComment = true
        continue
      }
      if (ch === "'" || ch === '"' || ch === '`') quote = ch
      else if (ch === ';') {
        out.push({ text: sql.slice(start, i), offset: start })
        start = i + 1
      }
    }
    out.push({ text: sql.slice(start), offset: start })
    return out
      .map((s) => {
        const stripped = s.text.replace(/^(\s|--[^\n]*\n?)*/, '')
        return { text: stripped.trimEnd(), offset: s.offset + (s.text.length - stripped.length) }
      })
      .filter((s) => s.text.length > 0)
  }

  function destructiveReason(text: string): string | null {
    const t = text.replace(/\s+/g, ' ').trim()
    if (/^drop\s/i.test(t)) return 'DROP permanently removes the object and its data'
    if (/^truncate\s/i.test(t)) return 'TRUNCATE removes every row'
    if (/^delete\s+from\s/i.test(t) && !/\swhere\s/i.test(t)) return 'DELETE without WHERE removes every row'
    if (/^update\s/i.test(t) && !/\swhere\s/i.test(t)) return 'UPDATE without WHERE changes every row'
    return null
  }

  function unquote(s: string): string {
    return s.trim().replace(/^["`'](.*)["`']$/s, '$1')
  }

  function literal(s: string): string {
    return unquote(s.trim())
  }

  /** parse `a = 1 and b like 'x%' and c is null` into filters */
  function parseWhere(where: string, cols: MCol[], baseOffset: number, sql: string): RowFilter[] {
    const parts = where.split(/\s+and\s+/i)
    const filters: RowFilter[] = []
    for (const p of parts) {
      const m =
        p.match(/^\s*([\w"`.]+)\s*(=|!=|<>|<=|>=|<|>)\s*(.+?)\s*$/i) ??
        p.match(/^\s*([\w"`.]+)\s+(not\s+like|like|ilike)\s+(.+?)\s*$/i) ??
        p.match(/^\s*([\w"`.]+)\s+(is\s+not\s+null|is\s+null)\s*$/i) ??
        p.match(/^\s*([\w"`.]+)\s+in\s*\((.+)\)\s*$/i)
      if (!m) throw sqlError(`syntax error at or near "${p.trim().split(/\s+/)[0]}"`, baseOffset + Math.max(0, sql.slice(baseOffset).indexOf(p.trim())), '42601')
      const colName = unquote(m[1].split('.').pop() ?? m[1])
      if (!cols.some((c) => c.name === colName)) throw sqlError(`column "${colName}" does not exist`, baseOffset + Math.max(0, sql.slice(baseOffset).indexOf(m[1])), '42703')
      if (/in\s*\(/i.test(p) && m.length === 3) {
        filters.push({ column: colName, op: 'in', value: m[2].split(',').map(literal).join(',') })
        continue
      }
      const op = m[2].toLowerCase().replace(/\s+/g, ' ')
      const map: Record<string, RowFilter['op']> = { '=': 'eq', '!=': 'neq', '<>': 'neq', '<': 'lt', '<=': 'lte', '>': 'gt', '>=': 'gte', like: 'like', ilike: 'ilike', 'is null': 'isNull', 'is not null': 'notNull' }
      if (op === 'not like') {
        filters.push({ column: colName, op: 'neq', value: literal(m[3]) })
        continue
      }
      filters.push({ column: colName, op: map[op] ?? 'eq', value: m[3] != null ? literal(m[3]) : null })
    }
    return filters
  }

  function sqlError(message: string, position: number | null, code: string | null) {
    const e = new MockError(message) as MockError & { position: number | null; code: string | null }
    e.position = position
    e.code = code
    return e
  }

  async function runStatement(srv: MServer, db: MDb, st: Stmt, sql: string, src: DataSource, maxRows: number, cancelKey: string): Promise<QueryResultSet> {
    const t0 = performance.now()
    const text = st.text
    const low = text.toLowerCase()
    const done = (s: Omit<QueryResultSet, 'statement' | 'tookMs'>): QueryResultSet => ({ statement: text, tookMs: Math.max(0.3, performance.now() - t0 + jitter(0.4, 6)), ...s })
    const firstWord = low.match(/^\w+/)?.[0] ?? ''
    const resolveTable = (nameTok: string, posInStmt: number) => {
      const parts = nameTok.split('.').map(unquote)
      const name = parts.pop() as string
      const schema = parts.pop() ?? null
      const tbl = db.tables.find((x) => x.name === name && (schema == null || x.schema === schema || srv.engine !== 'postgres'))
      if (!tbl)
        throw sqlError(
          srv.engine === 'postgres' ? `relation "${nameTok.replace(/"/g, '')}" does not exist` : `Table '${db.name}.${name}' doesn't exist`,
          st.offset + posInStmt + 1,
          srv.engine === 'postgres' ? '42P01' : '1146',
        )
      return tbl
    }

    if (firstWord === 'select' || firstWord === 'with') {
      const sleep = low.match(/pg_sleep\(\s*([\d.]+)\s*\)|sleep\(\s*([\d.]+)\s*\)/)
      if (sleep) {
        const secs = Number(sleep[1] ?? sleep[2])
        const until = Date.now() + secs * 1000
        while (Date.now() < until) {
          if (cancelled.has(cancelKey)) {
            cancelled.delete(cancelKey)
            throw sqlError(srv.engine === 'postgres' ? 'canceling statement due to user request' : 'Query execution was interrupted', null, srv.engine === 'postgres' ? '57014' : '1317')
          }
          await wait(100)
        }
        return done({ columns: [{ name: sleep[1] ? 'pg_sleep' : 'sleep', dataType: 'void' }], rows: [[sleep[1] ? '' : 0]], rowsAffected: null, truncated: false, notice: null })
      }
      const fromM = text.match(/\bfrom\s+([\w"`.]+)/i)
      if (!fromM) {
        // SELECT without FROM: evaluate a few scalar expressions
        const exprs = text.replace(/^select\s+/i, '').split(',').map((s) => s.trim()).filter(Boolean)
        const columns = exprs.map((e) => ({ name: e.match(/\bas\s+(\w+)$/i)?.[1] ?? (e.replace(/\(.*\)/, '').replace(/[^\w]/g, '') || '?column?'), dataType: null }))
        const row = exprs.map((e): CellValue => {
          const x = e.replace(/\s+as\s+\w+$/i, '').trim().toLowerCase()
          if (/^-?\d+(\.\d+)?$/.test(x)) return Number(x)
          if (/^'.*'$/.test(x)) return e.trim().replace(/\s+as\s+\w+$/i, '').slice(1, -1)
          if (x === 'now()' || x === 'current_timestamp') return ts(Date.now())
          if (x === 'version()') return srv.engine === 'postgres' ? srv.version : srv.version
          if (x === 'current_database()' || x === 'database()') return db.name
          if (x === 'current_user' || x === 'user()' || x === 'current_user()') return src.user ?? 'postgres'
          if (x === 'true' || x === 'false') return x === 'true'
          if (x === 'null') return null
          if (/^\d+\s*[-+*/]\s*\d+$/.test(x)) return Function(`"use strict";return (${x})`)() as number
          throw sqlError(srv.engine === 'postgres' ? `function ${x} does not exist` : `FUNCTION ${x} does not exist`, st.offset + text.toLowerCase().indexOf(x) + 1, srv.engine === 'postgres' ? '42883' : '1305')
        })
        return done({ columns, rows: [row], rowsAffected: null, truncated: false, notice: null })
      }
      const tbl = resolveTable(fromM[1], fromM.index! + fromM[0].indexOf(fromM[1]))
      const all = rowsOf(tbl)
      const whereM = text.match(/\bwhere\s+(.+?)(?=\s+order\s+by\b|\s+limit\b|\s+offset\b|\s+group\s+by\b|$)/is)
      const filters = whereM ? parseWhere(whereM[1], tbl.columns, st.offset + whereM.index! + 6, sql) : []
      let rows = all.filter((row) => filters.every((f) => matchFilter(row[tbl.columns.findIndex((c) => c.name === f.column)], f)))
      const orderM = text.match(/\border\s+by\s+([\w"`.]+)(\s+(asc|desc))?/i)
      if (orderM) {
        const ci = tbl.columns.findIndex((c) => c.name === unquote(orderM[1]))
        if (ci === -1) throw sqlError(`column "${unquote(orderM[1])}" does not exist`, st.offset + orderM.index! + orderM[0].indexOf(orderM[1]) + 1, '42703')
        const dir = orderM[3]?.toLowerCase() === 'desc' ? -1 : 1
        rows = [...rows].sort((a, b) => compare(a[ci], b[ci]) * dir)
      }
      const offM = text.match(/\boffset\s+(\d+)/i)
      const limM = text.match(/\blimit\s+(\d+)(?:\s*,\s*(\d+))?/i)
      if (offM) rows = rows.slice(Number(offM[1]))
      if (limM) rows = limM[2] ? rows.slice(Number(limM[1]), Number(limM[1]) + Number(limM[2])) : rows.slice(0, Number(limM[1]))
      const projM = text.match(/^select\s+(distinct\s+)?(.+?)\s+from\b/is)
      const proj = (projM?.[2] ?? '*').trim()
      if (/^count\(\s*\*\s*\)/i.test(proj)) {
        return done({ columns: [{ name: proj.match(/as\s+(\w+)/i)?.[1] ?? 'count', dataType: srv.engine === 'postgres' ? 'bigint' : 'bigint' }], rows: [[rows.length]], rowsAffected: null, truncated: false, notice: null })
      }
      let colIdx = tbl.columns.map((_, i) => i)
      let names = tbl.columns.map((c) => c.name)
      if (proj !== '*') {
        const items = proj.split(',').map((s) => s.trim())
        colIdx = []
        names = []
        for (const it of items) {
          const [expr, alias] = it.split(/\s+as\s+/i)
          const nm = unquote(expr.split('.').pop() ?? expr)
          if (nm === '*') {
            tbl.columns.forEach((c, i) => {
              colIdx.push(i)
              names.push(c.name)
            })
            continue
          }
          const ci = tbl.columns.findIndex((c) => c.name === nm)
          if (ci === -1) throw sqlError(`column "${nm}" does not exist`, st.offset + text.indexOf(expr) + 1, srv.engine === 'postgres' ? '42703' : '1054')
          colIdx.push(ci)
          names.push(alias ? unquote(alias) : nm)
        }
      }
      const truncated = rows.length > maxRows
      const out = rows.slice(0, maxRows).map((row) => colIdx.map((i) => row[i]))
      return done({ columns: names.map((n, i) => ({ name: n, dataType: tbl.columns[colIdx[i]]?.type ?? null })), rows: out, rowsAffected: null, truncated, notice: truncated ? `Showing the first ${maxRows.toLocaleString()} rows` : null })
    }

    if (firstWord === 'explain') {
      const plan = ['Seq Scan on users  (cost=0.00..58.00 rows=2400 width=180)', '  Filter: is_active', 'Planning Time: 0.081 ms', 'Execution Time: 0.412 ms']
      return done({ columns: [{ name: 'QUERY PLAN', dataType: 'text' }], rows: plan.map((p) => [p]), rowsAffected: null, truncated: false, notice: null })
    }

    if (firstWord === 'update' || firstWord === 'delete' || firstWord === 'insert' || firstWord === 'drop' || firstWord === 'truncate' || firstWord === 'create' || firstWord === 'alter') {
      guardWrite(src)
    }

    if (firstWord === 'update') {
      const m = text.match(/^update\s+([\w"`.]+)\s+set\s+(.+?)(?:\s+where\s+(.+))?$/is)
      if (!m) throw sqlError('syntax error at end of input', st.offset + text.length, '42601')
      const tbl = resolveTable(m[1], text.indexOf(m[1]))
      if (tbl.kind !== 'table') throw sqlError(`cannot update view "${tbl.name}"`, st.offset + 1, '55000')
      const filters = m[3] ? parseWhere(m[3], tbl.columns, st.offset + text.toLowerCase().lastIndexOf('where') + 6, sql) : []
      const sets = m[2].split(',').map((s) => {
        const [k, v] = s.split('=')
        const ci = tbl.columns.findIndex((c) => c.name === unquote(k ?? ''))
        if (ci === -1) throw sqlError(`column "${unquote(k ?? '')}" of relation "${tbl.name}" does not exist`, st.offset + text.indexOf(k) + 1, '42703')
        const raw = (v ?? '').trim()
        const val: CellValue = /^null$/i.test(raw) ? null : /^-?\d+(\.\d+)?$/.test(raw) ? Number(raw) : /^(true|false)$/i.test(raw) ? raw.toLowerCase() === 'true' : literal(raw)
        return { ci, val }
      })
      let n = 0
      for (const row of rowsOf(tbl)) {
        if (filters.every((f) => matchFilter(row[tbl.columns.findIndex((c) => c.name === f.column)], f))) {
          sets.forEach(({ ci, val }) => (row[ci] = val))
          n++
        }
      }
      return done({ columns: [], rows: [], rowsAffected: n, truncated: false, notice: null })
    }

    if (firstWord === 'delete') {
      const m = text.match(/^delete\s+from\s+([\w"`.]+)(?:\s+where\s+(.+))?$/is)
      if (!m) throw sqlError('syntax error at or near "delete"', st.offset + 1, '42601')
      const tbl = resolveTable(m[1], text.indexOf(m[1]))
      const filters = m[2] ? parseWhere(m[2], tbl.columns, st.offset + text.toLowerCase().lastIndexOf('where') + 6, sql) : []
      const rows = rowsOf(tbl)
      const keep = rows.filter((row) => !filters.every((f) => matchFilter(row[tbl.columns.findIndex((c) => c.name === f.column)], f)))
      const n = rows.length - keep.length
      tbl.rows = keep
      tbl.count = keep.length
      return done({ columns: [], rows: [], rowsAffected: n, truncated: false, notice: null })
    }

    if (firstWord === 'insert') {
      const m = text.match(/^insert\s+into\s+([\w"`.]+)/i)
      if (!m) throw sqlError('syntax error at or near "insert"', st.offset + 1, '42601')
      resolveTable(m[1], text.indexOf(m[1]))
      const n = Math.max(1, (text.match(/\)\s*,\s*\(/g)?.length ?? 0) + 1)
      return done({ columns: [], rows: [], rowsAffected: n, truncated: false, notice: null })
    }

    if (firstWord === 'drop' || firstWord === 'truncate') {
      const m = text.match(/^(?:drop\s+table|truncate(?:\s+table)?)\s+(?:if\s+exists\s+)?([\w"`.]+)/i)
      if (m) {
        const tbl = resolveTable(m[1], text.indexOf(m[1]))
        if (firstWord === 'drop') db.tables = db.tables.filter((x) => x !== tbl)
        else {
          tbl.rows = []
          tbl.count = 0
        }
      }
      return done({ columns: [], rows: [], rowsAffected: firstWord === 'truncate' ? 0 : null, truncated: false, notice: firstWord === 'drop' ? 'DROP TABLE' : 'TRUNCATE TABLE' })
    }

    if (['create', 'alter', 'begin', 'commit', 'rollback', 'set', 'grant', 'revoke', 'vacuum', 'analyze', 'use', 'refresh'].includes(firstWord)) {
      return done({ columns: [], rows: [], rowsAffected: null, truncated: false, notice: `${text.split(/\s+/).slice(0, 2).join(' ').toUpperCase()}` })
    }

    if (firstWord === 'show') {
      return done({ columns: [{ name: 'Tables_in_' + db.name, dataType: null }], rows: db.tables.map((t) => [t.name]), rowsAffected: null, truncated: false, notice: null })
    }

    const word = text.match(/^\S+/)?.[0] ?? text
    throw sqlError(srv.engine === 'postgres' ? `syntax error at or near "${word}"` : `You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '${word}' at line 1`, st.offset + 1, srv.engine === 'postgres' ? '42601' : '1064')
  }

  async function runSql(srv: MServer, dbName: string, sql: string, src: DataSource, opts: { maxRows?: number; confirmDestructive?: boolean } = {}, cancelKey = src.id): Promise<QueryResult> {
    const db = findDb(srv, dbName)
    const stmts = splitStatements(sql)
    if (!stmts.length) return { ok: false, sets: [], error: { message: 'Nothing to run — the editor is empty', position: null, code: null } }
    if (!opts.confirmDestructive) {
      const flagged = stmts.filter((s) => destructiveReason(s.text))
      if (flagged.length) {
        if (src.readOnly) return { ok: false, sets: [], error: { message: `"${src.name}" is read-only in DevFlow — writes are refused`, position: null, code: 'READ_ONLY' } }
        return { ok: false, sets: [], needsConfirmation: { reason: destructiveReason(flagged[0].text) as string, statements: flagged.map((s) => s.text) } }
      }
    }
    const sets: QueryResultSet[] = []
    for (const st of stmts) {
      try {
        sets.push(await runStatement(srv, db, st, sql, src, opts.maxRows ?? 1000, cancelKey))
      } catch (e) {
        const err = e as MockError & { position?: number | null; code?: string | null }
        return { ok: false, sets, error: { message: err.message, position: err.position ?? null, code: err.code ?? null } }
      }
    }
    return { ok: true, sets }
  }

  // ---------------------------------------------------------------- shells

  function shellFor(src: DataSource, srv: MServer | null, database: string | null) {
    const eng = src.engine
    if (eng === 'redis') {
      return openMockShell({
        banner: `\x1b[90m# redis-cli connected to ${src.host}:${src.port} (${src.containerName ?? src.name})\x1b[0m`,
        prompt: `${src.host}:${src.port}> `,
        respond: (line) => {
          const [cmd, ...args] = line.trim().split(/\s+/)
          const k = (cmd ?? '').toLowerCase()
          if (!k) return null
          if (k === 'exit' || k === 'quit') return 'exit'
          if (k === 'ping') return 'PONG'
          if (k === 'dbsize') return `(integer) ${redis[0].length}`
          if (k === 'keys') {
            const re = likeRe((args[0] ?? '*').replace(/\*/g, '%').replace(/\?/g, '_'), false)
            return redis[0].filter((x) => re.test(x.key)).slice(0, 20).map((x, i) => `${i + 1}) "${x.key}"`).join('\n') || '(empty array)'
          }
          if (k === 'get') {
            const it = redis[0].find((x) => x.key === args[0])
            return it ? (it.type === 'string' ? `"${String(it.value)}"` : '(error) WRONGTYPE Operation against a key holding the wrong kind of value') : '(nil)'
          }
          if (k === 'ttl') return `(integer) ${redis[0].find((x) => x.key === args[0])?.ttl ?? -1}`
          if (k === 'info') return '# Server\nredis_version:7.4.1\nredis_mode:standalone\nuptime_in_days:3'
          return `(error) ERR unknown command '${cmd}'`
        },
      })
    }
    if (eng === 'mongodb') {
      let cur = database ?? 'test'
      return openMockShell({
        banner: `Current Mongosh Log ID:\t${hex(Math.random, 24)}\nConnecting to:\t\tmongodb://127.0.0.1:27017/${cur}\nUsing MongoDB:\t\t7.0.14\nUsing Mongosh:\t\t2.3.2`,
        prompt: () => `${cur}> `,
        respond: (line) => {
          const l = line.trim()
          if (!l) return null
          if (l === 'exit' || l === 'quit()' || l === '.exit') return 'exit'
          if (l === 'show dbs') return Object.keys(mongo).map((d) => `${d.padEnd(12)} ${(Math.random() * 4 + 0.04).toFixed(2)} MiB`).join('\n')
          if (l === 'show collections') return (mongo[cur]?.collections ?? []).map((c) => c.name).join('\n')
          const use = l.match(/^use\s+(\w+)/)
          if (use) {
            cur = use[1]
            return `switched to db ${cur}`
          }
          const cnt = l.match(/^db\.(\w+)\.(countDocuments|count)\(\)/)
          if (cnt) return String(mongo[cur]?.collections.find((c) => c.name === cnt[1])?.docs.length ?? 0)
          return `MongoshInvalidInputError: [COMMON-10001] '${l}' is not supported in the preview shell`
        },
      })
    }
    if (eng === 'sqlite') {
      return openMockShell({
        banner: `SQLite version 3.46.1 2024-08-13\nEnter ".help" for usage hints.\nConnected to ${src.filePath}`,
        prompt: 'sqlite> ',
        respond: (line) => {
          const l = line.trim()
          if (!l) return null
          if (l === '.quit' || l === '.exit') return 'exit'
          if (l === '.tables') return (srv?.databases[0].tables ?? []).map((t) => t.name).join('  ')
          if (l === '.help') return '.tables   List names of tables\n.quit     Exit this program'
          return 'Parse error: use .tables in the preview shell'
        },
      })
    }
    const mysql = eng === 'mysql' || eng === 'mariadb'
    let dbName = database ?? src.database ?? srv?.databases.find((d) => !d.isSystem)?.name ?? ''
    const banner = mysql
      ? `Welcome to the ${eng === 'mariadb' ? 'MariaDB' : 'MySQL'} monitor.  Commands end with ; or \\g.\nServer version: ${srv?.version ?? ''}\n\nType 'help;' or '\\h' for help.`
      : `psql (16.4)\nType "help" for help.`
    const prompt = () => (mysql ? `${eng === 'mariadb' ? 'MariaDB' : 'mysql'} [${dbName || '(none)'}]> ` : `${dbName}=# `)
    let buffer = ''
    const id = openMockShell({
      banner,
      prompt,
      respond: (line) => {
        const l = line.trim()
        if (!l && !buffer) return null
        if (/^(\\q|exit|quit)$/i.test(l)) return 'exit'
        if (!mysql && l === '\\l') return asciiTable(['Name', 'Owner', 'Encoding'], (srv?.databases ?? []).map((d) => [d.name, d.owner ?? '', d.encoding ?? '']))
        if (!mysql && l === '\\dt') {
          const db = srv?.databases.find((d) => d.name === dbName)
          return asciiTable(['Schema', 'Name', 'Type', 'Owner'], (db?.tables ?? []).map((t) => [t.schema ?? '', t.name, t.kind === 'table' ? 'table' : t.kind, db?.owner ?? '']))
        }
        const conn = l.match(/^(?:\\c|use)\s+(\w+);?$/i)
        if (conn) {
          if (!srv?.databases.some((d) => d.name === conn[1])) return mysql ? `ERROR 1049 (42000): Unknown database '${conn[1]}'` : `FATAL:  database "${conn[1]}" does not exist`
          dbName = conn[1]
          return mysql ? 'Database changed' : `You are now connected to database "${dbName}" as user "${src.user}".`
        }
        buffer += (buffer ? ' ' : '') + l
        if (!buffer.endsWith(';')) return null
        const sqlText = buffer
        buffer = ''
        if (!srv) return 'ERROR: not connected'
        return runSql(srv, dbName, sqlText, src, { maxRows: 25, confirmDestructive: true }).then((res) =>
          res.ok
            ? res.sets
                .map((st) =>
                  st.columns.length
                    ? asciiTable(st.columns.map((c) => c.name), st.rows.map((r) => r.map((v) => (v == null ? null : typeof v === 'object' ? v.value : String(v)))))
                    : st.rowsAffected != null
                      ? `${/^update/i.test(st.statement) ? 'UPDATE' : /^delete/i.test(st.statement) ? 'DELETE' : 'INSERT 0'} ${st.rowsAffected}`
                      : (st.notice ?? 'OK'),
                )
                .join('\n')
            : `ERROR:  ${res.error?.message ?? 'failed'}`,
        )
      },
    })
    return id
  }

  // ---------------------------------------------------------------- mongo filter

  function getPath(doc: unknown, path: string): unknown {
    return path.split('.').reduce<unknown>((o, k) => (o && typeof o === 'object' ? (o as Record<string, unknown>)[k] : undefined), doc)
  }
  function scalar(v: unknown): unknown {
    if (v && typeof v === 'object') {
      const o = v as Record<string, unknown>
      if ('$oid' in o) return o.$oid
      if ('$date' in o) return Date.parse(String(o.$date))
    }
    return v
  }
  function mongoMatch(doc: unknown, filter: Record<string, unknown>): boolean {
    return Object.entries(filter).every(([k, cond]) => {
      if (k === '$or' && Array.isArray(cond)) return cond.some((c) => mongoMatch(doc, c as Record<string, unknown>))
      if (k === '$and' && Array.isArray(cond)) return cond.every((c) => mongoMatch(doc, c as Record<string, unknown>))
      const raw = getPath(doc, k)
      const v = Array.isArray(raw) ? raw.map(scalar) : scalar(raw)
      if (cond && typeof cond === 'object' && !Array.isArray(cond) && Object.keys(cond).some((x) => x.startsWith('$')) && !('$oid' in (cond as object)) && !('$date' in (cond as object))) {
        return Object.entries(cond as Record<string, unknown>).every(([op, arg]) => {
          const a = scalar(arg)
          const val = v as number
          switch (op) {
            case '$gt':
              return val > (a as number)
            case '$gte':
              return val >= (a as number)
            case '$lt':
              return val < (a as number)
            case '$lte':
              return val <= (a as number)
            case '$ne':
              return v !== a
            case '$in':
              return Array.isArray(arg) && arg.map(scalar).some((x) => (Array.isArray(v) ? v.includes(x) : v === x))
            case '$nin':
              return Array.isArray(arg) && !arg.map(scalar).some((x) => v === x)
            case '$exists':
              return (raw !== undefined) === !!arg
            case '$regex':
              return typeof v === 'string' && new RegExp(String(arg), String((cond as Record<string, unknown>).$options ?? '')).test(v)
            case '$options':
              return true
            default:
              throw new MockError(`unknown operator: ${op}`)
          }
        })
      }
      const want = scalar(cond)
      return Array.isArray(v) ? v.includes(want) : v === want
    })
  }
  function parseJsonArg(text: string | null | undefined, what: string): Record<string, unknown> | null {
    const t = (text ?? '').trim()
    if (!t) return null
    try {
      let v: unknown
      try {
        v = JSON.parse(t) as unknown
      } catch {
        // tolerate shell-style unquoted keys: {status: "draft"}
        v = JSON.parse(t.replace(/([{,]\s*)([A-Za-z_$][\w.$]*)\s*:/g, '$1"$2":').replace(/'/g, '"')) as unknown
      }
      if (!v || typeof v !== 'object' || Array.isArray(v)) throw new Error('must be an object')
      return v as Record<string, unknown>
    } catch (e) {
      throw new MockError(`Invalid ${what}: ${(e as Error).message}`)
    }
  }

  // ================================================================ API

  return {
    dataSources: async () => (await sources()).list,
    dataRescan: async () => {
      await wait(jitter(500, 900))
      return (await sources()).list
    },
    dataAddSqlite: async () => {
      // the desktop app opens a file picker; the preview adds one demo file once
      await wait(250)
      if (sqliteExtra) return null
      sqliteExtra = { id: 'file:9b7e44d2', engine: 'sqlite', origin: 'file', name: 'analytics.sqlite', host: null, port: null, user: null, hasPassword: false, database: 'main', filePath: 'C:\\dev\\vite-portfolio\\data\\analytics.sqlite', status: 'running', version: '3.46.1', containerId: null, containerName: null, image: null, serviceName: null, connectionId: null, projectIds: ['mock-2'], canStart: false, readOnly: false }
      cache = null
      return { ...sqliteExtra }
    },
    dataConnect: async (id, creds): Promise<ConnectResult> => {
      await wait(jitter(220, 520))
      let r: { def: SourceDef; src: DataSource }
      try {
        r = await getDef(id)
      } catch (e) {
        return { ok: false, error: (e as Error).message }
      }
      const { def, src } = r
      const gateMsg = remoteGate(def)
      if (gateMsg) return { ok: false, error: gateMsg }
      if (def.hostId) {
        await wait(jitter(200, 400)) // opening the SSH port forward
        remote.openTunnel(def.hostId, src.origin === 'remote' && src.containerName ? `172.18.0.${4 + (src.containerName.length % 20)}:${src.port}` : `127.0.0.1:${src.port}`, `data:${id}`)
      }
      if (src.status === 'stopped') {
        return {
          ok: false,
          error:
            src.origin === 'docker'
              ? `Connection refused — container "${src.containerName}" is not running. Start it to connect.`
              : `Can't connect to MySQL server on '127.0.0.1:${src.port}' (10061) — the ${src.serviceName} service is stopped.`,
        }
      }
      if (def.needsAuth && !remembered.has(id)) {
        const pw = creds?.password ?? ''
        if (!pw) return { ok: false, needsCredentials: true, error: `Access denied for user '${creds?.user || src.user}'@'localhost' (using password: NO)` }
        if (pw === 'wrong') return { ok: false, needsCredentials: true, error: `Access denied for user '${creds?.user || src.user}'@'localhost' (using password: YES)` }
        if (creds?.remember) remembered.add(id)
      }
      connected.add(id)
      const srv = def.server()
      const version = srv ? srv.version.replace(/^PostgreSQL (\S+).*/, '$1') : src.engine === 'redis' ? '7.4.1' : src.engine === 'mongodb' ? '7.0.14' : (src.version ?? '')
      return { ok: true, serverVersion: version, latencyMs: Math.round(jitter(1, 14) * 10) / 10 }
    },
    dataDisconnect: async (id) => {
      connected.delete(id)
      const def = cache?.defs.get(id)
      if (def?.hostId) remote.closeTunnel(def.hostId, `data:${id}`)
    },
    dataForgetCredentials: async (id) => {
      const had = remembered.delete(id)
      connected.delete(id)
      return had ? { ok: true } : { ok: false, error: 'No remembered credentials for this source' }
    },
    dataSetReadOnly: async (id, on) => {
      if (on) readOnly.add(id)
      else readOnly.delete(id)
      return { ok: true }
    },
    dataStartSource: async (id) => {
      const { src } = await getDef(id)
      if (src.origin === 'docker' && src.containerName) {
        const res = await docker.startContainer(src.containerName)
        cache = null
        return res
      }
      if (src.origin === 'service' && src.serviceName) {
        await wait(1400)
        services[src.serviceName] = 'running'
        cache = null
        return { ok: true }
      }
      return { ok: false, error: 'This source cannot be started from DevFlow' }
    },
    dataServerInfo: async (id): Promise<ServerInfo> => {
      const { def, src } = await ensureLive(id)
      await wait(jitter(80, 200))
      const srv = def.server()
      if (src.engine === 'redis') {
        return { engine: 'redis', version: '7.4.1', uptimeSecs: 3 * 86400 + 4000, connections: 7, maxConnections: 10000, dataSizeBytes: 3.2 * MB, details: [{ label: 'Mode', value: 'standalone' }, { label: 'Used memory', value: '3.18 MB' }, { label: 'Peak memory', value: '4.02 MB' }, { label: 'Keys (db0)', value: String(redis[0].length) }, { label: 'Expiring keys', value: String(redis[0].filter((k) => k.ttl != null).length) }, { label: 'Eviction policy', value: 'noeviction' }, { label: 'Persistence', value: 'RDB every 60s' }, { label: 'Hit rate', value: '96.4%' }] }
      }
      if (src.engine === 'mongodb') {
        return { engine: 'mongodb', version: '7.0.14', uptimeSecs: (Date.now() - mongoStarted) / 1000, connections: 12, maxConnections: 838_860, dataSizeBytes: 6.1 * MB, details: [{ label: 'Storage engine', value: 'wiredTiger' }, { label: 'Replica set', value: '—' }, { label: 'Collections', value: String(Object.values(mongo).reduce((n, d) => n + d.collections.length, 0)) }, { label: 'Documents', value: String(Object.values(mongo).reduce((n, d) => n + d.collections.reduce((m, c) => m + c.docs.length, 0), 0)) }, { label: 'Cache used', value: '24.6 MB' }] }
      }
      if (!srv) throw new MockError('Unsupported source')
      const size = srv.databases.reduce((n, d) => n + dbSize(d), 0)
      const pg = srv.engine === 'postgres'
      const details = pg
        ? [
            { label: 'shared_buffers', value: '128MB' },
            { label: 'work_mem', value: '4MB' },
            { label: 'max_wal_size', value: '1GB' },
            { label: 'TimeZone', value: 'UTC' },
            { label: 'Cache hit ratio', value: '99.21%' },
            { label: 'Transactions committed', value: '1,284,903' },
            { label: 'Deadlocks', value: '0' },
            { label: 'Data directory', value: '/var/lib/postgresql/data' },
          ]
        : srv.engine === 'sqlite'
          ? [
              { label: 'Journal mode', value: 'wal' },
              { label: 'Page size', value: '4096 bytes' },
              { label: 'Foreign keys', value: 'on' },
              { label: 'File', value: src.filePath ?? '' },
            ]
          : [
              { label: 'innodb_buffer_pool_size', value: '128M' },
              { label: 'character_set_server', value: 'utf8mb4' },
              { label: 'collation_server', value: srv.engine === 'mariadb' ? 'utf8mb4_uca1400_ai_ci' : 'utf8mb4_0900_ai_ci' },
              { label: 'sql_mode', value: 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION' },
              { label: 'Queries / sec', value: '42.7' },
              { label: 'Slow queries', value: '3' },
            ]
      return {
        engine: srv.engine,
        version: srv.version,
        uptimeSecs: srv.engine === 'sqlite' ? null : (Date.now() - srv.startedAt) / 1000,
        connections: srv.engine === 'sqlite' ? null : int(Math.random, 4, 18),
        maxConnections: srv.engine === 'sqlite' ? null : srv.maxConnections,
        dataSizeBytes: size,
        details,
      }
    },
    dataDatabases: async (id): Promise<DbInfo[]> => {
      const { def, src } = await ensureLive(id)
      await wait(jitter(90, 260))
      if (src.engine === 'redis') {
        return [0, 1].map((n) => ({ name: `db${n}`, sizeBytes: redis[n].length * 410, tableCount: redis[n].length, owner: null, encoding: null, isSystem: false }))
      }
      if (src.engine === 'mongodb') {
        return Object.entries(mongo).map(([name, d]) => ({ name, sizeBytes: d.collections.reduce((n, c) => n + c.docs.length * 380, 0) + 40960, tableCount: d.collections.length, owner: null, encoding: null, isSystem: d.isSystem }))
      }
      const srv = def.server() as MServer
      return srv.databases.map((d) => ({ name: d.name, sizeBytes: dbSize(d), tableCount: d.tables.length, owner: d.owner, encoding: d.encoding, isSystem: d.isSystem }))
    },
    dataSchema: async (id, database): Promise<SchemaNode[]> => {
      const { def, src } = await ensureLive(id)
      await wait(jitter(120, 320))
      if (src.engine === 'redis') {
        const n = Number(database.replace(/\D/g, '')) || 0
        return [{ name: '', objects: [{ schema: null, name: database, kind: 'keyspace', rowsEstimate: redis[n]?.length ?? 0, sizeBytes: null, comment: null }] }]
      }
      if (src.engine === 'mongodb') {
        const d = mongo[database]
        if (!d) throw new MockError(`database ${database} not found`)
        return [{ name: '', objects: d.collections.map((c) => ({ schema: null, name: c.name, kind: 'collection' as ObjectKind, rowsEstimate: c.docs.length, sizeBytes: c.docs.length * 380, comment: null })) }]
      }
      const srv = def.server() as MServer
      const db = findDb(srv, database)
      if (srv.engine === 'postgres') {
        const names = [...new Set(['public', ...db.tables.map((t) => t.schema ?? 'public')])]
        const schemas = names.map((name) => ({ name, objects: db.tables.filter((t) => (t.schema ?? 'public') === name).map(objectOf) }))
        // catalog schemas, like a real server returns them
        schemas.push({ name: 'information_schema', objects: [{ schema: 'information_schema', name: 'columns', kind: 'view', rowsEstimate: null, sizeBytes: null, comment: null }, { schema: 'information_schema', name: 'tables', kind: 'view', rowsEstimate: null, sizeBytes: null, comment: null }] })
        schemas.push({ name: 'pg_catalog', objects: [{ schema: 'pg_catalog', name: 'pg_class', kind: 'table', rowsEstimate: 412, sizeBytes: 98304, comment: null }, { schema: 'pg_catalog', name: 'pg_stat_activity', kind: 'view', rowsEstimate: null, sizeBytes: null, comment: null }] })
        return schemas
      }
      return [{ name: '', objects: db.tables.map(objectOf) }]
    },
    dataStructure: async (id, database, schema, object) => {
      const { srv } = await sqlServer(id)
      await wait(jitter(60, 180))
      const t = findTable(findDb(srv, database), schema, object)
      return structureOf(srv.engine, t)
    },
    dataRows: async (id, database, schema, object, req: RowsRequest) => {
      const { srv, src } = await sqlServer(id)
      const t0 = performance.now()
      const t = findTable(findDb(srv, database), schema, object)
      const all = rowsOf(t)
      const cols = t.columns
      let rows = all
      const filters = req.filters ?? []
      for (const f of filters) {
        const ci = cols.findIndex((c) => c.name === f.column)
        if (ci === -1) throw new MockError(`column "${f.column}" does not exist`)
        rows = rows.filter((row) => matchFilter(row[ci], f))
      }
      const q = (req.search ?? '').trim().toLowerCase()
      if (q) {
        const textCols = cols.map((c, i) => (/(char|text|json|uuid|enum|inet)/i.test(c.type) ? i : -1)).filter((i) => i >= 0)
        rows = rows.filter((row) => textCols.some((i) => (cellText(row[i]) ?? '').toLowerCase().includes(q)))
      }
      if (req.orderBy) {
        const ci = cols.findIndex((c) => c.name === req.orderBy)
        if (ci === -1) throw new MockError(`column "${req.orderBy}" does not exist`)
        const dir = req.orderDir === 'desc' ? -1 : 1
        rows = [...rows].sort((a, b) => compare(a[ci], b[ci]) * dir)
      }
      const page = rows.slice(req.offset, req.offset + req.limit)
      await wait(jitter(60, 220) + Math.min(200, rows.length / 50))
      const pk = cols.filter((c) => c.pk).map((c) => c.name)
      const reason = src.readOnly ? `"${src.name}" is read-only` : t.kind !== 'table' ? `${t.kind === 'view' ? 'Views' : 'Materialized views'} are read-only` : !pk.length ? 'No primary key — rows cannot be identified safely' : null
      return {
        columns: cols.map((c) => ({ name: c.name, dataType: c.type })),
        rows: page.map((r) => [...r]),
        total: t.slowCount && !filters.length && !q ? null : rows.length,
        tookMs: Math.round((performance.now() - t0 + jitter(1, 9)) * 10) / 10,
        primaryKey: pk,
        editable: reason == null,
        reasonNotEditable: reason,
      }
    },
    dataEdit: async (id, database, schema, object, edits) => {
      const { srv, src } = await sqlServer(id)
      await wait(jitter(150, 400))
      if (src.readOnly) return { ok: false, affected: 0, error: `"${src.name}" is read-only in DevFlow` }
      const t = findTable(findDb(srv, database), schema, object)
      const cols = t.columns
      const rows = rowsOf(t)
      const mysql = srv.engine === 'mysql' || srv.engine === 'mariadb'
      const q = (s: string) => (mysql ? `\`${s}\`` : `"${s}"`)
      const full = mysql || srv.engine === 'sqlite' ? q(t.name) : `${q(t.schema ?? 'public')}.${q(t.name)}`
      const lit = (v: CellValue) => (v == null ? 'NULL' : typeof v === 'number' ? String(v) : typeof v === 'boolean' ? (v ? 'TRUE' : 'FALSE') : `'${(typeof v === 'object' ? v.value : v).replace(/'/g, "''")}'`)
      const keyMatch = (row: CellValue[], key: Record<string, CellValue>) => Object.entries(key).every(([k, v]) => compare(row[cols.findIndex((c) => c.name === k)], v) === 0)
      // validate everything first (all-or-nothing like a transaction)
      const sql: string[] = []
      const working = rows.map((r) => [...r])
      let affected = 0
      for (const e of edits) {
        if (e.kind === 'delete') {
          const i = working.findIndex((r) => keyMatch(r, e.key ?? {}))
          if (i === -1) return { ok: false, affected: 0, error: 'Row not found — it may have been changed or deleted by someone else. Refresh and try again.' }
          working.splice(i, 1)
          sql.push(`DELETE FROM ${full} WHERE ${Object.entries(e.key ?? {}).map(([k, v]) => `${q(k)} = ${lit(v)}`).join(' AND ')};`)
          affected++
        } else if (e.kind === 'update') {
          const row = working.find((r) => keyMatch(r, e.key ?? {}))
          if (!row) return { ok: false, affected: 0, error: 'Row not found — it may have been changed or deleted by someone else. Refresh and try again.' }
          for (const [k, v] of Object.entries(e.values ?? {})) {
            const ci = cols.findIndex((c) => c.name === k)
            if (ci === -1) return { ok: false, affected: 0, error: `column "${k}" does not exist` }
            if (v == null && !cols[ci].nullable) return { ok: false, affected: 0, error: `null value in column "${k}" of relation "${t.name}" violates not-null constraint` }
            if (cols[ci].unique && v != null && working.some((r) => r !== row && compare(r[ci], v) === 0)) return { ok: false, affected: 0, error: `duplicate key value violates unique constraint "${t.name}_${k}_key"\nDETAIL:  Key (${k})=(${cellText(v)}) already exists.` }
            row[ci] = v
          }
          sql.push(`UPDATE ${full} SET ${Object.entries(e.values ?? {}).map(([k, v]) => `${q(k)} = ${lit(v)}`).join(', ')} WHERE ${Object.entries(e.key ?? {}).map(([k, v]) => `${q(k)} = ${lit(v)}`).join(' AND ')};`)
          affected++
        } else {
          const vals = { ...(e.values ?? {}) }
          const row: CellValue[] = cols.map((c) => {
            if (c.name in vals) return vals[c.name]
            if (c.auto) {
              const ci = cols.indexOf(c)
              const next = working.reduce((m, r) => Math.max(m, typeof r[ci] === 'number' ? (r[ci] as number) : 0), 0) + 1
              vals[c.name] = next
              return next
            }
            if (c.def) return /now\(\)|CURRENT_TIMESTAMP/i.test(c.def) ? ts(Date.now()) : /^'?(\w+)'?/.test(c.def) ? (c.def.match(/^'?([\w.]+)'?/)?.[1] ?? null) : null
            return null
          })
          const missing = cols.find((c, i) => row[i] == null && !c.nullable && !c.def && !c.auto)
          if (missing) return { ok: false, affected: 0, error: `null value in column "${missing.name}" of relation "${t.name}" violates not-null constraint` }
          working.push(row)
          sql.push(`INSERT INTO ${full} (${Object.keys(e.values ?? {}).map(q).join(', ')}) VALUES (${Object.values(e.values ?? {}).map(lit).join(', ')});`)
          affected++
        }
      }
      t.rows = working
      t.count = working.length
      return { ok: true, affected, sql }
    },
    dataQuery: async (id, database, sql, opts) => {
      let srv: MServer
      let src: DataSource
      try {
        ;({ srv, src } = await sqlServer(id))
      } catch (e) {
        return { ok: false, sets: [], error: { message: (e as Error).message, position: null, code: null } }
      }
      cancelled.delete(id)
      await wait(jitter(40, 160))
      return runSql(srv, database, sql, src, opts ?? {})
    },
    dataCancel: async (id) => {
      cancelled.add(id)
      return { ok: true }
    },
    dataExport: async (id, database, schema, object, format) => {
      const { srv } = await sqlServer(id)
      const t = findTable(findDb(srv, database), schema, object)
      await wait(jitter(500, 1100))
      return { ok: true, path: `C:\\Users\\dev\\Downloads\\${t.name}.${format}`, rows: rowsOf(t).length }
    },
    dataCreateDatabase: async (id, name) => {
      const { srv, src } = await sqlServer(id)
      await wait(jitter(200, 500))
      if (src.readOnly) return { ok: false, error: `"${src.name}" is read-only in DevFlow` }
      if (!/^[A-Za-z_][\w$]{0,62}$/.test(name)) return { ok: false, error: 'Use letters, digits and underscores; start with a letter or underscore (max 63 characters).' }
      if (srv.databases.some((d) => d.name === name)) return { ok: false, error: srv.engine === 'postgres' ? `database "${name}" already exists` : `Can't create database '${name}'; database exists` }
      srv.databases.splice(srv.databases.filter((d) => !d.isSystem).length, 0, { ...emptyDb(name, src.user, false), encoding: srv.engine === 'postgres' ? 'UTF8' : 'utf8mb4' })
      return { ok: true }
    },
    dataDropDatabase: async (id, name) => {
      const { srv, src } = await sqlServer(id)
      await wait(jitter(300, 700))
      if (src.readOnly) return { ok: false, error: `"${src.name}" is read-only in DevFlow` }
      const db = srv.databases.find((d) => d.name === name)
      if (!db) return { ok: false, error: `database "${name}" does not exist` }
      if (db.isSystem) return { ok: false, error: `cannot drop system database "${name}"` }
      if (srv.engine === 'postgres' && name === 'postgres') return { ok: false, error: 'cannot drop the currently open database' }
      srv.databases = srv.databases.filter((d) => d !== db)
      return { ok: true }
    },
    dataUsers: async (id) => {
      const { def, src } = await ensureLive(id)
      await wait(jitter(100, 250))
      if (src.engine === 'redis') return [{ name: 'default', host: null, superuser: true, canLogin: true, roles: [], privileges: ['+@all ~*'] }]
      if (src.engine === 'mongodb') return [{ name: 'root', host: 'admin', superuser: true, canLogin: true, roles: ['root'], privileges: ['root on admin'] }, { name: 'blog_app', host: 'blog', superuser: false, canLogin: true, roles: ['readWrite'], privileges: ['readWrite on blog'] }]
      return (def.server() as MServer).users.map((u) => ({ ...u }))
    },
    dataCreateUser: async (id, user) => {
      const { srv, src } = await sqlServer(id)
      await wait(jitter(200, 450))
      if (src.readOnly) return { ok: false, error: `"${src.name}" is read-only in DevFlow` }
      if (!/^[A-Za-z_][\w.-]{0,62}$/.test(user.name)) return { ok: false, error: 'User names use letters, digits, ".", "-" and "_" and start with a letter.' }
      if (user.password.length < 8) return { ok: false, error: 'Password must be at least 8 characters.' }
      if (srv.users.some((u) => u.name === user.name)) return { ok: false, error: srv.engine === 'postgres' ? `role "${user.name}" already exists` : `Operation CREATE USER failed for '${user.name}'@'%'` }
      const access = user.access === 'all' ? 'ALL' : user.access === 'readwrite' ? 'SELECT, INSERT, UPDATE, DELETE' : 'SELECT'
      srv.users.push({ name: user.name, host: srv.engine === 'postgres' ? null : '%', superuser: false, canLogin: true, roles: [], privileges: user.database ? [`${access} on ${user.database}${user.access === 'all' ? '' : '.*'}`] : [] })
      return { ok: true }
    },
    dataOpenShell: async (id, database) => {
      try {
        const { def, src } = await ensureLive(id)
        await wait(300)
        return { ok: true, sessionId: shellFor(src, def.server(), database ?? null) }
      } catch (e) {
        return { ok: false, error: (e as Error).message }
      }
    },
    dataRedisScan: async (id, db, pattern, cursor, count) => {
      await ensureLive(id)
      await wait(jitter(40, 140))
      const keys = redis[db] ?? []
      const start = Number(cursor) || 0
      const end = Math.min(keys.length, start + Math.max(1, count))
      const re = likeRe((pattern || '*').replace(/%/g, '\\%').replace(/\*/g, '%').replace(/\?/g, '_'), false)
      const out: RedisKey[] = keys.slice(start, end).filter((k) => re.test(k.key)).map((k) => ({ key: k.key, type: k.type, ttl: k.ttl }))
      const done = end >= keys.length
      return { keys: out, cursor: done ? '0' : String(end), done }
    },
    dataRedisGet: async (id, db, key) => {
      await ensureLive(id)
      await wait(jitter(30, 90))
      const k = (redis[db] ?? []).find((x) => x.key === key)
      if (!k) throw new MockError(`Key "${key}" no longer exists (expired or deleted)`)
      const CAP = 100
      let value = k.value
      let truncated = false
      if (Array.isArray(value) && value.length > CAP) {
        value = value.slice(0, CAP)
        truncated = true
      }
      return { key: k.key, type: k.type, ttl: k.ttl, value, truncated }
    },
    dataRedisDelete: async (id, db, keys) => {
      const { src } = await ensureLive(id)
      await wait(jitter(60, 180))
      if (src.readOnly) return { ok: false, error: `"${src.name}" is read-only in DevFlow` }
      const before = (redis[db] ?? []).length
      redis[db] = (redis[db] ?? []).filter((k) => !keys.includes(k.key))
      return { ok: true, deleted: before - redis[db].length }
    },
    dataMongoFind: async (id, database, collection, req: MongoFindRequest) => {
      await ensureLive(id)
      const t0 = performance.now()
      const coll = mongo[database]?.collections.find((c) => c.name === collection)
      if (!coll) throw new MockError(`ns not found: ${database}.${collection}`)
      const filter = parseJsonArg(req.filter, 'filter') ?? {}
      const sort = parseJsonArg(req.sort, 'sort')
      const projection = parseJsonArg(req.projection, 'projection')
      let docs = coll.docs.filter((d) => mongoMatch(d, filter))
      if (sort) {
        const entries = Object.entries(sort)
        docs = [...docs].sort((a, b) => {
          for (const [k, dir] of entries) {
            const va = scalar(getPath(a, k)) as number | string
            const vb = scalar(getPath(b, k)) as number | string
            if (va === vb) continue
            return (va > vb ? 1 : -1) * (Number(dir) < 0 ? -1 : 1)
          }
          return 0
        })
      }
      const total = docs.length
      docs = docs.slice(req.skip, req.skip + req.limit)
      if (projection) {
        const include = Object.entries(projection).filter(([, v]) => v).map(([k]) => k)
        const exclude = Object.entries(projection).filter(([, v]) => !v).map(([k]) => k)
        docs = docs.map((d) => {
          if (include.length) {
            const o: Record<string, unknown> = {}
            if (!exclude.includes('_id')) o._id = d._id
            for (const k of include) if (getPath(d, k) !== undefined) o[k] = getPath(d, k)
            return o
          }
          const o = { ...d }
          for (const k of exclude) delete o[k]
          return o
        })
      }
      await wait(jitter(50, 160))
      return { docs: docs.map((d) => JSON.stringify(d, null, 2)), total, tookMs: Math.round((performance.now() - t0 + jitter(1, 8)) * 10) / 10 }
    },
  }
}

/** Merges the Data workspace mock (explorer + docker + simulated shells) into the base browser mock. */
/**
 * Every docker* call goes to the engine selected with dockerSetContext:
 * this computer, or the Docker daemon of a connected remote host.
 */
function routeDocker(local: DockerApi, remote: RemoteMock): DockerApi {
  const routed: Record<string, unknown> = {}
  for (const key of Object.keys(local) as (keyof DockerApi)[]) {
    if (key.startsWith('on')) {
      // events: listen to every engine (ids never collide)
      routed[key] = (cb: (...args: unknown[]) => void) => {
        const offs = [local, ...remote.engines()].map((e) => (e[key] as unknown as (c: typeof cb) => () => void)(cb))
        return () => offs.forEach((off) => off())
      }
    } else if (key === 'dockerFollowLogs') {
      // stop a follower on every engine (it may have been started before an engine switch);
      // ids never collide, so the other engines ignore it
      routed[key] = async (id: string, on: boolean) => {
        if (on) {
          const ctx = remote.context()
          return (ctx ? remote.docker(ctx) : local).dockerFollowLogs(id, true)
        }
        await Promise.all([local, ...remote.engines()].map((e) => e.dockerFollowLogs(id, false)))
      }
    } else {
      routed[key] = (...args: unknown[]) => {
        const ctx = remote.context()
        const engine = ctx ? remote.docker(ctx) : local
        return (engine[key] as unknown as (...a: unknown[]) => unknown)(...args)
      }
    }
  }
  return routed as unknown as DockerApi
}

/** Merges the Data workspace mock (explorer + docker + remote hosts + simulated shells) into the base browser mock. */
export function attachDataMock<B extends TermApiSlice & { listConnections(): Promise<DbConnection[]> }>(base: B): B & DataApi & RemoteMock['api'] {
  const docker = createDockerMock()
  const remote = createRemoteMock()
  const explorer = createExplorerMock(docker, base, remote)
  return { ...base, ...wrapTerminal(base), ...routeDocker(docker.api, remote), ...remote.api, ...explorer }
}
