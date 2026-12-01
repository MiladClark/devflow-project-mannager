/**
 * Query tab: CodeMirror SQL editor (schema-aware completion), run all /
 * selection / current statement, cancel, multiple result sets, error position
 * highlighting, destructive-statement confirmation, history and snippets.
 */
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  Bookmark,
  BookmarkPlus,
  CheckCircle2,
  Clock,
  Copy,
  Database,
  Download,
  History as HistoryIcon,
  Loader2,
  PanelRightClose,
  PanelRightOpen,
  Pencil,
  Play,
  Square,
  TextCursorInput,
  Trash2,
  XCircle,
  Info,
  CornerDownLeft,
} from 'lucide-react'
import type { SQLNamespace } from '@codemirror/lang-sql'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { dbKey, errMsg, objKey, useData, useLibrary, type QueryTabState } from '../../state/data'
import { useHost } from '../../state/remote'
import { downloadText, fmtAgo, fmtInt, fmtMs, qualifiedName } from '../../lib/data-format'
import type { CellValue, DataSource, QueryResult, QueryResultSet } from '../../shared/data'
import type { SqlEditorHandle } from './SqlEditor'
import { DataGrid, type GridColumn } from './DataGrid'
import { CellViewer } from './CellViewer'
import { Btn, Dialog, IconBtn, Kbd, SearchInput, SplitHandle, copyText, flash, useSplitter, type MenuItemDef } from './ui'
import { cellRaw, columnCategory, toCsv, toJson, toSqlInserts, toTsv } from './cells'

const SqlEditor = lazy(() => import('./SqlEditor'))

interface RunState {
  result: QueryResult
  /** offset of the executed text inside the editor (for error positions) */
  offset: number
  text: string
  at: number
  wallMs: number
}

const structureWarmup = new Set<string>()

