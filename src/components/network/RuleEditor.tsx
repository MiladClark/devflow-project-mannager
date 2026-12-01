import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import {
  Activity,
  AlertTriangle,
  Ban,
  CalendarClock,
  Check,
  Cpu,
  Database,
  FolderOpen,
  Globe,
  Infinity as InfinityIcon,
  Loader2,
  Lock,
  Plus,
  PlugZap,
  Route,
  Search,
  Timer,
  Trash2,
  X,
  Zap,
  Gauge,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { LIMIT_UNITS, formatDuration, limitToParts, partsToLimit, partsToSize, sizeToParts, type LimitUnit, type SizeUnit } from '../../lib/net-format'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { useNet, useNetCaps } from '../../state/network'
import { Switch } from '../Switch'
import { LimitControl } from './LimitControl'
import { AppIcon, Segmented } from './NetUi'
import { DRIVER_HINT, useAppRows } from './net-logic'
import {
  ACTION_LABEL,
  DAY_ORDER,
  DAY_SHORT,
  TRIGGER_LABEL,
  appLabel,
  blankAction,
  blankTrigger,
  describeRule,
  validateRule,
  type ActionType,
  type RuleIssue,
  type TriggerType,
} from './rule-utils'
import type { NetAdapter, NetAppUsage, NetRule, RuleAction, RuleTrigger } from '../../shared/network'

const TRIGGER_ICON: Record<TriggerType, typeof Zap> = {
  always: InfinityIcon,
  schedule: CalendarClock,
  appActivity: Activity,
  processRunning: Cpu,
  adapterState: PlugZap,
  dataUsage: Database,
}

const ACTION_ICON: Record<ActionType, typeof Zap> = {
  route: Route,
  limit: Gauge,
  block: Ban,
  allow: Globe,
}

const TRIGGER_TYPES: TriggerType[] = ['appActivity', 'processRunning', 'schedule', 'adapterState', 'dataUsage', 'always']
const ACTION_TYPES: ActionType[] = ['route', 'limit', 'block', 'allow']
const RELEASE_PRESETS = [0, 10, 30, 60, 300]

// ---------- small inputs ----------

function NumberInput({
  value,
  onChange,
  min = 0,
  step = 'any',
  className = 'w-20',
  ariaLabel,
}: {
  value: number
  onChange: (n: number) => void
  min?: number
  step?: string
  className?: string
  ariaLabel: string
}) {
  const [text, setText] = useState(String(value))
  useEffect(() => {
    if (Number(text) !== value) setText(String(value))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value])
  return (
    <input
      type="number"
      min={min}
      step={step}
      value={text}
      aria-label={ariaLabel}
      onChange={(e) => {
        setText(e.target.value)
        const n = Number(e.target.value)
        onChange(e.target.value === '' || !Number.isFinite(n) ? NaN : n)
      }}
      className={`net-input !py-1.5 tabular-nums ${className}`}
    />
  )
}

function Select<T extends string>({
  value,
  onChange,
  options,
  ariaLabel,
  disabled,
}: {
  value: T
  onChange: (v: T) => void
  options: { id: T; label: string; disabled?: boolean }[]
  ariaLabel: string
  disabled?: boolean
}) {
  return (
    <select value={value} onChange={(e) => onChange(e.target.value as T)} aria-label={ariaLabel} disabled={disabled} className="net-select !py-1.5">
      {options.map((o) => (
        <option key={o.id} value={o.id} disabled={o.disabled}>
          {o.label}
        </option>
      ))}
    </select>
  )
}

function adapterOptions(adapters: NetAdapter[]) {
  return adapters
    .filter((a) => a.kind !== 'loopback')
    .map((a) => ({ id: a.id, label: `${a.alias}${a.status === 'up' ? '' : ' (offline)'}` }))
}

function Issues({ issues }: { issues: RuleIssue[] }) {
  if (!issues.length) return null
  return (
    <div className="flex flex-col gap-1">
      {issues.map((i, k) => (
        <p key={k} className={`flex items-start gap-1.5 text-xs ${i.warning ? 'text-amber-400' : 'text-rose-400'}`}>
          <AlertTriangle size={12} className="mt-0.5 shrink-0" /> {i.message}
        </p>
      ))}
    </div>
  )
}

// ---------- trigger editors ----------

function TriggerEditor({
  trigger,
  onChange,
  adapters,
  apps,
  subject,
}: {
  trigger: RuleTrigger
  onChange: (t: RuleTrigger) => void
  adapters: NetAdapter[]
  apps: NetAppUsage[]
  subject: string
}) {
  const listId = useId()
  switch (trigger.type) {
    case 'always':
      return <p className="text-sm text-slate-400">The rule is on whenever it’s enabled.</p>

    case 'schedule': {
      const set = new Set(trigger.days)
      const quick = (days: number[]) => onChange({ ...trigger, days })
      const wraps = trigger.from > trigger.to
      return (
        <div className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center gap-1.5">
            {DAY_ORDER.map((d) => (
              <button
                key={d}
                type="button"
                aria-pressed={set.has(d)}
                onClick={() => onChange({ ...trigger, days: set.has(d) ? trigger.days.filter((x) => x !== d) : [...trigger.days, d].sort() })}
                className={`h-8 w-11 rounded-lg border text-xs font-medium transition-colors ${
                  set.has(d) ? 'border-accent bg-accent/12 text-accent' : 'border-edge text-slate-400 hover:text-slate-200'
                }`}
              >
                {DAY_SHORT[d]}
              </button>
            ))}
            <span className="mx-1 h-5 w-px bg-edge" />
            <button type="button" onClick={() => quick([1, 2, 3, 4, 5])} className="text-xs text-slate-500 hover:text-accent">
              Weekdays
            </button>
            <button type="button" onClick={() => quick([0, 6])} className="text-xs text-slate-500 hover:text-accent">
              Weekends
            </button>
            <button type="button" onClick={() => quick([0, 1, 2, 3, 4, 5, 6])} className="text-xs text-slate-500 hover:text-accent">
              Every day
            </button>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
            from
            <input type="time" value={trigger.from} onChange={(e) => onChange({ ...trigger, from: e.target.value })} className="net-input !py-1.5" aria-label="From" />
            to
            <input type="time" value={trigger.to} onChange={(e) => onChange({ ...trigger, to: e.target.value })} className="net-input !py-1.5" aria-label="To" />
            {wraps && <span className="text-xs text-slate-500">· runs past midnight</span>}
          </div>
        </div>
      )
    }

    case 'appActivity': {
      const parts = limitToParts(trigger.rate || 0)
      return (
        <RateTrigger trigger={trigger} onChange={onChange} subject={subject} initialUnit={parts.unit} initialValue={parts.value} />
      )
    }

    case 'processRunning': {
      const suggestions = [...new Set(apps.filter((a) => a.running && a.exe && a.id !== 'system').map((a) => a.exe))].sort()
      return (
        <div className="flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
            <input
              list={listId}
              value={trigger.exe}
              placeholder="cs2.exe"
              onChange={(e) => onChange({ ...trigger, exe: e.target.value })}
              className="net-input w-56 font-mono !py-1.5"
              aria-label="Program file name"
            />
            is running
            <datalist id={listId}>
              {suggestions.map((s) => (
                <option key={s} value={s} />
              ))}
            </datalist>
          </div>
          <p className="text-xs text-slate-500">The program’s file name — e.g. a game like cs2.exe or valorant.exe. Suggestions come from running apps.</p>
        </div>
      )
    }

    case 'adapterState':
      return (
        <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
          <Select ariaLabel="Connection" value={trigger.adapterId} onChange={(v) => onChange({ ...trigger, adapterId: v })} options={adapterOptions(adapters)} />
          <Select
            ariaLabel="State"
            value={trigger.state}
            onChange={(v) => onChange({ ...trigger, state: v })}
            options={[
              { id: 'no-internet', label: 'has no internet' },
              { id: 'down', label: 'goes down' },
              { id: 'up', label: 'is connected' },
            ]}
          />
        </div>
      )

    case 'dataUsage':
      return <DataTrigger trigger={trigger} onChange={onChange} adapters={adapters} subject={subject} />
  }
}

function RateTrigger({
  trigger,
  onChange,
  subject,
  initialUnit,
  initialValue,
}: {
  trigger: Extract<RuleTrigger, { type: 'appActivity' }>
  onChange: (t: RuleTrigger) => void
  subject: string
  initialUnit: LimitUnit
  initialValue: number
}) {
  const [unit, setUnit] = useState<LimitUnit>(initialUnit)
  const [value, setValue] = useState(initialValue)
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
      <span className="text-slate-300">{subject}’s</span>
      <Select
        ariaLabel="Metric"
        value={trigger.metric}
        onChange={(v) => onChange({ ...trigger, metric: v })}
        options={[
          { id: 'down', label: 'download' },
          { id: 'up', label: 'upload' },
          { id: 'total', label: 'total traffic' },
        ]}
      />
      is
      <Select
        ariaLabel="Comparison"
        value={trigger.op}
        onChange={(v) => onChange({ ...trigger, op: v })}
        options={[
          { id: 'above', label: 'above' },
          { id: 'below', label: 'below' },
        ]}
      />
      <NumberInput
        ariaLabel="Rate"
        value={value}
        onChange={(n) => {
          setValue(n)
          onChange({ ...trigger, rate: Number.isFinite(n) ? partsToLimit(n, unit) : 0 })
        }}
      />
      <Select
        ariaLabel="Unit"
        value={unit}
        onChange={(u) => {
          setUnit(u)
          onChange({ ...trigger, rate: Number.isFinite(value) ? partsToLimit(value, u) : 0 })
        }}
        options={LIMIT_UNITS.map((u) => ({ id: u, label: u }))}
      />
      for
      <NumberInput
        ariaLabel="Seconds"
        className="w-16"
        step="1"
        min={1}
        value={trigger.forSecs}
        onChange={(n) => onChange({ ...trigger, forSecs: Number.isFinite(n) ? Math.round(n) : 0 })}
      />
      seconds
    </div>
  )
}

