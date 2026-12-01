/**
 * Table / view tab: Data (virtualised grid, server-side sort / filter /
 * search / pagination, inline editing with a pending-changes review and
 * apply), Structure (columns, indexes, foreign keys) and DDL.
 */
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronLeft,
  ChevronRight,
  ChevronsLeft,
  ChevronsRight,
  Code2,
  Copy,
  CopyPlus,
  Download,
  Eraser,
  Eye,
  FileCode2,
  Filter,
  KeyRound,
  Layers,
  Link2,
  Loader2,
  Lock,
  Plus,
  RefreshCw,
  RotateCcw,
  ScrollText,
  Table2,
  TableProperties,
  Trash2,
  Undo2,
  X,
  Check,
  FilterX,
  Maximize2,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { errMsg, setTabDirty, useData, useLibrary, type TableTabState } from '../../state/data'
import { useHost } from '../../state/remote'
import { engineMeta, fmtBytes, fmtInt, fmtMs, qualifiedName } from '../../lib/data-format'
import type { CellValue, DataSource, RowEdit, RowFilter, RowsRequest, RowsResult, TableStructure } from '../../shared/data'
import { DataGrid, type GridColumn } from './DataGrid'
import { CellViewer } from './CellViewer'
import { FilterBar, describeFilter } from './FilterBar'
import { Btn, Chip, Dialog, ErrorBox, IconBtn, MenuButton, SearchInput, copyText, flash, useDebounced, type MenuItemDef } from './ui'
import { cellRaw, cellsEqual, columnCategory, sqlLiteral, textToCell, toCsv, toJson, toSqlInserts, toTsv, validateCell, type ColCat } from './cells'
import { newQuery, openObject, selectSql } from './actions'

const SqlEditor = lazy(() => import('./SqlEditor'))

const PAGE_SIZES = [100, 200, 500, 1000]
const DEFAULT_MARK: CellValue = { $type: 'unsupported', value: 'DEFAULT' }

interface InsertRow {
  cells: CellValue[]
  touched: Set<number>
}

export function TablePanel({ tab, src }: { tab: TableTabState; src: DataSource }) {
  const st = useData.getState
  const host = useHost(src.hostId)
  const [structure, setStructure] = useState<TableStructure | null>(null)
  const [structError, setStructError] = useState<string | null>(null)

  const loadStructure = useCallback(
    (force = false) => {
      setStructError(null)
      st()
        .getStructure(src.id, tab.database, tab.schema, tab.object, force)
        .then(setStructure)
        .catch((e) => setStructError(errMsg(e)))
    },
    [src.id, tab.database, tab.schema, tab.object, st],
  )
  useEffect(() => loadStructure(), [loadStructure])

  const obj = structure?.object
  const kindLabel = tab.objectKind === 'view' ? 'View' : tab.objectKind === 'materialized-view' ? 'Materialized view' : 'Table'
  const KindIcon = tab.objectKind === 'view' ? Eye : tab.objectKind === 'materialized-view' ? Layers : Table2

  const SUBS: { id: TableTabState['sub']; label: string; icon: typeof Table2 }[] = [
    { id: 'data', label: 'Data', icon: TableProperties },
    { id: 'structure', label: 'Structure', icon: ScrollText },
    { id: 'ddl', label: 'DDL', icon: FileCode2 },
  ]

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-edge px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <KindIcon size={15} className={tab.objectKind === 'table' ? 'shrink-0 text-accent' : 'shrink-0 text-violet-300'} />
          <div className="min-w-0">
            <p className="flex items-center gap-1 truncate text-[11px] text-slate-500">
              {src.name}
              <ChevronRight size={10} />
              {tab.database}
              {tab.schema && tab.schema !== tab.database && (
                <>
                  <ChevronRight size={10} />
                  {tab.schema}
                </>
              )}
            </p>
            <h3 className="flex items-center gap-2 truncate text-sm font-semibold text-white">
              {tab.object}
              <span className="rounded bg-panel2 px-1.5 py-px text-[10px] font-medium text-slate-400">{kindLabel}</span>
              {src.readOnly && (
                <Chip tone="amber" className="!py-0">
                  <Lock size={10} /> read-only
                </Chip>
              )}
              {host?.environment === 'production' && !src.readOnly && (
                <Chip tone="rose" className="!py-0" title={`On the production server ${host.name} — changes are confirmed before they run`}>
                  production
                </Chip>
              )}
            </h3>
          </div>
        </div>
        <div className="net-seg ml-auto !rounded-lg" role="tablist" aria-label="Table views">
          {SUBS.map((s) => (
            <button
              key={s.id}
              type="button"
              role="tab"
              aria-selected={tab.sub === s.id}
              onClick={() => st().updateTab(tab.id, { sub: s.id })}
              className={`dx-subtab ${tab.sub === s.id ? 'dx-subtab-active' : ''}`}
            >
              <s.icon size={13} /> {s.label}
            </button>
          ))}
        </div>
        <div className="flex items-center gap-1">
          {obj && (obj.rowsEstimate != null || obj.sizeBytes != null) && (
            <span className="hidden pr-2 text-[11px] text-slate-500 tabular-nums lg:inline" title="Estimated rows · on-disk size">
              ~{fmtInt(obj.rowsEstimate)} rows{obj.sizeBytes != null ? ` · ${fmtBytes(obj.sizeBytes)}` : ''}
            </span>
          )}
          <Btn variant="secondary" size="sm" icon={<Code2 size={13} />} onClick={() => void newQuery(src, tab.database, selectSql(src, { schema: tab.schema, name: tab.object, kind: tab.objectKind, rowsEstimate: null, sizeBytes: null, comment: null }))}>
            Query
          </Btn>
        </div>
      </div>

      <div className="min-h-0 flex-1">
        {tab.sub === 'data' && <DataView tab={tab} src={src} structure={structure} />}
        {tab.sub === 'structure' && <StructureView tab={tab} src={src} structure={structure} error={structError} onReload={() => loadStructure(true)} />}
        {tab.sub === 'ddl' && <DdlView tab={tab} src={src} structure={structure} error={structError} />}
      </div>
    </div>
  )
}

// ================================================================ data

