import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import {
  ArrowDownToLine,
  ChevronDown,
  ChevronUp,
  Clock,
  Copy,
  Download,
  Eraser,
  Filter,
  Pause,
  Play,
  Search,
  WrapText,
  X,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { downloadText, fmtInt } from '../../lib/data-format'
import { copyText, useDebounced } from '../data/ui'
import type { LogLine } from '../../shared/types'

const MAX_LINES = 10_000
const LINE_H = 20
const OVERSCAN = 30
const TAILS = [100, 500, 1000, 5000] as const
type StreamFilter = 'all' | 'out' | 'err'

function stamp(ts: number) {
  const d = new Date(ts)
  const p = (n: number, w = 2) => String(n).padStart(w, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`
}

function tone(l: LogLine): string {
  if (l.stream === 'sys') return 'app-log-sys'
  if (/\b(ERROR|FATAL|PANIC|Error:|ERR!)\b|\[ERROR\]|"s":"E"/.test(l.text)) return 'app-log-err'
  if (/\b(WARN|WARNING)\b|\[Warning\]|"s":"W"|⚠/.test(l.text)) return 'text-[#d29922]'
  if (l.stream === 'err' && /\b(error|failed|refused|denied)\b/i.test(l.text)) return 'app-log-err'
  return 'app-log-out'
}

function escapeRe(s: string) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function Highlight({ text, re, current }: { text: string; re: RegExp | null; current: boolean }) {
  if (!re) return <>{text}</>
  const parts: ReactNode[] = []
  let last = 0
  re.lastIndex = 0
  let m: RegExpExecArray | null
  let i = 0
  while ((m = re.exec(text)) && i < 200) {
    if (m.index > last) parts.push(text.slice(last, m.index))
    parts.push(
      <mark key={i++} className={`rounded-[3px] px-px text-inherit ${current ? 'bg-amber-400/55' : 'bg-amber-400/25'}`}>
        {m[0]}
      </mark>,
    )
    last = m.index + m[0].length
    if (m[0].length === 0) re.lastIndex++
  }
  if (last < text.length) parts.push(text.slice(last))
  return <>{parts}</>
}

function HeadBtn({ label, active, onClick, children, disabled }: { label: string; active?: boolean; onClick: () => void; children: ReactNode; disabled?: boolean }) {
  return (
    <button type="button" title={label} aria-label={label} aria-pressed={active} disabled={disabled} onClick={onClick} className={`app-log-btn disabled:opacity-40 ${active ? 'app-log-btn-active' : ''}`}>
      {children}
    </button>
  )
}

/**
 * Live container log console: tail + follow, search, filters, wrap, download.
 * `startedAt` re-subscribes after a (re)start — the backend ends a follow
 * stream when the container stops, so a new run needs a new follow.
 */
export function LogsPanel({ id, name, running, startedAt = null }: { id: string; name: string; running: boolean; startedAt?: number | null }) {
  const [lines, setLines] = useState<LogLine[]>([])
  const [tail, setTail] = useState<number>(500)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [live, setLive] = useState(true)
  const [wrap, setWrap] = useState(false)
  const [showTs, setShowTs] = useState(true)
  const [stream, setStream] = useState<StreamFilter>('all')
  const [query, setQuery] = useState('')
  const [onlyMatches, setOnlyMatches] = useState(false)
  const [currentRaw, setCurrent] = useState(0)
  const [autoScroll, setAutoScroll] = useState(true)
  const [unseen, setUnseen] = useState(0)
  const [scrollTop, setScrollTop] = useState(0)
  const [viewH, setViewH] = useState(400)
  const bodyRef = useRef<HTMLDivElement>(null)
  const searchRef = useRef<HTMLInputElement>(null)
  const autoRef = useRef(true)
  autoRef.current = autoScroll
  const q = useDebounced(query, 120)

  // initial tail + live follow
  useEffect(() => {
    let alive = true
    let loaded = false
    let pending: LogLine[] = []
    // streamed lines are applied once per frame, not one state update (and
    // one 10k-line array copy) per line — a chatty container stays smooth
    let queue: LogLine[] = []
    let raf = 0
    const flush = () => {
      raf = 0
      if (!alive || !queue.length) return
      const batch = queue
      queue = []
      setLines((cur) => (cur.length + batch.length > MAX_LINES ? cur.concat(batch).slice(-MAX_LINES) : cur.concat(batch)))
      if (!autoRef.current) setUnseen((n) => n + batch.length)
    }
    const bound = (list: LogLine[]) => (list.length > MAX_LINES * 2 ? list.slice(-MAX_LINES) : list)
    setLoading(true)
    setError(null)
    const off = live
      ? api.onDockerContainerLog((cid, line) => {
          if (cid !== id || !alive) return
          if (!loaded) {
            pending.push(line)
            pending = bound(pending)
            return
          }
          queue.push(line)
          queue = bound(queue)
          if (!raf) raf = requestAnimationFrame(flush)
        })
      : null
    if (live) void api.dockerFollowLogs(id, true).catch(() => {})
    api
      .dockerLogs(id, tail)
      .then((initial) => {
        if (!alive) return
        const lastTs = initial[initial.length - 1]?.ts ?? 0
        loaded = true
        setLines([...initial, ...pending.filter((l) => l.ts > lastTs)].slice(-MAX_LINES))
        pending = []
        setUnseen(0)
      })
      .catch((e) => alive && setError(e instanceof Error ? e.message : String(e)))
      .finally(() => alive && setLoading(false))
    return () => {
      alive = false
      if (raf) cancelAnimationFrame(raf)
      off?.()
      if (live) void api.dockerFollowLogs(id, false).catch(() => {})
    }
  }, [id, tail, live, startedAt])

  const re = useMemo(() => (q ? new RegExp(escapeRe(q), 'gi') : null), [q])

  const filtered = useMemo(() => {
    let out = stream === 'all' ? lines : lines.filter((l) => (stream === 'err' ? l.stream === 'err' : l.stream !== 'err'))
    if (re && onlyMatches) out = out.filter((l) => (re.lastIndex = 0, re.test(l.text)))
    return out
  }, [lines, stream, re, onlyMatches])

  const matches = useMemo(() => {
    if (!re) return [] as number[]
    const out: number[] = []
    filtered.forEach((l, i) => {
      re.lastIndex = 0
      if (re.test(l.text)) out.push(i)
    })
    return out
  }, [filtered, re])

  // the match list shrinks when lines are capped / cleared / filtered — keep the cursor inside it
  const current = matches.length ? Math.min(currentRaw, matches.length - 1) : 0

  useEffect(() => setCurrent(matches.length ? matches.length - 1 : 0), [q]) // eslint-disable-line react-hooks/exhaustive-deps

  // viewport size
  useLayoutEffect(() => {
    const el = bodyRef.current
    if (!el) return
    const ro = new ResizeObserver(() => setViewH(el.clientHeight))
    ro.observe(el)
    setViewH(el.clientHeight)
    return () => ro.disconnect()
  }, [])

  // follow the tail
  useLayoutEffect(() => {
    const el = bodyRef.current
    if (!el || !autoScroll) return
    el.scrollTop = el.scrollHeight
    // `filtered`, not its length: at the 10k cap the length stops changing while lines keep arriving
  }, [filtered, autoScroll, wrap])

  const onScroll = useCallback(() => {
    const el = bodyRef.current
    if (!el) return
    setScrollTop(el.scrollTop)
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 32
    if (atBottom !== autoRef.current) {
      setAutoScroll(atBottom)
      if (atBottom) setUnseen(0)
    }
  }, [])

  function jumpLatest() {
    setAutoScroll(true)
    setUnseen(0)
    const el = bodyRef.current
    if (el) el.scrollTop = el.scrollHeight
  }

  function goto(delta: number) {
    if (!matches.length) return
    const next = (current + delta + matches.length) % matches.length
    setCurrent(next)
    setAutoScroll(false)
    const el = bodyRef.current
    if (!el) return
    const idx = matches[next]
    if (!wrap) el.scrollTop = Math.max(0, idx * LINE_H - el.clientHeight / 2)
    else el.querySelector<HTMLElement>(`[data-li="${idx}"]`)?.scrollIntoView({ block: 'center' })
  }

  const asText = (list: LogLine[]) => list.map((l) => `${new Date(l.ts).toISOString()} ${l.stream.padEnd(3)} ${l.text}`).join('\n')

  // windowing (no wrap → fixed line height)
  const wrapCap = 3000
  const wrapStart = wrap ? Math.max(0, filtered.length - wrapCap) : 0
  const first = wrap ? wrapStart : Math.max(0, Math.floor(scrollTop / LINE_H) - OVERSCAN)
  const last = wrap ? filtered.length : Math.min(filtered.length, Math.ceil((scrollTop + viewH) / LINE_H) + OVERSCAN)
  const currentLine = matches.length ? matches[current] : -1

  const row = (l: LogLine, i: number) => (
    <div
      key={i}
      data-li={i}
      className={`flex gap-3 ${wrap ? 'py-px' : ''} ${i === currentLine ? 'shadow-[inset_2px_0_0_var(--log-accent)]' : ''}`}
      style={wrap ? undefined : { height: LINE_H, lineHeight: `${LINE_H}px` }}
    >
      {showTs && <span className="app-log-time shrink-0 !min-w-[6.5rem]">{stamp(l.ts)}</span>}
      <span className={`${tone(l)} ${wrap ? 'break-all whitespace-pre-wrap' : 'whitespace-pre'}`}>
        <Highlight text={l.text} re={re} current={i === currentLine} />
      </span>
    </div>
  )

  return (
    <div className="app-log-viewer h-[calc(100vh-21rem)] min-h-[26rem]">
      <div className="app-log-header flex-wrap gap-y-1.5">
        <span className="app-log-title">{name}</span>
        <button
          type="button"
          onClick={() => setLive((v) => !v)}
          disabled={!running && !live}
          className={`flex items-center gap-1.5 rounded-md px-2 py-0.5 font-mono text-[11px] font-semibold ${live && running ? 'app-log-btn-active' : 'app-log-btn'}`}
          title={live ? 'Pause the live stream' : 'Resume the live stream'}
          aria-pressed={live}
        >
          {live ? (running ? <span className="net-pulse !h-1.5 !w-1.5" /> : <Pause size={11} />) : <Play size={11} />}
          {live ? (running ? 'LIVE' : 'NOT RUNNING') : 'PAUSED'}
        </button>
        <select
          value={tail}
          onChange={(e) => setTail(Number(e.target.value))}
          aria-label="Lines to load"
          className="rounded-md border px-1.5 py-0.5 font-mono text-[11px] outline-none"
          style={{ borderColor: 'var(--log-border)', background: 'var(--log-bg)', color: 'var(--log-fg)' }}
        >
          {TAILS.map((t) => (
            <option key={t} value={t}>
              last {fmtInt(t)}
            </option>
          ))}
        </select>
        <div className="flex items-center rounded-md border p-px" style={{ borderColor: 'var(--log-border)' }} role="radiogroup" aria-label="Stream">
          {(['all', 'out', 'err'] as StreamFilter[]).map((s) => (
            <button
              key={s}
              type="button"
              role="radio"
              aria-checked={stream === s}
              onClick={() => setStream(s)}
              className={`rounded px-1.5 py-px font-mono text-[10.5px] ${stream === s ? 'app-log-btn-active' : 'app-log-btn'}`}
            >
              {s === 'all' ? 'all' : s === 'out' ? 'stdout' : 'stderr'}
            </button>
          ))}
        </div>
        <div className="ml-auto flex items-center gap-1">
          <div className="relative flex items-center">
            <Search size={12} className="pointer-events-none absolute left-2" style={{ color: 'var(--log-muted)' }} />
            <input
              ref={searchRef}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault()
                  goto(e.shiftKey ? -1 : 1)
                } else if (e.key === 'Escape') {
                  setQuery('')
                }
              }}
              placeholder="Search logs"
              aria-label="Search logs"
              spellCheck={false}
              className="app-log-filter !ml-0 !w-48 !pl-6"
            />
            {query && (
              <button type="button" onClick={() => setQuery('')} className="app-log-btn absolute right-0.5 !p-0.5" aria-label="Clear search">
                <X size={11} />
              </button>
            )}
          </div>
          {q && (
            <>
              <span className="min-w-[3.5rem] text-center font-mono text-[11px] tabular-nums" style={{ color: matches.length ? 'var(--log-fg)' : 'var(--log-err)' }}>
                {matches.length ? `${current + 1}/${matches.length}` : '0/0'}
              </span>
              <HeadBtn label="Previous match (Shift+Enter)" onClick={() => goto(-1)} disabled={!matches.length}>
                <ChevronUp size={13} />
              </HeadBtn>
              <HeadBtn label="Next match (Enter)" onClick={() => goto(1)} disabled={!matches.length}>
                <ChevronDown size={13} />
              </HeadBtn>
              <HeadBtn label="Only show matching lines" active={onlyMatches} onClick={() => setOnlyMatches((v) => !v)}>
                <Filter size={13} />
              </HeadBtn>
            </>
          )}
          <span className="mx-0.5 h-4 w-px" style={{ background: 'var(--log-border)' }} />
          <HeadBtn label="Timestamps" active={showTs} onClick={() => setShowTs((v) => !v)}>
            <Clock size={13} />
          </HeadBtn>
          <HeadBtn label="Wrap long lines" active={wrap} onClick={() => setWrap((v) => !v)}>
            <WrapText size={13} />
          </HeadBtn>
          <HeadBtn
            label="Copy visible lines (or the selection)"
            onClick={() => {
              const sel = window.getSelection()?.toString()
              void copyText(sel?.trim() ? sel : asText(filtered), sel?.trim() ? 'Copied selection' : `Copied ${fmtInt(filtered.length)} lines`)
            }}
          >
            <Copy size={13} />
          </HeadBtn>
          <HeadBtn label="Download log" onClick={() => downloadText(`${name}-${new Date().toISOString().replace(/[:.]/g, '-')}.log`, asText(filtered))} disabled={!filtered.length}>
            <Download size={13} />
          </HeadBtn>
          <HeadBtn
            label="Clear view (new lines keep streaming)"
            onClick={() => {
              setLines([])
              setUnseen(0)
            }}
            disabled={!lines.length}
          >
            <Eraser size={13} />
          </HeadBtn>
        </div>
      </div>

      <div className="relative min-h-0 flex-1">
        <div ref={bodyRef} onScroll={onScroll} className="app-log-body absolute inset-0 !py-2 text-[12.5px]" tabIndex={0} aria-label={`${name} logs`}>
          {loading && !lines.length ? (
            <p className="app-log-empty">Loading the last {fmtInt(tail)} lines…</p>
          ) : error ? (
            <p className="app-log-err select-text">{error}</p>
          ) : filtered.length === 0 ? (
            <p className="app-log-empty">{lines.length ? 'No lines match the current filters.' : running ? 'Waiting for output…' : 'No log output.'}</p>
          ) : wrap ? (
            <>
              {wrapStart > 0 && <p className="app-log-empty pb-1">… {fmtInt(wrapStart)} earlier lines hidden while wrapping — turn wrap off to scroll through everything.</p>}
              {filtered.slice(first, last).map((l, k) => row(l, first + k))}
            </>
          ) : (
            <div style={{ height: filtered.length * LINE_H, position: 'relative', minWidth: 'max-content' }}>
              <div style={{ position: 'absolute', top: first * LINE_H, left: 0, right: 0 }}>{filtered.slice(first, last).map((l, k) => row(l, first + k))}</div>
            </div>
          )}
        </div>
        {!autoScroll && filtered.length > 0 && (
          <button
            type="button"
            onClick={jumpLatest}
            className="absolute right-4 bottom-3 flex items-center gap-1.5 rounded-full border px-3 py-1 font-mono text-[11px] shadow-lg"
            style={{ borderColor: 'var(--log-border)', background: 'var(--log-header)', color: 'var(--log-fg)' }}
          >
            <ArrowDownToLine size={12} /> Jump to latest{unseen > 0 ? ` · ${fmtInt(unseen)} new` : ''}
          </button>
        )}
      </div>
      <div className="flex shrink-0 items-center justify-between border-t px-3 py-1 font-mono text-[10.5px]" style={{ borderColor: 'var(--log-border)', background: 'var(--log-header)', color: 'var(--log-muted)' }}>
        <span>
          {fmtInt(filtered.length)} line{filtered.length === 1 ? '' : 's'}
          {filtered.length !== lines.length && ` of ${fmtInt(lines.length)}`}
          {lines.length >= MAX_LINES && ` · capped at ${fmtInt(MAX_LINES)}`}
        </span>
        <span>{autoScroll ? 'auto-scroll on' : 'auto-scroll paused — scroll to the bottom to resume'}</span>
      </div>
    </div>
  )
}
