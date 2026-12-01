import { useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react'
import { Copy, Download, Gamepad2, Gauge, GripVertical, LifeBuoy, MoonStar, Pencil, Plus, Trash2, Zap } from 'lucide-react'
import { api } from '../../lib/ipc'
import { timeAgo } from '../../lib/format'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { useNet, useNetCaps } from '../../state/network'
import { Switch } from '../Switch'
import { AppIcon, EmptyState } from './NetUi'
import { useAppRows } from './net-logic'
import { RULE_TEMPLATES, blankRule, describeRule, type RuleTemplate } from './rule-utils'
import {
  computeDropIndexFromLayout,
  computeSectionShifts,
  measureSectionLayout,
  reorderByDropIndex,
  type SectionLayout,
} from '../../lib/sidebar-drag'
import type { NetRule } from '../../shared/network'

const TEMPLATE_ICON: Record<RuleTemplate['icon'], typeof Zap> = {
  download: Download,
  gamepad: Gamepad2,
  lifebuoy: LifeBuoy,
  moon: MoonStar,
  gauge: Gauge,
}

type GripHandlers = {
  onPointerDown: (e: ReactPointerEvent<HTMLElement>) => void
  onPointerMove: (e: ReactPointerEvent<HTMLElement>) => void
  onPointerUp: (e: ReactPointerEvent<HTMLElement>) => void
  onPointerCancel: (e: ReactPointerEvent<HTMLElement>) => void
}

function RuleCard({
  rule,
  index,
  onEdit,
  onDuplicate,
  dragging,
  style,
  cardRef,
  grip,
  onMove,
}: {
  rule: NetRule
  index: number
  onEdit: () => void
  onDuplicate: () => void
  dragging: boolean
  style?: CSSProperties
  cardRef: (el: HTMLDivElement | null) => void
  grip: GripHandlers
  onMove: (delta: -1 | 1) => void
}) {
  const adapters = useNet((s) => s.adapters)
  const refreshRules = useNet((s) => s.refreshRules)
  const apps = useAppRows()
  const caps = useNetCaps()
  const d = describeRule(rule, adapters, apps)
  const affected = (rule.activeApps ?? []).map((id) => apps.find((a) => a.id === id)).filter(Boolean)
  const scopeApps = rule.appIds.map((id) => apps.find((a) => a.id === id)).filter(Boolean)

  async function toggle(enabled: boolean) {
    useNet.setState((s) => ({ rules: s.rules.map((r) => (r.id === rule.id ? { ...r, enabled } : r)) }))
    const { active: _a, activeApps: _b, lastTriggeredAt: _c, ...persist } = rule
    const res = await api.netSaveRule({ ...persist, enabled })
    if (!res.ok && !res.needsService) {
      notify('error', 'Couldn’t update the rule', res.error)
      await refreshRules()
    }
  }

  async function remove() {
    const ok = await confirmAction({
      title: `Delete “${rule.name}”?`,
      message: 'The rule stops immediately and anything it changed goes back to normal.',
      confirmLabel: 'Delete rule',
      variant: 'danger',
    })
    if (!ok) return
    const res = await api.netDeleteRule(rule.id)
    if (res.ok) notify('success', 'Rule deleted', rule.name)
    else notify('error', 'Couldn’t delete the rule', res.error)
    await refreshRules()
  }

  function onGripKey(e: ReactKeyboardEvent) {
    if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault()
      onMove(e.key === 'ArrowUp' ? -1 : 1)
    }
  }

  return (
    <div
      ref={cardRef}
      style={style}
      className={`relative ${dragging ? 'z-10 rounded-xl shadow-2xl ring-1 ring-accent/40' : 'transition-transform duration-300 ease-out'}`}
    >
      <div
        className={`group flex items-start gap-3 rounded-xl border p-4 transition-colors ${
          rule.active ? 'border-accent/40 bg-accent/[0.04]' : 'border-edge bg-panel'
        } ${rule.enabled ? '' : 'opacity-65'}`}
      >
        <button
          type="button"
          {...grip}
          onKeyDown={onGripKey}
          style={{ touchAction: 'none' }}
          className="mt-0.5 flex cursor-grab flex-col items-center gap-0.5 rounded-md p-1 text-slate-500 hover:bg-panel2 hover:text-slate-300 active:cursor-grabbing"
          aria-label={`Priority ${index + 1}. Drag, or use arrow keys, to reorder`}
          title="Drag to change priority — rules lower in the list win conflicts"
        >
          <GripVertical size={15} />
          <span className="text-[10px] font-semibold tabular-nums">{index + 1}</span>
        </button>

        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h4 className="truncate text-sm font-semibold text-white">{rule.name}</h4>
            {rule.active ? (
              <span className="net-chip border-accent/35 bg-accent/10 text-accent">
                <span className="net-pulse !h-1.5 !w-1.5" /> Active
                {affected.length > 0 && <span className="font-normal opacity-80">· {affected.map((a) => a!.name).slice(0, 2).join(', ')}{affected.length > 2 ? ` +${affected.length - 2}` : ''}</span>}
              </span>
            ) : rule.enabled ? (
              <span className="net-chip border-edge bg-panel2 text-slate-500">{caps.running ? 'Waiting' : 'Paused — engine off'}</span>
            ) : (
              <span className="net-chip border-edge bg-panel2 text-slate-500">Off</span>
            )}
          </div>
          <p className="mt-1 text-sm leading-relaxed text-slate-400">
            <span className="text-slate-300">{d.when}</span>
            <span className="text-slate-500"> → </span>
            <span className="font-medium text-accent">{d.then}</span>
          </p>
          <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-slate-500">
            <span className="flex items-center gap-1">
              {scopeApps.length > 0 ? (
                <span className="flex -space-x-1.5">
                  {scopeApps.slice(0, 4).map((a) => (
                    <span key={a!.id} className="rounded-[10px] ring-2 ring-[var(--color-panel)]">
                      <AppIcon name={a!.name} path={a!.path} size={18} />
                    </span>
                  ))}
                </span>
              ) : null}
              {d.scope}
            </span>
            <span>· {d.release}</span>
            {rule.lastTriggeredAt ? <span>· Last triggered {timeAgo(rule.lastTriggeredAt)}</span> : <span>· Never triggered</span>}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button type="button" onClick={onEdit} className="rounded-md p-1.5 text-slate-500 hover:bg-panel2 hover:text-slate-200" title="Edit" aria-label={`Edit ${rule.name}`}>
            <Pencil size={14} />
          </button>
          <button type="button" onClick={onDuplicate} className="rounded-md p-1.5 text-slate-500 hover:bg-panel2 hover:text-slate-200" title="Duplicate" aria-label={`Duplicate ${rule.name}`}>
            <Copy size={14} />
          </button>
          <button type="button" onClick={remove} className="rounded-md p-1.5 text-slate-500 hover:bg-rose-500/10 hover:text-rose-400" title="Delete" aria-label={`Delete ${rule.name}`}>
            <Trash2 size={14} />
          </button>
          <span className="ml-1.5">
            <Switch checked={rule.enabled} onChange={toggle} ariaLabel={`Enable ${rule.name}`} />
          </span>
        </div>
      </div>
    </div>
  )
}

