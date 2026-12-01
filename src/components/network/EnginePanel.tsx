import { useEffect, useRef, useState } from 'react'
import { AlertTriangle, Check, ChevronDown, Loader2, Play, ShieldCheck, Sparkles, Trash2, Wrench, X } from 'lucide-react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { useNet } from '../../state/network'
import { Switch } from '../Switch'
import { FloatingPortal, useAnchoredStyle } from '../Floating'
import { DRIVER_HINT, engineView, useEngineAction, type EngineAction, type Tone } from './net-logic'
import type { NetEngineStatus, NetSettings } from '../../shared/network'

const TONE_PILL: Record<Tone, string> = {
  emerald: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-400',
  amber: 'border-amber-500/35 bg-amber-500/10 text-amber-400',
  slate: 'border-edge bg-panel2 text-slate-400',
  accent: 'border-accent/35 bg-accent/10 text-accent',
  rose: 'border-rose-500/35 bg-rose-500/10 text-rose-400',
}

const ACTION_LABEL: Record<EngineAction, string> = {
  install: 'Install engine',
  start: 'Start engine',
  update: 'Update engine',
  repair: 'Repair engine',
}

function Capabilities({ status }: { status: NetEngineStatus }) {
  const c = status.capabilities
  const running = status.service === 'running'
  const items: [string, boolean, string?][] = [
    ['Connection counts', true],
    ['Live per-app speeds', running],
    ['Block apps', c.block],
    ['Upload limits', c.limit],
    ['Download limits', c.limitDownload, running && !c.limitDownload ? DRIVER_HINT : undefined],
    ['Connection per app', c.route, running && !c.route ? DRIVER_HINT : undefined],
    ['Turn adapters on/off', c.adapters],
    ['Automatic rules', running],
  ]
  return (
    <ul className="flex flex-wrap gap-1.5">
      {items.map(([label, ok, why]) => (
        <li
          key={label}
          title={why}
          className={`net-chip ${ok ? 'border-emerald-500/25 bg-emerald-500/5 text-emerald-400' : 'border-edge bg-panel2 text-slate-500'}`}
        >
          {ok ? <Check size={11} strokeWidth={3} /> : <X size={11} strokeWidth={2.5} />}
          {label}
        </li>
      ))}
    </ul>
  )
}

