/**
 * Cell values: classification, rendering, editing conversions and
 * clipboard / export serialisation (CSV, JSON, SQL INSERT).
 */
import { memo } from 'react'
import { Binary, Braces, CalendarClock, CircleDot, Fingerprint, Hash, ToggleLeft, Type, type LucideIcon } from 'lucide-react'
import type { CellValue, DbEngine, ResultColumn } from '../../shared/data'
import { quoteIdent } from '../../lib/data-format'

export type ColCat = 'number' | 'text' | 'bool' | 'date' | 'json' | 'binary' | 'uuid' | 'other'

const RE = {
  number: /\b(int|integer|bigint|smallint|tinyint(?!\(1\))|mediumint|serial|bigserial|numeric|decimal|real|double|float|money|number|oid)\b/i,
  bool: /\b(bool|boolean|tinyint\(1\)|bit\(1\))\b/i,
  date: /\b(date|time|timestamp|timestamptz|datetime|year|interval)\b/i,
  json: /\b(json|jsonb|document|object|array)\b|\[\]$/i,
  binary: /\b(bytea|blob|binary|varbinary|longblob|mediumblob|tinyblob)\b/i,
  uuid: /\b(uuid|uniqueidentifier|objectid)\b/i,
  text: /\b(char|varchar|text|string|citext|enum|set|inet|cidr|macaddr|name|xml|tsvector)\b/i,
}

export function columnCategory(dataType: string | null | undefined, sample?: CellValue): ColCat {
  const t = dataType ?? ''
  if (t) {
    if (RE.bool.test(t)) return 'bool'
    if (RE.binary.test(t)) return 'binary'
    if (RE.uuid.test(t)) return 'uuid'
    if (RE.json.test(t)) return 'json'
    if (RE.date.test(t)) return 'date'
    if (RE.number.test(t)) return 'number'
    if (RE.text.test(t)) return 'text'
  }
  if (sample != null) {
    if (typeof sample === 'number') return 'number'
    if (typeof sample === 'boolean') return 'bool'
    if (typeof sample === 'object') {
      if (sample.$type === 'number') return 'number'
      if (sample.$type === 'json') return 'json'
      if (sample.$type === 'binary') return 'binary'
      if (sample.$type === 'date') return 'date'
      if (sample.$type === 'objectId') return 'uuid'
    }
    return 'text'
  }
  return t ? 'other' : 'text'
}

export const CAT_ICON: Record<ColCat, LucideIcon> = {
  number: Hash,
  text: Type,
  bool: ToggleLeft,
  date: CalendarClock,
  json: Braces,
  binary: Binary,
  uuid: Fingerprint,
  other: CircleDot,
}

export const CAT_COLOR: Record<ColCat, string> = {
  number: 'var(--cell-num)',
  text: 'var(--color-slate-500)',
  bool: 'var(--cell-bool-t)',
  date: 'var(--cell-date)',
  json: 'var(--cell-json)',
  binary: 'var(--cell-bin)',
  uuid: 'var(--color-slate-400)',
  other: 'var(--color-slate-500)',
}

export function isNumericCell(v: CellValue): boolean {
  return typeof v === 'number' || (v != null && typeof v === 'object' && v.$type === 'number')
}

/** Raw text of a value (clipboard, editing). NULL → null. */
export function cellRaw(v: CellValue): string | null {
  if (v == null) return null
  if (typeof v === 'object') return v.value
  return String(v)
}

/** One-line display text, truncated for huge values. */
export function cellPreview(v: CellValue, max = 400): string {
  const raw = cellRaw(v)
  if (raw == null) return 'NULL'
  const one = raw.length > max ? `${raw.slice(0, max)}…` : raw
  return one.replace(/\s*\n\s*/g, ' ⏎ ')
}

/** Does the value deserve the full viewer (long / multi-line / JSON / binary)? */
export function cellNeedsViewer(v: CellValue): boolean {
  if (v == null) return false
  if (typeof v === 'object') return v.$type === 'json' || v.$type === 'binary' || v.value.length > 120
  return typeof v === 'string' && (v.length > 120 || v.includes('\n'))
}

function fmtDate(value: string): string {
  // ISO → readable but lossless ("2026-11-30 14:02:11.123 Z")
  const m = value.match(/^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})(\.\d+)?(Z|[+-]\d{2}:?\d{2})?$/)
  if (!m) return value
  return `${m[1]} ${m[2]}${m[3] && m[3] !== '.000' ? m[3] : ''}${m[4] ? ` ${m[4] === 'Z' ? 'UTC' : m[4]}` : ''}`
}

/** Grid cell content. Memoised — the grid renders thousands of these while scrolling. */
export const CellView = memo(function CellView({ v, cat }: { v: CellValue; cat: ColCat }) {
  if (v == null) return <span className="cell-null">NULL</span>
  if (typeof v === 'boolean') return <span className={v ? 'cell-true' : 'cell-false'}>{v ? 'true' : 'false'}</span>
  if (typeof v === 'number') return <span className="cell-num">{v}</span>
  if (typeof v === 'object') {
    switch (v.$type) {
      case 'number':
        return <span className="cell-num">{v.value}</span>
      case 'json':
        return <span className="cell-json">{cellPreview(v, 300)}</span>
      case 'binary':
        return <span className="cell-bin">{v.value.length > 40 ? `${v.value.slice(0, 40)}…` : v.value}</span>
      case 'date':
        return <span className="cell-date">{fmtDate(v.value)}</span>
      case 'objectId':
        return <span className="cell-oid">ObjectId({v.value})</span>
      default:
        return <span className="cell-null italic">{v.value || 'unsupported'}</span>
    }
  }
  if (cat === 'bool' && (v === 't' || v === 'f')) return <span className={v === 't' ? 'cell-true' : 'cell-false'}>{v === 't' ? 'true' : 'false'}</span>
  if (v === '') return <span className="cell-empty">empty</span>
  return <>{cellPreview(v, 300)}</>
})

