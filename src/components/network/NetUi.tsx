import { useEffect, useId, useState, type ReactNode } from 'react'
import { ArrowDown, ArrowUp, Boxes, EthernetPort, Network, RadioTower, RefreshCcw, ShieldCheck, Wifi } from 'lucide-react'
import { api } from '../../lib/ipc'
import { rateParts, type RateUnit } from '../../lib/net-format'
import { useNet } from '../../state/network'
import { adapterColor } from './net-logic'
import type { AdapterKind, NetAdapter } from '../../shared/network'

// ---------- adapters ----------

const KIND_ICON: Record<AdapterKind, typeof Wifi> = {
  ethernet: EthernetPort,
  wifi: Wifi,
  cellular: RadioTower,
  vpn: ShieldCheck,
  virtual: Boxes,
  loopback: RefreshCcw,
  other: Network,
}

export function AdapterIcon({ kind, size = 16, className }: { kind: AdapterKind; size?: number; className?: string }) {
  const Icon = KIND_ICON[kind] ?? Network
  return <Icon size={size} className={className} strokeWidth={1.85} />
}

/** Colored rounded tile with the adapter's kind icon. */
export function AdapterTile({ adapter, color, size = 36 }: { adapter: NetAdapter; color: string; size?: number }) {
  const off = adapter.status !== 'up'
  return (
    <span
      className="flex shrink-0 items-center justify-center rounded-xl"
      style={{
        width: size,
        height: size,
        color: off ? 'var(--color-slate-500)' : color,
        background: off
          ? 'color-mix(in srgb, var(--color-edge) 45%, transparent)'
          : `color-mix(in srgb, ${color} 14%, transparent)`,
        boxShadow: off ? undefined : `inset 0 0 0 1px color-mix(in srgb, ${color} 28%, transparent)`,
      }}
    >
      <AdapterIcon kind={adapter.kind} size={Math.round(size * 0.48)} />
    </span>
  )
}

export function SignalBars({ value, className = '' }: { value: number | null; className?: string }) {
  if (value == null) return null
  const lit = value >= 80 ? 4 : value >= 60 ? 3 : value >= 35 ? 2 : value > 0 ? 1 : 0
  return (
    <span className={`inline-flex items-end gap-[2px] ${className}`} title={`Signal ${value}%`} aria-label={`Signal ${value}%`}>
      {[0, 1, 2, 3].map((i) => (
        <span
          key={i}
          className={`w-[3px] rounded-sm ${i < lit ? 'bg-current' : 'bg-slate-700'}`}
          style={{ height: 4 + i * 3 }}
        />
      ))}
    </span>
  )
}

export function AdapterChip({ adapter, all }: { adapter: NetAdapter; all: NetAdapter[] }) {
  const color = adapterColor(adapter, all)
  return (
    <span className="net-chip border-edge bg-panel2 text-slate-300" title={adapter.description}>
      <span style={{ color }}>
        <AdapterIcon kind={adapter.kind} size={11} />
      </span>
      {adapter.alias}
    </span>
  )
}

// ---------- rates ----------

export function Rate({
  value,
  unit,
  dir,
  className = '',
  muted,
  big,
}: {
  value: number
  unit: RateUnit
  dir?: 'down' | 'up'
  className?: string
  muted?: boolean
  big?: boolean
}) {
  const p = rateParts(value, unit)
  const idle = value < 1
  return (
    <span className={`inline-flex items-baseline gap-1 tabular-nums ${className}`}>
      {dir && (
        <span className="self-center" style={{ color: dir === 'down' ? 'var(--net-down)' : 'var(--net-up)' }}>
          {dir === 'down' ? <ArrowDown size={big ? 16 : 12} strokeWidth={2.5} /> : <ArrowUp size={big ? 16 : 12} strokeWidth={2.5} />}
        </span>
      )}
      <span className={`${big ? 'text-2xl font-semibold' : 'font-medium'} ${idle || muted ? 'text-slate-500' : 'text-slate-200'}`}>
        {p.value}
      </span>
      <span className={`${big ? 'text-xs' : 'text-[11px]'} text-slate-500`}>{p.unit}</span>
    </span>
  )
}

/** Tiny SVG area sparkline — cheap enough to render one per table row every second. */
export function Sparkline({
  data,
  color = 'var(--net-down)',
  width = 72,
  height = 22,
  max,
  className = '',
}: {
  data: number[]
  color?: string
  width?: number
  height?: number
  max?: number
  className?: string
}) {
  const gid = useId().replace(/:/g, '')
  const n = Math.max(2, data.length)
  const peak = max ?? Math.max(1, ...data) * 1.2
  const pts = data.map((v, i) => {
    const x = data.length < 2 ? width : (i / (n - 1)) * width
    const y = height - 1.5 - (v / peak) * (height - 3)
    return [x, y] as const
  })
  if (pts.length === 1) pts.unshift([0, pts[0][1]])
  const line = pts.map(([x, y], i) => `${i ? 'L' : 'M'}${x.toFixed(1)},${y.toFixed(1)}`).join(' ')
  const area = pts.length ? `${line} L${width},${height} L${pts[0][0].toFixed(1)},${height} Z` : ''
  return (
    <svg width={width} height={height} viewBox={`0 0 ${width} ${height}`} className={className} aria-hidden preserveAspectRatio="none">
      <defs>
        <linearGradient id={`sg${gid}`} x1="0" x2="0" y1="0" y2="1">
          <stop offset="0%" stopColor={color} stopOpacity={0.35} />
          <stop offset="100%" stopColor={color} stopOpacity={0} />
        </linearGradient>
      </defs>
      {pts.length > 0 && (
        <>
          <path d={area} fill={`url(#sg${gid})`} />
          <path d={line} fill="none" stroke={color} strokeWidth={1.5} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
        </>
      )}
    </svg>
  )
}

