import { useEffect, useState, type ReactNode } from 'react'
import { ArrowDown, ArrowUp, Infinity as InfinityIcon, Lock } from 'lucide-react'
import { LIMIT_UNITS, formatLimit, limitToParts, partsToLimit, type LimitUnit } from '../../lib/net-format'

const DOWN_PRESETS = [256_000, 1_000_000, 2_000_000, 5_000_000, 10_000_000]
const UP_PRESETS = [64_000, 256_000, 512_000, 1_000_000, 5_000_000]

/**
 * Unlimited / preset / custom speed cap. `value` is bytes/s, null = unlimited.
 * The live rate (if given) is drawn against the cap so the effect is obvious.
 */
export function LimitControl({
  dir,
  value,
  onChange,
  live,
  disabled,
  disabledReason,
  compact,
}: {
  dir: 'down' | 'up'
  value: number | null
  onChange: (v: number | null) => void
  live?: number
  disabled?: boolean
  disabledReason?: ReactNode
  compact?: boolean
}) {
  const presets = dir === 'down' ? DOWN_PRESETS : UP_PRESETS
  const isPreset = value != null && presets.includes(value)
  const [custom, setCustom] = useState(value != null && !isPreset)
  const initial = value != null ? limitToParts(value) : { value: dir === 'down' ? 3 : 1, unit: 'MB/s' as LimitUnit }
  const [num, setNum] = useState(String(initial.value))
  const [unit, setUnit] = useState<LimitUnit>(initial.unit)

  // external resets (e.g. "Discard") re-sync the custom fields
  useEffect(() => {
    if (value == null) {
      setCustom(false)
      return
    }
    const typed = partsToLimit(Number(num), unit)
    if (presets.includes(value)) {
      // typing "1 MB/s" in Custom shouldn't flip the UI over to the preset chip
      if (!(custom && typed === value)) setCustom(false)
      return
    }
    if (typed !== value) {
      const p = limitToParts(value)
      setNum(String(p.value))
      setUnit(p.unit)
    }
    setCustom(true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value])

  function commitCustom(n: string, u: LimitUnit) {
    const v = Number(n)
    if (Number.isFinite(v) && v > 0) onChange(Math.max(1000, partsToLimit(v, u)))
  }

  const Arrow = dir === 'down' ? ArrowDown : ArrowUp
  const label = dir === 'down' ? 'Download' : 'Upload'
  const pct = value != null && live != null ? Math.min(100, (live / value) * 100) : null
  const chip = (active: boolean) =>
    `rounded-lg border px-2.5 py-1.5 text-xs font-medium transition-colors disabled:cursor-not-allowed ${
      active ? 'border-accent bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:border-slate-600 hover:text-slate-200'
    }`

  return (
    <div className={`flex flex-col gap-2 ${disabled ? 'opacity-60' : ''}`}>
      {!compact && (
        <div className="flex items-center justify-between gap-2">
          <span className="flex items-center gap-1.5 text-sm font-medium text-slate-200">
            <span style={{ color: dir === 'down' ? 'var(--net-down)' : 'var(--net-up)' }}>
              <Arrow size={14} strokeWidth={2.5} />
            </span>
            {label} limit
          </span>
          <span className="text-xs text-slate-500 tabular-nums">{value == null ? 'No cap' : `Capped at ${formatLimit(value)}`}</span>
        </div>
      )}
      <div className="flex flex-wrap items-center gap-1.5" role="radiogroup" aria-label={`${label} limit`}>
        {compact && (
          <span className="mr-0.5 flex items-center" style={{ color: dir === 'down' ? 'var(--net-down)' : 'var(--net-up)' }} title={label}>
            <Arrow size={13} strokeWidth={2.5} />
          </span>
        )}
        <button
          type="button"
          role="radio"
          aria-checked={value == null}
          disabled={disabled}
          onClick={() => {
            setCustom(false)
            onChange(null)
          }}
          className={`${chip(value == null && !custom)} flex items-center gap-1`}
        >
          <InfinityIcon size={13} /> Unlimited
        </button>
        {presets.map((p) => (
          <button
            key={p}
            type="button"
            role="radio"
            aria-checked={value === p && !custom}
            disabled={disabled}
            onClick={() => {
              setCustom(false)
              onChange(p)
            }}
            className={chip(value === p && !custom)}
          >
            {formatLimit(p)}
          </button>
        ))}
        <button
          type="button"
          role="radio"
          aria-checked={custom}
          disabled={disabled}
          onClick={() => {
            setCustom(true)
            commitCustom(num, unit)
          }}
          className={chip(custom)}
        >
          Custom
        </button>
      </div>
      {custom && !disabled && (
        <div className="flex items-center gap-2">
          <input
            type="number"
            min={0}
            step="any"
            inputMode="decimal"
            value={num}
            aria-label={`Custom ${label.toLowerCase()} limit`}
            onChange={(e) => {
              setNum(e.target.value)
              commitCustom(e.target.value, unit)
            }}
            className="net-input w-28 tabular-nums"
          />
          <select
            value={unit}
            aria-label="Unit"
            onChange={(e) => {
              const u = e.target.value as LimitUnit
              setUnit(u)
              commitCustom(num, u)
            }}
            className="net-select"
          >
            {LIMIT_UNITS.map((u) => (
              <option key={u} value={u}>
                {u}
              </option>
            ))}
          </select>
          {!(Number(num) > 0) && <span className="text-xs text-rose-400">Enter a number above 0</span>}
        </div>
      )}
      {pct != null && !disabled && (
        <div className="flex items-center gap-2">
          <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-slate-800">
            <div
              className="h-full rounded-full transition-[width] duration-700"
              style={{ width: `${pct}%`, background: pct > 92 ? 'var(--color-amber-400)' : dir === 'down' ? 'var(--net-down)' : 'var(--net-up)' }}
            />
          </div>
          <span className="w-16 text-right text-[11px] text-slate-500 tabular-nums">{Math.round(pct)}% used</span>
        </div>
      )}
      {disabled && disabledReason && (
        <p className="flex items-start gap-1.5 text-xs leading-relaxed text-amber-400">
          <Lock size={12} className="mt-0.5 shrink-0" />
          <span>{disabledReason}</span>
        </p>
      )}
    </div>
  )
}
