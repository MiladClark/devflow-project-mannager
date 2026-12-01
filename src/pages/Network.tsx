import { useState } from 'react'
import { useSearchParams } from 'react-router-dom'
import { AlertTriangle, ArrowDown, ArrowUp, Crown, LayoutGrid, Network as NetworkIcon, RefreshCw, Rows3, Unplug, Zap } from 'lucide-react'
import { isElectron } from '../lib/ipc'
import { formatLatency, rateParts } from '../lib/net-format'
import { useNet, useNetworkLive } from '../state/network'
import { EngineBanner, EngineStatusPill } from '../components/network/EnginePanel'
import { OverviewTab, type NetTab } from '../components/network/OverviewTab'
import { AppsTab } from '../components/network/AppsTab'
import { ConnectionsTab } from '../components/network/ConnectionsTab'
import { RulesTab } from '../components/network/RulesTab'
import { PolicyDrawer } from '../components/network/PolicyDrawer'
import { RuleEditor } from '../components/network/RuleEditor'
import { AdapterIcon, UnitToggle } from '../components/network/NetUi'
import { adapterColor, useAppRows } from '../components/network/net-logic'
import { blankRule } from '../components/network/rule-utils'
import type { NetRule } from '../shared/network'

const TABS: { id: NetTab; label: string; icon: typeof Zap }[] = [
  { id: 'overview', label: 'Overview', icon: LayoutGrid },
  { id: 'apps', label: 'Apps', icon: Rows3 },
  { id: 'connections', label: 'Connections', icon: Unplug },
  { id: 'rules', label: 'Rules & automation', icon: Zap },
]

function LiveTotal({ dir }: { dir: 'down' | 'up' }) {
  const value = useNet((s) => (dir === 'down' ? (s.snapshot?.totalDown ?? 0) : (s.snapshot?.totalUp ?? 0)))
  const unit = useNet((s) => s.unit)
  const p = rateParts(value, unit)
  const Arrow = dir === 'down' ? ArrowDown : ArrowUp
  return (
    <div className="flex items-center gap-2.5">
      <span
        className="flex h-8 w-8 items-center justify-center rounded-lg"
        style={{
          color: dir === 'down' ? 'var(--net-down)' : 'var(--net-up)',
          background: `color-mix(in srgb, ${dir === 'down' ? 'var(--net-down)' : 'var(--net-up)'} 13%, transparent)`,
        }}
      >
        <Arrow size={16} strokeWidth={2.5} />
      </span>
      <div className="leading-tight">
        <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{dir === 'down' ? 'Download' : 'Upload'}</p>
        <p className="tabular-nums">
          <span className="text-lg font-semibold text-white">{p.value}</span> <span className="text-xs text-slate-500">{p.unit}</span>
        </p>
      </div>
    </div>
  )
}

function PrimaryIndicator() {
  const adapters = useNet((s) => s.adapters)
  const primary = adapters.find((a) => a.isDefaultRoute && a.status === 'up')
  if (!adapters.length) return null
  if (!primary) {
    return (
      <span className="flex items-center gap-1.5 text-xs text-amber-400">
        <AlertTriangle size={13} /> No connection is online
      </span>
    )
  }
  const latency = formatLatency(primary.latencyMs)
  return (
    <span className="flex items-center gap-1.5 text-xs text-slate-400">
      <Crown size={12} className="text-accent" />
      Primary:
      <span className="flex items-center gap-1 font-medium text-slate-200">
        <span style={{ color: adapterColor(primary, adapters) }}>
          <AdapterIcon kind={primary.kind} size={13} />
        </span>
        {primary.alias}
      </span>
      {primary.internet === 'none' ? <span className="text-amber-400">· no internet</span> : latency ? <span>· {latency}</span> : null}
    </span>
  )
}