export function QueryPanel({ tab, src, visible }: { tab: QueryTabState; src: DataSource; visible: boolean }) {
  const st = useData.getState
  const editorRef = useRef<SqlEditorHandle>(null)
  const dbs = useData((s) => s.dbs[src.id]?.data)
  const schema = useData((s) => s.schemas[dbKey(src.id, tab.database)]?.data)
  const structures = useData((s) => s.structures)
  const [sql, setSql] = useState(tab.sql)
  const [running, setRunning] = useState(false)
  const [elapsed, setElapsed] = useState(0)
  const [run, setRun] = useState<RunState | null>(null)
  const [activeSet, setActiveSet] = useState(0)
  const [maxRows, setMaxRows] = useState(1000)
  const [confirm, setConfirm] = useState<{ reason: string; statements: string[]; text: string; offset: number } | null>(null)
  const [libraryOpen, setLibraryOpen] = useState(false)
  const [snippetDialog, setSnippetDialog] = useState(false)
  const runSeq = useRef(0)
  const addHistory = useLibrary((s) => s.addHistory)
  const host = useHost(src.hostId)
  const split = useSplitter({ storageKey: 'devflow-data-query-editor-h', initial: 260, min: 110, max: () => Math.max(200, window.innerHeight - 320), axis: 'y' })

  // persist the draft (debounced through the store)
  useEffect(() => {
    if (sql === tab.sql) return
    const t = setTimeout(() => st().updateTab(tab.id, { sql }), 400)
    return () => clearTimeout(t)
  }, [sql, tab.id, tab.sql, st])

  useEffect(() => {
    void st().loadDatabases(src.id)
    void st().loadSchema(src.id, tab.database)
  }, [src.id, tab.database, st])

  // warm up column lists for autocompletion (once per database per session)
  useEffect(() => {
    if (!schema || !visible) return
    const k = dbKey(src.id, tab.database)
    if (structureWarmup.has(k)) return
    structureWarmup.add(k)
    const objs = schema.flatMap((s) => s.objects).filter((o) => o.kind === 'table' || o.kind === 'view' || o.kind === 'materialized-view').filter((o) => !/^(pg_catalog|information_schema)$/.test(o.schema ?? '')).slice(0, 40)
    let cancelled = false
    let finished = false
    void (async () => {
      for (const o of objs) {
        if (cancelled) return
        try {
          await st().getStructure(src.id, tab.database, o.schema, o.name)
        } catch {
          /* completion stays table-level for this one */
        }
      }
      finished = true
    })()
    return () => {
      cancelled = true
      // interrupted (tab hidden / closed) — let the next visible tab finish it (cached ones are instant)
      if (!finished) structureWarmup.delete(k)
    }
  }, [schema, visible, src.id, tab.database, st])

  const completion = useMemo((): { ns: SQLNamespace; def?: string } | undefined => {
    if (!schema) return undefined
    const nested = src.engine === 'postgres' && !(schema.length === 1 && schema[0].name === '')
    const colsFor = (s: string | null, name: string) => structures[objKey(src.id, tab.database, s, name)]?.columns.map((c) => c.name) ?? []
    if (nested) {
      const ns: Record<string, Record<string, string[]>> = {}
      for (const s of schema) {
        ns[s.name] = {}
        for (const o of s.objects) ns[s.name][o.name] = colsFor(o.schema, o.name)
      }
      return { ns, def: schema.some((s) => s.name === 'public') ? 'public' : schema[0]?.name }
    }
    const ns: Record<string, string[]> = {}
    for (const o of schema.flatMap((s) => s.objects)) ns[o.name] = colsFor(o.schema, o.name)
    return { ns }
  }, [schema, structures, src.id, src.engine, tab.database])

  // elapsed timer while running
  useEffect(() => {
    if (!running) return
    const t0 = performance.now()
    const i = setInterval(() => setElapsed(performance.now() - t0), 100)
    return () => clearInterval(i)
  }, [running])

  const execute = useCallback(
    async (text: string, offset: number, confirmDestructive = false) => {
      if (!text.trim()) {
        flash('Nothing to run', 'err')
        return
      }
      const id = ++runSeq.current
      setRunning(true)
      setElapsed(0)
      editorRef.current?.markError(null)
      const t0 = performance.now()
      let result: QueryResult
      try {
        result = await api.dataQuery(src.id, tab.database, text, { maxRows, confirmDestructive })
      } catch (e) {
        result = { ok: false, sets: [], error: { message: errMsg(e), position: null, code: null } }
      }
      if (id !== runSeq.current) return
      setRunning(false)
      const wallMs = performance.now() - t0
      if (result.needsConfirmation) {
        setConfirm({ ...result.needsConfirmation, text, offset })
        return
      }
      setRun({ result, offset, text, at: Date.now(), wallMs })
      const firstWithRows = result.sets.findIndex((s) => s.columns.length > 0)
      setActiveSet(result.error ? result.sets.length : Math.max(0, firstWithRows))
      if (result.error?.position != null) editorRef.current?.markError(offset + result.error.position - 1)
      const rows = result.sets.reduce((n, s) => n + (s.columns.length ? s.rows.length : (s.rowsAffected ?? 0)), 0)
      addHistory({ sql: text.trim(), sourceId: src.id, sourceName: src.name, database: tab.database, ok: result.ok, tookMs: result.sets.reduce((n, s) => n + s.tookMs, 0) || wallMs, rows, error: result.error?.message })
      if (result.ok && /\b(create|drop|alter|rename|truncate)\b/i.test(text)) {
        st().invalidate(src.id, tab.database)
        void st().loadSchema(src.id, tab.database, true)
        void st().loadDatabases(src.id, true)
      }
    },
    [src.id, src.name, tab.database, maxRows, addHistory, st],
  )

  function runAll() {
    const ed = editorRef.current
    if (!ed || running) return
    void execute(ed.getValue(), 0)
  }
  function runSelection() {
    const ed = editorRef.current
    if (!ed || running) return
    const sel = ed.getSelection()
    if (sel.text.trim()) void execute(sel.text, sel.from)
    else {
      const cur = ed.getCurrentStatement()
      void execute(cur.text, cur.from)
    }
  }
  async function cancel() {
    try {
      const r = await api.dataCancel(src.id)
      if (!r.ok) notify('warn', 'Could not cancel the query', r.error)
      else flash('Cancel requested')
    } catch (e) {
      notify('warn', 'Could not cancel the query', errMsg(e))
    }
  }

  const sets = run?.result.sets ?? []
  const err = run?.result.error
  const showingMessages = activeSet >= sets.length
  const set = showingMessages ? null : sets[activeSet]
  const errLineCol = useMemo(() => {
    if (!run || err?.position == null) return null
    const abs = run.offset + err.position - 1
    const before = sql.slice(0, abs)
    const line = before.split('\n').length
    const col = abs - before.lastIndexOf('\n')
    return { line, col }
  }, [run, err, sql])

  return (
    <div className="flex h-full min-h-0">
      <div className="flex min-w-0 flex-1 flex-col">
        {/* toolbar */}
        {/* wraps instead of scrolling: a hidden-scrollbar strip pushed History & snippets out of reach on narrow panels */}
        <div className="@container flex shrink-0 flex-wrap items-center gap-1.5 border-b border-edge px-3 py-2">
          {running ? (
            <Btn variant="danger-soft" size="sm" icon={<Square size={12} />} onClick={() => void cancel()} title="Cancel the running query">
              Cancel · {fmtMs(elapsed)}
            </Btn>
          ) : (
            <Btn variant="primary" size="sm" icon={<Play size={13} />} onClick={runAll} title="Run everything (Ctrl+Enter)">
              Run
            </Btn>
          )}
          <Btn variant="secondary" size="sm" icon={<TextCursorInput size={13} />} onClick={runSelection} disabled={running} title="Run the selection, or the statement under the caret (Ctrl+Shift+Enter)">
            Run selection
          </Btn>
          <span className="mx-1 h-5 w-px bg-edge" />
          <label className="flex h-8 items-center gap-1.5 rounded-lg border border-edge pr-1 pl-2.5 text-xs text-slate-400">
            <Database size={13} />
            <select
              value={tab.database}
              // switching mid-run would label the running database's result with the new one
              disabled={running}
              title={running ? 'Wait for the query to finish (or cancel it) to switch databases' : undefined}
              onChange={(e) => {
                st().updateTab(tab.id, { database: e.target.value })
                editorRef.current?.markError(null)
              }}
              className="w-auto max-w-[9rem] bg-transparent py-1 text-xs font-medium text-slate-200 outline-none disabled:opacity-60"
              aria-label="Database"
            >
              {(dbs ?? [{ name: tab.database, isSystem: false }]).map((d) => (
                <option key={d.name} value={d.name}>
                  {d.name}
                  {d.isSystem ? ' (system)' : ''}
                </option>
              ))}
            </select>
          </label>
          <select value={maxRows} onChange={(e) => setMaxRows(Number(e.target.value))} className="net-select !h-8 !py-0 !text-xs" aria-label="Row limit per result set" title="Rows returned per result set">
            {[100, 500, 1000, 5000, 10000].map((n) => (
              <option key={n} value={n}>
                {fmtInt(n)} rows
              </option>
            ))}
          </select>
          {src.readOnly && <span className="shrink-0 rounded-md bg-amber-500/10 px-2 py-1 text-[11px] font-medium whitespace-nowrap text-amber-400">Read-only source — writes are refused</span>}
          {!src.readOnly && host?.environment === 'production' && (
            <span className="shrink-0 rounded-md bg-rose-500/10 px-2 py-1 text-[11px] font-medium whitespace-nowrap text-rose-400" title={`${src.name} is on the production server ${host.name}`}>
              Production server
            </span>
          )}
          <span className="flex-1" />
          <span className="hidden items-center gap-1 text-[11px] text-slate-500 @5xl:flex">
            <Kbd>Ctrl</Kbd>+<Kbd>Enter</Kbd> run · <Kbd>Ctrl</Kbd>+<Kbd>Shift</Kbd>+<Kbd>Enter</Kbd> selection
          </span>
          {/* ml-auto keeps these right-aligned when the toolbar wraps */}
          <span className="ml-auto flex items-center gap-1.5">
            <IconBtn label="Save as snippet (Ctrl+S)" onClick={() => setSnippetDialog(true)} disabled={!sql.trim()}>
              <BookmarkPlus size={15} />
            </IconBtn>
            <IconBtn label={libraryOpen ? 'Hide history & snippets' : 'History & snippets'} active={libraryOpen} onClick={() => setLibraryOpen((o) => !o)}>
              {libraryOpen ? <PanelRightClose size={15} /> : <PanelRightOpen size={15} />}
            </IconBtn>
          </span>
        </div>

        {/* editor */}
        <div className="relative shrink-0" style={{ height: split.size }}>
          <Suspense
            fallback={
              <div className="flex h-full items-center justify-center">
                <Loader2 size={18} className="animate-spin text-slate-500" />
              </div>
            }
          >
            <SqlEditor
              ref={editorRef}
              value={sql}
              onChange={setSql}
              engine={src.engine}
              schema={completion?.ns}
              defaultSchema={completion?.def}
              onRun={runAll}
              onRunSelection={runSelection}
              onSave={() => setSnippetDialog(true)}
              autoFocus={visible && !tab.sql}
              placeholder={`-- ${src.name} · ${tab.database}\n-- Write SQL, then Ctrl+Enter`}
            />
          </Suspense>
        </div>
        <SplitHandle axis="y" onPointerDown={split.onPointerDown} onKeyDown={split.onKeyDown} dragging={split.dragging} label="Resize editor" value={Math.round(split.size)} />

        {/* results */}
        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex h-9 shrink-0 items-center gap-1 overflow-x-auto border-b border-edge bg-panel2/50 px-2">
            {!run && !running && <span className="px-1 text-xs text-slate-500">Results appear here</span>}
            {running && (
              <span className="flex items-center gap-1.5 px-1 text-xs text-slate-400">
                <Loader2 size={13} className="animate-spin text-accent" /> Running on {tab.database}… {fmtMs(elapsed)}
              </span>
            )}
            {!running &&
              sets.map((s, i) => (
                <button key={i} type="button" onClick={() => setActiveSet(i)} className={`dx-subtab !h-7 shrink-0 ${activeSet === i ? 'dx-subtab-active' : ''}`} title={s.statement}>
                  {s.columns.length ? (
                    <>
                      Result {sets.length > 1 ? i + 1 : ''} <span className="text-slate-500 tabular-nums">{fmtInt(s.rows.length)}</span>
                    </>
                  ) : (
                    <>
                      <CheckCircle2 size={12} className="text-emerald-400" />
                      {s.statement.split(/\s+/)[0]?.toUpperCase()} {s.rowsAffected != null ? <span className="text-slate-500 tabular-nums">{fmtInt(s.rowsAffected)}</span> : null}
                    </>
                  )}
                </button>
              ))}
            {!running && run && (
              <button type="button" onClick={() => setActiveSet(sets.length)} className={`dx-subtab !h-7 shrink-0 ${showingMessages ? 'dx-subtab-active' : ''}`}>
                {err ? <XCircle size={12} className="text-rose-400" /> : <Info size={12} />} Messages
              </button>
            )}
            <span className="flex-1" />
            {!running && run && (
              <span className="shrink-0 px-1 text-[11px] text-slate-500 tabular-nums">
                {set ? `${set.columns.length ? `${fmtInt(set.rows.length)} row${set.rows.length === 1 ? '' : 's'}` : set.rowsAffected != null ? `${fmtInt(set.rowsAffected)} affected` : 'done'} · ${fmtMs(set.tookMs)}` : `${sets.length} statement${sets.length === 1 ? '' : 's'} · ${fmtMs(run.wallMs)}`}
              </span>
            )}
          </div>

          <div className="relative flex min-h-0 flex-1 flex-col">
            {!run ? (
              <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-xs text-slate-500">
                <CornerDownLeft size={20} className="text-slate-600" />
                Run a query to see results — every statement gets its own result tab.
              </div>
            ) : showingMessages || !set ? (
              <Messages run={run} errLineCol={errLineCol} onJump={() => err?.position != null && editorRef.current?.markError(run.offset + err.position - 1)} />
            ) : set.columns.length ? (
              <ResultGrid key={`${run.at}-${activeSet}`} set={set} src={src} tabId={tab.id} index={activeSet} />
            ) : (
              <div className="flex h-full flex-col items-center justify-center gap-2 text-center">
                <CheckCircle2 size={22} className="text-emerald-400" />
                <p className="text-sm text-slate-200">{set.rowsAffected != null ? `${fmtInt(set.rowsAffected)} row${set.rowsAffected === 1 ? '' : 's'} affected` : (set.notice ?? 'Statement executed')}</p>
                <p className="max-w-xl truncate font-mono text-xs text-slate-500">{set.statement}</p>
              </div>
            )}
          </div>
        </div>
      </div>

      {libraryOpen && (
        <Library
          src={src}
          onLoad={(text) => {
            setSql(text)
            editorRef.current?.setValue(text)
            editorRef.current?.focus()
          }}
          onInsert={(text) => editorRef.current?.insert(text)}
          onClose={() => setLibraryOpen(false)}
        />
      )}

      {/* destructive confirmation */}
      <Dialog
        open={!!confirm}
        onClose={() => setConfirm(null)}
        tone="danger"
        width={620}
        icon={<AlertTriangle size={17} className="text-rose-400" />}
        title="Run destructive statements?"
        description={
          <>
            {confirm?.reason}. DevFlow held back the whole script — nothing has run yet. Database: <b className="text-slate-200">{tab.database}</b> on <b className="text-slate-200">{src.name}</b>.
          </>
        }
        footer={
          <>
            <Btn variant="secondary" data-autofocus onClick={() => setConfirm(null)}>
              Cancel
            </Btn>
            <Btn
              variant="danger"
              onClick={() => {
                const c = confirm
                setConfirm(null)
                if (c) void execute(c.text, c.offset, true)
              }}
            >
              Run anyway
            </Btn>
          </>
        }
      >
        <p className="mb-2 text-xs font-medium text-slate-400">Flagged statement{(confirm?.statements.length ?? 0) > 1 ? 's' : ''}</p>
        <div className="space-y-2">
          {confirm?.statements.map((s, i) => (
            <pre key={i} className="max-h-40 overflow-auto rounded-lg border border-rose-500/25 bg-rose-500/5 px-3 py-2 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-slate-200 select-text">
              {s}
            </pre>
          ))}
        </div>
      </Dialog>

      <SnippetDialog open={snippetDialog} sql={sql} onClose={() => setSnippetDialog(false)} />
    </div>
  )
}

