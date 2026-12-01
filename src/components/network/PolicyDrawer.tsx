import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { Ban, Check, Globe, Loader2, Lock, RotateCcw, Sparkles, Trash2, Wand2, X, Zap } from 'lucide-react'
import { api } from '../../lib/ipc'
import { formatLatency, formatLinkSpeed } from '../../lib/net-format'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { useNet, useNetCaps } from '../../state/network'
import { Switch } from '../Switch'
import { LimitControl } from './LimitControl'
import { AdapterTile, AppIcon, Rate, Segmented, Sparkline } from './NetUi'
import { DRIVER_HINT, adapterColor, appControl, resultMessage, useAppRows } from './net-logic'
import { describeAction } from './rule-utils'
import type { AppPolicy, NetActionResult, Priority } from '../../shared/network'

function normalize(p: AppPolicy) {
  return JSON.stringify({
    blocked: !!p.blocked,
    limitDown: p.limitDown ?? null,
    limitUp: p.limitUp ?? null,
    adapterId: p.adapterId ?? null,
    fallback: p.fallback !== false,
    priority: p.priority ?? 'normal',
  })
}

const DEFAULTS = normalize({ appId: '', path: '', blocked: false, fallback: true })

function Section({ title, hint, children, tone }: { title: string; hint?: ReactNode; children: ReactNode; tone?: 'rose' }) {
  return (
    <section
      className={`rounded-xl border p-4 transition-colors ${tone === 'rose' ? 'border-rose-500/30 bg-rose-500/5' : 'border-edge bg-panel2/40'}`}
    >
      <h4 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">{title}</h4>
      {hint && <p className="mt-1 text-xs leading-relaxed text-slate-500">{hint}</p>}
      <div className="mt-3 flex flex-col gap-4">{children}</div>
    </section>
  )
}

/** Side drawer: per-app internet access, speed caps and connection choice. */
export function PolicyDrawer({ onCreateRule }: { onCreateRule: (appId: string) => void }) {
  const editingAppId = useNet((s) => s.editingAppId)
  const setEditingApp = useNet((s) => s.setEditingApp)
  const rows = useAppRows()
  const app = rows.find((a) => a.id === editingAppId)
  if (!editingAppId || !app) return null
  // portal: the routed page sits in a transformed wrapper, which would trap position:fixed
  return createPortal(
    <DrawerBody key={app.id} appId={app.id} onClose={() => setEditingApp(null)} onCreateRule={onCreateRule} />,
    document.body,
  )
}

