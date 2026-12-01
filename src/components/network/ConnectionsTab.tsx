import { useState } from 'react'
import { Area, AreaChart, ResponsiveContainer, YAxis } from 'recharts'
import { Crown, Gauge, Globe, GlobeLock, Loader2, Lock, Network, PlugZap, Wand2 } from 'lucide-react'
import { api } from '../../lib/ipc'
import { formatLatency, formatLinkSpeed, formatMbps, formatSize } from '../../lib/net-format'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { useNet, useNetCaps, type HistoryPoint } from '../../state/network'
import { Switch } from '../Switch'
import { AdapterTile, EmptyState, Rate, Segmented, SignalBars } from './NetUi'
import { KIND_LABEL, adapterColor } from './net-logic'
import type { AdapterTestResult, NetAdapter } from '../../shared/network'

type TestState = { phase: 'idle' } | { phase: 'running'; started: number } | { phase: 'done'; res: AdapterTestResult; at: number }

function Detail({ label, value, mono }: { label: string; value: React.ReactNode; mono?: boolean }) {
  return (
    <div className="min-w-0">
      <dt className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{label}</dt>
      <dd className={`mt-0.5 truncate text-xs text-slate-300 ${mono ? 'font-mono select-text' : ''}`} title={typeof value === 'string' ? value : undefined}>
        {value || '—'}
      </dd>
    </div>
  )
}

function MiniChart({ adapter, color, history }: { adapter: NetAdapter; color: string; history: HistoryPoint[] }) {
  const data = history.map((h) => ({ d: h[`d:${adapter.id}`] ?? 0, u: h[`u:${adapter.id}`] ?? 0 }))
  return (
    <div className="h-16">
      <ResponsiveContainer width="100%" height="100%">
        <AreaChart data={data} margin={{ top: 4, right: 0, bottom: 0, left: 0 }}>
          <defs>
            <linearGradient id={`net-mini-${adapter.index}`} x1="0" x2="0" y1="0" y2="1">
              <stop offset="0%" stopColor={color} stopOpacity={0.35} />
              <stop offset="100%" stopColor={color} stopOpacity={0.02} />
            </linearGradient>
          </defs>
          <YAxis hide domain={[0, (max: number) => Math.max(max * 1.15, 20_000)]} />
          <Area type="monotone" dataKey="d" stroke={color} strokeWidth={1.75} fill={`url(#net-mini-${adapter.index})`} isAnimationActive={false} dot={false} />
          <Area type="monotone" dataKey="u" stroke="var(--net-up)" strokeWidth={1.25} strokeDasharray="3 3" fill="none" isAnimationActive={false} dot={false} />
        </AreaChart>
      </ResponsiveContainer>
    </div>
  )
}