/** Edited text → a CellValue of the column's kind (keeps tagged types tagged). */
export function textToCell(text: string, original: CellValue, cat: ColCat): CellValue {
  if (original != null && typeof original === 'object') return { $type: original.$type, value: text }
  if (cat === 'number') {
    const t = text.trim()
    if (t !== '' && /^-?\d+(\.\d+)?(e[+-]?\d+)?$/i.test(t)) {
      const n = Number(t)
      // keep precision for big / decimal numbers
      if (Number.isSafeInteger(n) && !t.includes('.')) return n
      return { $type: 'number', value: t }
    }
    return text
  }
  if (cat === 'bool') {
    const t = text.trim().toLowerCase()
    if (['true', 't', '1', 'yes', 'on'].includes(t)) return true
    if (['false', 'f', '0', 'no', 'off'].includes(t)) return false
    return text
  }
  if (cat === 'json') return { $type: 'json', value: text }
  if (cat === 'date') return { $type: 'date', value: text }
  return text
}

/** Validation message for an edited value, or null when acceptable. */
export function validateCell(text: string, cat: ColCat): string | null {
  const t = text.trim()
  if (cat === 'number' && t !== '' && !/^-?\d+(\.\d+)?(e[+-]?\d+)?$/i.test(t)) return 'Not a number'
  if (cat === 'bool' && t !== '' && !['true', 't', '1', 'yes', 'on', 'false', 'f', '0', 'no', 'off'].includes(t.toLowerCase())) return 'Use true or false'
  if (cat === 'json' && t !== '') {
    try {
      JSON.parse(t)
    } catch (e) {
      return `Invalid JSON: ${(e as Error).message}`
    }
  }
  return null
}

export function cellsEqual(a: CellValue, b: CellValue): boolean {
  if (a === b) return true
  if (a == null || b == null) return false
  if (typeof a === 'object' && typeof b === 'object') return a.$type === b.$type && a.value === b.value
  return cellRaw(a) === cellRaw(b) && typeof a === typeof b
}

// ---------------------------------------------------------------- serialisation

function csvField(v: CellValue): string {
  const raw = cellRaw(v)
  if (raw == null) return ''
  return /[",\n\r]/.test(raw) || /^\s|\s$/.test(raw) ? `"${raw.replace(/"/g, '""')}"` : raw
}

export function toCsv(columns: string[], rows: CellValue[][], header = true): string {
  const lines = rows.map((r) => r.map(csvField).join(','))
  return (header ? [columns.map((c) => csvField(c)).join(','), ...lines] : lines).join('\r\n')
}

/** Tab-separated (pastes straight into spreadsheets). */
export function toTsv(columns: string[] | null, rows: CellValue[][]): string {
  const f = (v: CellValue) => (cellRaw(v) ?? '').replace(/\t/g, ' ').replace(/\r?\n/g, ' ')
  return [...(columns ? [columns.join('\t')] : []), ...rows.map((r) => r.map(f).join('\t'))].join('\n')
}

export function cellToJson(v: CellValue): unknown {
  if (v == null || typeof v !== 'object') return v
  if (v.$type === 'number') {
    const n = Number(v.value)
    return Number.isSafeInteger(n) || (Number.isFinite(n) && String(n) === v.value) ? n : v.value
  }
  if (v.$type === 'json') {
    try {
      return JSON.parse(v.value)
    } catch {
      return v.value
    }
  }
  return v.value
}

export function toJson(columns: string[], rows: CellValue[][]): string {
  return JSON.stringify(
    rows.map((r) => Object.fromEntries(columns.map((c, i) => [c, cellToJson(r[i])]))),
    null,
    2,
  )
}

export function sqlLiteral(v: CellValue): string {
  if (v == null) return 'NULL'
  if (typeof v === 'number') return String(v)
  if (typeof v === 'boolean') return v ? 'TRUE' : 'FALSE'
  if (typeof v === 'object' && v.$type === 'number') return v.value
  if (typeof v === 'object' && v.$type === 'binary' && /^0x[0-9a-f]+$/i.test(v.value)) return `X'${v.value.slice(2)}'`
  const raw = typeof v === 'object' ? v.value : v
  return `'${raw.replace(/'/g, "''")}'`
}

export function toSqlInserts(engine: DbEngine, table: string, columns: string[], rows: CellValue[][]): string {
  const cols = columns.map((c) => quoteIdent(engine, c)).join(', ')
  return rows.map((r) => `INSERT INTO ${table} (${cols}) VALUES (${r.map(sqlLiteral).join(', ')});`).join('\n')
}

export function resultColumns(cols: ResultColumn[]): string[] {
  return cols.map((c) => c.name)
}

/** Pretty-print JSON text if it parses. */
export function prettyJson(text: string): { ok: boolean; text: string } {
  try {
    return { ok: true, text: JSON.stringify(JSON.parse(text), null, 2) }
  } catch {
    return { ok: false, text }
  }
}