// ---------------------------------------------------------------- messages

function Messages({ run, errLineCol, onJump }: { run: RunState; errLineCol: { line: number; col: number } | null; onJump: () => void }) {
  const err = run.result.error
  return (
    <div className="h-full overflow-y-auto p-3 font-mono text-[12px] leading-relaxed">
      {run.result.sets.map((s, i) => (
        <p key={i} className="flex gap-2 text-slate-400">
          <CheckCircle2 size={13} className="mt-0.5 shrink-0 text-emerald-400" />
          <span className="min-w-0">
            <span className="text-slate-300">{s.statement.length > 140 ? `${s.statement.slice(0, 140)}…` : s.statement}</span>
            <span className="block text-slate-500">
              {s.columns.length ? `${fmtInt(s.rows.length)} row${s.rows.length === 1 ? "" : "s"} returned` : s.rowsAffected != null ? `${fmtInt(s.rowsAffected)} row${s.rowsAffected === 1 ? "" : "s"} affected` : 'OK'} in {fmtMs(s.tookMs)}
              {s.truncated && <span className="text-amber-400"> · truncated at the row limit</span>}
              {s.notice && <span> · {s.notice}</span>}
            </span>
          </span>
        </p>
      ))}
      {err && (
        <div className="mt-2 rounded-lg border border-rose-500/30 bg-rose-500/5 p-3" role="alert">
          <p className="flex items-start gap-2 text-rose-400">
            <XCircle size={14} className="mt-0.5 shrink-0" />
            <span className="min-w-0 break-words whitespace-pre-wrap select-text">
              {err.code && <span className="mr-1.5 rounded bg-rose-500/15 px-1.5 py-px text-[11px]">{err.code}</span>}
              {err.message}
            </span>
          </p>
          {errLineCol && (
            <button type="button" onClick={onJump} className="mt-2 ml-5.5 text-[11.5px] text-accent hover:underline">
              Line {errLineCol.line}, column {errLineCol.col} — show in editor
            </button>
          )}
          {run.result.sets.length > 0 && <p className="mt-1 ml-5.5 text-[11.5px] text-slate-500">Statements before the error ran; the rest were skipped.</p>}
        </div>
      )}
      {!err && !run.result.sets.length && <p className="text-slate-500">No statements were executed.</p>}
    </div>
  )
}