function DataTrigger({
  trigger,
  onChange,
  adapters,
  subject,
}: {
  trigger: Extract<RuleTrigger, { type: 'dataUsage' }>
  onChange: (t: RuleTrigger) => void
  adapters: NetAdapter[]
  subject: string
}) {
  const init = sizeToParts(trigger.overBytes || 0)
  const [unit, setUnit] = useState<SizeUnit>(init.unit)
  const [value, setValue] = useState(init.value)
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
      <Select
        ariaLabel="Measure"
        value={trigger.scope}
        onChange={(v) =>
          onChange({
            ...trigger,
            scope: v,
            adapterId: v === 'adapter' ? (trigger.adapterId ?? adapters.find((a) => a.kind === 'cellular')?.id ?? adapters[0]?.id ?? null) : null,
          })
        }
        options={[
          { id: 'app', label: subject === 'any app' ? 'All apps together' : `${subject} (the rule’s apps)` },
          { id: 'adapter', label: 'A connection' },
        ]}
      />
      {trigger.scope === 'adapter' && (
        <Select ariaLabel="Connection" value={trigger.adapterId ?? ''} onChange={(v) => onChange({ ...trigger, adapterId: v })} options={adapterOptions(adapters)} />
      )}
      used more than
      <NumberInput
        ariaLabel="Amount"
        value={value}
        onChange={(n) => {
          setValue(n)
          onChange({ ...trigger, overBytes: Number.isFinite(n) ? partsToSize(n, unit) : 0 })
        }}
      />
      <Select
        ariaLabel="Size unit"
        value={unit}
        onChange={(u) => {
          setUnit(u)
          onChange({ ...trigger, overBytes: Number.isFinite(value) ? partsToSize(value, u) : 0 })
        }}
        options={[
          { id: 'MB', label: 'MB' },
          { id: 'GB', label: 'GB' },
        ]}
      />
      <Select
        ariaLabel="Period"
        value={trigger.period}
        onChange={(v) => onChange({ ...trigger, period: v })}
        options={[
          { id: 'day', label: 'today' },
          { id: 'month', label: 'this month' },
        ]}
      />
    </div>
  )
}

