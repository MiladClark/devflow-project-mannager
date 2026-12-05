/**
 * Small building blocks shared by the Git workspace tabs: GitHub mark, avatars,
 * status letters, ref badges, a tiny safe Markdown renderer, empty states and
 * an async-read hook that understands GitRead<T>.
 */
import { Fragment, useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { Check, CircleDot, Clock, GitBranch, Loader2, Minus, Tag, X } from 'lucide-react'
import { api } from '../../lib/ipc'
import { timeAgo } from '../../lib/format'
import type { GitRead } from '../../shared/git'

export function GitHubMark({ size = 14, className = '' }: { size?: number; className?: string }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="currentColor" aria-hidden className={className}>
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z" />
    </svg>
  )
}

const AVATAR_TONES = [
  'bg-cyan-500/20 text-cyan-300',
  'bg-violet-500/20 text-violet-300',
  'bg-emerald-500/20 text-emerald-300',
  'bg-amber-500/20 text-amber-300',
  'bg-rose-500/20 text-rose-300',
  'bg-sky-500/20 text-sky-300',
  'bg-lime-500/20 text-lime-300',
  'bg-orange-500/20 text-orange-400',
]

function hash(s: string): number {
  let h = 0
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0
  return Math.abs(h)
}

export function initials(name: string): string {
  const parts = name
    .replace(/\[bot\]$/, '')
    .split(/[\s._-]+/)
    .filter(Boolean)
  if (!parts.length) return '?'
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase()
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase()
}

export function Avatar({ name, size = 22, className = '', title }: { name: string; size?: number; className?: string; title?: string }) {
  const tone = AVATAR_TONES[hash(name || '?') % AVATAR_TONES.length]
  return (
    <span
      title={title ?? name}
      className={`inline-flex shrink-0 items-center justify-center rounded-full font-semibold select-none ${tone} ${className}`}
      style={{ width: size, height: size, fontSize: Math.max(8, Math.round(size * 0.4)) }}
    >
      {initials(name)}
    </span>
  )
}

export function AvatarStack({ names, size = 20, max = 4 }: { names: string[]; size?: number; max?: number }) {
  const shown = names.slice(0, max)
  return (
    <span className="flex -space-x-1.5">
      {shown.map((n) => (
        <Avatar key={n} name={n} size={size} className="ring-2 ring-[var(--color-panel)]" />
      ))}
      {names.length > max && (
        <span
          className="inline-flex items-center justify-center rounded-full bg-panel2 text-[9px] font-semibold text-slate-400 ring-2 ring-[var(--color-panel)]"
          style={{ width: size, height: size }}
        >
          +{names.length - max}
        </span>
      )}
    </span>
  )
}

export function isoAgo(iso?: string | null): string {
  if (!iso) return ''
  const t = Date.parse(iso)
  return Number.isFinite(t) ? timeAgo(t) : ''
}

