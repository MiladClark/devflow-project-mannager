/**
 * Redis key browser: glob pattern + type filter over incremental SCAN
 * (infinite scroll), TTL countdowns, a typed value viewer for every Redis
 * type, and confirmed (multi-)delete.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Clock, Copy, KeyRound, Loader2, RefreshCw, Search, Trash2, Hourglass, Infinity as InfinityIcon } from 'lucide-react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { errMsg, type RedisTabState } from '../../state/data'
import { fmtInt, fmtUptime } from '../../lib/data-format'
import type { DataSource, RedisKey, RedisType, RedisValue } from '../../shared/data'
import { Btn, Chip, ErrorBox, IconBtn, SearchInput, copyText } from './ui'
import { JsonView } from './JsonView'
import { prettyJson } from './cells'

const TYPE_TONE: Record<RedisType, string> = {
  string: 'text-sky-400 bg-sky-500/10 border-sky-500/25',
  hash: 'text-violet-300 bg-violet-500/10 border-violet-500/25',
  list: 'text-amber-400 bg-amber-500/10 border-amber-500/25',
  set: 'text-emerald-400 bg-emerald-500/10 border-emerald-500/25',
  zset: 'text-rose-400 bg-rose-500/10 border-rose-500/25',
  stream: 'text-cyan-400 bg-cyan-500/10 border-cyan-500/25',
  other: 'text-slate-400 bg-panel2 border-edge',
}

function TypeBadge({ type }: { type: RedisType }) {
  return <span className={`inline-flex h-[18px] w-12 shrink-0 items-center justify-center rounded border text-[9.5px] font-bold tracking-wide uppercase ${TYPE_TONE[type]}`}>{type}</span>
}

function ttlText(ttl: number | null): string {
  if (ttl == null || ttl < 0) return 'no expiry'
  return fmtUptime(ttl)
}

const ROW = 30

export function RedisPanel({ tab, src }: { tab: RedisTabState; src: DataSource }) {
  const [patternInput, setPatternInput] = useState('*')
  const [pattern, setPattern] = useState('*')
  const [type, setType] = useState<RedisType | 'all'>('all')
  const [keys, setKeys] = useState<RedisKey[]>([])
  const [cursor, setCursor] = useState('0')
  const [done, setDone] = useState(false)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [selected, setSelected] = useState<string | null>(null)
  const [checked, setChecked] = useState<Set<string>>(new Set())
  const [value, setValue] = useState<RedisValue | null>(null)
  const [valueLoading, setValueLoading] = useState(false)
  const [valueError, setValueError] = useState<string | null>(null)
  const [fetchedAt, setFetchedAt] = useState(0)
  const [now, setNow] = useState(Date.now())
  const [scrollTop, setScrollTop] = useState(0)
  const [viewH, setViewH] = useState(500)
  const listRef = useRef<HTMLDivElement>(null)
  const gen = useRef(0)

  const scan = useCallback(
    async (reset: boolean) => {
      const g = reset ? ++gen.current : gen.current
      setLoading(true)
      setError(null)
      let cur = reset ? '0' : cursor
      let acc: RedisKey[] = []
      let finished = false
      try {
        // keep scanning until a screenful arrived (patterns can return sparse pages)
        for (let i = 0; i < 12; i++) {
          const r = await api.dataRedisScan(src.id, tab.db, pattern || '*', cur, 250)
          if (g !== gen.current) return
          acc = acc.concat(r.keys)
          cur = r.cursor
          if (r.done) {
            finished = true
            break
          }
          if (acc.length >= 120) break
        }
        setKeys((k) => {
          const base = reset ? [] : k
          const seen = new Set(base.map((x) => x.key))
          return base.concat(acc.filter((x) => !seen.has(x.key)))
        })
        setCursor(cur)
        setDone(finished)
      } catch (e) {
        if (g === gen.current) setError(errMsg(e))
      } finally {
        if (g === gen.current) setLoading(false)
      }
    },
    [src.id, tab.db, pattern, cursor],
  )

  useEffect(() => {
    setKeys([])
    setSelected(null)
    setChecked(new Set())
    void scan(true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [src.id, tab.db, pattern])

  useEffect(() => {
    const el = listRef.current
    if (!el) return
    const ro = new ResizeObserver(() => setViewH(el.clientHeight))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const filtered = useMemo(() => (type === 'all' ? keys : keys.filter((k) => k.type === type)), [keys, type])

  // infinite scroll
  function onScroll(e: React.UIEvent<HTMLDivElement>) {
    const el = e.currentTarget
    setScrollTop(el.scrollTop)
    if (!done && !loading && el.scrollTop + el.clientHeight > el.scrollHeight - ROW * 8) void scan(false)
  }

  const valueSeq = useRef(0)
  const loadValue = useCallback(
    async (key: string) => {
      // arrowing through keys fires overlapping GETs — only the latest may land
      const id = ++valueSeq.current
      setValueLoading(true)
      setValueError(null)
      // never show the previous key's value under this key's header
      setValue((v) => (v && v.key !== key ? null : v))
      try {
        const v = await api.dataRedisGet(src.id, tab.db, key)
        if (id !== valueSeq.current) return
        setValue(v)
        setFetchedAt(Date.now())
      } catch (e) {
        if (id !== valueSeq.current) return
        setValue(null)
        setValueError(errMsg(e))
      } finally {
        if (id === valueSeq.current) setValueLoading(false)
      }
    },
    [src.id, tab.db],
  )

  useEffect(() => {
    if (selected) void loadValue(selected)
    else {
      valueSeq.current++
      setValue(null)
      setValueError(null)
      setValueLoading(false)
    }
  }, [selected, loadValue])

  // TTL countdown: tick only while the open key actually expires
  const ticking = value?.ttl != null && value.ttl >= 0
  useEffect(() => {
    if (!ticking) return
    setNow(Date.now())
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [ticking])

  async function del(list: string[]) {
    if (!list.length) return
    const ok = await confirmAction({
      title: list.length === 1 ? `Delete key “${list[0]}”?` : `Delete ${list.length} keys?`,
      message: `${list.length === 1 ? 'The key and its value are' : 'These keys and their values are'} removed from db${tab.db} on ${src.name}. This cannot be undone.`,
      confirmLabel: 'Delete',
      variant: 'danger',
    })
    if (!ok) return
    try {
      const r = await api.dataRedisDelete(src.id, tab.db, list)
      if (!r.ok) {
        notify('error', 'Could not delete keys', r.error)
        return
      }
      notify('success', `Deleted ${r.deleted ?? list.length} key${(r.deleted ?? list.length) === 1 ? '' : 's'}`, `db${tab.db} · ${src.name}`)
      setKeys((k) => k.filter((x) => !list.includes(x.key)))
      setChecked(new Set())
      if (selected && list.includes(selected)) setSelected(null)
    } catch (e) {
      notify('error', 'Could not delete keys', errMsg(e))
    }
  }

  function onListKey(e: React.KeyboardEvent) {
    if (!filtered.length) return
    const i = selected ? filtered.findIndex((k) => k.key === selected) : -1
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      const next = filtered[Math.max(0, Math.min(filtered.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))]
      setSelected(next.key)
      const el = listRef.current
      const idx = filtered.indexOf(next)
      if (el) {
        if (idx * ROW < el.scrollTop) el.scrollTop = idx * ROW
        else if ((idx + 1) * ROW > el.scrollTop + el.clientHeight) el.scrollTop = (idx + 1) * ROW - el.clientHeight
      }
    } else if (e.key === 'Delete' && !src.readOnly) {
      e.preventDefault()
      void del(checked.size ? [...checked] : selected ? [selected] : [])
    } else if (e.key === ' ' && selected) {
      e.preventDefault()
      setChecked((c) => {
        const n = new Set(c)
        if (n.has(selected)) n.delete(selected)
        else n.add(selected)
        return n
      })
    }
  }

  const first = Math.max(0, Math.floor(scrollTop / ROW) - 10)
  const last = Math.min(filtered.length, Math.ceil((scrollTop + viewH) / ROW) + 10)
  const liveTtl = value?.ttl != null && value.ttl >= 0 ? Math.max(0, value.ttl - Math.floor(Math.max(0, now - fetchedAt) / 1000)) : null

  return (
    <div className="flex h-full min-h-0">
      {/* key list */}
      <div className="flex w-[min(26rem,42%)] min-w-[18rem] shrink-0 flex-col border-r border-edge">
        <div className="shrink-0 space-y-2 border-b border-edge p-2.5">
          <form
            className="flex gap-1.5"
            onSubmit={(e) => {
              e.preventDefault()
              setPattern(patternInput.trim() || '*')
            }}
          >
            <SearchInput value={patternInput} onChange={setPatternInput} placeholder="Pattern, e.g. user:*" size="sm" className="min-w-0 flex-1" ariaLabel="Key pattern (glob)" />
            <Btn type="submit" variant="secondary" size="sm" icon={<Search size={13} />}>
              Scan
            </Btn>
          </form>
          <div className="flex items-center gap-1.5">
            <select value={type} onChange={(e) => setType(e.target.value as RedisType | 'all')} className="net-select !h-7 !py-0 !text-xs" aria-label="Type filter">
              <option value="all">All types</option>
              {(['string', 'hash', 'list', 'set', 'zset', 'stream'] as RedisType[]).map((t) => (
                <option key={t} value={t}>
                  {t}
                </option>
              ))}
            </select>
            <span className="text-[11px] text-slate-500 tabular-nums">
              {fmtInt(filtered.length)}
              {done ? '' : '+'} key{filtered.length === 1 ? '' : 's'}
            </span>
            <span className="flex-1" />
            {checked.size > 0 && (
              <Btn variant="danger-soft" size="xs" icon={<Trash2 size={12} />} disabled={src.readOnly} onClick={() => void del([...checked])}>
                Delete {checked.size}
              </Btn>
            )}
            <IconBtn label="Rescan" size="sm" onClick={() => void scan(true)} disabled={loading}>
              <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />
            </IconBtn>
          </div>
        </div>
        {error && <ErrorBox className="m-2" title="SCAN failed" detail={error} />}
        <div ref={listRef} className="relative min-h-0 flex-1 overflow-y-auto outline-none" onScroll={onScroll} tabIndex={0} onKeyDown={onListKey} role="listbox" aria-label="Keys">
          <div style={{ height: filtered.length * ROW + (done ? 0 : 36) }} className="relative">
            {filtered.slice(first, last).map((k, j) => {
              const i = first + j
              const sel = k.key === selected
              return (
                <div
                  key={k.key}
                  role="option"
                  aria-selected={sel}
                  onClick={() => setSelected(k.key)}
                  className={`absolute inset-x-0 flex items-center gap-2 px-2.5 text-[12.5px] ${sel ? 'bg-accent/12 text-white' : 'text-slate-300 hover:bg-panel2/70'}`}
                  style={{ top: i * ROW, height: ROW }}
                >
                  <input
                    type="checkbox"
                    checked={checked.has(k.key)}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) =>
                      setChecked((c) => {
                        const n = new Set(c)
                        if (e.target.checked) n.add(k.key)
                        else n.delete(k.key)
                        return n
                      })
                    }
                    className="accent-[var(--color-accent)]"
                    aria-label={`Select ${k.key}`}
                  />
                  <TypeBadge type={k.type} />
                  <span className="min-w-0 flex-1 truncate font-mono text-[12px]" title={k.key}>
                    {k.key}
                  </span>
                  {k.ttl != null && k.ttl >= 0 && (
                    <span className="flex shrink-0 items-center gap-0.5 text-[10.5px] text-amber-400/90 tabular-nums" title={`Expires in ${ttlText(k.ttl)} (at scan time)`}>
                      <Clock size={10} />
                      {ttlText(k.ttl)}
                    </span>
                  )}
                </div>
              )
            })}
            {!done && (
              <div className="absolute inset-x-0 flex h-9 items-center justify-center text-[11px] text-slate-500" style={{ top: filtered.length * ROW }}>
                {loading ? <Loader2 size={13} className="animate-spin" /> : <button className="text-accent hover:underline" onClick={() => void scan(false)}>Load more</button>}
              </div>
            )}
          </div>
          {!loading && done && filtered.length === 0 && (
            <div className="absolute inset-0 flex flex-col items-center justify-center gap-1.5 text-xs text-slate-500">
              <KeyRound size={20} className="text-slate-600" />
              No keys match {pattern !== '*' ? `“${pattern}”` : ''}
              {type !== 'all' ? ` of type ${type}` : ''}
            </div>
          )}
        </div>
      </div>

      {/* value */}
      <div className="flex min-w-0 flex-1 flex-col">
        {!selected ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-xs text-slate-500">
            <KeyRound size={24} className="text-slate-600" />
            Select a key to see its value
            <span className="text-[11px]">↑ ↓ to move · Space to check · Del to delete</span>
          </div>
        ) : (
          <>
            <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-edge px-4 py-2.5">
              {value && <TypeBadge type={value.type} />}
              <h3 className="min-w-0 flex-1 truncate font-mono text-sm font-semibold text-white select-text" title={selected}>
                {selected}
              </h3>
              {value && (
                <Chip tone={liveTtl != null ? 'amber' : 'neutral'} title={liveTtl != null ? 'Time to live — counts down live' : 'Persistent key'}>
                  {liveTtl != null ? <Hourglass size={11} /> : <InfinityIcon size={11} />} {liveTtl != null ? (liveTtl === 0 ? 'expired' : `TTL ${ttlText(liveTtl)}`) : 'no expiry'}
                </Chip>
              )}
              <IconBtn label="Copy key name" size="sm" onClick={() => void copyText(selected, 'Key copied')}>
                <Copy size={13} />
              </IconBtn>
              <IconBtn label="Reload value" size="sm" onClick={() => void loadValue(selected)} disabled={valueLoading}>
                <RefreshCw size={13} className={valueLoading ? 'animate-spin' : ''} />
              </IconBtn>
              <IconBtn label={src.readOnly ? 'Read-only source' : 'Delete key'} size="sm" tone="danger" disabled={src.readOnly} onClick={() => void del([selected])}>
                <Trash2 size={13} />
              </IconBtn>
            </div>
            <div className="min-h-0 flex-1 overflow-auto p-4">
              {valueError ? (
                <ErrorBox title="Couldn’t read the key" detail={valueError} />
              ) : !value ? (
                <div className="flex h-24 items-center justify-center">
                  <Loader2 size={16} className="animate-spin text-slate-500" />
                </div>
              ) : (
                <RedisValueView v={value} />
              )}
            </div>
          </>
        )}
      </div>
    </div>
  )
}

