import { useMemo, useState } from 'react'
import { ArrowDown, ArrowUp, Ban, ChevronRight, Clock, Loader2, Pin, Plus, Search, SearchX, Wifi, Zap } from 'lucide-react'
import { api } from '../../lib/ipc'
import { formatLimit, formatSize } from '../../lib/net-format'
import { notify } from '../../state/notifications'
import { useNet } from '../../state/network'
import { Skeleton } from '../Skeleton'
import { AdapterChip, AppIcon, EmptyState, Rate, Sparkline } from './NetUi'
import { appControl, synthFromPolicy, useAppRows, type AppControl } from './net-logic'
import type { AppPolicy, NetAdapter, NetAppUsage, NetRule } from '../../shared/network'

type Filter = 'all' | 'active' | 'limited' | 'blocked' | 'pinned'
type SortKey = 'name' | 'down' | 'up' | 'today' | 'conns'

const ACTIVE_RATE = 1024

export function ControlBadges({ ctl, adapters, policy }: { ctl: AppControl; adapters: NetAdapter[]; policy?: AppPolicy }) {
  const pend = ctl.pending ? ' border-dashed' : ''
  const pendTitle = ctl.pending ? ' — saved, applies when the network engine is running' : ''
  const pinned = ctl.adapterId ? adapters.find((a) => a.id === ctl.adapterId) : null
  const pinnedByPolicy = !!policy?.adapterId && policy.adapterId === ctl.adapterId
  return (
    <>
      {ctl.blocked && (
        <span className={`net-chip border-rose-500/30 bg-rose-500/10 text-rose-400${pend}`} title={`Internet access blocked${pendTitle}`}>
          <Ban size={11} /> Blocked
        </span>
      )}
      {!ctl.blocked && ctl.limitDown != null && (
        <span className={`net-chip border-amber-500/30 bg-amber-500/10 text-amber-400${pend}`} title={`Download capped${pendTitle}`}>
          <ArrowDown size={11} /> {formatLimit(ctl.limitDown)} cap
        </span>
      )}
      {!ctl.blocked && ctl.limitUp != null && (
        <span className={`net-chip border-amber-500/30 bg-amber-500/10 text-amber-400${pend}`} title={`Upload capped${pendTitle}`}>
          <ArrowUp size={11} /> {formatLimit(ctl.limitUp)} cap
        </span>
      )}
      {!ctl.blocked && pinned && (
        <span
          className={`net-chip border-sky-500/30 bg-sky-500/10 text-sky-400${pend}`}
          title={`${pinnedByPolicy ? 'Pinned' : 'Routed by a rule'} to ${pinned.alias}${pendTitle}`}
        >
          {pinnedByPolicy ? <Pin size={11} /> : <Wifi size={11} />} {pinned.alias}
        </span>
      )}
      {ctl.rules.map((r) => (
        <span key={r.id} className="net-chip border-accent/30 bg-accent/10 text-accent" title={`Rule active: ${r.name}`}>
          <Zap size={11} /> {r.name.length > 18 ? `${r.name.slice(0, 17)}…` : r.name}
        </span>
      ))}
    </>
  )
}

const FILTERS: { id: Filter; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'active', label: 'Active' },
  { id: 'limited', label: 'Limited' },
  { id: 'blocked', label: 'Blocked' },
  { id: 'pinned', label: 'Pinned' },
]

const COLS =
  'grid items-center gap-x-4 grid-cols-[minmax(0,1.6fr)_10rem_6.5rem_minmax(0,1.3fr)_1rem] xl:grid-cols-[minmax(0,1.6fr)_10.5rem_6.5rem_5.5rem_4rem_minmax(0,1.4fr)_1rem]'