export function fullDate(ts: number | string | undefined | null): string {
  if (ts == null || ts === '') return ''
  const d = typeof ts === 'number' ? new Date(ts) : new Date(ts)
  if (Number.isNaN(d.getTime())) return ''
  return d.toLocaleString([], { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

/** Colored status letter used in file lists (M / A / D / R / U / ?). */
export function StatusLetter({ code, className = '' }: { code: string; className?: string }) {
  const c = (code || '?').toUpperCase()
  const tone =
    c === 'A' || c === '?'
      ? 'text-emerald-400 bg-emerald-500/10'
      : c === 'D'
        ? 'text-rose-400 bg-rose-500/10'
        : c === 'R' || c === 'C'
          ? 'text-sky-400 bg-sky-500/10'
          : c === 'U'
            ? 'text-orange-400 bg-orange-500/10'
            : 'text-amber-400 bg-amber-500/10'
  const label = c === '?' ? 'U' : c
  const title =
    c === 'A' ? 'Added' : c === '?' ? 'Untracked' : c === 'D' ? 'Deleted' : c === 'R' ? 'Renamed' : c === 'C' ? 'Copied' : c === 'U' ? 'Conflict' : c === 'T' ? 'Type changed' : 'Modified'
  return (
    <span title={title} className={`inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded font-mono text-[10.5px] font-bold ${tone} ${className}`}>
      {label}
    </span>
  )
}

/** +12 −3 with a five-block bar like GitHub's. */
export function DiffStat({ add, del, bar = true, className = '' }: { add: number; del: number; bar?: boolean; className?: string }) {
  const total = add + del
  const blocks = 5
  const g = total ? Math.round((add / total) * blocks) : 0
  const r = total ? Math.min(blocks - g, Math.max(del ? 1 : 0, Math.round((del / total) * blocks))) : 0
  return (
    <span className={`inline-flex items-center gap-1.5 font-mono text-[11px] ${className}`}>
      <span className="text-emerald-400">+{add}</span>
      <span className="text-rose-400">−{del}</span>
      {bar && (
        <span className="flex gap-px">
          {Array.from({ length: blocks }, (_, i) => (
            <span key={i} className={`h-2 w-2 rounded-[2px] ${i < g ? 'bg-emerald-500' : i < g + r ? 'bg-rose-500' : 'bg-slate-500/25'}`} />
          ))}
        </span>
      )}
    </span>
  )
}

export function RefBadge({ kind, name, current }: { kind: 'head' | 'branch' | 'remote' | 'tag'; name: string; current?: boolean }) {
  const tone =
    kind === 'tag'
      ? 'border-amber-500/35 bg-amber-500/10 text-amber-300'
      : kind === 'remote'
        ? 'border-violet-500/35 bg-violet-500/10 text-violet-300'
        : kind === 'head'
          ? 'border-rose-500/35 bg-rose-500/10 text-rose-300'
          : current
            ? 'border-accent/50 bg-accent/15 text-accent'
            : 'border-sky-500/35 bg-sky-500/10 text-sky-300'
  return (
    <span className={`inline-flex max-w-[180px] shrink-0 items-center gap-1 rounded-md border px-1.5 py-px text-[10.5px] leading-4 font-medium ${tone}`} title={name}>
      {kind === 'tag' ? <Tag size={10} /> : kind === 'head' ? <CircleDot size={10} /> : <GitBranch size={10} />}
      <span className="truncate">{name}</span>
    </span>
  )
}

/** A check / CI status dot. */
export function CheckIcon({ state, size = 14 }: { state: 'success' | 'failure' | 'pending' | 'neutral' | 'skipped'; size?: number }) {
  if (state === 'success') return <Check size={size} className="shrink-0 text-emerald-400" />
  if (state === 'failure') return <X size={size} className="shrink-0 text-rose-400" />
  if (state === 'pending') return <Loader2 size={size} className="shrink-0 animate-spin text-amber-400" />
  if (state === 'skipped') return <Minus size={size} className="shrink-0 text-slate-500" />
  return <Clock size={size} className="shrink-0 text-slate-500" />
}

export function EmptyState({ icon, title, children, action, className = '' }: { icon?: ReactNode; title: string; children?: ReactNode; action?: ReactNode; className?: string }) {
  return (
    <div className={`flex flex-col items-center justify-center gap-2 px-6 py-12 text-center ${className}`}>
      {icon && <div className="mb-1 flex h-11 w-11 items-center justify-center rounded-2xl border border-edge bg-panel2 text-slate-400">{icon}</div>}
      <p className="text-sm font-semibold text-slate-200">{title}</p>
      {children && <div className="max-w-md text-xs leading-relaxed text-slate-500">{children}</div>}
      {action && <div className="mt-2">{action}</div>}
    </div>
  )
}

export function LoadingRows({ rows = 6 }: { rows?: number }) {
  return (
    <div className="flex flex-col gap-2 p-3" aria-busy>
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="h-9 animate-pulse rounded-lg bg-slate-500/10" style={{ opacity: 1 - i * 0.12 }} />
      ))}
    </div>
  )
}

export function openUrl(url: string | undefined | null) {
  if (url) void api.openExternal(url)
}

/**
 * Runs a GitRead<T> loader and tracks data / error / loading. Re-runs whenever
 * `deps` change; `reload()` re-runs on demand. Stale answers are dropped.
 */