function DrawerBody({ appId, onClose, onCreateRule }: { appId: string; onClose: () => void; onCreateRule: (appId: string) => void }) {
  const rows = useAppRows()
  const app = rows.find((a) => a.id === appId)!
  const policies = useNet((s) => s.policies)
  const adapters = useNet((s) => s.adapters)
  const rules = useNet((s) => s.rules)
  const unit = useNet((s) => s.unit)
  const spark = useNet((s) => s.sparks[appId])
  const refreshPolicies = useNet((s) => s.refreshPolicies)
  const caps = useNetCaps()
  const existing = policies[appId]

  const initial: AppPolicy = useMemo(
    () =>
      existing
        ? { ...existing, fallback: existing.fallback !== false, priority: existing.priority ?? 'normal' }
        : { appId, name: app.name, path: app.path, blocked: false, limitDown: null, limitUp: null, adapterId: null, fallback: true, priority: 'normal' },
    // only on open — live policy refreshes must not clobber edits
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  )
  const [draft, setDraft] = useState<AppPolicy>(initial)
  const [saving, setSaving] = useState(false)
  const [resetting, setResetting] = useState(false)
  const panelRef = useRef<HTMLDivElement>(null)

  const dirty = normalize(draft) !== normalize(initial)
  const ctl = appControl(app, existing, rules)

  // gating only applies while the engine runs; when it's off everything is "saved for later"
  const downLocked = caps.running && !caps.limitDownload
  const routeLocked = caps.running && !caps.route
  const blockLocked = caps.running && !caps.block
  const upLocked = caps.running && !caps.limit

  function patch(p: Partial<AppPolicy>) {
    setDraft((d) => ({ ...d, ...p }))
  }

  async function requestClose() {
    if (dirty) {
      const ok = await confirmAction({
        title: 'Discard changes?',
        message: `Your changes to ${app.name} haven’t been saved.`,
        confirmLabel: 'Discard',
        variant: 'warning',
      })
      if (!ok) return
    }
    onClose()
  }

  useEffect(() => {
    panelRef.current?.focus()
  }, [])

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

  async function save() {
    setSaving(true)
    try {
      // saving the defaults over an existing policy = remove it
      if (existing && normalize(draft) === DEFAULTS) {
        const res = await api.netClearPolicy(appId)
        if (resultMessage(res, `${app.name} uses default settings again`)) {
          await refreshPolicies()
          onClose()
        }
        return
      }
      const res = await api.netSetPolicy({ ...draft, name: draft.name ?? app.name, path: draft.path || app.path, updatedAt: Date.now() })
      if (resultMessage(res, `Saved ${app.name}`, `Saved ${app.name} — applies when the engine is running`)) {
        await refreshPolicies()
        onClose()
      }
    } catch (err) {
      notify('error', 'Couldn’t save the policy', String(err))
    } finally {
      setSaving(false)
    }
  }

  async function removePolicy() {
    const ok = await confirmAction({
      title: `Reset ${app.name}?`,
      message: 'Removes its block, speed limits and connection choice. Rules that include this app still apply.',
      confirmLabel: 'Reset to defaults',
      variant: 'warning',
    })
    if (!ok) return
    setSaving(true)
    const res = await api.netClearPolicy(appId)
    setSaving(false)
    if (resultMessage(res, `${app.name} uses default settings again`)) {
      await refreshPolicies()
      onClose()
    }
  }

  async function resetConnections() {
    setResetting(true)
    try {
      const res = await api.netResetConnections(appId)
      if (res.ok) notify('success', 'Connections reset', `${app.name} reconnects using its current settings.`)
      else if (res.needsService) notify('info', 'Needs the network engine', 'Resetting connections works once the engine is running.')
      else notify('error', 'Couldn’t reset connections', res.error)
    } finally {
      setResetting(false)
    }
  }

  const usable = adapters.filter((a) => a.kind !== 'loopback')
  const ruleOverrides = ctl.rules
    .map((r) => ({ r, what: r.actions.map((a) => describeAction(a, adapters)).join(', ') }))
    .filter((x) => x.what)

  return (
    <div className="fixed inset-0 z-[80] flex justify-end" role="presentation">
      <div className="app-scrim app-scrim-soft absolute inset-0" onMouseDown={() => void requestClose()} aria-hidden />
      <div
        ref={panelRef}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-label={`Network policy for ${app.name}`}
        className="app-frost-popover app-drawer net-drawer relative flex h-full w-full max-w-[31rem] flex-col border-l border-edge shadow-2xl outline-none"
      >
        {/* header */}
        <div className="border-b border-edge p-5">
          <div className="flex items-start gap-3">
            <AppIcon name={app.name} path={app.path} size={44} />
            <div className="min-w-0 flex-1">
              <h3 className="truncate text-base font-semibold text-white">{app.name}</h3>
              <p className="truncate font-mono text-[11px] text-slate-500 select-text" title={app.path}>
                {app.path || app.exe}
              </p>
              <p className="mt-1 flex items-center gap-1.5 text-xs text-slate-400">
                <span className={`h-1.5 w-1.5 rounded-full ${app.running ? 'bg-emerald-400' : 'bg-slate-500'}`} />
                {app.running
                  ? `Running · ${app.connections} connection${app.connections === 1 ? '' : 's'}${app.pids.length ? ` · PID ${app.pids.slice(0, 2).join(', ')}` : ''}`
                  : 'Not running — settings apply next time it starts'}
              </p>
            </div>
            <button
              type="button"
              onClick={() => void requestClose()}
              className="rounded-lg p-1.5 text-slate-500 hover:bg-panel2 hover:text-slate-200"
              aria-label="Close"
            >
              <X size={18} />
            </button>
          </div>
          {app.running && (
            <div className="mt-4 grid grid-cols-2 gap-3">
              {(['down', 'up'] as const).map((dir) => (
                <div key={dir} className="flex items-center justify-between gap-2 rounded-xl border border-edge bg-panel2/60 px-3 py-2">
                  <div>
                    <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{dir === 'down' ? 'Download' : 'Upload'}</p>
                    <Rate value={dir === 'down' ? app.rateDown : app.rateUp} unit={unit} className="text-sm" />
                  </div>
                  <Sparkline data={(dir === 'down' ? spark?.d : spark?.u) ?? []} color={dir === 'down' ? 'var(--net-down)' : 'var(--net-up)'} width={64} height={26} />
                </div>
              ))}
            </div>
          )}
        </div>

        {/* body */}
        <div className="flex-1 space-y-4 overflow-y-auto p-5">
          {!caps.running && (
            <p className="flex items-start gap-2 rounded-lg border border-edge bg-panel2/60 px-3 py-2 text-xs leading-relaxed text-slate-400">
              <Sparkles size={13} className="mt-0.5 shrink-0 text-accent" />
              You can set everything now — it’s saved and starts working as soon as the network engine is running.
            </p>
          )}
          {ruleOverrides.length > 0 && (
            <div className="rounded-lg border border-accent/30 bg-accent/5 px-3 py-2 text-xs leading-relaxed text-slate-300">
              {ruleOverrides.map(({ r, what }) => (
                <p key={r.id} className="flex items-start gap-2">
                  <Zap size={13} className="mt-0.5 shrink-0 text-accent" />
                  <span>
                    Rule <b className="font-semibold">{r.name}</b> is active right now and overrides this app: {what}.
                  </span>
                </p>
              ))}
            </div>
          )}

          <Section title="Internet access" tone={draft.blocked ? 'rose' : undefined}>
            <div className="flex items-center gap-3">
              <span
                className={`flex h-9 w-9 shrink-0 items-center justify-center rounded-xl ${
                  draft.blocked ? 'bg-rose-500/15 text-rose-400' : 'bg-emerald-500/12 text-emerald-400'
                }`}
              >
                {draft.blocked ? <Ban size={17} /> : <Globe size={17} />}
              </span>
              <div className="min-w-0 flex-1">
                <p className="text-sm font-medium text-slate-200">{draft.blocked ? 'Blocked' : 'Allowed'}</p>
                <p className="text-xs text-slate-500">
                  {draft.blocked ? 'This app can’t send or receive anything over the internet.' : 'This app can use the internet normally.'}
                </p>
              </div>
              <Switch checked={!draft.blocked} onChange={(v) => patch({ blocked: !v })} disabled={blockLocked} ariaLabel="Allow internet access" />
            </div>
          </Section>

          <div className={draft.blocked ? 'pointer-events-none opacity-45 transition-opacity' : 'transition-opacity'} aria-disabled={draft.blocked}>
            <div className="space-y-4">
              <Section title="Speed limits" hint="Caps apply per app across all its connections.">
                <LimitControl
                  dir="down"
                  value={draft.limitDown ?? null}
                  onChange={(v) => patch({ limitDown: v })}
                  live={app.running ? app.rateDown : undefined}
                  disabled={downLocked}
                  disabledReason={DRIVER_HINT}
                />
                <LimitControl
                  dir="up"
                  value={draft.limitUp ?? null}
                  onChange={(v) => patch({ limitUp: v })}
                  live={app.running ? app.rateUp : undefined}
                  disabled={upLocked}
                  disabledReason="Speed limits need the network engine."
                />
                <div className="flex items-center justify-between gap-3">
                  <span className="text-sm text-slate-300">
                    Bandwidth priority
                    <span className="block text-xs text-slate-500">Who gets served first when the line is busy.</span>
                  </span>
                  <Segmented<Priority>
                    size="sm"
                    ariaLabel="Bandwidth priority"
                    value={draft.priority ?? 'normal'}
                    onChange={(v) => patch({ priority: v })}
                    options={[
                      { id: 'low', label: 'Low' },
                      { id: 'normal', label: 'Normal' },
                      { id: 'high', label: 'High' },
                    ]}
                  />
                </div>
              </Section>

              <Section
                title="Use connection"
                hint="New connections from this app go out through the one you pick."
              >
                {routeLocked && (
                  <p className="flex items-start gap-1.5 text-xs leading-relaxed text-amber-400">
                    <Lock size={12} className="mt-0.5 shrink-0" />
                    {DRIVER_HINT}
                  </p>
                )}
                <div className="flex flex-col gap-2" role="radiogroup" aria-label="Connection">
                  <button
                    type="button"
                    role="radio"
                    aria-checked={!draft.adapterId}
                    aria-label="Automatic — Windows decides"
                    disabled={routeLocked}
                    onClick={() => patch({ adapterId: null })}
                    className={`net-choice ${!draft.adapterId ? 'net-choice-active' : ''}`}
                  >
                    <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-accent/10 text-accent">
                      <Wand2 size={17} />
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block text-sm font-medium text-slate-200">Automatic</span>
                      <span className="block text-xs text-slate-500">Windows decides — usually the primary connection</span>
                    </span>
                    {!draft.adapterId && <Check size={16} className="text-accent" />}
                  </button>
                  {usable.map((a) => {
                    const active = draft.adapterId === a.id
                    const up = a.status === 'up'
                    const meta = up
                      ? [formatLinkSpeed(a.linkSpeedBps), formatLatency(a.latencyMs), a.internet === 'none' ? 'No internet' : null]
                          .filter(Boolean)
                          .join(' · ')
                      : a.status === 'disabled'
                        ? 'Disabled'
                        : 'Disconnected'
                    return (
                      <button
                        key={a.id}
                        type="button"
                        role="radio"
                        aria-checked={active}
                        aria-label={`${a.alias}${up ? '' : ' (offline)'}`}
                        disabled={routeLocked || (!up && !active)}
                        onClick={() => patch({ adapterId: a.id })}
                        className={`net-choice ${active ? 'net-choice-active' : ''}`}
                      >
                        <AdapterTile adapter={a} color={adapterColor(a, adapters)} />
                        <span className="min-w-0 flex-1">
                          <span className="flex items-center gap-1.5 text-sm font-medium text-slate-200">
                            {a.alias}
                            {a.isDefaultRoute && up && <span className="text-[10px] font-semibold text-accent uppercase">Primary</span>}
                          </span>
                          <span className={`block truncate text-xs ${a.internet === 'none' && up ? 'text-amber-400' : 'text-slate-500'}`}>{meta}</span>
                        </span>
                        {active && <Check size={16} className="text-accent" />}
                      </button>
                    )
                  })}
                </div>
                <label className={`flex items-start gap-3 text-sm text-slate-300 ${!draft.adapterId || routeLocked ? 'opacity-50' : ''}`}>
                  <Switch size="sm" checked={draft.fallback} onChange={(v) => patch({ fallback: v })} disabled={!draft.adapterId || routeLocked} />
                  <span>
                    Fall back to automatic if it goes down
                    <span className="block text-xs text-slate-500">Otherwise the app stays offline until that connection is back.</span>
                  </span>
                </label>
              </Section>
            </div>
          </div>

          <Section title="Apply & automate">
            <div className="grid grid-cols-1 gap-2">
              <button
                type="button"
                onClick={resetConnections}
                disabled={resetting || !app.running}
                title={!app.running ? 'The app isn’t running' : 'Drop open connections so changes apply immediately'}
                className="flex flex-1 items-center justify-center gap-2 rounded-lg border border-edge px-3 py-2 text-sm text-slate-300 hover:border-accent/50 hover:text-white disabled:opacity-45"
              >
                {resetting ? <Loader2 size={14} className="animate-spin" /> : <RotateCcw size={14} />} Reset connections
              </button>
              <button
                type="button"
                onClick={() => onCreateRule(appId)}
                className="flex flex-1 items-center justify-center gap-2 rounded-lg border border-edge px-3 py-2 text-sm text-slate-300 hover:border-accent/50 hover:text-white"
              >
                <Zap size={14} /> Create rule for this app…
              </button>
            </div>
            <p className="-mt-1 text-xs leading-relaxed text-slate-500">
              Connections that are already open keep their old route and speed until they reconnect — reset them to apply
              changes right away.
            </p>
          </Section>
        </div>

        {/* footer */}
        <div className="flex items-center gap-2 border-t border-edge bg-panel2/50 px-5 py-3">
          {existing && (
            <button
              type="button"
              onClick={removePolicy}
              disabled={saving}
              className="flex items-center gap-1.5 rounded-lg px-2.5 py-2 text-xs font-medium text-slate-500 hover:bg-rose-500/10 hover:text-rose-400 disabled:opacity-50"
            >
              <Trash2 size={13} /> Reset to defaults
            </button>
          )}
          <span className="ml-auto text-xs text-slate-500">{dirty ? 'Unsaved changes' : ''}</span>
          <button
            type="button"
            onClick={() => void requestClose()}
            className="rounded-lg border border-edge px-4 py-2 text-sm font-medium text-slate-300 hover:bg-panel2"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={save}
            disabled={!dirty || saving}
            className="press flex items-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-45 disabled:hover:bg-accent"
          >
            {saving && <Loader2 size={14} className="animate-spin" />} Save
          </button>
        </div>
      </div>
    </div>
  )
}