// ---------- action editors ----------

function ActionEditor({
  action,
  onChange,
  adapters,
  routeLocked,
  downLocked,
}: {
  action: RuleAction
  onChange: (a: RuleAction) => void
  adapters: NetAdapter[]
  routeLocked: boolean
  downLocked: boolean
}) {
  switch (action.type) {
    case 'route':
      return (
        <div className="flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
            Send new connections through
            <Select ariaLabel="Connection" value={action.adapterId} onChange={(v) => onChange({ ...action, adapterId: v })} options={adapterOptions(adapters)} disabled={routeLocked} />
          </div>
          {routeLocked && (
            <p className="flex items-start gap-1.5 text-xs text-amber-400">
              <Lock size={12} className="mt-0.5 shrink-0" /> {DRIVER_HINT}
            </p>
          )}
        </div>
      )
    case 'limit':
      return (
        <div className="flex flex-col gap-3">
          {(['down', 'up'] as const).map((dir) => {
            const v = action[dir]
            const set = v !== undefined
            const locked = dir === 'down' && downLocked
            return (
              <div key={dir} className="flex flex-col gap-2">
                <label className="flex items-center gap-2 text-sm text-slate-300">
                  <input
                    type="checkbox"
                    checked={set}
                    disabled={locked && !set}
                    onChange={(e) => {
                      const next = { ...action }
                      if (e.target.checked) next[dir] = dir === 'down' ? 1_000_000 : 256_000
                      else delete next[dir]
                      onChange(next)
                    }}
                    className="h-4 w-4 accent-[var(--color-accent)]"
                  />
                  {dir === 'down' ? 'Change download speed' : 'Change upload speed'}
                  {!set && <span className="text-xs text-slate-500">— left as is</span>}
                </label>
                {set && (
                  <div className="pl-6">
                    <LimitControl
                      compact
                      dir={dir}
                      value={v ?? null}
                      onChange={(n) => onChange({ ...action, [dir]: n })}
                      disabled={locked}
                      disabledReason={DRIVER_HINT}
                    />
                  </div>
                )}
                {!set && locked && (
                  <p className="flex items-start gap-1.5 pl-6 text-xs text-amber-400">
                    <Lock size={12} className="mt-0.5 shrink-0" /> {DRIVER_HINT}
                  </p>
                )}
              </div>
            )
          })}
          <p className="text-xs text-slate-500">“Unlimited” lifts caps set by the app’s own policy or by earlier rules.</p>
        </div>
      )
    case 'block':
      return <p className="text-sm text-slate-400">The apps can’t send or receive anything while the rule is active.</p>
    case 'allow':
      return <p className="text-sm text-slate-400">Lets the apps online even if their policy or an earlier rule blocks them.</p>
  }
}