export function RulesTab({ onEdit }: { onEdit: (rule: NetRule) => void }) {
  const rules = useNet((s) => s.rules)
  const adapters = useNet((s) => s.adapters)
  const loaded = useNet((s) => s.loaded)
  const refreshRules = useNet((s) => s.refreshRules)
  const apps = useAppRows()
  const [dragId, setDragId] = useState<string | null>(null)
  const [dragOffset, setDragOffset] = useState(0)
  const [shifts, setShifts] = useState<Record<string, number>>({})
  const cardEls = useRef(new Map<string, HTMLDivElement>())
  const session = useRef<{ id: string; from: number; startY: number; pointerId: number; layout: SectionLayout | null; height: number; drop: number } | null>(null)

  async function commitOrder(next: NetRule[]) {
    useNet.setState({ rules: next.map((r, i) => ({ ...r, priority: i })) })
    const res = await api.netReorderRules(next.map((r) => r.id))
    if (!res.ok && !res.needsService) {
      notify('error', 'Couldn’t reorder rules', res.error)
      await refreshRules()
    }
  }

  function move(id: string, delta: -1 | 1) {
    const i = rules.findIndex((r) => r.id === id)
    const j = i + delta
    if (i < 0 || j < 0 || j >= rules.length) return
    const next = [...rules]
    ;[next[i], next[j]] = [next[j], next[i]]
    void commitOrder(next)
  }

  // pointer-driven reorder (same feel as the sidebar groups): siblings slide out of the way live
  function gripFor(id: string): GripHandlers {
    return {
      onPointerDown: (e) => {
        if (e.button !== 0) return
        session.current = { id, from: rules.findIndex((r) => r.id === id), startY: e.clientY, pointerId: e.pointerId, layout: null, height: 0, drop: -1 }
        e.currentTarget.setPointerCapture(e.pointerId)
      },
      onPointerMove: (e) => {
        const s = session.current
        if (!s || s.pointerId !== e.pointerId) return
        if (!s.layout) {
          if (Math.abs(e.clientY - s.startY) < 5) return
          const els = rules.map((r) => cardEls.current.get(r.id)).filter((el): el is HTMLDivElement => !!el)
          s.layout = measureSectionLayout(els)
          // card height + the 10px list gap so neighbours slide a full slot
          s.height = (s.layout.heights[s.from] ?? 0) + 10
          setDragId(id)
        }
        const drop = computeDropIndexFromLayout(e.clientY, s.layout, s.from)
        s.drop = drop
        setDragOffset(e.clientY - s.startY)
        setShifts(computeSectionShifts(rules.map((r) => r.id), s.from, drop, s.height))
      },
      onPointerUp: (e) => {
        const s = session.current
        if (!s || s.pointerId !== e.pointerId) return
        if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId)
        session.current = null
        if (s.layout && s.drop >= 0) {
          const next = reorderByDropIndex(rules, s.from, s.drop)
          if (next !== rules) void commitOrder(next)
        }
        reset()
      },
      onPointerCancel: (e) => {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId)
        session.current = null
        reset()
      },
    }
  }

  function reset() {
    setDragId(null)
    setDragOffset(0)
    setShifts({})
  }

  function applyTemplate(t: RuleTemplate) {
    onEdit(t.build(adapters, apps))
  }

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <p className="flex-1 text-sm text-slate-400">
          Rules change connections, speed limits and blocking automatically when something happens — like Steam starting a
          big download or your main connection dropping.
        </p>
        <button
          type="button"
          onClick={() => onEdit(blankRule(adapters))}
          className="press flex shrink-0 items-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300"
        >
          <Plus size={15} /> New rule
        </button>
      </div>

      <section>
        <h3 className="mb-3 text-xs font-semibold tracking-wider text-slate-500 uppercase">Start from a template</h3>
        <div className="stagger grid gap-3 sm:grid-cols-2 xl:grid-cols-5">
          {RULE_TEMPLATES.map((t) => {
            const Icon = TEMPLATE_ICON[t.icon]
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => applyTemplate(t)}
                className="lift group flex flex-col gap-2.5 rounded-xl border border-edge bg-panel p-4 text-left hover:border-accent/40"
              >
                <span className="flex h-9 w-9 items-center justify-center rounded-xl bg-accent/10 text-accent transition-colors group-hover:bg-accent/15">
                  <Icon size={17} />
                </span>
                <span className="text-sm font-semibold text-slate-200">{t.title}</span>
                <span className="text-xs leading-relaxed text-slate-500">{t.description}</span>
                <span className="mt-auto pt-1 text-xs font-medium text-accent opacity-0 transition-opacity group-hover:opacity-100">Use template →</span>
              </button>
            )
          })}
        </div>
      </section>

      <section>
        <div className="mb-3 flex items-baseline justify-between gap-2">
          <h3 className="text-xs font-semibold tracking-wider text-slate-500 uppercase">Your rules</h3>
          {rules.length > 1 && <span className="text-[11px] text-slate-500">Top runs first · lower rules win when two rules conflict</span>}
        </div>
        {!loaded ? (
          <div className="flex flex-col gap-2.5">
            {[0, 1, 2].map((i) => (
              <div key={i} className="skeleton h-24 rounded-xl" />
            ))}
          </div>
        ) : rules.length === 0 ? (
          <EmptyState icon={<Zap size={18} />} title="No rules yet">
            Pick a template above or create your own — for example, move Steam to Ethernet whenever it downloads faster than 2 MB/s.
          </EmptyState>
        ) : (
          <div className={`flex flex-col gap-2.5 ${dragId ? 'cursor-grabbing select-none' : ''}`}>
            {rules.map((r, i) => {
              const shift = dragId === r.id ? dragOffset : (shifts[r.id] ?? 0)
              return (
                <RuleCard
                  key={r.id}
                  rule={r}
                  index={i}
                  onEdit={() => onEdit(r)}
                  onDuplicate={() => {
                    const { active: _a, activeApps: _b, lastTriggeredAt: _c, ...rest } = r
                    onEdit({ ...rest, id: '', name: `${r.name} (copy)`, createdAt: Date.now() })
                  }}
                  dragging={dragId === r.id}
                  style={shift ? { transform: `translateY(${shift}px)` } : undefined}
                  cardRef={(el) => {
                    if (el) cardEls.current.set(r.id, el)
                    else cardEls.current.delete(r.id)
                  }}
                  grip={gripFor(r.id)}
                  onMove={(delta) => move(r.id, delta)}
                />
              )
            })}
          </div>
        )}
      </section>
    </div>
  )
}