function AdapterCard({ adapter, all }: { adapter: NetAdapter; all: NetAdapter[] }) {
  const history = useNet((s) => s.history)
  const unit = useNet((s) => s.unit)
  const refreshAdapters = useNet((s) => s.refreshAdapters)
  const caps = useNetCaps()
  const [toggling, setToggling] = useState(false)
  const [primaryBusy, setPrimaryBusy] = useState(false)
  const [test, setTest] = useState<TestState>({ phase: 'idle' })
  const color = adapterColor(adapter, all)
  const up = adapter.status === 'up'
  const lockAdmin = !caps.adapters

  async function toggle(enabled: boolean) {
    if (!enabled && adapter.isDefaultRoute) {
      const others = all.filter((a) => a.id !== adapter.id && a.status === 'up')
      const ok = await confirmAction({
        title: `Turn off ${adapter.alias}?`,
        message: others.length
          ? `${adapter.alias} carries your internet connection right now. You may lose internet for a moment while Windows switches to ${others[0].alias}.`
          : `${adapter.alias} carries your internet connection right now and no other connection is available — you will lose internet.`,
        confirmLabel: 'Turn off',
        variant: 'warning',
      })
      if (!ok) return
    }
    setToggling(true)
    try {
      const res = await api.netSetAdapterEnabled(adapter.id, enabled)
      if (res.ok) notify('success', `${adapter.alias} ${enabled ? 'turned on' : 'turned off'}`)
      else if (res.needsService) notify('info', 'Needs the network engine', 'Turning adapters on or off needs administrator rights — install the network engine first.')
      else notify('error', `Couldn’t change ${adapter.alias}`, res.error)
    } catch (err) {
      notify('error', `Couldn’t change ${adapter.alias}`, String(err))
    } finally {
      setToggling(false)
      await refreshAdapters()
    }
  }

  async function makePrimary() {
    setPrimaryBusy(true)
    try {
      const res = await api.netSetPrimaryAdapter(adapter.id)
      if (res.ok) notify('success', `${adapter.alias} is now the primary connection`, 'Apps without a pinned connection use it first.')
      else if (res.needsService) notify('info', 'Needs the network engine', 'Changing the primary connection needs administrator rights.')
      else notify('error', 'Couldn’t change the primary connection', res.error)
    } finally {
      setPrimaryBusy(false)
      await refreshAdapters()
    }
  }

  async function runTest() {
    setTest({ phase: 'running', started: Date.now() })
    try {
      const res = await api.netTestAdapter(adapter.id)
      setTest({ phase: 'done', res, at: Date.now() })
    } catch (err) {
      setTest({ phase: 'done', res: { ok: false, latencyMs: null, downBps: null, error: String(err) }, at: Date.now() })
    }
  }

  const statusPill = !adapter.enabled
    ? { text: 'Turned off', cls: 'border-edge bg-panel2 text-slate-500' }
    : !up
      ? { text: 'Disconnected', cls: 'border-edge bg-panel2 text-slate-400' }
      : adapter.internet === 'none'
        ? { text: 'No internet', cls: 'border-amber-500/30 bg-amber-500/10 text-amber-400' }
        : { text: 'Connected', cls: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-400' }

  const mbps = test.phase === 'done' && test.res.ok ? ((test.res.downBps ?? 0) * 8) / 1e6 : 0
  const linkMbps = (adapter.linkSpeedBps ?? 0) / 1e6
  const testPct = linkMbps > 0 ? Math.min(100, (mbps / linkMbps) * 100) : Math.min(100, mbps / 10)

  return (
    <div
      className={`flex flex-col overflow-hidden rounded-xl border bg-panel transition-colors ${adapter.isDefaultRoute && up ? 'border-accent/35' : 'border-edge'} ${
        adapter.enabled ? '' : 'self-start'
      }`}
    >
      <div className="flex items-start gap-3 p-4 pb-3">
        <AdapterTile adapter={adapter} color={color} size={42} />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h3 className="text-base font-semibold text-white">{adapter.alias}</h3>
            <span className={`net-chip ${statusPill.cls}`}>{statusPill.text}</span>
            {adapter.isDefaultRoute && up && (
              <span className="net-chip border-accent/30 bg-accent/10 text-accent">
                <Crown size={10} /> Primary
              </span>
            )}
          </div>
          <p className="mt-0.5 truncate text-xs text-slate-500" title={adapter.description}>
            {KIND_LABEL[adapter.kind]} · {adapter.description}
          </p>
        </div>
        <div className="flex flex-col items-end gap-1">
          <Switch checked={adapter.enabled} onChange={toggle} disabled={toggling || lockAdmin} ariaLabel={`${adapter.alias} adapter on/off`} />
          <span className="text-[10px] text-slate-500">{toggling ? 'Applying…' : adapter.enabled ? 'On' : 'Off'}</span>
        </div>
      </div>

      {adapter.enabled ? (
        <>
          <div className="px-4">
            <div className="flex items-end justify-between gap-3">
              <div className="flex gap-5">
                <div>
                  <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Download</p>
                  <Rate value={adapter.rxRate} unit={unit} dir="down" className="text-base" />
                </div>
                <div>
                  <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Upload</p>
                  <Rate value={adapter.txRate} unit={unit} dir="up" className="text-base" />
                </div>
              </div>
              <span className="pb-0.5 text-[11px] text-slate-500 tabular-nums" title="Since Windows started">
                {formatSize(adapter.rxBytes)} ↓ · {formatSize(adapter.txBytes)} ↑
              </span>
            </div>
            <MiniChart adapter={adapter} color={color} history={history} />
          </div>

          <dl className="grid grid-cols-2 gap-x-4 gap-y-3 border-t border-edge px-4 py-3 sm:grid-cols-3">
            <Detail label="IPv4" value={adapter.ipv4.join(', ')} mono />
            <Detail label="Gateway" value={adapter.gateways.join(', ')} mono />
            <Detail label="DNS" value={adapter.dns.join(', ')} mono />
            <Detail label="Link speed" value={formatLinkSpeed(adapter.linkSpeedBps)} />
            <Detail
              label="Internet"
              value={
                !up ? null : adapter.internet === 'ok' ? (
                  <span className="flex items-center gap-1 text-emerald-400">
                    <Globe size={11} /> {formatLatency(adapter.latencyMs) ?? 'Online'}
                  </span>
                ) : adapter.internet === 'none' ? (
                  <span className="flex items-center gap-1 text-amber-400">
                    <GlobeLock size={11} /> Unreachable
                  </span>
                ) : (
                  'Checking…'
                )
              }
            />
            {adapter.kind === 'wifi' || adapter.signal != null ? (
              <Detail
                label={adapter.kind === 'wifi' ? 'Network' : 'Signal'}
                value={
                  <span className="flex items-center gap-1.5" style={{ color }}>
                    <SignalBars value={adapter.signal} />
                    <span className="truncate text-slate-300">{adapter.ssid ?? `${adapter.signal ?? '—'}%`}</span>
                  </span>
                }
              />
            ) : (
              <Detail label="MAC" value={adapter.mac} mono />
            )}
            {(adapter.kind === 'wifi' || adapter.signal != null) && <Detail label="MAC" value={adapter.mac} mono />}
            <Detail label="Route metric" value={adapter.metric != null ? `${adapter.metric}${adapter.autoMetric ? ' (auto)' : ''}` : null} />
            <Detail label="MTU" value={adapter.mtu ? String(adapter.mtu) : null} />
          </dl>

          <div className="mt-auto flex flex-wrap items-center gap-2 border-t border-edge bg-panel2/40 px-4 py-3">
            {adapter.isDefaultRoute && up ? (
              <span className="flex items-center gap-1.5 text-xs font-medium text-accent">
                <Crown size={13} /> Primary connection
              </span>
            ) : (
              <button
                type="button"
                onClick={makePrimary}
                disabled={!up || primaryBusy || lockAdmin}
                title={lockAdmin ? 'Needs the network engine' : 'Prefer this connection for all apps that aren’t pinned'}
                className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 hover:text-white disabled:opacity-45"
              >
                {primaryBusy ? <Loader2 size={13} className="animate-spin" /> : <Crown size={13} />} Make primary
              </button>
            )}
            <button
              type="button"
              onClick={runTest}
              disabled={!up || test.phase === 'running'}
              className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 hover:text-white disabled:opacity-45"
            >
              {test.phase === 'running' ? <Loader2 size={13} className="animate-spin" /> : <Gauge size={13} />}
              {test.phase === 'running' ? 'Testing…' : test.phase === 'done' ? 'Test again' : 'Test speed'}
            </button>
            {lockAdmin && (
              <span className="flex items-center gap-1 text-[11px] text-slate-500" title="On/off and primary need administrator rights via the network engine">
                <Lock size={11} /> Engine needed for on/off
              </span>
            )}
            {test.phase === 'running' && (
              <div className="flex min-w-[10rem] flex-1 items-center gap-2">
                <div className="relative h-1.5 flex-1 overflow-hidden rounded-full bg-slate-800">
                  <div className="absolute inset-y-0 w-1/3 animate-[skeleton-shimmer_1.1s_ease-in-out_infinite] rounded-full" style={{ background: color }} />
                </div>
                <span className="text-[11px] text-slate-500">Measuring…</span>
              </div>
            )}
            {test.phase === 'done' &&
              (test.res.ok ? (
                <div className="animate-fade-in flex min-w-[12rem] flex-1 items-center gap-3">
                  <div className="flex-1">
                    <div className="h-1.5 overflow-hidden rounded-full bg-slate-800">
                      <div className="h-full rounded-full transition-[width] duration-700" style={{ width: `${Math.max(4, testPct)}%`, background: color }} />
                    </div>
                  </div>
                  <span className="text-sm font-semibold text-white tabular-nums">{formatMbps(test.res.downBps)}</span>
                  <span className="text-xs text-slate-400 tabular-nums">{formatLatency(test.res.latencyMs)}</span>
                </div>
              ) : (
                <span className="flex-1 truncate text-xs text-rose-400" title={test.res.error ?? undefined}>
                  {test.res.error ?? 'Test failed'}
                </span>
              ))}
          </div>
        </>
      ) : (
        <div className="border-t border-edge px-4 py-5 text-center text-xs text-slate-500">
          This adapter is turned off. Turn it on to connect and see its details.
        </div>
      )}
    </div>
  )
}

export function ConnectionsTab() {
  const adapters = useNet((s) => s.adapters)
  const loaded = useNet((s) => s.loaded)
  const refreshAdapters = useNet((s) => s.refreshAdapters)
  const caps = useNetCaps()
  const [busy, setBusy] = useState(false)
  const list = adapters.filter((a) => a.kind !== 'loopback')
  const upList = list.filter((a) => a.status === 'up')
  const automatic = list.every((a) => a.autoMetric)
  const primary = list.find((a) => a.isDefaultRoute)
  const value = automatic ? 'auto' : (primary?.id ?? 'auto')

  async function setPrimary(id: string) {
    setBusy(true)
    try {
      const res = await api.netSetPrimaryAdapter(id === 'auto' ? null : id)
      if (res.ok) notify('success', id === 'auto' ? 'Windows picks the primary connection again' : 'Primary connection changed')
      else if (res.needsService) notify('info', 'Needs the network engine', 'Changing the primary connection needs administrator rights.')
      else notify('error', 'Couldn’t change the primary connection', res.error)
    } finally {
      setBusy(false)
      await refreshAdapters()
    }
  }

  if (loaded && list.length === 0) {
    return (
      <EmptyState icon={<Network size={18} />} title="No network adapters found">
        Plug in a cable, connect to Wi-Fi or attach a USB modem — it shows up here automatically.
      </EmptyState>
    )
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-3 rounded-xl border border-edge bg-panel p-4 md:flex-row md:items-center">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-accent/10 text-accent">
            <PlugZap size={17} />
          </span>
          <div className="min-w-0">
            <p className="text-sm font-semibold text-white">Primary connection</p>
            <p className="text-xs text-slate-500">
              Apps without a pinned connection use this one. {list.length > 1 && `${upList.length} of ${list.length} connections are online.`}
            </p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          {busy && <Loader2 size={14} className="animate-spin text-slate-400" />}
          <Segmented
            ariaLabel="Primary connection"
            value={value}
            onChange={setPrimary}
            options={[
              { id: 'auto', label: (<><Wand2 size={12} /> Automatic</>) as React.ReactNode, title: 'Windows decides by route metric', disabled: busy || !caps.adapters },
              ...list.map((a) => ({ id: a.id, label: a.alias, disabled: busy || a.status !== 'up' || !caps.adapters })),
            ]}
          />
        </div>
      </div>

      <div className="grid gap-4 xl:grid-cols-2 2xl:grid-cols-3">
        {list.map((a) => (
          <AdapterCard key={a.id} adapter={a} all={adapters} />
        ))}
      </div>
    </div>
  )
}