function KV({ rows, head }: { rows: [string, string][]; head: [string, string] }) {
  return (
    <div className="overflow-hidden rounded-xl border border-edge">
      <table className="w-full text-[12.5px]">
        <thead>
          <tr className="border-b border-edge bg-panel2/60 text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
            <th className="w-[34%] px-3 py-2">{head[0]}</th>
            <th className="px-3 py-2">{head[1]}</th>
            <th className="w-8" />
          </tr>
        </thead>
        <tbody>
          {rows.map(([k, v], i) => {
            const pj = /^\s*[[{]/.test(v) ? prettyJson(v) : null
            return (
              <tr key={`${k}-${i}`} className="group border-b border-edge/60 align-top last:border-0">
                <td className="px-3 py-1.5 font-mono text-slate-300 select-text">{k}</td>
                <td className="px-3 py-1.5 font-mono break-all text-slate-200 select-text">{pj?.ok ? <JsonView text={pj.text} /> : v}</td>
                <td className="px-1 py-1">
                  <button type="button" className="rounded p-1 text-slate-500 opacity-0 group-hover:opacity-100 hover:text-slate-200" onClick={() => void copyText(v, 'Value copied')} aria-label="Copy value">
                    <Copy size={12} />
                  </button>
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
    </div>
  )
}

function RedisValueView({ v }: { v: RedisValue }) {
  const count = Array.isArray(v.value) ? v.value.length : v.value && typeof v.value === 'object' ? Object.keys(v.value as object).length : null
  const meta = (
    <p className="mb-3 flex items-center gap-2 text-[11.5px] text-slate-500">
      {count != null && (
        <span>
          {fmtInt(count)} {v.type === 'hash' ? 'fields' : v.type === 'stream' ? 'entries' : 'items'}
        </span>
      )}
      {typeof v.value === 'string' && <span>{fmtInt(v.value.length)} characters</span>}
      {v.truncated && <span className="text-amber-400">· showing the first {fmtInt(count ?? 0)} — the value is larger</span>}
      <span className="flex-1" />
      <button type="button" className="flex items-center gap-1 hover:text-slate-200" onClick={() => void copyText(typeof v.value === 'string' ? v.value : JSON.stringify(v.value, null, 2), 'Value copied')}>
        <Copy size={11} /> Copy value
      </button>
    </p>
  )
  if (v.type === 'string') {
    const s = String(v.value ?? '')
    const pj = /^\s*[[{]/.test(s) ? prettyJson(s) : null
    return (
      <>
        {meta}
        <div className="rounded-xl border border-edge bg-bg/40 p-3">{pj?.ok ? <JsonView text={pj.text} /> : <pre className="font-mono text-[12.5px] break-words whitespace-pre-wrap text-slate-200 select-text">{s}</pre>}</div>
      </>
    )
  }
  if (v.type === 'hash') {
    const obj = (v.value ?? {}) as Record<string, string>
    return (
      <>
        {meta}
        <KV head={['Field', 'Value']} rows={Object.entries(obj).map(([k, x]) => [k, String(x)])} />
      </>
    )
  }
  if (v.type === 'list' || v.type === 'set') {
    const arr = (v.value ?? []) as string[]
    return (
      <>
        {meta}
        <KV head={[v.type === 'list' ? 'Index' : '#', v.type === 'list' ? 'Element' : 'Member']} rows={arr.map((x, i) => [String(i), String(x)])} />
      </>
    )
  }
  if (v.type === 'zset') {
    const arr = (v.value ?? []) as { member: string; score: number }[]
    return (
      <>
        {meta}
        <KV head={['Score', 'Member']} rows={[...arr].sort((a, b) => b.score - a.score).map((x) => [String(x.score), x.member])} />
      </>
    )
  }
  if (v.type === 'stream') {
    const arr = (v.value ?? []) as { id: string; fields: Record<string, string> }[]
    return (
      <>
        {meta}
        <div className="space-y-2">
          {arr.map((e) => (
            <div key={e.id} className="rounded-xl border border-edge bg-panel p-2.5">
              <p className="mb-1.5 font-mono text-[11px] text-slate-500">
                {e.id}
                {/^\d{13}-/.test(e.id) && <span className="ml-2">· {new Date(Number(e.id.split('-')[0])).toLocaleString()}</span>}
              </p>
              <div className="flex flex-wrap gap-1.5">
                {Object.entries(e.fields).map(([k, x]) => (
                  <span key={k} className="rounded-md bg-panel2 px-2 py-0.5 font-mono text-[11.5px]">
                    <span className="text-slate-500">{k}</span> <span className="text-slate-200">{x}</span>
                  </span>
                ))}
              </div>
            </div>
          ))}
        </div>
      </>
    )
  }
  return (
    <>
      {meta}
      <JsonView text={JSON.stringify(v.value, null, 2)} />
    </>
  )
}