// ---------- apps ----------

const iconCache = new Map<string, string | null>()
const iconPending = new Map<string, Promise<string | null>>()

function loadIcon(path: string): Promise<string | null> {
  if (iconCache.has(path)) return Promise.resolve(iconCache.get(path) ?? null)
  let p = iconPending.get(path)
  if (!p) {
    p = api
      .netAppIcon(path)
      .catch(() => null)
      .then((v) => {
        iconCache.set(path, v)
        iconPending.delete(path)
        return v
      })
    iconPending.set(path, p)
  }
  return p
}

function hueFor(name: string): number {
  let h = 0
  for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) >>> 0
  return h % 360
}

/** Real exe icon via netAppIcon (cached), falling back to a tinted letter avatar. */
export function AppIcon({ name, path, size = 32 }: { name: string; path: string; size?: number }) {
  const [src, setSrc] = useState<string | null>(() => (path ? (iconCache.get(path) ?? null) : null))
  useEffect(() => {
    if (!path) return
    let alive = true
    void loadIcon(path).then((v) => alive && setSrc(v))
    return () => {
      alive = false
    }
  }, [path])

  const radius = size >= 36 ? 12 : 9
  if (src) {
    return (
      <span
        className="flex shrink-0 items-center justify-center bg-panel2"
        style={{ width: size, height: size, borderRadius: radius }}
      >
        <img src={src} alt="" draggable={false} style={{ width: size * 0.72, height: size * 0.72 }} />
      </span>
    )
  }
  const hue = hueFor(name || path || '?')
  const letter = (name || path.split('\\').pop() || '?').replace(/[^a-z0-9]/i, '').charAt(0).toUpperCase() || '?'
  return (
    <span
      className="flex shrink-0 items-center justify-center font-semibold"
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        fontSize: Math.round(size * 0.42),
        color: `hsl(${hue} 60% var(--net-avatar-l, 68%))`,
        background: `hsl(${hue} 55% 50% / 0.14)`,
        boxShadow: `inset 0 0 0 1px hsl(${hue} 55% 50% / 0.25)`,
      }}
      aria-hidden
    >
      {letter}
    </span>
  )
}

// ---------- generic ----------

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  size = 'md',
  ariaLabel,
}: {
  value: T
  options: { id: T; label: ReactNode; title?: string; disabled?: boolean }[]
  onChange: (v: T) => void
  size?: 'sm' | 'md'
  ariaLabel?: string
}) {
  return (
    <div className="net-seg" role="radiogroup" aria-label={ariaLabel}>
      {options.map((o) => (
        <button
          key={o.id}
          type="button"
          role="radio"
          aria-checked={value === o.id}
          title={o.title}
          disabled={o.disabled}
          onClick={() => onChange(o.id)}
          className={`net-seg-btn ${size === 'sm' ? '!px-2 !py-1 !text-[11px]' : ''} ${value === o.id ? 'net-seg-btn-active' : ''}`}
        >
          {o.label}
        </button>
      ))}
    </div>
  )
}

export function UnitToggle() {
  const unit = useNet((s) => s.unit)
  const setUnit = useNet((s) => s.setUnit)
  return (
    <Segmented
      size="sm"
      ariaLabel="Rate units"
      value={unit}
      onChange={setUnit}
      options={[
        { id: 'bytes', label: 'MB/s', title: 'Show rates in bytes per second' },
        { id: 'bits', label: 'Mbps', title: 'Show rates in bits per second' },
      ]}
    />
  )
}

export function EmptyState({ icon, title, children, action }: { icon: ReactNode; title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-edge px-6 py-10 text-center">
      <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-panel2 text-slate-500">{icon}</span>
      <div>
        <p className="text-sm font-semibold text-slate-200">{title}</p>
        {children && <p className="mx-auto mt-1 max-w-md text-xs leading-relaxed text-slate-500">{children}</p>}
      </div>
      {action}
    </div>
  )
}

/** Card wrapper matching the app's panel language. */
export function Card({ children, className = '' }: { children: ReactNode; className?: string }) {
  return <div className={`rounded-xl border border-edge bg-panel ${className}`}>{children}</div>
}

export function CardTitle({ title, hint, action }: { title: string; hint?: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="min-w-0">
        <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">{title}</h3>
        {hint && <p className="mt-0.5 text-xs text-slate-500">{hint}</p>}
      </div>
      {action}
    </div>
  )
}