function DataView({ tab, src, structure }: { tab: TableTabState; src: DataSource; structure: TableStructure | null }) {
  const [req, setReq] = useState<RowsRequest>({ offset: 0, limit: 200, orderBy: null, orderDir: 'asc', filters: [], search: null })
  const [reload, setReload] = useState(0)
  const [res, setRes] = useState<RowsResult | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [updates, setUpdates] = useState<Map<number, Record<string, CellValue>>>(new Map())
  const [deletes, setDeletes] = useState<Set<number>>(new Set())
  const [inserts, setInserts] = useState<InsertRow[]>([])
  const [selectedRows, setSelectedRows] = useState<Set<number>>(new Set())
  const [active, setActive] = useState<{ row: number; col: number } | null>(null)
  const [editing, setEditing] = useState<{ row: number; col: number } | null>(null)
  const [viewer, setViewer] = useState<{ row: number; col: number; edit: boolean } | null>(null)
  const [showFilters, setShowFilters] = useState(false)
  const [search, setSearch] = useState('')
  const [applying, setApplying] = useState(false)
  const [applyError, setApplyError] = useState<string | null>(null)
  const [review, setReview] = useState(false)
  const debouncedSearch = useDebounced(search, 350)
  const seq = useRef(0)
  const searchRef = useRef<HTMLInputElement>(null)
  const gridWrap = useRef<HTMLDivElement>(null)
  const addHistory = useLibrary((s) => s.addHistory)
  const host = useHost(src.hostId)
  const production = host?.environment === 'production'

  const pending = (() => {
    let u = 0
    for (const r of updates.keys()) if (!deletes.has(r)) u++
    return { updates: u, deletes: deletes.size, inserts: inserts.length, total: u + deletes.size + inserts.length }
  })()

  // unapplied edits: closing the tab asks first, and a preview tab is kept open (a click on
  // another table in the tree would otherwise replace it and silently drop the edits)
  useEffect(() => {
    setTabDirty(tab.id, pending.total)
    if (pending.total > 0 && tab.preview) useData.getState().pinTab(tab.id)
  }, [tab.id, tab.preview, pending.total])
  useEffect(() => () => setTabDirty(tab.id, 0), [tab.id])

  // ---------------------------------------------------------------- fetch

  useEffect(() => {
    const id = ++seq.current
    setLoading(true)
    setError(null)
    api
      .dataRows(src.id, tab.database, tab.schema, tab.object, req)
      .then((r) => {
        if (id !== seq.current) return
        setRes(r)
        setUpdates(new Map())
        setDeletes(new Set())
        setInserts([])
        setSelectedRows(new Set())
        setApplyError(null)
      })
      .catch((e) => {
        if (id === seq.current) setError(errMsg(e))
      })
      .finally(() => {
        if (id === seq.current) setLoading(false)
      })
  }, [src.id, tab.database, tab.schema, tab.object, req, reload])

  // quick search → server
  useEffect(() => {
    const s = debouncedSearch.trim() || null
    if ((req.search ?? null) === s) return
    void guard(() => setReq((r) => ({ ...r, search: s, offset: 0 })))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [debouncedSearch])

  /** run a navigation that would drop pending edits — ask first */
  async function guard(fn: () => void) {
    if (pending.total > 0) {
      const ok = await confirmAction({
        title: `Discard ${pending.total} pending change${pending.total > 1 ? 's' : ''}?`,
        message: 'Edits that haven’t been applied to the table are lost when you reload, page, sort or filter.',
        confirmLabel: 'Discard changes',
        variant: 'warning',
      })
      if (!ok) return
    }
    fn()
  }

  // ---------------------------------------------------------------- columns

  const columns: GridColumn[] = useMemo(() => {
    if (!res) return []
    const fkCols = new Map<string, string>()
    for (const f of structure?.foreignKeys ?? []) f.columns.forEach((c, i) => fkCols.set(c, `${f.refTable}.${f.refColumns[i] ?? ''}`))
    return res.columns.map((c, i) => ({
      name: c.name,
      dataType: c.dataType,
      cat: columnCategory(c.dataType, res.rows.find((r) => r[i] != null)?.[i]),
      pk: res.primaryKey.includes(c.name),
      fk: fkCols.get(c.name) ?? null,
    }))
  }, [res, structure])

  const colInfo = (name: string) => structure?.columns.find((c) => c.name === name)
  const baseLen = res?.rows.length ?? 0
  const rowCount = baseLen + inserts.length
  const editable = !!res?.editable && !src.readOnly

  const cellAt = useCallback(
    (r: number, c: number): CellValue => {
      if (!res) return null
      if (r >= baseLen) {
        const ins = inserts[r - baseLen]
        if (!ins) return null
        if (!ins.touched.has(c)) {
          const ci = structure?.columns.find((x) => x.name === res.columns[c]?.name)
          return ci && (ci.defaultValue || ci.isAutoIncrement) ? DEFAULT_MARK : null
        }
        return ins.cells[c]
      }
      const u = updates.get(r)
      const name = res.columns[c]?.name
      if (u && name in u) return u[name]
      return res.rows[r]?.[c] ?? null
    },
    [res, baseLen, inserts, updates, structure],
  )

  const original = (r: number, c: number): CellValue => (r < baseLen ? (res?.rows[r]?.[c] ?? null) : null)

  function setCell(r: number, c: number, v: CellValue) {
    if (!res) return
    if (r >= baseLen) {
      setInserts((list) => list.map((ins, i) => (i === r - baseLen ? { cells: ins.cells.map((x, j) => (j === c ? v : x)), touched: new Set([...ins.touched, c]) } : ins)))
      return
    }
    const name = res.columns[c].name
    setUpdates((m) => {
      const next = new Map(m)
      const row = { ...(next.get(r) ?? {}) }
      if (cellsEqual(v, original(r, c))) delete row[name]
      else row[name] = v
      if (Object.keys(row).length) next.set(r, row)
      else next.delete(r)
      return next
    })
  }

  // ---------------------------------------------------------------- editing

  function startEdit(r: number, c: number) {
    if (!res) return
    const col = columns[c]
    const v = cellAt(r, c)
    if (!editable) {
      setViewer({ row: r, col: c, edit: false })
      return
    }
    // a page is (re)loading: its rows are about to be replaced, which would silently drop this edit
    if (loading) {
      flash('Wait for the rows to finish loading', 'err')
      return
    }
    if (r < baseLen && deletes.has(r)) {
      flash('Restore the row before editing it', 'err')
      return
    }
    const raw = v === DEFAULT_MARK ? '' : cellRaw(v)
    if (col.cat === 'json' || col.cat === 'binary' || (raw != null && (raw.length > 80 || raw.includes('\n')))) {
      setViewer({ row: r, col: c, edit: col.cat !== 'binary' })
      return
    }
    setActive({ row: r, col: c })
    setEditing({ row: r, col: c })
  }

  function deleteRows(rows: number[]) {
    if (!editable || loading) return
    const ins = rows.filter((r) => r >= baseLen).map((r) => r - baseLen)
    const base = rows.filter((r) => r < baseLen)
    if (ins.length) setInserts((list) => list.filter((_, i) => !ins.includes(i)))
    if (base.length) {
      setDeletes((d) => {
        const next = new Set(d)
        // toggling: if all are already marked, restore them
        const allMarked = base.every((r) => next.has(r))
        for (const r of base) allMarked ? next.delete(r) : next.add(r)
        return next
      })
    }
    setSelectedRows(new Set())
  }

  function addRow(copyFrom?: number) {
    if (!res || !editable || loading) return
    const cells: CellValue[] = res.columns.map(() => null)
    const touched = new Set<number>()
    if (copyFrom != null) {
      res.columns.forEach((c, i) => {
        const info = colInfo(c.name)
        if (info?.isAutoIncrement || (info?.isPrimaryKey && info.defaultValue)) return
        cells[i] = cellAt(copyFrom, i) === DEFAULT_MARK ? null : cellAt(copyFrom, i)
        touched.add(i)
      })
    }
    setInserts((list) => [...list, { cells, touched }])
    const r = baseLen + inserts.length
    const firstEditable = res.columns.findIndex((c) => !colInfo(c.name)?.isAutoIncrement)
    setActive({ row: r, col: Math.max(0, firstEditable) })
    requestAnimationFrame(() => gridWrap.current?.querySelector<HTMLElement>('.dg-scroll')?.focus())
  }

  function discard() {
    setUpdates(new Map())
    setDeletes(new Set())
    setInserts([])
    setApplyError(null)
  }

  const keyOf = (r: number): Record<string, CellValue> => {
    if (!res) return {}
    return Object.fromEntries(res.primaryKey.map((k) => [k, res.rows[r][res.columns.findIndex((c) => c.name === k)]]))
  }

  function buildEdits(): RowEdit[] {
    if (!res) return []
    const edits: RowEdit[] = []
    for (const r of [...deletes].sort((a, b) => a - b)) edits.push({ kind: 'delete', key: keyOf(r) })
    for (const [r, values] of [...updates].sort((a, b) => a[0] - b[0])) if (!deletes.has(r)) edits.push({ kind: 'update', key: keyOf(r), values })
    for (const ins of inserts) edits.push({ kind: 'insert', values: Object.fromEntries([...ins.touched].sort((a, b) => a - b).map((c) => [res.columns[c].name, ins.cells[c]])) })
    return edits
  }

  const previewSql = () => {
    const target = qualifiedName(src.engine, tab.schema, tab.object)
    const q = (n: string) => qualifiedName(src.engine, null, n)
    const where = (k: Record<string, CellValue>) => Object.entries(k).map(([c, v]) => `${q(c)} ${v == null ? 'IS NULL' : `= ${sqlLiteral(v)}`}`).join(' AND ')
    return buildEdits()
      .map((e) =>
        e.kind === 'delete'
          ? `DELETE FROM ${target} WHERE ${where(e.key ?? {})};`
          : e.kind === 'update'
            ? `UPDATE ${target}\n   SET ${Object.entries(e.values ?? {}).map(([c, v]) => `${q(c)} = ${sqlLiteral(v)}`).join(',\n       ')}\n WHERE ${where(e.key ?? {})};`
            : Object.keys(e.values ?? {}).length
              ? `INSERT INTO ${target} (${Object.keys(e.values ?? {}).map(q).join(', ')})\nVALUES (${Object.values(e.values ?? {}).map(sqlLiteral).join(', ')});`
              : `INSERT INTO ${target} DEFAULT VALUES;`,
      )
      .join('\n\n')
  }

  /** `reviewed`: sent from the Review SQL dialog, which already showed every statement */
  async function apply(reviewed = false) {
    if (!pending.total || applying) return
    // deleting rows (or any write on a production server) is confirmed unless the SQL was just reviewed
    if (!reviewed && (pending.deletes > 0 || production)) {
      const n = pending.deletes
      const ok = await confirmAction({
        title: n > 0 ? `Delete ${n} row${n > 1 ? 's' : ''} from ${tab.object}?` : `Apply ${pending.total} change${pending.total > 1 ? 's' : ''} on production?`,
        message: [
          n > 0 ? `${n === 1 ? 'The marked row is' : `The ${n} marked rows are`} permanently deleted${pending.total > n ? `, together with ${pending.total - n} other pending change${pending.total - n > 1 ? 's' : ''}` : ''}. This cannot be undone.` : '',
          production ? `${src.name} is on the production server ${host?.name ?? ''}.` : '',
        ]
          .filter(Boolean)
          .join(' '),
        confirmLabel: n > 0 ? 'Apply & delete' : 'Apply changes',
        variant: n > 0 ? 'danger' : 'warning',
      })
      if (!ok) return
    }
    setApplying(true)
    setApplyError(null)
    try {
      const r = await api.dataEdit(src.id, tab.database, tab.schema, tab.object, buildEdits())
      if (!r.ok) {
        setApplyError(r.error ?? 'The changes were not applied')
        notify('error', `Changes to ${tab.object} were not applied`, r.error)
        return
      }
      notify('success', `Applied ${pending.total} change${pending.total > 1 ? 's' : ''} to ${tab.object}`, `${r.affected} row${r.affected === 1 ? '' : 's'} affected`)
      if (r.sql?.length) addHistory({ sql: r.sql.join('\n'), sourceId: src.id, sourceName: src.name, database: tab.database, ok: true, tookMs: null, rows: r.affected })
      setReview(false)
      // they're in the table now — if the refetch fails they must not stay "pending" (a second Apply
      // would insert the new rows twice)
      discard()
      setSelectedRows(new Set())
      setEditing(null)
      setReload((x) => x + 1)
    } catch (e) {
      setApplyError(errMsg(e))
    } finally {
      setApplying(false)
    }
  }

  // ---------------------------------------------------------------- copy

  function rowsData(rows: number[]): CellValue[][] {
    return rows.map((r) => columns.map((_, c) => (cellAt(r, c) === DEFAULT_MARK ? null : cellAt(r, c))))
  }
  function copyRows(rows: number[], as: 'tsv' | 'csv' | 'json' | 'sql') {
    const names = columns.map((c) => c.name)
    const data = rowsData(rows)
    const text =
      as === 'csv' ? toCsv(names, data) : as === 'json' ? toJson(names, data) : as === 'sql' ? toSqlInserts(src.engine, qualifiedName(src.engine, tab.schema, tab.object), names, data) : toTsv(names, data)
    void copyText(text, `Copied ${rows.length} row${rows.length > 1 ? 's' : ''} as ${as === 'tsv' ? 'text' : as.toUpperCase()}`)
  }
  function onCopy(rows: number[], cell: { row: number; col: number } | null) {
    if (rows.length) copyRows(rows, 'tsv')
    else if (cell) {
      const v = cellAt(cell.row, cell.col)
      void copyText(cellRaw(v === DEFAULT_MARK ? null : v) ?? 'NULL', 'Cell copied')
    }
  }

  function addFilter(f: RowFilter) {
    void guard(() => setReq((r) => ({ ...r, filters: [...(r.filters ?? []).filter((x) => !(x.column === f.column && x.op === f.op)), f], offset: 0 })))
  }

  function menuItems({ row, col, rows }: { row: number | null; col: number | null; rows: number[] }): MenuItemDef[] {
    const items: MenuItemDef[] = []
    if (row != null && col != null) {
      const v = cellAt(row, col)
      const real = v === DEFAULT_MARK ? null : v
      items.push({ label: 'Copy cell', icon: <Copy size={13} />, hint: 'Ctrl+C', onSelect: () => void copyText(cellRaw(real) ?? 'NULL', 'Cell copied') })
      items.push({ label: editable ? 'Edit value…' : 'View value…', icon: <Maximize2 size={13} />, hint: editable ? 'Enter' : undefined, onSelect: () => setViewer({ row, col, edit: editable && columns[col].cat !== 'binary' }) })
    }
    if (rows.length) {
      const n = rows.length > 1 ? ` (${rows.length})` : ''
      items.push(
        { separator: true },
        { label: `Copy row${rows.length > 1 ? 's' : ''}${n}`, icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'tsv') },
        { label: 'Copy as JSON', icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'json') },
        { label: 'Copy as CSV', icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'csv') },
        { label: 'Copy as SQL INSERT', icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'sql') },
      )
    }
    if (row != null && col != null && row < baseLen) {
      const v = cellAt(row, col)
      const name = columns[col].name
      if (columns[col].cat !== 'binary' && columns[col].cat !== 'json') {
        items.push({ separator: true })
        if (v == null) items.push({ label: `Filter: ${name} IS NULL`, icon: <Filter size={13} />, onSelect: () => addFilter({ column: name, op: 'isNull' }) })
        else {
          const raw = cellRaw(v) ?? ''
          const short = raw.length > 24 ? `${raw.slice(0, 24)}…` : raw
          items.push({ label: `Filter: ${name} = ${short}`, icon: <Filter size={13} />, onSelect: () => addFilter({ column: name, op: 'eq', value: raw }) })
          items.push({ label: `Filter: ${name} ≠ ${short}`, icon: <FilterX size={13} />, onSelect: () => addFilter({ column: name, op: 'neq', value: raw }) })
        }
      }
    }
    if (editable) {
      items.push({ separator: true })
      if (row != null && col != null) {
        const info = colInfo(columns[col].name)
        items.push({
          label: 'Set NULL',
          icon: <Eraser size={13} />,
          disabled: info ? !info.nullable : false,
          title: info && !info.nullable ? 'Column is NOT NULL' : undefined,
          onSelect: () => setCell(row, col, null),
        })
        if (row < baseLen && updates.get(row)?.[columns[col].name] !== undefined)
          items.push({ label: 'Revert cell', icon: <Undo2 size={13} />, onSelect: () => setCell(row, col, original(row, col)) })
      }
      if (row != null) items.push({ label: 'Duplicate row', icon: <CopyPlus size={13} />, onSelect: () => addRow(row) })
      if (rows.length) {
        const restoring = rows.every((r) => r < baseLen && deletes.has(r))
        items.push({
          label: restoring ? `Restore row${rows.length > 1 ? 's' : ''}` : `Delete row${rows.length > 1 ? `s (${rows.length})` : ''}`,
          icon: restoring ? <RotateCcw size={13} /> : <Trash2 size={13} />,
          danger: !restoring,
          hint: 'Del',
          onSelect: () => deleteRows(rows),
        })
      }
    }
    return items
  }

  // ---------------------------------------------------------------- pagination

  const est = structure?.object.rowsEstimate ?? null
  const total = res?.total ?? null
  const page = Math.floor(req.offset / req.limit)
  const pages = total != null ? Math.max(1, Math.ceil(total / req.limit)) : null
  const hasNext = total != null ? req.offset + req.limit < total : (res?.rows.length ?? 0) >= req.limit
  const goto = (offset: number) => void guard(() => setReq((r) => ({ ...r, offset: Math.max(0, offset) })))

  function onSort(column: string) {
    void guard(() =>
      setReq((r) =>
        r.orderBy !== column ? { ...r, orderBy: column, orderDir: 'asc', offset: 0 } : r.orderDir === 'asc' ? { ...r, orderDir: 'desc', offset: 0 } : { ...r, orderBy: null, orderDir: 'asc', offset: 0 },
      ),
    )
  }

  async function exportServer(format: 'csv' | 'json' | 'sql') {
    flash(`Exporting ${tab.object}…`)
    try {
      const r = await api.dataExport(src.id, tab.database, tab.schema, tab.object, format)
      if (r.ok) notify('success', `Exported ${tab.object}`, `${r.rows != null ? `${r.rows.toLocaleString()} rows → ` : ''}${r.path ?? ''}`)
      else if (r.error) notify('error', `Export of ${tab.object} failed`, r.error)
    } catch (e) {
      notify('error', `Export of ${tab.object} failed`, errMsg(e))
    }
  }

  const filters = req.filters ?? []
  const viewerCol = viewer ? columns[viewer.col] : null
  const viewerInfo = viewerCol ? colInfo(viewerCol.name) : undefined

  return (
    <div
      className="flex h-full min-h-0 flex-col"
      onKeyDown={(e) => {
        const mod = e.ctrlKey || e.metaKey
        if (mod && e.key.toLowerCase() === 's' && pending.total) {
          e.preventDefault()
          void apply()
        } else if ((mod && e.key.toLowerCase() === 'r') || e.key === 'F5') {
          e.preventDefault()
          void guard(() => setReload((x) => x + 1))
        } else if (mod && e.key.toLowerCase() === 'f') {
          e.preventDefault()
          searchRef.current?.focus()
        }
      }}
    >
      {/* toolbar */}
      <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-edge px-3 py-2">
        <SearchInput value={search} onChange={setSearch} placeholder="Search text columns" size="sm" className="w-56" inputRef={searchRef} />
        <Btn variant={showFilters || filters.length ? 'secondary' : 'ghost'} size="sm" icon={<Filter size={13} />} onClick={() => setShowFilters((s) => !s)} className={filters.length ? '!border-accent/40 !text-accent' : ''}>
          Filter{filters.length ? ` (${filters.length})` : ''}
        </Btn>
        {!showFilters &&
          filters.map((f, i) => (
            <span key={i} className="net-chip border-accent/30 bg-accent/10 font-mono text-accent">
              {describeFilter(f)}
              <button type="button" aria-label={`Remove filter ${describeFilter(f)}`} onClick={() => void guard(() => setReq((r) => ({ ...r, filters: filters.filter((_, j) => j !== i), offset: 0 })))} className="-mr-1 rounded hover:bg-accent/20">
                <X size={11} />
              </button>
            </span>
          ))}
        <span className="flex-1" />
        {editable && (
          <>
            <Btn variant="ghost" size="sm" icon={<Plus size={13} />} onClick={() => addRow()} title="Add a row (applied with the other pending changes)">
              Row
            </Btn>
            <Btn
              variant="ghost"
              size="sm"
              icon={<Trash2 size={13} />}
              disabled={!selectedRows.size && !active}
              onClick={() => deleteRows(selectedRows.size ? [...selectedRows] : active ? [active.row] : [])}
              title="Mark selected rows for deletion (Del)"
            >
              Delete
            </Btn>
            <span className="mx-1 h-5 w-px bg-edge" />
          </>
        )}
        <IconBtn label="Refresh (F5)" onClick={() => void guard(() => setReload((x) => x + 1))} disabled={loading}>
          <RefreshCw size={14} className={loading ? 'animate-spin' : ''} />
        </IconBtn>
        <MenuButton
          title="Export"
          ariaLabel="Export"
          placement="bottom-end"
          width={250}
          className="press inline-flex h-8 items-center gap-1.5 rounded-lg px-2.5 text-xs font-medium text-slate-300 hover:bg-panel2"
          items={() => [
            { heading: true, label: 'Whole table (server)' },
            { label: 'Export CSV…', icon: <Download size={13} />, onSelect: () => void exportServer('csv') },
            { label: 'Export JSON…', icon: <Download size={13} />, onSelect: () => void exportServer('json') },
            { label: 'Export SQL inserts…', icon: <Download size={13} />, onSelect: () => void exportServer('sql') },
            { separator: true },
            { heading: true, label: 'This page' },
            { label: 'Copy page as CSV', icon: <Copy size={13} />, disabled: !rowCount, onSelect: () => copyRows(Array.from({ length: rowCount }, (_, i) => i), 'csv') },
            { label: 'Copy page as JSON', icon: <Copy size={13} />, disabled: !rowCount, onSelect: () => copyRows(Array.from({ length: rowCount }, (_, i) => i), 'json') },
          ]}
        >
          <Download size={13} /> Export
        </MenuButton>
      </div>

      {showFilters && columns.length > 0 && (
        <FilterBar
          columns={columns}
          value={filters}
          onClose={() => setShowFilters(false)}
          onApply={(f) =>
            void guard(() => {
              setReq((r) => ({ ...r, filters: f, offset: 0 }))
              setShowFilters(false)
            })
          }
        />
      )}

      {pending.total > 0 && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-amber-500/25 bg-amber-500/8 px-3 py-1.5 text-xs" role="status">
          <span className="h-2 w-2 rounded-full bg-amber-400" />
          <span className="font-medium text-amber-300">
            {pending.total} pending change{pending.total > 1 ? 's' : ''}
          </span>
          <span className="text-slate-500">
            {[pending.updates && `${pending.updates} updated`, pending.inserts && `${pending.inserts} new`, pending.deletes && `${pending.deletes} deleted`].filter(Boolean).join(' · ')}
          </span>
          {applyError && (
            <span className="min-w-0 truncate text-rose-400" title={applyError}>
              — {applyError.split('\n')[0]}
            </span>
          )}
          <span className="flex-1" />
          <Btn variant="ghost" size="xs" icon={<Code2 size={12} />} onClick={() => setReview(true)}>
            Review SQL
          </Btn>
          <Btn variant="ghost" size="xs" icon={<Undo2 size={12} />} onClick={discard} disabled={applying}>
            Discard
          </Btn>
          <Btn variant="primary" size="xs" icon={<Check size={12} />} busy={applying} onClick={() => void apply()} title="Ctrl+S">
            Apply changes
          </Btn>
        </div>
      )}

      {/* grid */}
      <div ref={gridWrap} className="relative flex min-h-0 flex-1 flex-col">
        {error && !res ? (
          <div className="p-4">
            <ErrorBox title={`Couldn’t read ${tab.object}`} detail={error} action={<Btn size="sm" variant="secondary" icon={<RefreshCw size={13} />} onClick={() => setReload((x) => x + 1)}>Retry</Btn>} />
          </div>
        ) : !res ? (
          <div className="space-y-px p-0">
            {Array.from({ length: 14 }, (_, i) => (
              <div key={i} className="skeleton h-7 rounded-none" style={{ opacity: 1 - i * 0.06 }} />
            ))}
          </div>
        ) : (
          <>
            {error && <ErrorBox className="m-2" title="Last request failed — showing the previous page" detail={error} />}
            <DataGrid
              gridKey={`${src.id}|${tab.database}|${tab.schema}|${tab.object}`}
              columns={columns}
              rowCount={rowCount}
              cellAt={cellAt}
              rowNumber={(r) => req.offset + r + 1}
              rowMark={(r) => (r >= baseLen ? 'insert' : deletes.has(r) ? 'delete' : undefined)}
              cellChanged={(r, c) => r < baseLen && !!updates.get(r) && columns[c].name in (updates.get(r) as Record<string, CellValue>)}
              sort={req.orderBy ? { column: req.orderBy, dir: req.orderDir ?? 'asc' } : null}
              onSort={onSort}
              onEdit={startEdit}
              onOpenValue={(r, c) => setViewer({ row: r, col: c, edit: false })}
              menuItems={menuItems}
              selectedRows={selectedRows}
              onSelectedRowsChange={setSelectedRows}
              active={active}
              onActiveChange={setActive}
              onCopy={onCopy}
              onDeleteRows={editable ? deleteRows : undefined}
              editing={editing}
              editor={
                editing && (
                  <InlineEditor
                    key={`${editing.row}:${editing.col}`}
                    initial={(() => {
                      const v = cellAt(editing.row, editing.col)
                      return v === DEFAULT_MARK ? '' : (cellRaw(v) ?? '')
                    })()}
                    cat={columns[editing.col]?.cat ?? 'text'}
                    onCommit={(text, move) => {
                      const { row, col } = editing
                      const orig = cellAt(row, col)
                      setCell(row, col, textToCell(text, orig === DEFAULT_MARK ? null : orig, columns[col].cat))
                      setEditing(null)
                      if (move) setActive({ row: move === 'down' ? Math.min(rowCount - 1, row + 1) : row, col: move === 'right' ? Math.min(columns.length - 1, col + 1) : col })
                      requestAnimationFrame(() => gridWrap.current?.querySelector<HTMLElement>('.dg-scroll')?.focus())
                    }}
                    onCancel={() => {
                      setEditing(null)
                      requestAnimationFrame(() => gridWrap.current?.querySelector<HTMLElement>('.dg-scroll')?.focus())
                    }}
                  />
                )
              }
              empty={
                <div className="flex flex-col items-center gap-1.5 text-center text-sm text-slate-500">
                  <Table2 size={22} className="text-slate-600" />
                  {filters.length || req.search ? 'No rows match the current filter' : 'This table is empty'}
                  {(filters.length > 0 || req.search) && (
                    <button
                      type="button"
                      className="text-xs text-accent hover:underline"
                      onClick={() => {
                        setSearch('')
                        setReq((r) => ({ ...r, filters: [], search: null, offset: 0 }))
                      }}
                    >
                      Clear filters
                    </button>
                  )}
                  {editable && !filters.length && !req.search && (
                    <button type="button" className="text-xs text-accent hover:underline" onClick={() => addRow()}>
                      Add the first row
                    </button>
                  )}
                </div>
              }
              className="flex-1"
            />
            {loading && (
              <div className="pointer-events-none absolute inset-x-0 top-0 h-0.5 overflow-hidden">
                <div className="h-full w-1/3 animate-[skeleton-shimmer_1.1s_ease-in-out_infinite] bg-accent" />
              </div>
            )}
          </>
        )}
      </div>

      {/* status / pagination */}
      <div className="flex h-9 shrink-0 items-center gap-x-3 overflow-hidden border-t border-edge bg-panel2/50 px-3 py-1.5 text-[11.5px] text-slate-500">
        <span className="shrink-0 whitespace-nowrap tabular-nums">
          {res ? (
            <>
              {res.rows.length ? `${fmtInt(req.offset + 1)}–${fmtInt(req.offset + res.rows.length)}` : '0'} of{' '}
              <span className="text-slate-300">{total != null ? fmtInt(total) : est != null ? `≈ ${fmtInt(est)}` : 'many'}</span>
              {total == null && <span title="Counting every row is expensive on this table — the planner's estimate is shown"> (estimate)</span>}
              <span className="mx-1.5">·</span>
              {fmtMs(res.tookMs)}
            </>
          ) : loading ? (
            'Loading…'
          ) : null}
        </span>
        {selectedRows.size > 0 && <span className="text-accent tabular-nums">{selectedRows.size} selected</span>}
        {active && columns[active.col] && (
          <span className="hidden min-w-0 truncate font-mono 2xl:inline" title="Active cell">
            {columns[active.col].name}
            {columns[active.col].dataType ? ` · ${columns[active.col].dataType}` : ''}
          </span>
        )}
        <span className="flex-1" />
        {res && (
          <span className="hidden min-w-0 items-center gap-1 truncate lg:flex" title={editable ? 'Double-click or Enter to edit a cell' : (res.reasonNotEditable ?? (src.readOnly ? 'Source is read-only' : ''))}>
            {editable ? <KeyRound size={11} className="text-emerald-400" /> : <Lock size={11} className="text-slate-500" />}
            {editable ? `Editable · key ${res.primaryKey.join(', ')}` : (res.reasonNotEditable ?? 'Read-only')}
          </span>
        )}
        <span className="mx-1 h-4 w-px bg-edge" />
        <select
          value={req.limit}
          onChange={(e) => {
            const limit = Number(e.target.value)
            void guard(() => setReq((r) => ({ ...r, limit, offset: Math.floor(r.offset / limit) * limit })))
          }}
          className="net-select !h-6 !py-0 !pr-6 !pl-2 !text-[11px]"
          aria-label="Rows per page"
        >
          {PAGE_SIZES.map((n) => (
            <option key={n} value={n}>
              {n} / page
            </option>
          ))}
        </select>
        <div className="flex shrink-0 items-center">
          <IconBtn label="First page" size="sm" disabled={page === 0 || loading} onClick={() => goto(0)}>
            <ChevronsLeft size={14} />
          </IconBtn>
          <IconBtn label="Previous page" size="sm" disabled={page === 0 || loading} onClick={() => goto(req.offset - req.limit)}>
            <ChevronLeft size={14} />
          </IconBtn>
          <span className="px-1.5 tabular-nums">
            {fmtInt(page + 1)}
            {pages != null ? ` / ${fmtInt(pages)}` : ''}
          </span>
          <IconBtn label="Next page" size="sm" disabled={!hasNext || loading} onClick={() => goto(req.offset + req.limit)}>
            <ChevronRight size={14} />
          </IconBtn>
          <IconBtn label="Last page" size="sm" disabled={pages == null || page >= (pages ?? 1) - 1 || loading} onClick={() => pages != null && goto((pages - 1) * req.limit)}>
            <ChevronsRight size={14} />
          </IconBtn>
        </div>
      </div>

      {viewer && viewerCol && (
        <CellViewer
          open
          onClose={() => setViewer(null)}
          column={viewerCol.name}
          dataType={viewerCol.dataType}
          cat={viewerCol.cat}
          value={(() => {
            const v = cellAt(viewer.row, viewer.col)
            return v === DEFAULT_MARK ? null : v
          })()}
          editable={viewer.edit && editable}
          nullable={viewerInfo ? viewerInfo.nullable : true}
          onApply={(v) => setCell(viewer.row, viewer.col, v)}
        />
      )}

      <Dialog
        open={review}
        onClose={() => setReview(false)}
        busy={applying}
        width={760}
        icon={<Code2 size={17} className="text-accent" />}
        title={`Review ${pending.total} change${pending.total === 1 ? '' : 's'} to ${tab.object}`}
        description="Preview of the statements DevFlow will run in one transaction. The backend sends values as parameters."
        footer={
          <>
            <Btn variant="ghost" size="sm" icon={<Copy size={13} />} onClick={() => void copyText(previewSql(), 'SQL copied')}>
              Copy SQL
            </Btn>
            <span className="flex-1" />
            <Btn variant="secondary" size="sm" onClick={() => setReview(false)} disabled={applying}>
              Keep editing
            </Btn>
            <Btn variant="primary" size="sm" icon={<Check size={13} />} busy={applying} onClick={() => void apply(true)}>
              Apply changes
            </Btn>
          </>
        }
      >
        {applyError && <ErrorBox className="mb-3" title="The database rejected the changes" detail={applyError} />}
        <div className="h-[22rem] overflow-hidden rounded-xl border border-edge bg-bg/50">
          <Suspense fallback={<pre className="p-3 font-mono text-xs text-slate-400">{review ? previewSql() : ''}</pre>}>
            {review && <SqlEditor value={previewSql()} engine={src.engine} readOnly />}
          </Suspense>
        </div>
      </Dialog>
    </div>
  )
}