// ---------- apps ----------

function AppPicker({ value, onChange, apps }: { value: string[]; onChange: (ids: string[]) => void; apps: NetAppUsage[] }) {
  const [query, setQuery] = useState('')
  const [open, setOpen] = useState(false)
  const [picking, setPicking] = useState(false)
  const [extra, setExtra] = useState<NetAppUsage[]>([])
  const ref = useRef<HTMLDivElement>(null)
  const all = useMemo(() => {
    const ids = new Set(apps.map((a) => a.id))
    return [...apps, ...extra.filter((e) => !ids.has(e.id))]
  }, [apps, extra])
  const q = query.trim().toLowerCase()
  const candidates = all
    .filter((a) => !value.includes(a.id) && a.id !== 'system')
    .filter((a) => !q || a.name.toLowerCase().includes(q) || a.exe.toLowerCase().includes(q))
    .sort((a, b) => Number(b.running) - Number(a.running) || a.name.localeCompare(b.name))
    .slice(0, 8)

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => ref.current && !ref.current.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', onDown)
    return () => window.removeEventListener('mousedown', onDown)
  }, [open])

  async function browse() {
    setPicking(true)
    try {
      const p = await api.netPickApp()
      if (p && !value.includes(p.appId)) {
        setExtra((x) => [...x, { id: p.appId, name: p.name, path: p.path, exe: p.path.split('\\').pop() ?? '', pids: [], connections: 0, remoteHosts: 0, rateDown: 0, rateUp: 0, totalDown: 0, totalUp: 0, todayDown: 0, todayUp: 0, adapters: [], lastSeen: 0, running: false, effective: null }])
        onChange([...value, p.appId])
      }
    } finally {
      setPicking(false)
    }
  }

  return (
    <div ref={ref} className="flex flex-col gap-2">
      <div className="flex flex-wrap gap-1.5">
        {value.map((id) => {
          const a = all.find((x) => x.id === id)
          return (
            <span key={id} className="flex items-center gap-1.5 rounded-lg border border-edge bg-panel2 py-1 pr-1 pl-1.5 text-xs text-slate-200">
              <AppIcon name={a?.name ?? appLabel(id, apps)} path={a?.path ?? ''} size={18} />
              {a?.name ?? appLabel(id, apps)}
              <button type="button" onClick={() => onChange(value.filter((x) => x !== id))} className="rounded p-0.5 text-slate-500 hover:bg-panel hover:text-rose-400" aria-label={`Remove ${a?.name ?? id}`}>
                <X size={12} />
              </button>
            </span>
          )
        })}
        {value.length === 0 && <span className="text-xs text-slate-500">No apps picked yet.</span>}
      </div>
      <div className="relative flex gap-2">
        <div className="relative flex-1">
          <Search size={13} className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-slate-500" />
          <input
            value={query}
            onChange={(e) => {
              setQuery(e.target.value)
              setOpen(true)
            }}
            onFocus={() => setOpen(true)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && candidates[0]) {
                e.preventDefault()
                onChange([...value, candidates[0].id])
                setQuery('')
              }
              if (e.key === 'Escape') {
                e.stopPropagation()
                setOpen(false)
              }
            }}
            placeholder="Add an app…"
            className="net-input w-full !py-1.5 !pl-8"
            aria-label="Add an app"
          />
          {open && candidates.length > 0 && (
            <div className="app-frost-popover animate-pop-in absolute top-[calc(100%+4px)] right-0 left-0 z-10 max-h-64 overflow-y-auto rounded-xl border border-edge p-1 shadow-2xl">
              {candidates.map((a) => (
                <button
                  key={a.id}
                  type="button"
                  onClick={() => {
                    onChange([...value, a.id])
                    setQuery('')
                  }}
                  className="flex w-full items-center gap-2.5 rounded-lg px-2 py-1.5 text-left hover:bg-slate-800/50"
                >
                  <AppIcon name={a.name} path={a.path} size={24} />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-sm text-slate-200">{a.name}</span>
                    <span className="block truncate text-[11px] text-slate-500">{a.running ? a.exe : `${a.exe} · not running`}</span>
                  </span>
                  <Plus size={13} className="text-slate-500" />
                </button>
              ))}
            </div>
          )}
        </div>
        <button
          type="button"
          onClick={browse}
          disabled={picking}
          className="flex items-center gap-1.5 rounded-lg border border-edge px-3 text-xs text-slate-300 hover:border-accent/50 disabled:opacity-50"
        >
          {picking ? <Loader2 size={13} className="animate-spin" /> : <FolderOpen size={13} />} Browse .exe
        </button>
      </div>
    </div>
  )
}