/** Banner shown above the tabs whenever the engine isn't in full-control mode. */
export function EngineBanner() {
  const status = useNet((s) => s.status)
  const dismissed = useNet((s) => s.bannerDismissed)
  const dismiss = useNet((s) => s.dismissBanner)
  const { busy, run } = useEngineAction()
  const view = engineView(status)
  if (!status || !view || view.key === 'full' || dismissed === view.key) return null

  const Icon = view.key.startsWith('basic') ? AlertTriangle : view.tone === 'accent' ? Sparkles : ShieldCheck
  const ring = view.tone === 'accent' ? 'border-accent/30' : 'border-amber-500/30'
  const glow =
    view.tone === 'accent'
      ? 'linear-gradient(120deg, color-mix(in srgb, var(--color-accent) 12%, transparent), transparent 60%)'
      : 'linear-gradient(120deg, color-mix(in srgb, var(--color-amber-400) 12%, transparent), transparent 60%)'

  return (
    <div className={`animate-fade-in relative overflow-hidden rounded-xl border bg-panel p-4 sm:p-5 ${ring}`} role="status">
      <div className="pointer-events-none absolute inset-0" style={{ background: glow }} aria-hidden />
      {/* pr-8 keeps the corner dismiss button clear of the action button */}
      <div className="relative flex flex-col gap-4 pr-8 lg:flex-row lg:items-start">
        <span
          className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl ${
            view.tone === 'accent' ? 'bg-accent/12 text-accent' : 'bg-amber-500/12 text-amber-400'
          }`}
        >
          {view.busy || busy ? <Loader2 size={20} className="animate-spin" /> : <Icon size={20} />}
        </span>
        <div className="min-w-0 flex-1 space-y-3">
          <div>
            <h3 className="text-sm font-semibold text-white">{view.title}</h3>
            <p className="mt-1 max-w-3xl text-sm leading-relaxed text-slate-400">{view.body}</p>
            {status.driverError && status.service === 'running' && (
              <p className="mt-2 font-mono text-[11px] text-slate-500 select-text">{status.driverError}</p>
            )}
          </div>
          <Capabilities status={status} />
        </div>
        <div className="flex shrink-0 items-center gap-2 lg:flex-col lg:items-end">
          {view.action && (
            <button
              type="button"
              onClick={() => run(view.action!)}
              disabled={busy || view.busy}
              title={view.action !== 'start' ? 'Windows will ask for administrator permission' : undefined}
              aria-label={ACTION_LABEL[view.action]}
              className="press flex items-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-60"
            >
              {busy ? (
                <Loader2 size={15} className="animate-spin" />
              ) : view.action === 'start' ? (
                <Play size={15} />
              ) : view.action === 'repair' ? (
                <Wrench size={15} />
              ) : (
                <ShieldCheck size={15} />
              )}
              {busy ? 'Waiting for Windows…' : ACTION_LABEL[view.action]}
            </button>
          )}
          {view.action && view.action !== 'start' && (
            <span className="hidden text-[11px] text-slate-500 lg:block">Requires administrator approval</span>
          )}
        </div>
        <button
          type="button"
          onClick={() => dismiss(view.key)}
          className="absolute -top-1 -right-1 rounded-md p-1 text-slate-500 hover:bg-panel2 hover:text-slate-300"
          aria-label="Hide this message (find it again in the engine status menu)"
          title="Hide — reopen from the engine status in the header"
        >
          <X size={15} />
        </button>
      </div>
    </div>
  )
}

/** Header pill → popover with engine details, actions and network settings. */
export function EngineStatusPill() {
  const status = useNet((s) => s.status)
  const settings = useNet((s) => s.settings)
  const dismissed = useNet((s) => s.bannerDismissed)
  const dismiss = useNet((s) => s.dismissBanner)
  const refreshStatus = useNet((s) => s.refreshStatus)
  const [open, setOpen] = useState(false)
  const [uninstalling, setUninstalling] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  // portalled so the glass popover blurs the page (it would otherwise sit inside the page header's backdrop root)
  const panelStyle = useAnchoredStyle(ref, open, { placement: 'bottom-end', offset: 8, fit: true })
  const { busy, run } = useEngineAction()
  const view = engineView(status)

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node
      if (ref.current?.contains(t) || panelRef.current?.contains(t)) return
      setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false)
    window.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [open])

  if (!status || !view) return <span className="skeleton h-8 w-32 rounded-full" />

  async function patch(p: Partial<NetSettings>) {
    const prev = useNet.getState().settings
    if (prev) useNet.setState({ settings: { ...prev, ...p } })
    try {
      const next = await api.netUpdateSettings(p)
      useNet.setState({ settings: next })
    } catch (err) {
      if (prev) useNet.setState({ settings: prev })
      notify('error', 'Could not save network setting', String(err))
    }
  }

  async function uninstall() {
    const ok = await confirmAction({
      title: 'Uninstall the network engine?',
      message: 'All limits, blocks, per-app connections and rules stop working until you install it again. Your settings are kept.',
      confirmLabel: 'Uninstall',
      variant: 'danger',
    })
    if (!ok) return
    setUninstalling(true)
    const res = await api.netUninstallService()
    setUninstalling(false)
    if (res.ok) notify('info', 'Network engine uninstalled')
    else notify('error', 'Could not uninstall the network engine', res.error)
    await refreshStatus()
  }

  const hiddenBanner = dismissed === view.key && view.key !== 'full'
  const mode =
    status.service !== 'running'
      ? 'Off'
      : status.capabilities.backend === 'windivert'
        ? 'Full control · WinDivert'
        : status.capabilities.backend === 'native'
          ? 'Basic · Windows native'
          : status.engineMode

  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className={`press flex items-center gap-2 rounded-full border px-3 py-1.5 text-xs font-semibold ${TONE_PILL[view.tone]}`}
      >
        {view.busy || busy ? (
          <Loader2 size={12} className="animate-spin" />
        ) : (
          <span className={view.tone === 'emerald' ? 'net-pulse' : 'inline-block h-2 w-2 rounded-full bg-current'} />
        )}
        {view.pill}
        {hiddenBanner && <span className="h-1.5 w-1.5 rounded-full bg-current opacity-70" title="Has a hidden notice" />}
        <ChevronDown size={13} className={`transition-transform ${open ? 'rotate-180' : ''}`} />
      </button>

      {open && (
        <FloatingPortal>
        <div
          ref={panelRef}
          role="dialog"
          aria-label="Network engine"
          className="app-frost-popover animate-pop-in w-[23rem] overflow-x-hidden overflow-y-auto rounded-2xl border border-edge shadow-2xl"
          style={panelStyle}
        >
          <div className="space-y-3 p-4">
            <div>
              <p className="text-sm font-semibold text-white">{view.title}</p>
              <p className="mt-1 text-xs leading-relaxed text-slate-400">{view.body}</p>
            </div>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 rounded-xl border border-edge bg-panel2 px-3 py-2.5 text-xs">
              <dt className="text-slate-500">Service</dt>
              <dd className="text-slate-200 capitalize">
                {status.service.replace('-', ' ')}
                {status.serviceVersion ? ` · v${status.serviceVersion}` : ''}
              </dd>
              <dt className="text-slate-500">Mode</dt>
              <dd className="text-slate-200">{mode}</dd>
              <dt className="text-slate-500">Driver</dt>
              <dd className={status.driver === 'ok' ? 'text-emerald-400' : status.driver === 'unknown' ? 'text-slate-400' : 'text-amber-400'}>
                {status.driver === 'ok' ? 'Loaded' : status.driver === 'missing' ? 'Missing' : status.driver === 'error' ? 'Blocked / failed' : '—'}
              </dd>
            </dl>
            {status.driverError && <p className="font-mono text-[11px] leading-relaxed text-slate-500 select-text">{status.driverError}</p>}
            <Capabilities status={status} />
            <div className="flex flex-wrap items-center gap-2">
              {view.action && (
                <button
                  type="button"
                  onClick={() => run(view.action!)}
                  disabled={busy || view.busy}
                  className="press flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-60"
                >
                  {busy ? <Loader2 size={13} className="animate-spin" /> : <ShieldCheck size={13} />}
                  {ACTION_LABEL[view.action]}
                </button>
              )}
              {hiddenBanner && (
                <button
                  type="button"
                  onClick={() => {
                    dismiss(null)
                    setOpen(false)
                  }}
                  className="rounded-lg border border-edge px-3 py-1.5 text-xs text-slate-300 hover:border-accent/50"
                >
                  Show notice again
                </button>
              )}
              {status.service !== 'not-installed' && (
                <button
                  type="button"
                  onClick={uninstall}
                  disabled={uninstalling}
                  className="ml-auto flex items-center gap-1.5 rounded-lg px-2 py-1.5 text-xs text-slate-500 hover:bg-rose-500/10 hover:text-rose-400 disabled:opacity-50"
                >
                  {uninstalling ? <Loader2 size={12} className="animate-spin" /> : <Trash2 size={12} />} Uninstall
                </button>
              )}
            </div>
          </div>
          {settings && (
            <div className="space-y-3 border-t border-edge bg-panel2/40 p-4">
              <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Network settings</p>
              <label className="flex items-start gap-3 text-xs text-slate-300">
                <Switch size="sm" checked={settings.monitorAlways} onChange={(v) => patch({ monitorAlways: v })} />
                <span>
                  Keep monitoring in the background
                  <span className="block text-slate-500">Collect usage and run rules even when this page is closed.</span>
                </span>
              </label>
              <label className="flex items-start gap-3 text-xs text-slate-300">
                <Switch size="sm" checked={settings.resetOnSwitch} onChange={(v) => patch({ resetOnSwitch: v })} />
                <span>
                  Reset connections when an app switches
                  <span className="block text-slate-500">Open connections move to the new route right away.</span>
                </span>
              </label>
              <label className="flex items-center justify-between gap-3 text-xs text-slate-300">
                Internet check interval
                <select
                  value={settings.probeIntervalSecs}
                  onChange={(e) => patch({ probeIntervalSecs: Number(e.target.value) })}
                  className="net-select !py-1 !text-xs"
                >
                  {[5, 10, 15, 30, 60].map((s) => (
                    <option key={s} value={s}>
                      every {s} s
                    </option>
                  ))}
                </select>
              </label>
            </div>
          )}
        </div>
        </FloatingPortal>
      )}
    </div>
  )
}
