/**
 * Formatting helpers for the Data workspace (Explorer + Containers).
 * Precise, locale-aware numbers — a DB client has to show exact counts.
 */
import type { DbEngine } from '../shared/data'

const nf = new Intl.NumberFormat('en-US')

/** 1 234 567 → "1,234,567" */
export function fmtInt(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n)) return '—'
  return nf.format(Math.round(n))
}

/** 1 234 567 → "1.2M", 12 345 → "12.3K" (exact under 10 000) */
export function fmtCompact(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n)) return '—'
  const a = Math.abs(n)
  if (a < 10_000) return nf.format(Math.round(n))
  if (a < 1_000_000) return `${(n / 1000).toFixed(a < 100_000 ? 1 : 0)}K`
  if (a < 1_000_000_000) return `${(n / 1_000_000).toFixed(a < 100_000_000 ? 1 : 0)}M`
  return `${(n / 1_000_000_000).toFixed(1)}B`
}

/** Binary units, 3 significant digits: 1536 → "1.50 KB", 0 → "0 B" */
export function fmtBytes(n: number | null | undefined, opts: { digits?: number } = {}): string {
  if (n == null || !Number.isFinite(n)) return '—'
  if (n === 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']
  const neg = n < 0
  let v = Math.abs(n)
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  const digits = opts.digits ?? (i === 0 ? 0 : v >= 100 ? 0 : v >= 10 ? 1 : 2)
  return `${neg ? '-' : ''}${v.toFixed(digits)} ${units[i]}`
}

/** Bytes per second → "1.2 MB/s" */
export function fmtRate(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec < 1) return '0 B/s'
  return `${fmtBytes(bytesPerSec)}/s`
}

/** 93784 → "1d 2h", 3725 → "1h 2m", 42 → "42s" */
export function fmtUptime(secs: number | null | undefined): string {
  if (secs == null || !Number.isFinite(secs)) return '—'
  const s = Math.max(0, Math.floor(secs))
  const d = Math.floor(s / 86400)
  const h = Math.floor((s % 86400) / 3600)
  const m = Math.floor((s % 3600) / 60)
  if (d > 0) return `${d}d ${h}h`
  if (h > 0) return `${h}h ${m}m`
  if (m > 0) return `${m}m ${s % 60}s`
  return `${s}s`
}

/** 0.4 → "0.4 ms", 12 → "12 ms", 1530 → "1.53 s" */
export function fmtMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return '—'
  if (ms < 1) return `${ms.toFixed(1)} ms`
  if (ms < 1000) return `${Math.round(ms)} ms`
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)} s`
  return fmtUptime(ms / 1000)
}

export function fmtPercent(v: number | null | undefined, digits = 1): string {
  if (v == null || !Number.isFinite(v)) return '—'
  return `${v.toFixed(digits)}%`
}

/** "2026-11-30 14:02:11" in local time */
export function fmtDateTime(ts: number | null | undefined): string {
  if (ts == null || !Number.isFinite(ts) || ts <= 0) return '—'
  const d = new Date(ts)
  const p = (x: number) => String(x).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
}

/** "3 minutes ago" style, coarse */
export function fmtAgo(ts: number | null | undefined): string {
  if (ts == null || !Number.isFinite(ts) || ts <= 0) return '—'
  const s = Math.round((Date.now() - ts) / 1000)
  if (s < 0) return 'just now'
  if (s < 45) return 'just now'
  if (s < 90) return '1 minute ago'
  const m = Math.round(s / 60)
  if (m < 60) return `${m} minutes ago`
  const h = Math.round(m / 60)
  if (h < 2) return '1 hour ago'
  if (h < 24) return `${h} hours ago`
  const d = Math.round(h / 24)
  if (d < 2) return 'yesterday'
  if (d < 30) return `${d} days ago`
  const mo = Math.round(d / 30)
  if (mo < 12) return `${mo} month${mo > 1 ? 's' : ''} ago`
  const y = Math.round(mo / 12)
  return `${y} year${y > 1 ? 's' : ''} ago`
}

// ---------------------------------------------------------------- engines

export interface EngineMeta {
  label: string
  /** short label for chips */
  short: string
  /** CSS colour expression (theme-aware token) */
  color: string
  /** SQL-speaking engine (Explorer opens Query tabs) */
  sql: boolean
  /** identifier quote char for generated SQL */
  quote: '"' | '`'
  defaultPort: number | null
}

export const ENGINES: Record<DbEngine, EngineMeta> = {
  postgres: { label: 'PostgreSQL', short: 'Postgres', color: 'var(--eng-postgres)', sql: true, quote: '"', defaultPort: 5432 },
  mysql: { label: 'MySQL', short: 'MySQL', color: 'var(--eng-mysql)', sql: true, quote: '`', defaultPort: 3306 },
  mariadb: { label: 'MariaDB', short: 'MariaDB', color: 'var(--eng-mariadb)', sql: true, quote: '`', defaultPort: 3306 },
  sqlite: { label: 'SQLite', short: 'SQLite', color: 'var(--eng-sqlite)', sql: true, quote: '"', defaultPort: null },
  mongodb: { label: 'MongoDB', short: 'Mongo', color: 'var(--eng-mongodb)', sql: false, quote: '"', defaultPort: 27017 },
  redis: { label: 'Redis', short: 'Redis', color: 'var(--eng-redis)', sql: false, quote: '"', defaultPort: 6379 },
}

export function engineMeta(engine: DbEngine | null | undefined): EngineMeta {
  return (engine && ENGINES[engine]) || ENGINES.postgres
}

/** Quote an identifier for the engine's dialect ("name" / `name`). */
export function quoteIdent(engine: DbEngine, name: string): string {
  const q = engineMeta(engine).quote
  return `${q}${name.split(q).join(q + q)}${q}`
}

/** Qualified object name for SQL: "schema"."table" (schema omitted when null/'' or MySQL db). */
export function qualifiedName(engine: DbEngine, schema: string | null, object: string): string {
  if (schema && engine !== 'mysql' && engine !== 'mariadb' && engine !== 'sqlite') {
    return `${quoteIdent(engine, schema)}.${quoteIdent(engine, object)}`
  }
  return quoteIdent(engine, object)
}

// ---------------------------------------------------------------- misc

/** Trigger a browser download of text content (logs, exports). */
export function downloadText(filename: string, text: string, mime = 'text/plain') {
  const blob = new Blob([text], { type: `${mime};charset=utf-8` })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  document.body.appendChild(a)
  a.click()
  a.remove()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

/** localStorage JSON helpers that never throw. */
export function readJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key)
    if (raw == null) return fallback
    return JSON.parse(raw) as T
  } catch {
    return fallback
  }
}

export function writeJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch {
    /* quota / private mode */
  }
}