function InlineEditor({ initial, cat, onCommit, onCancel }: { initial: string; cat: ColCat; onCommit: (text: string, move?: 'down' | 'right') => void; onCancel: () => void }) {
  const [text, setText] = useState(initial)
  const ref = useRef<HTMLInputElement>(null)
  const err = validateCell(text, cat)
  useEffect(() => {
    ref.current?.focus()
    ref.current?.select()
  }, [])
  return (
    <input
      ref={ref}
      value={text}
      onChange={(e) => setText(e.target.value)}
      onKeyDown={(e) => {
        e.stopPropagation()
        if (e.key === 'Enter') {
          e.preventDefault()
          if (!err) onCommit(text, 'down')
        } else if (e.key === 'Tab') {
          e.preventDefault()
          if (!err) onCommit(text, 'right')
        } else if (e.key === 'Escape') {
          e.preventDefault()
          onCancel()
        }
      }}
      onBlur={() => (err ? onCancel() : onCommit(text))}
      onMouseDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      title={err ?? undefined}
      aria-invalid={!!err}
      spellCheck={false}
      className={`dg-editor ${err ? '!border-rose-500' : ''} ${cat === 'number' ? 'text-right' : ''}`}
    />
  )
}

// ================================================================ structure

function StructureView({ tab, src, structure, error, onReload }: { tab: TableTabState; src: DataSource; structure: TableStructure | null; error: string | null; onReload: () => void }) {
  if (error) return <div className="p-4"><ErrorBox title="Couldn’t read the table structure" detail={error} action={<Btn size="sm" variant="secondary" onClick={onReload}>Retry</Btn>} /></div>
  if (!structure)
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 size={18} className="animate-spin text-slate-500" />
      </div>
    )
  const fkOf = new Map<string, string>()
  for (const f of structure.foreignKeys) f.columns.forEach((c, i) => fkOf.set(c, `${f.refTable}.${f.refColumns[i] ?? ''}`))
  const th = 'px-3 py-2 text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase'
  const openRef = (refSchema: string | null, refTable: string) =>
    openObject(src, tab.database, { schema: refSchema ?? tab.schema, name: refTable, kind: 'table', rowsEstimate: null, sizeBytes: null, comment: null })

  return (
    <div className="h-full overflow-y-auto">
      <div className="flex flex-col gap-5 p-4 pb-10">
        {structure.object.comment && (
          <p className="flex items-center gap-2 rounded-lg border border-edge bg-panel2/40 px-3 py-2 text-xs text-slate-400">
            <ScrollText size={13} className="shrink-0 text-slate-500" /> {structure.object.comment}
          </p>
        )}

        <section className="overflow-hidden rounded-xl border border-edge bg-panel">
          <h4 className="flex items-center gap-2 border-b border-edge px-4 py-2.5 text-xs font-semibold tracking-wider text-slate-400 uppercase">
            Columns <span className="font-medium text-slate-500">{structure.columns.length}</span>
          </h4>
          <div className="overflow-x-auto"><table className="w-full min-w-[46rem] text-sm">
            <thead>
              <tr className="border-b border-edge">
                <th className={`${th} w-10 text-right`}>#</th>
                <th className={th}>Name</th>
                <th className={th}>Type</th>
                <th className={`${th} text-center`}>Null</th>
                <th className={th}>Default</th>
                <th className={th}>Comment</th>
              </tr>
            </thead>
            <tbody>
              {structure.columns.map((c) => (
                <tr key={c.name} className="net-row border-b border-edge/60 last:border-0">
                  <td className="px-3 py-2 text-right text-xs text-slate-500 tabular-nums">{c.ordinal}</td>
                  <td className="px-3 py-2">
                    <span className="flex items-center gap-1.5 whitespace-nowrap">
                      {c.isPrimaryKey ? <KeyRound size={12} className="text-amber-400" /> : fkOf.has(c.name) ? <Link2 size={12} style={{ color: 'var(--cell-date)' }} /> : <span className="w-3" />}
                      <span className="font-mono font-medium text-slate-200 select-text">{c.name}</span>
                      {c.isPrimaryKey && <Chip tone="amber" className="!py-0 !text-[10px]">PK</Chip>}
                      {c.isUnique && !c.isPrimaryKey && <Chip tone="sky" className="!py-0 !text-[10px]">unique</Chip>}
                      {c.isAutoIncrement && <Chip tone="violet" className="!py-0 !text-[10px]">auto</Chip>}
                      {fkOf.has(c.name) && <span className="text-[11px] text-slate-500">→ {fkOf.get(c.name)}</span>}
                    </span>
                  </td>
                  <td className="px-3 py-2 font-mono text-xs whitespace-nowrap text-slate-300 select-text">{c.dataType}</td>
                  <td className="px-3 py-2 text-center text-xs whitespace-nowrap">{c.nullable ? <span className="text-slate-400">yes</span> : <span className="font-semibold text-slate-200">NOT NULL</span>}</td>
                  <td className="max-w-[16rem] truncate px-3 py-2 font-mono text-xs text-slate-400 select-text" title={c.defaultValue ?? ''}>
                    {c.defaultValue ?? <span className="text-slate-600">—</span>}
                  </td>
                  <td className="max-w-[18rem] truncate px-3 py-2 text-xs text-slate-500" title={c.comment ?? ''}>
                    {c.comment ?? ''}
                  </td>
                </tr>
              ))}
            </tbody>
          </table></div>
        </section>

        <div className="grid gap-5 xl:grid-cols-2">
          <section className="overflow-hidden rounded-xl border border-edge bg-panel">
            <h4 className="flex items-center gap-2 border-b border-edge px-4 py-2.5 text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Indexes <span className="font-medium text-slate-500">{structure.indexes.length}</span>
            </h4>
            {structure.indexes.length === 0 ? (
              <p className="px-4 py-5 text-sm text-slate-500">No indexes{tab.objectKind !== 'table' ? ' (views have none)' : ''}.</p>
            ) : (
              <table className="w-full text-sm">
                <thead>
                  <tr className="border-b border-edge">
                    <th className={th}>Name</th>
                    <th className={th}>Columns</th>
                    <th className={th}>Type</th>
                  </tr>
                </thead>
                <tbody>
                  {structure.indexes.map((i) => (
                    <tr key={i.name} className="net-row border-b border-edge/60 last:border-0">
                      <td className="px-3 py-2 font-mono text-xs text-slate-200 select-text">{i.name}</td>
                      <td className="px-3 py-2 font-mono text-xs text-slate-300">{i.columns.join(', ')}</td>
                      <td className="px-3 py-2">
                        <span className="flex flex-wrap gap-1">
                          {i.primary ? <Chip tone="amber" className="!py-0 !text-[10px]">primary</Chip> : i.unique ? <Chip tone="sky" className="!py-0 !text-[10px]">unique</Chip> : null}
                          {i.method && <Chip className="!py-0 !text-[10px]">{i.method.toLowerCase()}</Chip>}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>

          <section className="overflow-hidden rounded-xl border border-edge bg-panel">
            <h4 className="flex items-center gap-2 border-b border-edge px-4 py-2.5 text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Foreign keys <span className="font-medium text-slate-500">{structure.foreignKeys.length}</span>
            </h4>
            {structure.foreignKeys.length === 0 ? (
              <p className="px-4 py-5 text-sm text-slate-500">No foreign keys.</p>
            ) : (
              <table className="w-full text-sm">
                <thead>
                  <tr className="border-b border-edge">
                    <th className={th}>Columns</th>
                    <th className={th}>References</th>
                    <th className={th}>On delete</th>
                  </tr>
                </thead>
                <tbody>
                  {structure.foreignKeys.map((f) => (
                    <tr key={f.name} className="net-row border-b border-edge/60 last:border-0" title={f.name}>
                      <td className="px-3 py-2 font-mono text-xs text-slate-200">{f.columns.join(', ')}</td>
                      <td className="px-3 py-2">
                        <button type="button" onClick={() => openRef(f.refSchema, f.refTable)} className="font-mono text-xs text-accent hover:underline">
                          {f.refSchema && f.refSchema !== tab.schema ? `${f.refSchema}.` : ''}
                          {f.refTable}({f.refColumns.join(', ')})
                        </button>
                      </td>
                      <td className="px-3 py-2 text-xs text-slate-400">{f.onDelete ?? '—'}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>
        </div>
        <p className="text-[11px] text-slate-500">
          {engineMeta(src.engine).label} · {qualifiedName(src.engine, tab.schema, tab.object)}
        </p>
      </div>
    </div>
  )
}

// ================================================================ ddl

function DdlView({ tab, src, structure, error }: { tab: TableTabState; src: DataSource; structure: TableStructure | null; error: string | null }) {
  if (error) return <div className="p-4"><ErrorBox title="Couldn’t read the DDL" detail={error} /></div>
  if (!structure)
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 size={18} className="animate-spin text-slate-500" />
      </div>
    )
  const ddl = structure.ddl
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-edge px-3 py-1.5 text-xs text-slate-500">
        Generated by the server · read-only
        <span className="flex-1" />
        <Btn variant="ghost" size="xs" icon={<Copy size={12} />} disabled={!ddl} onClick={() => ddl && void copyText(ddl, 'DDL copied')}>
          Copy
        </Btn>
        <Btn variant="ghost" size="xs" icon={<Code2 size={12} />} disabled={!ddl} onClick={() => ddl && void newQuery(src, tab.database, `${ddl}\n`)}>
          Open in query editor
        </Btn>
      </div>
      {ddl ? (
        <div className="min-h-0 flex-1">
          <Suspense fallback={<pre className="p-4 font-mono text-xs text-slate-400">{ddl}</pre>}>
            <SqlEditor value={ddl} engine={src.engine} readOnly />
          </Suspense>
        </div>
      ) : (
        <p className="p-6 text-sm text-slate-500">{engineMeta(src.engine).label} didn’t return a CREATE statement for this object.</p>
      )}
    </div>
  )
}