// ---------------------------------------------------------------- result grid

function ResultGrid({ set, src, tabId, index }: { set: QueryResultSet; src: DataSource; tabId: string; index: number }) {
  const columns: GridColumn[] = useMemo(() => set.columns.map((c, i) => ({ name: c.name, dataType: c.dataType, cat: columnCategory(c.dataType, set.rows.find((r) => r[i] != null)?.[i]) })), [set])
  const [sort, setSort] = useState<{ column: string; dir: 'asc' | 'desc' } | null>(null)
  const [selectedRows, setSelectedRows] = useState<Set<number>>(new Set())
  const [active, setActive] = useState<{ row: number; col: number } | null>(null)
  const [viewer, setViewer] = useState<{ row: number; col: number } | null>(null)

  const order = useMemo(() => {
    const idx = set.rows.map((_, i) => i)
    if (!sort) return idx
    const ci = set.columns.findIndex((c) => c.name === sort.column)
    const dir = sort.dir === 'asc' ? 1 : -1
    const num = (v: CellValue) => {
      const r = cellRaw(v)
      const n = r == null ? NaN : Number(r)
      return Number.isFinite(n) ? n : null
    }
    return idx.sort((a, b) => {
      const va = set.rows[a][ci]
      const vb = set.rows[b][ci]
      if (va == null && vb == null) return 0
      if (va == null) return 1
      if (vb == null) return -1
      const na = num(va)
      const nb = num(vb)
      if (na != null && nb != null) return (na - nb) * dir
      return (cellRaw(va) ?? '').localeCompare(cellRaw(vb) ?? '') * dir
    })
  }, [set, sort])

  const cellAt = useCallback((r: number, c: number) => set.rows[order[r]]?.[c] ?? null, [set, order])
  const names = set.columns.map((c) => c.name)
  const rowsOf = (rows: number[]) => rows.map((r) => set.rows[order[r]])

  function copyRows(rows: number[], as: 'tsv' | 'csv' | 'json' | 'sql') {
    const data = rowsOf(rows)
    const text = as === 'csv' ? toCsv(names, data) : as === 'json' ? toJson(names, data) : as === 'sql' ? toSqlInserts(src.engine, qualifiedName(src.engine, null, 'result'), names, data) : toTsv(names, data)
    void copyText(text, `Copied ${rows.length} row${rows.length > 1 ? 's' : ''}`)
  }

  const menuItems = ({ row, col, rows }: { row: number | null; col: number | null; rows: number[] }): MenuItemDef[] => {
    const items: MenuItemDef[] = []
    if (row != null && col != null) {
      items.push({ label: 'Copy cell', icon: <Copy size={13} />, hint: 'Ctrl+C', onSelect: () => void copyText(cellRaw(cellAt(row, col)) ?? 'NULL', 'Cell copied') })
      items.push({ label: 'View value…', onSelect: () => setViewer({ row, col }) })
    }
    if (rows.length)
      items.push(
        { separator: true },
        { label: `Copy row${rows.length > 1 ? `s (${rows.length})` : ''}`, icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'tsv') },
        { label: 'Copy as JSON', icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'json') },
        { label: 'Copy as CSV', icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'csv') },
        { label: 'Copy as SQL INSERT', icon: <Copy size={13} />, onSelect: () => copyRows(rows, 'sql') },
      )
    items.push(
      { separator: true },
      { label: 'Download all as CSV', icon: <Download size={13} />, onSelect: () => downloadText(`result-${index + 1}.csv`, toCsv(names, set.rows), 'text/csv') },
      { label: 'Download all as JSON', icon: <Download size={13} />, onSelect: () => downloadText(`result-${index + 1}.json`, toJson(names, set.rows), 'application/json') },
    )
    return items
  }

  const vcol = viewer ? columns[viewer.col] : null
  return (
    <>
      {(set.truncated || set.notice) && (
        <div className="flex shrink-0 items-center gap-2 border-b border-amber-500/20 bg-amber-500/8 px-3 py-1 text-[11.5px] text-amber-300">
          <AlertTriangle size={12} /> {set.truncated ? `Only the first ${fmtInt(set.rows.length)} rows were returned — raise the row limit or add LIMIT/WHERE.` : set.notice}
        </div>
      )}
      <DataGrid
        gridKey={`q|${tabId}|${index}|${names.join(',')}`}
        columns={columns}
        rowCount={set.rows.length}
        cellAt={cellAt}
        sort={sort}
        onSort={(c) => setSort((s) => (s?.column !== c ? { column: c, dir: 'asc' } : s.dir === 'asc' ? { column: c, dir: 'desc' } : null))}
        onOpenValue={(r, c) => setViewer({ row: r, col: c })}
        menuItems={menuItems}
        selectedRows={selectedRows}
        onSelectedRowsChange={setSelectedRows}
        active={active}
        onActiveChange={setActive}
        onCopy={(rows, cell) => (rows.length ? copyRows(rows, 'tsv') : cell && void copyText(cellRaw(cellAt(cell.row, cell.col)) ?? 'NULL', 'Cell copied'))}
        empty={<span className="text-sm text-slate-500">The query returned no rows</span>}
        className="flex-1"
      />
      {viewer && vcol && <CellViewer open onClose={() => setViewer(null)} column={vcol.name} dataType={vcol.dataType} cat={vcol.cat} value={cellAt(viewer.row, viewer.col)} />}
    </>
  )
}