export function Network() {
  useNetworkLive()
  const [params, setParams] = useSearchParams()
  const tabParam = params.get('tab') as NetTab | null
  const tab: NetTab = TABS.some((t) => t.id === tabParam) ? (tabParam as NetTab) : 'overview'
  const loaded = useNet((s) => s.loaded)
  const error = useNet((s) => s.error)
  const status = useNet((s) => s.status)
  const load = useNet((s) => s.load)
  const rules = useNet((s) => s.rules)
  const adapters = useNet((s) => s.adapters)
  const setEditingApp = useNet((s) => s.setEditingApp)
  const rows = useAppRows()
  const [editingRule, setEditingRule] = useState<NetRule | null>(null)

  const runningApps = rows.filter((a) => a.running).length
  const online = adapters.filter((a) => a.status === 'up' && a.kind !== 'loopback').length
  const activeRules = rules.filter((r) => r.active).length

  function setTab(t: NetTab) {
    setParams(t === 'overview' ? {} : { tab: t }, { replace: true })
  }

  function createRuleFor(appId: string) {
    const app = rows.find((a) => a.id === appId)
    setEditingApp(null)
    setTab('rules')
    setEditingRule({ ...blankRule(adapters), name: app ? `${app.name} rule` : '', appIds: [appId] })
  }

  const counts: Partial<Record<NetTab, React.ReactNode>> = {
    apps: runningApps || null,
    connections: adapters.length ? `${online}/${adapters.filter((a) => a.kind !== 'loopback').length}` : null,
    rules: activeRules ? (
      <span className="flex items-center gap-1 text-accent">
        <span className="net-pulse !h-1.5 !w-1.5" />
        {activeRules}
      </span>
    ) : rules.length || null,
  }

  return (
    <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-5 p-6 pb-12">
      <header className="flex flex-wrap items-start justify-between gap-x-6 gap-y-4">
        <div className="min-w-0 space-y-1.5">
          <h2 className="flex items-center gap-2.5 text-2xl font-bold text-white">
            <NetworkIcon size={22} className="text-accent" /> Network
            {!isElectron && (
              <span className="net-chip border-amber-500/30 bg-amber-500/10 text-amber-400" title="Browser preview — simulated adapters and apps">
                Preview data
              </span>
            )}
          </h2>
          <p className="max-w-2xl text-sm text-slate-500">
            See what every app is doing online — then block it, cap its speed, or choose which connection it uses.
          </p>
          <PrimaryIndicator />
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <div className="flex items-center gap-5 rounded-xl border border-edge bg-panel px-4 py-2.5">
            <LiveTotal dir="down" />
            <span className="h-8 w-px bg-edge" />
            <LiveTotal dir="up" />
          </div>
          <div className="flex flex-col items-end gap-2">
            <EngineStatusPill />
            <UnitToggle />
          </div>
        </div>
      </header>

      {error && !status ? (
        <div className="flex flex-col items-center gap-3 rounded-xl border border-rose-500/30 bg-rose-500/5 px-6 py-10 text-center">
          <AlertTriangle size={22} className="text-rose-400" />
          <div>
            <p className="text-sm font-semibold text-white">Couldn’t load network information</p>
            <p className="mt-1 max-w-md font-mono text-xs text-slate-500 select-text">{error}</p>
          </div>
          <button onClick={() => void load()} className="flex items-center gap-2 rounded-lg border border-edge px-3 py-1.5 text-sm text-slate-300 hover:border-accent/50">
            <RefreshCw size={14} /> Try again
          </button>
        </div>
      ) : (
        <>
          <EngineBanner />

          <nav className="flex gap-6 overflow-x-auto border-b border-edge" role="tablist" aria-label="Network sections">
            {TABS.map((t) => {
              const Icon = t.icon
              const active = tab === t.id
              return (
                <button
                  key={t.id}
                  role="tab"
                  aria-selected={active}
                  onClick={() => setTab(t.id)}
                  className={`net-tab shrink-0 ${active ? 'net-tab-active' : ''}`}
                >
                  <Icon size={15} className={active ? 'text-accent' : ''} />
                  {t.label}
                  {counts[t.id] != null && (
                    <span className="rounded-full bg-panel2 px-1.5 py-px text-[11px] font-medium text-slate-400 tabular-nums">{counts[t.id]}</span>
                  )}
                </button>
              )
            })}
          </nav>

          <div key={tab} className="animate-fade-in" role="tabpanel">
            {!loaded && tab === 'overview' ? (
              <div className="grid gap-5 xl:grid-cols-[minmax(0,1fr)_22rem]">
                <div className="skeleton h-[22rem] rounded-xl" />
                <div className="skeleton h-[22rem] rounded-xl" />
              </div>
            ) : tab === 'overview' ? (
              <OverviewTab onTab={setTab} />
            ) : tab === 'apps' ? (
              <AppsTab />
            ) : tab === 'connections' ? (
              <ConnectionsTab />
            ) : (
              <RulesTab onEdit={setEditingRule} />
            )}
          </div>
        </>
      )}

      <PolicyDrawer onCreateRule={createRuleFor} />
      {editingRule && <RuleEditor initial={editingRule} onClose={() => setEditingRule(null)} />}
    </div>
  )
}
