/**
 * MongoDB collection browser: Extended-JSON filter / sort / projection,
 * skip-limit paging, document cards with highlighted JSON (collapsible),
 * or one JSON array view.
 */
import { useCallback, useEffect, useMemo, useState } from 'react'
import { ArrowDownUp, Braces, ChevronDown, ChevronLeft, ChevronRight, Copy, FileJson, Filter, LayoutList, Loader2, Play, RotateCcw, ScanEye } from 'lucide-react'
import { api } from '../../lib/ipc'
import { errMsg, type MongoTabState } from '../../state/data'
import { downloadText, fmtInt, fmtMs } from '../../lib/data-format'
import type { DataSource, MongoFindResult } from '../../shared/data'
import { Btn, ErrorBox, IconBtn, copyText } from './ui'
import { JsonView } from './JsonView'
import { Segmented } from '../network/NetUi'

/** Accepts strict JSON or shell-style `{status: "draft"}`; returns an error message or null. */
function checkJson(text: string): string | null {
  const t = text.trim()
  if (!t) return null
  const parse = (s: string) => JSON.parse(s) as unknown
  try {
    let v: unknown
    try {
      // strict JSON first — the shell-style rewrite below would break e.g. "O'Brien"
      v = parse(t)
    } catch {
      v = parse(t.replace(/([{,]\s*)([A-Za-z_$][\w.$]*)\s*:/g, '$1"$2":').replace(/'/g, '"'))
    }
    if (!v || typeof v !== 'object' || Array.isArray(v)) return 'Must be a JSON object, e.g. { "status": "active" }'
    return null
  } catch (e) {
    return (e as Error).message.replace(/^JSON\.parse: /, '')
  }
}

const LIMITS = [20, 50, 100, 250]

export function MongoPanel({ tab, src }: { tab: MongoTabState; src: DataSource }) {
  const [filter, setFilter] = useState('{}')
  const [sort, setSort] = useState('{ "_id": -1 }')
  const [projection, setProjection] = useState('')
  const [limit, setLimit] = useState(20)
  const [skip, setSkip] = useState(0)
  const [applied, setApplied] = useState({ filter: '{}', sort: '{ "_id": -1 }', projection: '' })
  const [res, setRes] = useState<MongoFindResult | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [view, setView] = useState<'cards' | 'json'>('cards')
  const [reload, setReload] = useState(0)

  const errs = { filter: checkJson(filter), sort: checkJson(sort), projection: checkJson(projection) }
  const invalid = !!(errs.filter || errs.sort || errs.projection)

  useEffect(() => {
    let alive = true
    setLoading(true)
    setError(null)
    api
      .dataMongoFind(src.id, tab.database, tab.collection, { filter: applied.filter || '{}', sort: applied.sort || null, projection: applied.projection || null, skip, limit })
      .then((r) => alive && setRes(r))
      .catch((e) => alive && setError(errMsg(e)))
      .finally(() => alive && setLoading(false))
    return () => {
      alive = false
    }
  }, [src.id, tab.database, tab.collection, applied, skip, limit, reload])

  const run = useCallback(() => {
    if (invalid) return
    setSkip(0)
    setApplied({ filter, sort, projection })
    setReload((x) => x + 1)
  }, [invalid, filter, sort, projection])

  const total = res?.total ?? null
  const shown = res?.docs.length ?? 0
  const jsonAll = useMemo(() => (res ? `[\n${res.docs.map((d) => d.replace(/^/gm, '  ')).join(',\n')}\n]` : ''), [res])

  const field = (label: string, icon: React.ReactNode, value: string, set: (v: string) => void, err: string | null, placeholder: string, cls = '') => (
    <label className={`flex min-w-0 flex-col gap-1 ${cls}`}>
      <span className="flex items-center gap-1 text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">
        {icon}
        {label}
      </span>
      <input
        value={value}
        onChange={(e) => set(e.target.value)}
        onKeyDown={(e) => e.key === 'Enter' && run()}
        placeholder={placeholder}
        spellCheck={false}
        title={err ?? undefined}
        aria-invalid={!!err}
        className={`net-input !h-8 !py-0 font-mono !text-[12px] ${err ? '!border-rose-500/60' : ''}`}
      />
    </label>
  )

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="shrink-0 border-b border-edge px-3 py-2.5">
        <div className="grid grid-cols-[minmax(0,2fr)_minmax(0,1fr)_minmax(0,1fr)_auto] items-end gap-2">
          {field('Filter', <Filter size={10} />, filter, setFilter, errs.filter, '{ "status": "published" }')}
          {field('Sort', <ArrowDownUp size={10} />, sort, setSort, errs.sort, '{ "createdAt": -1 }')}
          {field('Projection', <ScanEye size={10} />, projection, setProjection, errs.projection, '{ "title": 1 }')}
          <div className="flex gap-1">
            <Btn variant="primary" size="sm" icon={<Play size={13} />} onClick={run} disabled={invalid} title="Find (Enter)">
              Find
            </Btn>
            <IconBtn
              label="Reset"
              onClick={() => {
                setFilter('{}')
                setSort('{ "_id": -1 }')
                setProjection('')
                setSkip(0)
                setApplied({ filter: '{}', sort: '{ "_id": -1 }', projection: '' })
              }}
            >
              <RotateCcw size={14} />
            </IconBtn>
          </div>
        </div>
        {invalid && <p className="mt-1.5 font-mono text-[11px] text-rose-400">{errs.filter ?? errs.sort ?? errs.projection}</p>}
      </div>

      <div className="flex shrink-0 items-center gap-2 border-b border-edge bg-panel2/50 px-3 py-1.5 text-[11.5px] text-slate-500">
        <span className="tabular-nums">
          {res ? (
            <>
              {shown ? `${fmtInt(skip + 1)}–${fmtInt(skip + shown)}` : '0'} of <span className="text-slate-300">{total != null ? fmtInt(total) : '?'}</span> documents · {fmtMs(res.tookMs)}
            </>
          ) : (
            'Loading…'
          )}
        </span>
        {loading && <Loader2 size={12} className="animate-spin" />}
        <span className="flex-1" />
        <Segmented
          size="sm"
          value={view}
          onChange={setView}
          ariaLabel="View"
          options={[
            { id: 'cards', label: <span className="flex items-center gap-1"><LayoutList size={12} />Documents</span> },
            { id: 'json', label: <span className="flex items-center gap-1"><Braces size={12} />JSON</span> },
          ]}
        />
        <IconBtn label="Copy page as JSON" size="sm" disabled={!res} onClick={() => void copyText(jsonAll, `Copied ${shown} documents`)}>
          <Copy size={13} />
        </IconBtn>
        <IconBtn label="Download page as JSON" size="sm" disabled={!res} onClick={() => downloadText(`${tab.collection}.json`, jsonAll, 'application/json')}>
          <FileJson size={13} />
        </IconBtn>
        <select value={limit} onChange={(e) => (setLimit(Number(e.target.value)), setSkip(0))} className="net-select !h-6 !py-0 !pr-6 !pl-2 !text-[11px]" aria-label="Documents per page">
          {LIMITS.map((n) => (
            <option key={n} value={n}>
              {n} / page
            </option>
          ))}
        </select>
        <IconBtn label="Previous page" size="sm" disabled={skip === 0 || loading} onClick={() => setSkip((s) => Math.max(0, s - limit))}>
          <ChevronLeft size={14} />
        </IconBtn>
        <IconBtn label="Next page" size="sm" disabled={loading || (total != null ? skip + limit >= total : shown < limit)} onClick={() => setSkip((s) => s + limit)}>
          <ChevronRight size={14} />
        </IconBtn>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {error ? (
          <ErrorBox title="Find failed" detail={error} />
        ) : !res ? (
          <div className="space-y-2">
            {[0, 1, 2].map((i) => (
              <div key={i} className="skeleton h-32 rounded-xl" />
            ))}
          </div>
        ) : !res.docs.length ? (
          <div className="flex h-full flex-col items-center justify-center gap-1.5 text-center text-sm text-slate-500">
            <FileJson size={22} className="text-slate-600" />
            No documents match this filter
          </div>
        ) : view === 'json' ? (
          <div className="rounded-xl border border-edge bg-bg/40 p-3">
            <JsonView text={jsonAll} />
          </div>
        ) : (
          <div className="grid gap-2.5 2xl:grid-cols-2">
            {res.docs.map((d, i) => (
              <DocCard key={`${skip}-${i}`} doc={d} n={skip + i + 1} />
            ))}
          </div>
        )}
      </div>
    </div>
  )
}

function DocCard({ doc, n }: { doc: string; n: number }) {
  const lines = doc.split('\n').length
  const long = lines > 16
  const [open, setOpen] = useState(!long)
  const id = doc.match(/"_id":\s*(\{\s*"\$oid":\s*"([0-9a-f]+)"\s*\}|"([^"]+)")/)
  const idText = id?.[2] ?? id?.[3] ?? null
  return (
    <div className="group min-w-0 rounded-xl border border-edge bg-panel">
      <div className="flex items-center gap-2 border-b border-edge/70 px-3 py-1.5 text-[11px] text-slate-500">
        <span className="tabular-nums">#{n}</span>
        {idText && <span className="truncate font-mono text-slate-400">_id {idText}</span>}
        <span className="flex-1" />
        <span className="tabular-nums">{lines} lines</span>
        <button type="button" onClick={() => void copyText(doc, 'Document copied')} className="rounded p-1 opacity-60 group-hover:opacity-100 hover:bg-panel2 hover:text-slate-200" aria-label="Copy document">
          <Copy size={12} />
        </button>
      </div>
      <div className={`relative overflow-hidden px-3 py-2 ${open ? '' : 'max-h-[17rem]'}`}>
        <JsonView text={doc} />
        {!open && <div className="pointer-events-none absolute inset-x-0 bottom-0 h-14 bg-gradient-to-t from-[var(--color-panel)] to-transparent" />}
      </div>
      {long && (
        <button type="button" onClick={() => setOpen((o) => !o)} className="flex w-full items-center justify-center gap-1 border-t border-edge/70 py-1 text-[11px] text-slate-500 hover:text-accent">
          <ChevronDown size={12} className={open ? 'rotate-180' : ''} /> {open ? 'Collapse' : `Show all ${lines} lines`}
        </button>
      )}
    </div>
  )
}