export function useGitRead<T>(load: (() => Promise<GitRead<T>>) | null, deps: unknown[]) {
  const [data, setData] = useState<T | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const seq = useRef(0)
  const loadRef = useRef(load)
  loadRef.current = load

  const run = useCallback(async (keep = true) => {
    const fn = loadRef.current
    const my = ++seq.current
    if (!fn) {
      setData(null)
      setError(null)
      setLoading(false)
      return
    }
    setLoading(true)
    if (!keep) setData(null)
    try {
      const r = await fn()
      if (my !== seq.current) return
      if (r.ok) {
        setData(r.data)
        setError(null)
      } else {
        setError(r.error)
      }
    } catch (e) {
      if (my === seq.current) setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (my === seq.current) setLoading(false)
    }
  }, [])

  useEffect(() => {
    void run(true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps)

  return { data, error, loading, reload: run, setData }
}

// ------------------------------------------------------------------ markdown (safe, minimal)

function inline(text: string, keyBase: string): ReactNode[] {
  const out: ReactNode[] = []
  const re = /(`[^`]+`)|(\*\*[^*]+\*\*)|(__[^_]+__)|(\*[^*\s][^*]*\*)|(\[[^\]]+\]\([^)\s]+\))|(https?:\/\/[^\s<>()]+)|(#\d+)|(@[A-Za-z0-9-]+)/g
  let last = 0
  let m: RegExpExecArray | null
  let k = 0
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(text.slice(last, m.index))
    const t = m[0]
    const key = `${keyBase}-${k++}`
    if (m[1]) out.push(<code key={key} className="rounded bg-slate-500/15 px-1 py-px font-mono text-[0.9em] text-slate-200">{t.slice(1, -1)}</code>)
    else if (m[2] || m[3]) out.push(<strong key={key} className="font-semibold text-white">{t.slice(2, -2)}</strong>)
    else if (m[4]) out.push(<em key={key}>{t.slice(1, -1)}</em>)
    else if (m[5]) {
      const mm = /^\[([^\]]+)\]\(([^)\s]+)\)$/.exec(t)!
      out.push(
        <button key={key} type="button" onClick={() => openUrl(mm[2])} className="text-accent hover:underline" title={mm[2]}>
          {mm[1]}
        </button>,
      )
    } else if (m[6])
      out.push(
        <button key={key} type="button" onClick={() => openUrl(t)} className="break-all text-accent hover:underline">
          {t}
        </button>,
      )
    else if (m[7]) out.push(<span key={key} className="font-medium text-accent">{t}</span>)
    else if (m[8]) out.push(<span key={key} className="font-medium text-white">{t}</span>)
    last = m.index + t.length
  }
  if (last < text.length) out.push(text.slice(last))
  return out
}

/** GitHub-flavoured Markdown subset → React (no HTML injection). */
export function Markdown({ text, className = '' }: { text: string; className?: string }) {
  const lines = (text || '').replace(/\r\n/g, '\n').split('\n')
  const blocks: ReactNode[] = []
  let i = 0
  let key = 0
  while (i < lines.length) {
    const line = lines[i]
    if (/^```/.test(line)) {
      const code: string[] = []
      i++
      while (i < lines.length && !/^```/.test(lines[i])) code.push(lines[i++])
      i++
      blocks.push(
        <pre key={key++} className="overflow-x-auto rounded-lg border border-edge bg-bg/60 px-3 py-2 font-mono text-[12px] leading-relaxed text-slate-300 select-text">
          {code.join('\n')}
        </pre>,
      )
      continue
    }
    const h = /^(#{1,6})\s+(.*)$/.exec(line)
    if (h) {
      const level = h[1].length
      const cls = level <= 1 ? 'text-base' : level === 2 ? 'text-[14px]' : 'text-[13px]'
      blocks.push(
        <p key={key++} className={`${cls} mt-1 font-semibold text-white ${level <= 2 ? 'border-b border-edge pb-1' : ''}`}>
          {inline(h[2], `h${key}`)}
        </p>,
      )
      i++
      continue
    }
    if (/^\s*([-*+]|\d+[.)])\s+/.test(line)) {
      const items: ReactNode[] = []
      const ordered = /^\s*\d+[.)]/.test(line)
      while (i < lines.length && /^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) {
        const raw = lines[i].replace(/^\s*([-*+]|\d+[.)])\s+/, '')
        const task = /^\[( |x|X)\]\s+(.*)$/.exec(raw)
        items.push(
          <li key={i} className="flex items-start gap-2">
            {task ? (
              <span className={`mt-[3px] inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded border ${task[1] !== ' ' ? 'border-accent bg-accent text-accent-fg' : 'border-slate-500'}`}>
                {task[1] !== ' ' && <Check size={10} strokeWidth={3} />}
              </span>
            ) : (
              <span className="mt-[7px] h-1 w-1 shrink-0 rounded-full bg-slate-500" />
            )}
            <span className="min-w-0">{inline(task ? task[2] : raw, `li${i}`)}</span>
          </li>,
        )
        i++
      }
      blocks.push(
        <ul key={key++} className={`flex flex-col gap-1 ${ordered ? 'pl-1' : ''}`}>
          {items}
        </ul>,
      )
      continue
    }
    if (/^>\s?/.test(line)) {
      const quote: string[] = []
      while (i < lines.length && /^>\s?/.test(lines[i])) quote.push(lines[i++].replace(/^>\s?/, ''))
      blocks.push(
        <blockquote key={key++} className="border-l-2 border-slate-500/40 pl-3 text-slate-400">
          {inline(quote.join(' '), `q${key}`)}
        </blockquote>,
      )
      continue
    }
    if (!line.trim()) {
      i++
      continue
    }
    const para: string[] = []
    while (i < lines.length && lines[i].trim() && !/^(```|#{1,6}\s|\s*([-*+]|\d+[.)])\s+|>)/.test(lines[i])) para.push(lines[i++])
    blocks.push(
      <p key={key++} className="leading-relaxed">
        {para.map((p, j) => (
          <Fragment key={j}>
            {j > 0 && <br />}
            {inline(p, `p${key}-${j}`)}
          </Fragment>
        ))}
      </p>,
    )
  }
  if (!blocks.length) return <p className={`text-xs text-slate-500 italic ${className}`}>No description provided.</p>
  return <div className={`flex flex-col gap-2.5 text-[13px] text-slate-300 select-text ${className}`}>{blocks}</div>
}

/** Segmented control. */
export function Seg<T extends string>({
  value,
  onChange,
  options,
  size = 'sm',
}: {
  value: T
  onChange: (v: T) => void
  options: Array<{ value: T; label: ReactNode; title?: string; count?: number }>
  size?: 'xs' | 'sm'
}) {
  return (
    <div className="net-seg" role="tablist">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="tab"
          aria-selected={value === o.value}
          title={o.title}
          onClick={() => onChange(o.value)}
          className={`net-seg-btn ${size === 'xs' ? '!px-2 !py-1 !text-[11px]' : ''} ${value === o.value ? 'net-seg-btn-active' : ''}`}
        >
          {o.label}
          {o.count != null && <span className="rounded-full bg-slate-500/15 px-1.5 text-[10px] text-slate-400">{o.count}</span>}
        </button>
      ))}
    </div>
  )
}

/** Labeled form field. */
export function Field({ label, hint, children, className = '' }: { label: ReactNode; hint?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <label className={`flex flex-col gap-1.5 ${className}`}>
      <span className="text-[11.5px] font-medium text-slate-400">{label}</span>
      {children}
      {hint && <span className="text-[11px] leading-snug text-slate-500">{hint}</span>}
    </label>
  )
}

/** Checkbox row. */
export function Check2({ checked, onChange, label, hint, disabled }: { checked: boolean; onChange: (v: boolean) => void; label: ReactNode; hint?: ReactNode; disabled?: boolean }) {
  return (
    <label className={`flex cursor-pointer items-start gap-2.5 ${disabled ? 'cursor-not-allowed opacity-50' : ''}`}>
      <input type="checkbox" className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--color-accent)]" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span className="flex flex-col">
        <span className="text-[12.5px] text-slate-300">{label}</span>
        {hint && <span className="text-[11px] leading-snug text-slate-500">{hint}</span>}
      </span>
    </label>
  )
}