export function AppsTab() {
  const rows = useAppRows()
  const loaded = useNet((s) => s.loaded)
  const snapshot = useNet((s) => s.snapshot)
  const adapters = useNet((s) => s.adapters)
  const policies = useNet((s) => s.policies)
  const rules = useNet((s) => s.rules)
  const sparks = useNet((s) => s.sparks)
  const unit = useNet((s) => s.unit)
  const setEditingApp = useNet((s) => s.setEditingApp)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<Filter>('all')
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 }>({ key: 'down', dir: -1 })
  const [picking, setPicking] = useState(false)
  const local = snapshot?.source === 'local'

  const enriched = useMemo(
    () =>
      rows.map((app) => {
        const policy = policies[app.id]
        const ctl = appControl(app, policy, rules)
        const sp = sparks[app.id]
        // smoothed rate for sorting, so rows don't shuffle every second
        const avg = (arr?: number[]) => (arr?.length ? arr.slice(-5).reduce((n, v) => n + v, 0) / Math.min(5, arr.length) : 0)
        return { app, policy, ctl, smoothDown: avg(sp?.d), smoothUp: avg(sp?.u) }
      }),
    [rows, policies, rules, sparks],
  )

  const counts = useMemo(() => {
    const c: Record<Filter, number> = { all: enriched.length, active: 0, limited: 0, blocked: 0, pinned: 0 }
    for (const r of enriched) {
      if (isActive(r.app)) c.active++
      if (r.ctl.limitDown != null || r.ctl.limitUp != null) c.limited++
      if (r.ctl.blocked) c.blocked++
      if (r.policy?.adapterId) c.pinned++
    }
    return c
  }, [enriched])

  function isActive(app: NetAppUsage) {
    return local ? app.running && app.connections > 0 : app.rateDown + app.rateUp >= ACTIVE_RATE
  }

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase()
    const list = enriched.filter(({ app, policy, ctl }) => {
      if (q && !app.name.toLowerCase().includes(q) && !app.exe.toLowerCase().includes(q) && !app.path.toLowerCase().includes(q)) return false
      switch (filter) {
        case 'active':
          return isActive(app)
        case 'limited':
          return ctl.limitDown != null || ctl.limitUp != null
        case 'blocked':
          return ctl.blocked
        case 'pinned':
          return !!policy?.adapterId
        default:
          return true
      }
    })
    const val = (r: (typeof enriched)[number]): number | string => {
      switch (sort.key) {
        case 'name':
          return r.app.name.toLowerCase()
        case 'down':
          return local ? r.app.connections : r.smoothDown
        case 'up':
          return r.smoothUp
        case 'today':
          return r.app.todayDown + r.app.todayUp
        case 'conns':
          return r.app.connections
      }
    }
    return [...list].sort((a, b) => {
      // running apps first, then by the chosen column
      if (a.app.running !== b.app.running && sort.key !== 'name') return a.app.running ? -1 : 1
      const va = val(a)
      const vb = val(b)
      const cmp = typeof va === 'string' ? va.localeCompare(vb as string) : (va as number) - (vb as number)
      return cmp * sort.dir || a.app.name.localeCompare(b.app.name)
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enriched, query, filter, sort, local])

  function toggleSort(key: SortKey) {
    setSort((s) => (s.key === key ? { key, dir: s.dir === 1 ? -1 : 1 } : { key, dir: key === 'name' ? 1 : -1 }))
  }

  async function addApp() {
    setPicking(true)
    try {
      const picked = await api.netPickApp()
      if (!picked) return
      const existing = rows.find((r) => r.id === picked.appId)
      if (!existing) {
        const synth = synthFromPolicy({ appId: picked.appId, name: picked.name, path: picked.path, blocked: false, fallback: true })
        useNet.setState((s) => ({ apps: [...s.apps, synth] }))
      }
      setEditingApp(picked.appId)
    } catch (err) {
      notify('error', 'Could not add app', String(err))
    } finally {
      setPicking(false)
    }
  }

  const SortHead = ({ k, label, className = '' }: { k: SortKey; label: string; className?: string }) => (
    <button
      type="button"
      onClick={() => toggleSort(k)}
      className={`flex items-center gap-1 text-left hover:text-slate-300 ${sort.key === k ? 'text-slate-300' : ''} ${className}`}
      aria-sort={sort.key === k ? (sort.dir === 1 ? 'ascending' : 'descending') : 'none'}
    >
      {label}
      {sort.key === k && (sort.dir === 1 ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
    </button>
  )


  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-3 lg:flex-row lg:items-center">
        <div className="relative min-w-[14rem] flex-1 lg:max-w-sm">
          <Search size={14} className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-slate-500" />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search apps, .exe or path…"
            className="net-input w-full !pl-9"
            aria-label="Search apps"
          />
        </div>
        <div className="flex flex-wrap gap-1.5" role="tablist" aria-label="Filter apps">
          {FILTERS.map((f) => (
            <button
              key={f.id}
              role="tab"
              aria-selected={filter === f.id}
              onClick={() => setFilter(f.id)}
              className={`flex items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                filter === f.id ? 'border-accent bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:text-slate-200'
              }`}
            >
              {f.label}
              <span className={`tabular-nums ${filter === f.id ? 'text-accent' : 'text-slate-500'}`}>{counts[f.id]}</span>
            </button>
          ))}
        </div>
        <button
          type="button"
          onClick={addApp}
          disabled={picking}
          className="press flex items-center gap-1.5 rounded-lg border border-edge px-3 py-2 text-sm font-medium text-slate-300 hover:border-accent/50 hover:text-white disabled:opacity-60 lg:ml-auto"
          title="Set a policy for an app that isn't running yet"
        >
          {picking ? <Loader2 size={14} className="animate-spin" /> : <Plus size={14} />} Add app
        </button>
      </div>

      <div className="overflow-hidden rounded-xl border border-edge bg-panel">
        <div className={`${COLS} border-b border-edge bg-panel2 px-4 py-2.5 text-[11px] font-semibold tracking-wider text-slate-500 uppercase`}>
          <SortHead k="name" label="App" />
          <SortHead k="down" label={local ? 'Connections' : 'Download'} />
          <SortHead k="up" label="Upload" />
          <SortHead k="today" label="Today" className="hidden xl:flex" />
          <SortHead k="conns" label="Conn." className="hidden xl:flex" />
          <span>Route & control</span>
          <span />
        </div>

        {!loaded ? (
          <div className="flex flex-col">
            {Array.from({ length: 7 }).map((_, i) => (
              <div key={i} className={`${COLS} border-b border-edge/60 px-4 py-3 last:border-0`}>
                <div className="flex items-center gap-3">
                  <Skeleton className="h-8 w-8 rounded-lg" />
                  <div className="flex-1 space-y-1.5">
                    <Skeleton className="h-3 w-32" />
                    <Skeleton className="h-2.5 w-20" />
                  </div>
                </div>
                <Skeleton className="h-3 w-24" />
                <Skeleton className="h-3 w-14" />
                <Skeleton className="hidden h-3 w-12 xl:block" />
                <Skeleton className="hidden h-3 w-8 xl:block" />
                <Skeleton className="h-4 w-28 rounded-full" />
                <span />
              </div>
            ))}
          </div>
        ) : visible.length === 0 ? (
          <div className="p-6">
            {rows.length === 0 ? (
              <EmptyState icon={<Wifi size={18} />} title="No network activity yet">
                Apps show up here the moment they connect to the internet. You can also add an app by its .exe to set rules
                before it runs.
              </EmptyState>
            ) : (
              <EmptyState
                icon={<SearchX size={18} />}
                title="No apps match"
                action={
                  <button
                    onClick={() => {
                      setQuery('')
                      setFilter('all')
                    }}
                    className="rounded-lg border border-edge px-3 py-1.5 text-xs text-slate-300 hover:border-accent/50"
                  >
                    Clear search & filters
                  </button>
                }
              >
                Try a different name or filter.
              </EmptyState>
            )}
          </div>
        ) : (
          <div className="flex flex-col">
            {visible.map(({ app, policy, ctl }) => {
              const carriers = app.adapters.map((id) => adapters.find((a) => a.id === id)).filter((a): a is NetAdapter => !!a)
              const sp = sparks[app.id]
              return (
                <button
                  key={app.id}
                  type="button"
                  onClick={() => setEditingApp(app.id)}
                  className={`${COLS} net-row group border-b border-edge/60 px-4 py-2.5 text-left last:border-0 ${app.running ? '' : 'opacity-70'}`}
                  aria-label={`${app.name} — open network policy`}
                >
                  <div className="flex min-w-0 items-center gap-3">
                    <AppIcon name={app.name} path={app.path} size={32} />
                    <div className="min-w-0">
                      <p className="truncate text-sm font-medium text-slate-200">{app.name}</p>
                      <p className="truncate text-[11px] text-slate-500" title={app.path || app.exe}>
                        {app.running ? app.exe : (
                          <span className="inline-flex items-center gap-1">
                            <Clock size={10} /> Not running · {app.exe}
                          </span>
                        )}
                      </p>
                    </div>
                  </div>

                  {local ? (
                    <span className="text-sm text-slate-300 tabular-nums">
                      {app.connections} <span className="text-[11px] text-slate-500">open</span>
                    </span>
                  ) : (
                    <div className="flex items-center gap-2">
                      <Sparkline data={sp?.d ?? []} width={52} height={20} />
                      <Rate value={app.rateDown} unit={unit} className="text-xs" />
                    </div>
                  )}
                  <Rate value={app.rateUp} unit={unit} className="text-xs" muted={local} />
                  <span className="hidden text-xs text-slate-400 tabular-nums xl:block" title={`↓ ${formatSize(app.todayDown)} · ↑ ${formatSize(app.todayUp)}`}>
                    {formatSize(app.todayDown + app.todayUp)}
                  </span>
                  <span className="hidden text-xs text-slate-400 tabular-nums xl:block">{app.running ? app.connections : '—'}</span>
                  <div className="flex min-w-0 flex-wrap items-center gap-1">
                    {!ctl.blocked && !ctl.adapterId && carriers.slice(0, 2).map((a) => <AdapterChip key={a.id} adapter={a} all={adapters} />)}
                    <ControlBadges ctl={ctl} adapters={adapters} policy={policy} />
                    {!app.running && !policy && <span className="text-[11px] text-slate-500">—</span>}
                  </div>
                  <ChevronRight size={15} className="text-slate-600 transition-transform group-hover:translate-x-0.5 group-hover:text-slate-400" />
                </button>
              )
            })}
          </div>
        )}
      </div>
      {loaded && visible.length > 0 && (
        <p className="text-xs text-slate-500">
          Click an app to block it, cap its speed or choose which connection it uses.
          {local && ' Live speeds appear once the network engine is running.'}
        </p>
      )}
    </div>
  )
}