// ---------------------------------------------------------------- history & snippets

function Library({ src, onLoad, onInsert, onClose }: { src: DataSource; onLoad: (sql: string) => void; onInsert: (sql: string) => void; onClose: () => void }) {
  const history = useLibrary((s) => s.history)
  const snippets = useLibrary((s) => s.snippets)
  const lib = useLibrary.getState
  const [tab, setTab] = useState<'history' | 'snippets'>('history')
  const [q, setQ] = useState('')
  const [onlyThis, setOnlyThis] = useState(true)
  const [renaming, setRenaming] = useState<string | null>(null)
  const query = q.trim().toLowerCase()

  const hist = history.filter((h) => (!onlyThis || h.sourceId === src.id) && (!query || h.sql.toLowerCase().includes(query)))
  const snips = snippets.filter((s) => !query || s.name.toLowerCase().includes(query) || s.sql.toLowerCase().includes(query))

  return (
    <aside className="flex w-[19rem] shrink-0 flex-col border-l border-edge bg-panel2/40" aria-label="History and snippets">
      <div className="flex shrink-0 items-center gap-1 border-b border-edge px-2 py-1.5">
        <button type="button" onClick={() => setTab('history')} className={`dx-subtab !h-7 ${tab === 'history' ? 'dx-subtab-active' : ''}`}>
          <HistoryIcon size={12} /> History
        </button>
        <button type="button" onClick={() => setTab('snippets')} className={`dx-subtab !h-7 ${tab === 'snippets' ? 'dx-subtab-active' : ''}`}>
          <Bookmark size={12} /> Snippets <span className="text-slate-500">{snippets.length || ''}</span>
        </button>
        <span className="flex-1" />
        <IconBtn label="Close" size="sm" onClick={onClose}>
          <PanelRightClose size={14} />
        </IconBtn>
      </div>
      <div className="shrink-0 space-y-1.5 px-2 py-2">
        <SearchInput value={q} onChange={setQ} placeholder={tab === 'history' ? 'Search history' : 'Search snippets'} size="sm" />
        {tab === 'history' && (
          <div className="flex items-center justify-between text-[11px] text-slate-500">
            <label className="flex items-center gap-1.5">
              <input type="checkbox" checked={onlyThis} onChange={(e) => setOnlyThis(e.target.checked)} className="accent-[var(--color-accent)]" />
              Only {src.name}
            </label>
            {history.length > 0 && (
              <button
                type="button"
                className="hover:text-rose-400"
                onClick={async () => {
                  const ok = await confirmAction({ title: 'Clear query history?', message: `All ${history.length} entries are removed from this computer.`, confirmLabel: 'Clear history', variant: 'danger' })
                  if (ok) lib().clearHistory()
                }}
              >
                Clear all
              </button>
            )}
          </div>
        )}
      </div>
      <div className="min-h-0 flex-1 space-y-1.5 overflow-y-auto px-2 pb-3">
        {tab === 'history' ? (
          hist.length === 0 ? (
            <p className="px-2 py-6 text-center text-xs text-slate-500">{history.length ? 'Nothing matches.' : 'Queries you run show up here.'}</p>
          ) : (
            hist.slice(0, 200).map((h) => (
              <div key={h.id} className="group rounded-lg border border-edge bg-panel p-2 text-xs">
                <button type="button" onClick={() => onLoad(h.sql)} className="block w-full text-left" title="Load into the editor (replaces its content)">
                  <pre className="line-clamp-3 font-mono text-[11.5px] leading-snug whitespace-pre-wrap text-slate-300">{h.sql}</pre>
                </button>
                <div className="mt-1.5 flex items-center gap-1.5 text-[10.5px] text-slate-500">
                  {h.ok ? <CheckCircle2 size={11} className="text-emerald-400" /> : <XCircle size={11} className="text-rose-400" />}
                  <span className="truncate" title={h.error ?? `${h.sourceName} · ${h.database}`}>
                    {h.database}
                  </span>
                  <span>·</span>
                  <Clock size={10} />
                  <span className="shrink-0">{fmtAgo(h.ts)}</span>
                  {h.rows != null && h.ok && <span className="shrink-0">· {fmtInt(h.rows)}</span>}
                  <span className="flex-1" />
                  <span className="hidden gap-0.5 group-hover:flex">
                    <IconBtn label="Insert at cursor" size="sm" className="!h-5 !w-5" onClick={() => onInsert(h.sql)}>
                      <CornerDownLeft size={11} />
                    </IconBtn>
                    <IconBtn label="Copy" size="sm" className="!h-5 !w-5" onClick={() => void copyText(h.sql, 'SQL copied')}>
                      <Copy size={11} />
                    </IconBtn>
                    <IconBtn label="Remove" size="sm" tone="danger" className="!h-5 !w-5" onClick={() => lib().removeHistory(h.id)}>
                      <Trash2 size={11} />
                    </IconBtn>
                  </span>
                </div>
              </div>
            ))
          )
        ) : snips.length === 0 ? (
          <p className="px-2 py-6 text-center text-xs leading-relaxed text-slate-500">{snippets.length ? 'Nothing matches.' : 'Save a query with Ctrl+S (or the bookmark button) to reuse it later.'}</p>
        ) : (
          snips.map((s) => (
            <div key={s.id} className="group rounded-lg border border-edge bg-panel p-2 text-xs">
              <div className="flex items-center gap-1.5">
                <Bookmark size={11} className="shrink-0 text-accent" />
                {renaming === s.id ? (
                  <input
                    autoFocus
                    defaultValue={s.name}
                    onBlur={(e) => {
                      lib().renameSnippet(s.id, e.target.value.trim() || s.name)
                      setRenaming(null)
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') (e.target as HTMLInputElement).blur()
                      if (e.key === 'Escape') setRenaming(null)
                    }}
                    className="net-input !h-6 min-w-0 flex-1 !px-1.5 !py-0 !text-xs"
                  />
                ) : (
                  <span className="min-w-0 flex-1 truncate font-medium text-slate-200">{s.name}</span>
                )}
                <span className="hidden gap-0.5 group-hover:flex">
                  <IconBtn label="Rename" size="sm" className="!h-5 !w-5" onClick={() => setRenaming(s.id)}>
                    <Pencil size={11} />
                  </IconBtn>
                  <IconBtn
                    label="Delete snippet"
                    size="sm"
                    tone="danger"
                    className="!h-5 !w-5"
                    onClick={async () => {
                      const ok = await confirmAction({ title: `Delete “${s.name}”?`, message: 'The snippet is removed from this computer.', confirmLabel: 'Delete', variant: 'danger' })
                      if (ok) lib().removeSnippet(s.id)
                    }}
                  >
                    <Trash2 size={11} />
                  </IconBtn>
                </span>
              </div>
              <button type="button" onClick={() => onLoad(s.sql)} className="mt-1 block w-full text-left" title="Load into the editor">
                <pre className="line-clamp-3 font-mono text-[11.5px] leading-snug whitespace-pre-wrap text-slate-400">{s.sql}</pre>
              </button>
              <div className="mt-1.5 flex gap-1">
                <Btn variant="ghost" size="xs" onClick={() => onLoad(s.sql)}>
                  Load
                </Btn>
                <Btn variant="ghost" size="xs" onClick={() => onInsert(s.sql)}>
                  Insert
                </Btn>
              </div>
            </div>
          ))
        )}
      </div>
    </aside>
  )
}