// ---------- editor ----------

function Block({ step, title, hint, children }: { step: string; title: ReactNode; hint?: ReactNode; children: ReactNode }) {
  return (
    <section className="flex gap-4">
      <div className="flex flex-col items-center">
        <span className="flex h-7 min-w-7 items-center justify-center rounded-full border border-edge bg-panel2 px-2 text-[11px] font-bold tracking-wide text-slate-400 uppercase">
          {step}
        </span>
        <span className="mt-1 w-px flex-1 bg-edge" />
      </div>
      <div className="min-w-0 flex-1 pb-6">
        <div className="mb-3 flex min-h-7 flex-wrap items-center gap-2 text-sm font-semibold text-slate-200">{title}</div>
        {hint && <p className="-mt-2 mb-3 text-xs text-slate-500">{hint}</p>}
        {children}
      </div>
    </section>
  )
}

function AddMenu<T extends string>({
  label,
  items,
  onPick,
}: {
  label: string
  items: { id: T; label: string; icon: typeof Zap; disabled?: boolean; hint?: string }[]
  onPick: (id: T) => void
}) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => ref.current && !ref.current.contains(e.target as Node) && setOpen(false)
    window.addEventListener('mousedown', onDown)
    return () => window.removeEventListener('mousedown', onDown)
  }, [open])
  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-haspopup="menu"
        aria-expanded={open}
        className="flex items-center gap-1.5 rounded-lg border border-dashed border-edge px-3 py-1.5 text-xs font-medium text-slate-400 hover:border-accent/50 hover:text-accent"
      >
        <Plus size={13} /> {label}
      </button>
      {open && (
        <div role="menu" className="app-frost-popover animate-pop-in absolute top-[calc(100%+4px)] left-0 z-10 w-72 rounded-xl border border-edge p-1 shadow-2xl">
          {items.map((it) => {
            const Icon = it.icon
            return (
              <button
                key={it.id}
                type="button"
                role="menuitem"
                disabled={it.disabled}
                title={it.hint}
                onClick={() => {
                  setOpen(false)
                  onPick(it.id)
                }}
                className="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-sm text-slate-300 hover:bg-slate-800/50 disabled:cursor-not-allowed disabled:opacity-40"
              >
                <Icon size={15} className="text-accent" />
                <span className="flex-1">{it.label}</span>
                {it.disabled && it.hint && <Lock size={12} className="text-slate-500" />}
              </button>
            )
          })}
        </div>
      )}
    </div>
  )
}

export function RuleEditor({ initial, onClose }: { initial: NetRule; onClose: () => void }) {
  const adapters = useNet((s) => s.adapters)
  const refreshRules = useNet((s) => s.refreshRules)
  const apps = useAppRows()
  const caps = useNetCaps()
  const [rule, setRule] = useState<NetRule>(initial)
  const [touched, setTouched] = useState(false)
  const [saving, setSaving] = useState(false)
  const [scopeSelected, setScopeSelected] = useState(initial.appIds.length > 0)
  const nameRef = useRef<HTMLInputElement>(null)
  const initialJson = useMemo(() => JSON.stringify(initial), [initial])
  const dirty = JSON.stringify(rule) !== initialJson

  const routeLocked = caps.running && !caps.route
  const downLocked = caps.running && !caps.limitDownload
  const issues: RuleIssue[] = [
    ...validateRule(rule, adapters),
    ...(scopeSelected && rule.appIds.length === 0 ? [{ field: 'apps', message: 'Pick at least one app, or apply the rule to all apps.' }] : []),
  ]
  const errors = issues.filter((i) => !i.warning)
  const issuesFor = (field: string) => issues.filter((i) => i.field === field && (i.warning || touched))
  const d = describeRule(rule, adapters, apps)
  const subject = rule.appIds.length ? (rule.appIds.length === 1 ? appLabel(rule.appIds[0], apps) : 'the selected apps') : 'any app'
  const usedActions = new Set(rule.actions.map((a) => a.type))

  useEffect(() => {
    if (!initial.name) nameRef.current?.focus()
  }, [initial.name])

  async function requestClose() {
    if (dirty) {
      const ok = await confirmAction({ title: 'Discard this rule?', message: 'Your changes haven’t been saved.', confirmLabel: 'Discard', variant: 'warning' })
      if (!ok) return
    }
    onClose()
  }

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key === 'Escape' && !document.querySelector('[role="alertdialog"]')) {
        e.preventDefault()
        void requestClose()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })

  function setTrigger(i: number, t: RuleTrigger) {
    setRule((r) => ({ ...r, triggers: r.triggers.map((x, k) => (k === i ? t : x)) }))
  }
  function setAction(i: number, a: RuleAction) {
    setRule((r) => ({ ...r, actions: r.actions.map((x, k) => (k === i ? a : x)) }))
  }

  async function save() {
    setTouched(true)
    if (errors.length) {
      notify('warn', 'Check the rule', errors[0].message)
      return
    }
    setSaving(true)
    try {
      const res = await api.netSaveRule({ ...rule, name: rule.name.trim() })
      if (res.needsService) notify('info', `Saved “${rule.name.trim()}”`, 'It starts working once the network engine is running.')
      else if (res.ok) notify('success', `Saved “${rule.name.trim()}”`)
      else {
        notify('error', 'Couldn’t save the rule', res.error)
        return
      }
      await refreshRules()
      onClose()
    } catch (err) {
      notify('error', 'Couldn’t save the rule', String(err))
    } finally {
      setSaving(false)
    }
  }

  // portal: the routed page sits in a transformed wrapper, which would trap position:fixed
  return createPortal(
    <div className="fixed inset-0 z-[85] flex items-center justify-center p-4" role="presentation">
      <div className="app-scrim absolute inset-0" onMouseDown={() => void requestClose()} aria-hidden />
      <div role="dialog" aria-modal="true" aria-label={initial.id ? 'Edit rule' : 'New rule'} className="app-frost-popover app-dialog animate-scale-in relative flex max-h-[92vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border border-edge shadow-2xl">
        <div className="flex items-start gap-3 border-b border-edge px-6 pt-5 pb-4">
          <span className="mt-1 flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-accent/12 text-accent">
            <Zap size={18} />
          </span>
          <div className="min-w-0 flex-1">
            <p className="text-[11px] font-semibold tracking-wider text-slate-500 uppercase">{initial.id ? 'Edit rule' : 'New rule'}</p>
            <input
              ref={nameRef}
              value={rule.name}
              onChange={(e) => setRule({ ...rule, name: e.target.value })}
              placeholder="Name this rule, e.g. Steam download mode"
              aria-label="Rule name"
              className="mt-0.5 w-full bg-transparent text-lg font-semibold text-white outline-none placeholder:font-normal placeholder:text-slate-500"
            />
            <Issues issues={issuesFor('name')} />
          </div>
          <button type="button" onClick={() => void requestClose()} className="rounded-lg p-1.5 text-slate-500 hover:bg-panel2 hover:text-slate-200" aria-label="Close">
            <X size={18} />
          </button>
        </div>

        <div className="border-b border-edge bg-panel2/50 px-6 py-3 text-sm leading-relaxed text-slate-300">
          <span className="text-slate-500">In plain words: </span>
          <b className="font-semibold text-white">{d.when}</b>
          <span className="text-slate-500"> → </span>
          <b className="font-semibold text-accent">{d.then}</b>
          <span className="text-slate-500"> for {d.scope}; {d.release}.</span>
        </div>

        <div className="flex-1 overflow-y-auto px-6 pt-5">
          <Block
            step="If"
            title={
              <>
                <span>When</span>
                {rule.triggers.length > 1 ? (
                  <Segmented
                    size="sm"
                    ariaLabel="Match"
                    value={rule.match}
                    onChange={(v) => setRule({ ...rule, match: v })}
                    options={[
                      { id: 'all', label: 'all' },
                      { id: 'any', label: 'any' },
                    ]}
                  />
                ) : null}
                <span>{rule.triggers.length > 1 ? 'of these happen' : 'this happens'}</span>
              </>
            }
          >
            <div className="flex flex-col gap-2.5">
              {rule.triggers.map((t, i) => {
                const Icon = TRIGGER_ICON[t.type]
                return (
                  <div key={i} className="rounded-xl border border-edge bg-panel2/40 p-3.5">
                    <div className="mb-3 flex items-center gap-2">
                      <Icon size={15} className="text-accent" />
                      <Select
                        ariaLabel="Condition type"
                        value={t.type}
                        onChange={(type) => setTrigger(i, blankTrigger(type, adapters))}
                        options={TRIGGER_TYPES.map((tt) => ({ id: tt, label: TRIGGER_LABEL[tt] }))}
                      />
                      {i > 0 && <span className="text-[11px] font-semibold text-slate-500 uppercase">{rule.match === 'all' ? 'and' : 'or'}</span>}
                      <button
                        type="button"
                        onClick={() => setRule({ ...rule, triggers: rule.triggers.filter((_, k) => k !== i) })}
                        className="ml-auto rounded-md p-1 text-slate-500 hover:bg-rose-500/10 hover:text-rose-400"
                        aria-label="Remove condition"
                      >
                        <Trash2 size={14} />
                      </button>
                    </div>
                    <TriggerEditor key={`${i}-${t.type}`} trigger={t} onChange={(nt) => setTrigger(i, nt)} adapters={adapters} apps={apps} subject={subject} />
                    <div className="mt-2">
                      <Issues issues={issuesFor(`trigger:${i}`)} />
                    </div>
                  </div>
                )
              })}
              <Issues issues={issuesFor('triggers')} />
              <AddMenu
                label="Add condition"
                items={TRIGGER_TYPES.map((tt) => ({ id: tt, label: TRIGGER_LABEL[tt], icon: TRIGGER_ICON[tt] }))}
                onPick={(tt) => setRule({ ...rule, triggers: [...rule.triggers, blankTrigger(tt, adapters)] })}
              />
            </div>
          </Block>

          <Block step="For" title="Apply to">
            <div className="flex flex-col gap-3">
              <Segmented
                ariaLabel="Apps"
                value={scopeSelected ? 'some' : 'all'}
                onChange={(v) => {
                  setScopeSelected(v === 'some')
                  if (v === 'all') setRule({ ...rule, appIds: [] })
                }}
                options={[
                  { id: 'all', label: 'All apps' },
                  { id: 'some', label: 'Only these apps' },
                ]}
              />
              {scopeSelected && <AppPicker value={rule.appIds} onChange={(ids) => setRule({ ...rule, appIds: ids })} apps={apps} />}
              <Issues issues={issuesFor('apps')} />
            </div>
          </Block>

          <Block step="Then" title="Do this">
            <div className="flex flex-col gap-2.5">
              {rule.actions.map((a, i) => {
                const Icon = ACTION_ICON[a.type]
                return (
                  <div key={i} className="rounded-xl border border-edge bg-panel2/40 p-3.5">
                    <div className="mb-3 flex items-center gap-2">
                      <Icon size={15} className="text-accent" />
                      <Select
                        ariaLabel="Action type"
                        value={a.type}
                        onChange={(type) => setAction(i, blankAction(type, adapters))}
                        options={ACTION_TYPES.map((at) => ({
                          id: at,
                          label: ACTION_LABEL[at],
                          disabled: (at !== a.type && usedActions.has(at)) || (at === 'route' && routeLocked && a.type !== 'route'),
                        }))}
                      />
                      <button
                        type="button"
                        onClick={() => setRule({ ...rule, actions: rule.actions.filter((_, k) => k !== i) })}
                        className="ml-auto rounded-md p-1 text-slate-500 hover:bg-rose-500/10 hover:text-rose-400"
                        aria-label="Remove action"
                      >
                        <Trash2 size={14} />
                      </button>
                    </div>
                    <ActionEditor action={a} onChange={(na) => setAction(i, na)} adapters={adapters} routeLocked={routeLocked} downLocked={downLocked} />
                    <div className="mt-2">
                      <Issues issues={issuesFor(`action:${i}`)} />
                    </div>
                  </div>
                )
              })}
              <Issues issues={issuesFor('actions')} />
              <AddMenu
                label="Add action"
                items={ACTION_TYPES.map((at) => ({
                  id: at,
                  label: ACTION_LABEL[at],
                  icon: ACTION_ICON[at],
                  disabled: usedActions.has(at) || (at === 'route' && routeLocked),
                  hint: at === 'route' && routeLocked ? DRIVER_HINT : usedActions.has(at) ? 'Already added' : undefined,
                }))}
                onPick={(at) => setRule({ ...rule, actions: [...rule.actions, blankAction(at, adapters)] })}
              />
            </div>
          </Block>

          <Block step="After" title="When the conditions stop matching" hint="Holding the change a little longer stops it from flapping on and off.">
            <div className="flex flex-wrap items-center gap-2 text-sm text-slate-400">
              <Timer size={15} className="text-slate-500" />
              keep it active for
              {RELEASE_PRESETS.map((s) => (
                <button
                  key={s}
                  type="button"
                  onClick={() => setRule({ ...rule, releaseAfterSecs: s })}
                  className={`rounded-lg border px-2.5 py-1 text-xs font-medium ${
                    rule.releaseAfterSecs === s ? 'border-accent bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:text-slate-200'
                  }`}
                >
                  {s === 0 ? 'No delay' : formatDuration(s)}
                </button>
              ))}
              <NumberInput
                ariaLabel="Seconds"
                className="w-20"
                step="1"
                value={rule.releaseAfterSecs}
                onChange={(n) => setRule({ ...rule, releaseAfterSecs: Number.isFinite(n) ? Math.round(n) : -1 })}
              />
              seconds
            </div>
            <div className="mt-2">
              <Issues issues={issuesFor('release')} />
            </div>
          </Block>
        </div>

        <div className="flex flex-wrap items-center gap-3 border-t border-edge bg-panel2/50 px-6 py-3.5">
          <label className="flex items-center gap-2.5 text-sm text-slate-300">
            <Switch size="sm" checked={rule.enabled} onChange={(v) => setRule({ ...rule, enabled: v })} />
            {rule.enabled ? 'Enabled' : 'Disabled'}
          </label>
          {touched && errors.length > 0 && (
            <span className="flex items-center gap-1.5 text-xs text-rose-400">
              <AlertTriangle size={13} /> {errors.length} thing{errors.length === 1 ? '' : 's'} to fix
            </span>
          )}
          <div className="ml-auto flex items-center gap-2">
            <button type="button" onClick={() => void requestClose()} className="rounded-lg border border-edge px-4 py-2 text-sm font-medium text-slate-300 hover:bg-panel2">
              Cancel
            </button>
            <button
              type="button"
              onClick={save}
              disabled={saving}
              className="press flex items-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-50"
            >
              {saving ? <Loader2 size={14} className="animate-spin" /> : <Check size={14} />} {initial.id ? 'Save rule' : 'Create rule'}
            </button>
          </div>
        </div>
      </div>
    </div>,
    document.body,
  )
}