function SnippetDialog({ open, sql, onClose }: { open: boolean; sql: string; onClose: () => void }) {
  const [name, setName] = useState('')
  useEffect(() => {
    if (open) setName(sql.trim().split('\n')[0].replace(/^--\s*/, '').slice(0, 60))
  }, [open, sql])
  function save() {
    if (!sql.trim()) return
    useLibrary.getState().saveSnippet(name, sql)
    flash('Snippet saved')
    onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      width={460}
      icon={<BookmarkPlus size={17} className="text-accent" />}
      title="Save snippet"
      description="Snippets are stored on this computer and available in every query tab."
      footer={
        <>
          <Btn variant="secondary" onClick={onClose}>
            Cancel
          </Btn>
          <Btn variant="primary" onClick={save} disabled={!sql.trim()}>
            Save snippet
          </Btn>
        </>
      }
    >
      <label className="block text-xs font-medium text-slate-400">
        Name
        <input value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && save()} className="net-input mt-1.5 w-full" placeholder="Active users last 30 days" />
      </label>
      <pre className="mt-3 max-h-40 overflow-auto rounded-lg border border-edge bg-bg/50 p-2.5 font-mono text-[11.5px] whitespace-pre-wrap text-slate-400">{sql}</pre>
    </Dialog>
  )
}
