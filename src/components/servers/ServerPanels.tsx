/**
 * Server dashboard panels (phase 3): live metrics, systemd services,
 * processes, journald logs, tunnels and the SSH terminal.
 */
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useNavigate } from 'react-router-dom'
import { Area, AreaChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts'
import {
  Activity,
  ArrowDown,
  ArrowUp,
  Cable,
  Clock,
  Cpu,
  DatabaseZap,
  HardDrive,
  Loader2,
  MemoryStick,
  Play,
  RefreshCw,
  RotateCcw,
  Square,
  SquareTerminal,
  WrapText,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { errText } from '../../state/remote'
import { fmtAgo, fmtBytes, fmtInt, fmtPercent, fmtRate, fmtUptime, fmtDateTime } from '../../lib/data-format'
import type { HostMetrics, HostStatus, RemoteHost, RemoteLogLine, RemoteProcess, RemoteService } from '../../shared/remote'
import { Segmented, EmptyState } from '../network/NetUi'
import { EngineLogo } from '../data/EngineLogo'
import { Btn, Chip, Dialog, ErrorBox, IconBtn, SearchInput, UsageBar, copyText, usePageVisible } from '../data/ui'

const TerminalView = lazy(() => import('../Terminal').then((m) => ({ default: m.TerminalView })))

/** Request sequencing: only the newest request may update state; `cancel` (effect cleanup) drops all in flight. */
function useLatest() {
  return useMemo(() => {
    let cur = 0
    return {
      next: () => ++cur,
      is: (n: number) => n === cur,
      cancel: () => {
        cur++
      },
    }
  }, [])
}

// ================================================================ metrics

interface Sample {
  t: number
  cpu: number
  mem: number
  memTotal: number
  rx: number
  tx: number
  load1: number
}

const HISTORY = 60
const POLL_MS = 3000

/** Polls remoteMetrics every 3 s while visible and connected; keeps 60 samples (3 min). */
export function useHostMetrics(id: string, enabled: boolean) {
  const visible = usePageVisible()
  const [latest, setLatest] = useState<HostMetrics | null>(null)
  const [history, setHistory] = useState<Sample[]>([])
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    setHistory([])
    setLatest(null)
  }, [id])
  useEffect(() => {
    if (!enabled || !visible) return
    let alive = true
    let timer: ReturnType<typeof setTimeout> | null = null
    const tick = async () => {
      try {
        const m = await api.remoteMetrics(id)
        if (!alive) return
        setLatest(m)
        setError(null)
        setHistory((h) => [...h, { t: m.ts, cpu: m.cpuPercent, mem: m.memUsedBytes, memTotal: m.memTotalBytes, rx: m.netRxRate, tx: m.netTxRate, load1: m.load[0] }].slice(-HISTORY))
      } catch (e) {
        if (alive) setError(errText(e))
      }
      if (alive) timer = setTimeout(tick, POLL_MS)
    }
    void tick()
    return () => {
      alive = false
      if (timer) clearTimeout(timer)
    }
  }, [id, enabled, visible])
  return { latest, history, error }
}

interface Series {
  key: keyof Sample
  label: string
  color: string
  fmt: (v: number) => string
}

function Tip({ active, payload, series }: { active?: boolean; payload?: { payload: Sample }[]; series: Series[] }) {
  if (!active || !payload?.length) return null
  const p = payload[0].payload
  const ago = Math.max(0, Math.round((Date.now() - p.t) / 1000))
  return (
    <div className="app-frost-popover min-w-40 rounded-xl border border-edge px-3 py-2 text-xs shadow-2xl">
      <p className="mb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{ago <= 2 ? 'Now' : `${ago} s ago`}</p>
      {series.map((s) => (
        <div key={s.key} className="flex items-center gap-2">
          <span className="h-2 w-2 rounded-full" style={{ background: s.color }} />
          <span className="flex-1 text-slate-300">{s.label}</span>
          <span className="text-slate-100 tabular-nums">{s.fmt(Number(p[s.key]) || 0)}</span>
        </div>
      ))}
    </div>
  )
}

function MetricChart({ title, icon, value, sub, data, series, yFmt, max, ticks }: { title: string; icon: ReactNode; value: ReactNode; sub?: ReactNode; data: Sample[]; series: Series[]; yFmt: (v: number) => string; max: (m: number) => number; ticks?: number[] }) {
  const gid = title.replace(/\W/g, '')
  return (
    <section className="flex min-w-0 flex-col rounded-xl border border-edge bg-panel p-4">
      <div className="mb-2 flex items-start justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-accent/10 text-accent">{icon}</span>
          <div>
            <h3 className="text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">{title}</h3>
            <p className="text-lg leading-tight font-semibold text-white tabular-nums">{value}</p>
          </div>
        </div>
        {sub && <div className="text-right text-[11px] leading-relaxed text-slate-500 tabular-nums">{sub}</div>}
      </div>
      <div className="h-36">
        {data.length < 2 ? (
          <div className="flex h-full items-center justify-center text-[11px] text-slate-500">
            <Loader2 size={13} className="mr-1.5 animate-spin" /> Collecting samples…
          </div>
        ) : (
          <ResponsiveContainer width="100%" height="100%">
            <AreaChart data={data} margin={{ top: 6, right: 4, bottom: 0, left: 0 }}>
              <defs>
                {series.map((s) => (
                  <linearGradient key={s.key} id={`hm-${gid}-${s.key}`} x1="0" x2="0" y1="0" y2="1">
                    <stop offset="0%" stopColor={s.color} stopOpacity={0.32} />
                    <stop offset="100%" stopColor={s.color} stopOpacity={0} />
                  </linearGradient>
                ))}
              </defs>
              <CartesianGrid vertical={false} stroke="var(--color-edge)" strokeDasharray="3 4" />
              <XAxis dataKey="t" hide />
              <YAxis width={58} tickLine={false} axisLine={false} tick={{ fill: 'var(--color-slate-500)', fontSize: 10.5 }} tickFormatter={(v: number) => yFmt(v).replace(/ /g, '\u00a0') /* recharts wraps tick labels at spaces */} tickCount={4} ticks={ticks} domain={[0, max]} />
              <Tooltip content={<Tip series={series} />} cursor={{ stroke: 'var(--color-slate-600)', strokeDasharray: '3 3' }} isAnimationActive={false} />
              {series.map((s) => (
                <Area key={s.key} type="monotone" dataKey={s.key} name={s.label} stroke={s.color} strokeWidth={1.8} fill={`url(#hm-${gid}-${s.key})`} isAnimationActive={false} dot={false} activeDot={{ r: 3, strokeWidth: 0 }} />
              ))}
            </AreaChart>
          </ResponsiveContainer>
        )}
      </div>
      <div className="mt-1 flex justify-between pl-[54px] text-[10px] text-slate-500">
        <span>3 min ago</span>
        {series.length > 1 && (
          <span className="flex gap-3">
            {series.map((s) => (
              <span key={s.key} className="flex items-center gap-1">
                <span className="h-1.5 w-1.5 rounded-full" style={{ background: s.color }} />
                {s.label}
              </span>
            ))}
          </span>
        )}
        <span>now</span>
      </div>
    </section>
  )
}

function Stat({ icon, label, value, sub, children }: { icon: ReactNode; label: string; value: ReactNode; sub?: ReactNode; children?: ReactNode }) {
  return (
    <div className="rounded-xl border border-edge bg-panel p-4">
      <p className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
        {icon}
        {label}
      </p>
      <p className="mt-2 truncate text-xl font-semibold text-white tabular-nums">{value}</p>
      {sub && <p className="mt-0.5 truncate text-xs text-slate-500">{sub}</p>}
      {children}
    </div>
  )
}

const tone = (v: number) => (v > 0.9 ? 'rose' : v > 0.75 ? 'amber' : 'accent') as 'rose' | 'amber' | 'accent'

export function MetricsPanel({ host, connected }: { host: RemoteHost; connected: boolean }) {
  const { latest: m, history, error } = useHostMetrics(host.id, connected)
  if (error && !m) return <ErrorBox title="Couldn’t read metrics" detail={error} />
  if (!m)
    return (
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        {[0, 1, 2, 3].map((i) => (
          <div key={i} className="skeleton h-28 rounded-xl" />
        ))}
      </div>
    )
  const memPct = m.memUsedBytes / Math.max(1, m.memTotalBytes)
  const swapPct = m.swapTotalBytes ? m.swapUsedBytes / m.swapTotalBytes : 0
  const loadPerCore = m.load[0] / Math.max(1, m.cpuCores)
  return (
    <div className="flex flex-col gap-4">
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <Stat icon={<Cpu size={12} />} label="CPU" value={fmtPercent(m.cpuPercent)} sub={`${m.cpuCores} cores · ${fmtInt(m.processCount)} processes`}>
          <UsageBar className="mt-2" value={m.cpuPercent / 100} tone={tone(m.cpuPercent / 100)} />
        </Stat>
        <Stat icon={<Activity size={12} />} label="Load average" value={m.load.map((l) => l.toFixed(2)).join('  ')} sub={`1 / 5 / 15 min · ${(loadPerCore * 100).toFixed(0)}% of ${m.cpuCores} cores`}>
          <UsageBar className="mt-2" value={loadPerCore} tone={tone(loadPerCore)} />
        </Stat>
        <Stat icon={<MemoryStick size={12} />} label="Memory" value={`${fmtBytes(m.memUsedBytes)} / ${fmtBytes(m.memTotalBytes)}`} sub={m.swapTotalBytes ? `swap ${fmtBytes(m.swapUsedBytes)} / ${fmtBytes(m.swapTotalBytes)} (${fmtPercent(swapPct * 100, 0)})` : 'no swap'}>
          <UsageBar className="mt-2" value={memPct} tone={tone(memPct)} />
        </Stat>
        <Stat icon={<Clock size={12} />} label="Uptime" value={fmtUptime(m.uptimeSecs)} sub={`booted ${fmtDateTime(Date.now() - m.uptimeSecs * 1000)}`} />
      </div>
      <div className="grid gap-4 xl:grid-cols-3">
        <MetricChart title="CPU" icon={<Cpu size={15} />} value={fmtPercent(m.cpuPercent)} sub={`load ${m.load[0].toFixed(2)}`} data={history} series={[{ key: 'cpu', label: 'CPU', color: 'var(--color-accent)', fmt: (v) => fmtPercent(v) }]} yFmt={(v) => `${Math.round(v)}%`} max={() => 100} ticks={[0, 25, 50, 75, 100]} />
        <MetricChart title="Memory" icon={<MemoryStick size={15} />} value={fmtBytes(m.memUsedBytes)} sub={`of ${fmtBytes(m.memTotalBytes)}`} data={history} series={[{ key: 'mem', label: 'Used', color: '#a78bfa', fmt: (v) => fmtBytes(v) }]} yFmt={(v) => (v <= 0 ? '0' : fmtBytes(v, { digits: v < 10 * 1024 ** 3 ? 1 : 0 }))} max={() => m.memTotalBytes} ticks={[0, 0.25, 0.5, 0.75, 1].map((f) => Math.round(m.memTotalBytes * f))} />
        <MetricChart
          title="Network"
          icon={<Activity size={15} />}
          value={
            <span className="flex items-center gap-3 text-base">
              <span className="flex items-center gap-0.5"><ArrowDown size={13} style={{ color: 'var(--net-down)' }} />{fmtRate(m.netRxRate)}</span>
              <span className="flex items-center gap-0.5"><ArrowUp size={13} style={{ color: 'var(--net-up)' }} />{fmtRate(m.netTxRate)}</span>
            </span>
          }
          data={history}
          series={[
            { key: 'rx', label: 'In', color: 'var(--net-down)', fmt: (v) => fmtRate(v) },
            { key: 'tx', label: 'Out', color: 'var(--net-up)', fmt: (v) => fmtRate(v) },
          ]}
          yFmt={(v) => (v <= 0 ? '0' : `${fmtBytes(v, { digits: 0 })}/s`)}
          max={(x) => Math.max(1024, x * 1.2)}
        />
      </div>
      <section className="rounded-xl border border-edge bg-panel p-4">
        <h3 className="mb-3 flex items-center gap-1.5 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
          <HardDrive size={12} /> Disks
        </h3>
        <div className="grid gap-x-8 gap-y-3 lg:grid-cols-2">
          {m.disks.map((d) => {
            const pct = d.usedBytes / Math.max(1, d.totalBytes)
            return (
              <div key={d.mount} className="min-w-0">
                <div className="mb-1 flex items-baseline justify-between gap-3 text-xs">
                  <span className="truncate font-mono text-slate-200">
                    {d.mount} <span className="text-slate-500">{d.fs}</span>
                  </span>
                  <span className={`shrink-0 tabular-nums ${pct > 0.9 ? 'text-rose-400' : pct > 0.8 ? 'text-amber-400' : 'text-slate-400'}`}>
                    {fmtBytes(d.usedBytes)} / {fmtBytes(d.totalBytes)} · {fmtPercent(pct * 100, 0)}
                  </span>
                </div>
                <UsageBar value={pct} tone={tone(pct)} className="!h-2" />
              </div>
            )
          })}
        </div>
      </section>
      {error && <p className="text-xs text-amber-400">Last sample failed: {error}</p>}
    </div>
  )
}

// ================================================================ services

type SvcFilter = 'all' | 'running' | 'failed'

export function ServicesPanel({ host, connected, onTerminal }: { host: RemoteHost; connected: boolean; onTerminal: () => void }) {
  const navigate = useNavigate()
  const [list, setList] = useState<RemoteService[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [filter, setFilter] = useState<SvcFilter>('all')
  const [q, setQ] = useState('')
  const [busy, setBusy] = useState<string | null>(null)
  const [sudo, setSudo] = useState<{ unit: string; action: string; error?: string } | null>(null)
  const seq = useLatest()

  const load = useCallback(async () => {
    const n = seq.next()
    setLoading(true)
    try {
      const l = await api.remoteServices(host.id)
      if (!seq.is(n)) return
      setList(l)
      setError(null)
    } catch (e) {
      if (seq.is(n)) setError(errText(e))
    } finally {
      if (seq.is(n)) setLoading(false)
    }
  }, [host.id, seq])
  useEffect(() => {
    if (connected) void load()
    return seq.cancel
  }, [connected, load, seq])

  async function act(s: RemoteService, action: 'start' | 'stop' | 'restart') {
    const ok = await confirmAction({
      title: `${action[0].toUpperCase()}${action.slice(1)} ${s.name}?`,
      message:
        action === 'stop'
          ? `${s.description} stops on ${host.name}. Anything depending on it goes down until you start it again.`
          : action === 'restart'
            ? `${s.description} restarts on ${host.name} — open connections are dropped.`
            : `Starts ${s.description} on ${host.name}.`,
      confirmLabel: action[0].toUpperCase() + action.slice(1),
      variant: action === 'start' ? 'default' : 'warning',
    })
    if (!ok) return
    setBusy(s.name)
    try {
      const res = await api.remoteServiceAction(host.id, s.name, action)
      if (res.ok) {
        notify('success', `${s.name}: ${action} done`, host.name)
        await load()
      } else if (res.needsSudo) setSudo({ unit: s.name, action, error: res.error })
      else notify('error', `Could not ${action} ${s.name}`, res.error)
    } catch (e) {
      notify('error', `Could not ${action} ${s.name}`, errText(e))
    } finally {
      setBusy(null)
    }
  }

  const counts = useMemo(() => ({ running: list?.filter((s) => s.state === 'running').length ?? 0, failed: list?.filter((s) => s.state === 'failed').length ?? 0 }), [list])
  const shown = (list ?? []).filter((s) => (filter === 'all' || s.state === filter) && (!q || `${s.name} ${s.description}`.toLowerCase().includes(q.toLowerCase())))
  const ro = host.readOnly

  if (error && !list) return <ErrorBox title="Couldn’t list services" detail={error} action={<Btn size="sm" variant="secondary" onClick={() => void load()}>Retry</Btn>} />
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <Segmented
          size="sm"
          value={filter}
          onChange={setFilter}
          ariaLabel="Service filter"
          options={[
            { id: 'all', label: `All ${list ? list.length : ''}` },
            { id: 'running', label: `Running ${counts.running}` },
            { id: 'failed', label: <span className={counts.failed ? 'text-rose-400' : ''}>Failed {counts.failed}</span> },
          ]}
        />
        <SearchInput value={q} onChange={setQ} placeholder="Filter units" size="sm" className="w-56" />
        <span className="flex-1" />
        {ro && <Chip tone="rose" title="Turn off read-only in the server settings to control services">read-only — actions disabled</Chip>}
        <IconBtn label="Refresh" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={14} className={loading ? 'animate-spin' : ''} />
        </IconBtn>
      </div>
      <div className="overflow-hidden rounded-xl border border-edge bg-panel">
        {!list ? (
          <div className="space-y-1 p-3">
            {Array.from({ length: 6 }, (_, i) => (
              <div key={i} className="skeleton h-9" />
            ))}
          </div>
        ) : shown.length === 0 ? (
          <p className="p-8 text-center text-sm text-slate-500">No units match.</p>
        ) : (
          <table className="w-full text-sm">
            <thead>
              <tr className="border-b border-edge text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
                <th className="px-4 py-2">Unit</th>
                <th className="px-3 py-2">State</th>
                <th className="hidden px-3 py-2 md:table-cell">Boot</th>
                <th className="w-64 px-3 py-2 text-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {shown.map((s) => {
                const sourceId = s.engine ? `remote:${host.id}:service:${s.name}` : null
                return (
                  <tr key={s.name} className="net-row border-b border-edge/60 last:border-0">
                    <td className="px-4 py-2">
                      <div className="flex items-center gap-2.5">
                        {s.engine ? <EngineLogo engine={s.engine} size={24} /> : <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-panel2 text-slate-500"><Cable size={12} /></span>}
                        <div className="min-w-0">
                          <p className="truncate font-mono text-[12.5px] text-slate-200">{s.name}</p>
                          <p className="truncate text-[11px] text-slate-500">{s.description}</p>
                        </div>
                      </div>
                    </td>
                    <td className="px-3 py-2">
                      <span className={`inline-flex items-center gap-1.5 text-xs font-medium ${s.state === 'running' ? 'text-emerald-400' : s.state === 'failed' ? 'text-rose-400' : 'text-slate-400'}`}>
                        <span className={`h-1.5 w-1.5 rounded-full ${s.state === 'running' ? 'bg-emerald-400' : s.state === 'failed' ? 'bg-rose-400' : 'bg-slate-500'}`} />
                        {s.state === 'other' ? s.subState : s.state}
                        {s.state !== 'other' && s.subState !== s.state && s.subState !== 'running' && s.subState !== 'dead' && <span className="text-slate-500">({s.subState})</span>}
                      </span>
                    </td>
                    <td className="hidden px-3 py-2 text-xs text-slate-500 md:table-cell">{s.enabled == null ? 'static' : s.enabled ? 'enabled' : 'disabled'}</td>
                    <td className="px-3 py-1.5">
                      <div className="flex items-center justify-end gap-1">
                        {sourceId && (
                          <Btn size="xs" variant="secondary" icon={<DatabaseZap size={12} />} onClick={() => navigate(`/data?source=${encodeURIComponent(sourceId)}`)}>
                            Explorer
                          </Btn>
                        )}
                        {busy === s.name ? (
                          <Loader2 size={14} className="mx-2 animate-spin text-slate-500" />
                        ) : (
                          <>
                            {s.state === 'running' ? (
                              <IconBtn label={ro ? 'Read-only server' : `Stop ${s.name}`} size="sm" disabled={ro} onClick={() => void act(s, 'stop')}>
                                <Square size={12} />
                              </IconBtn>
                            ) : (
                              <IconBtn label={ro ? 'Read-only server' : `Start ${s.name}`} size="sm" disabled={ro} onClick={() => void act(s, 'start')}>
                                <Play size={13} />
                              </IconBtn>
                            )}
                            <IconBtn label={ro ? 'Read-only server' : `Restart ${s.name}`} size="sm" disabled={ro} onClick={() => void act(s, 'restart')}>
                              <RotateCcw size={13} />
                            </IconBtn>
                          </>
                        )}
                      </div>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        )}
      </div>
      <Dialog
        open={!!sudo}
        onClose={() => setSudo(null)}
        width={520}
        tone="warning"
        icon={<SquareTerminal size={17} className="text-amber-400" />}
        title="This needs sudo"
        description={
          <>
            <span className="font-mono text-slate-200">{host.user}</span> can’t {sudo?.action} <span className="font-mono text-slate-200">{sudo?.unit}</span> without a password, and DevFlow never types sudo
            passwords for you. Run it yourself in the server terminal:
          </>
        }
        footer={
          <>
            <Btn variant="secondary" onClick={() => setSudo(null)}>
              Close
            </Btn>
            <Btn
              variant="primary"
              icon={<SquareTerminal size={14} />}
              onClick={() => {
                if (sudo) void copyText(`sudo systemctl ${sudo.action} ${sudo.unit}`, 'Command copied — paste it in the terminal')
                setSudo(null)
                onTerminal()
              }}
            >
              Copy command & open terminal
            </Btn>
          </>
        }
      >
        <pre className="rounded-lg border border-edge bg-bg/50 px-3 py-2 font-mono text-[12.5px] text-slate-200 select-text">sudo systemctl {sudo?.action} {sudo?.unit}</pre>
        {sudo?.error && <p className="mt-2 font-mono text-[11px] text-slate-500 select-text">{sudo.error}</p>}
        <p className="mt-3 text-xs text-slate-500">To allow it from DevFlow, add a sudoers rule for this unit (NOPASSWD) on the server.</p>
      </Dialog>
    </div>
  )
}

// ================================================================ processes

export function ProcessesPanel({ host, connected }: { host: RemoteHost; connected: boolean }) {
  const [list, setList] = useState<RemoteProcess[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [q, setQ] = useState('')
  const [sort, setSort] = useState<'cpu' | 'mem'>('cpu')
  const seq = useLatest()
  const load = useCallback(async () => {
    const n = seq.next()
    setLoading(true)
    try {
      const l = await api.remoteProcesses(host.id)
      if (!seq.is(n)) return
      setList(l)
      setError(null)
    } catch (e) {
      if (seq.is(n)) setError(errText(e))
    } finally {
      if (seq.is(n)) setLoading(false)
    }
  }, [host.id, seq])
  useEffect(() => {
    if (connected) void load()
    return seq.cancel
  }, [connected, load, seq])
  const shown = (list ?? [])
    .filter((p) => !q || `${p.command} ${p.user} ${p.pid}`.toLowerCase().includes(q.toLowerCase()))
    .sort((a, b) => (sort === 'cpu' ? b.cpuPercent - a.cpuPercent : b.rssBytes - a.rssBytes))
  if (error && !list) return <ErrorBox title="Couldn’t list processes" detail={error} action={<Btn size="sm" variant="secondary" onClick={() => void load()}>Retry</Btn>} />
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <SearchInput value={q} onChange={setQ} placeholder="Filter command, user or PID" size="sm" className="w-72" />
        <Segmented size="sm" value={sort} onChange={setSort} ariaLabel="Sort" options={[{ id: 'cpu', label: 'By CPU' }, { id: 'mem', label: 'By memory' }]} />
        <span className="flex-1" />
        <span className="text-[11px] text-slate-500 tabular-nums">{list ? `${fmtInt(shown.length)} of ${fmtInt(list.length)}` : ''}</span>
        <Btn size="sm" variant="secondary" icon={<RefreshCw size={13} className={loading ? 'animate-spin' : ''} />} onClick={() => void load()} disabled={loading}>
          Refresh
        </Btn>
      </div>
      <div className="overflow-hidden rounded-xl border border-edge bg-panel">
        {!list ? (
          <div className="space-y-1 p-3">
            {Array.from({ length: 8 }, (_, i) => (
              <div key={i} className="skeleton h-7" />
            ))}
          </div>
        ) : (
          <div className="max-h-[34rem] overflow-y-auto">
            <table className="w-full text-[12.5px]">
              <thead className="sticky top-0 z-10 bg-[var(--grid-head)]">
                <tr className="border-b border-edge text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
                  <th className="w-20 px-4 py-2 text-right">PID</th>
                  <th className="w-24 px-3 py-2">User</th>
                  <th className="w-20 px-3 py-2 text-right">CPU</th>
                  <th className="w-28 px-3 py-2 text-right">Memory</th>
                  <th className="px-3 py-2">Command</th>
                </tr>
              </thead>
              <tbody>
                {shown.map((p) => (
                  <tr key={`${p.pid}-${p.command}`} className="net-row border-b border-edge/50 last:border-0">
                    <td className="px-4 py-1.5 text-right font-mono text-slate-500 tabular-nums">{p.pid}</td>
                    <td className="truncate px-3 py-1.5 text-slate-400">{p.user}</td>
                    <td className={`px-3 py-1.5 text-right tabular-nums ${p.cpuPercent > 50 ? 'text-rose-400' : p.cpuPercent > 10 ? 'text-amber-400' : 'text-slate-300'}`}>{p.cpuPercent.toFixed(1)}%</td>
                    <td className="px-3 py-1.5 text-right text-slate-300 tabular-nums" title={`${p.memPercent}%`}>
                      {fmtBytes(p.rssBytes)}
                    </td>
                    <td className="max-w-0 truncate px-3 py-1.5 font-mono text-[12px] text-slate-200" title={p.command}>
                      {p.command}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}

// ================================================================ logs

const PRIO: Record<number, { label: string; cls: string }> = {
  0: { label: 'emerg', cls: 'text-rose-400' },
  1: { label: 'alert', cls: 'text-rose-400' },
  2: { label: 'crit', cls: 'text-rose-400' },
  3: { label: 'err', cls: 'text-rose-400' },
  4: { label: 'warn', cls: 'text-amber-300' },
  5: { label: 'notice', cls: 'text-sky-300' },
  6: { label: 'info', cls: '' },
  7: { label: 'debug', cls: 'opacity-70' },
}

export function RemoteLogsPanel({ host, connected, units }: { host: RemoteHost; connected: boolean; units: string[] }) {
  const [unit, setUnit] = useState<string>('')
  const [lines, setLines] = useState(300)
  const [list, setList] = useState<RemoteLogLine[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [q, setQ] = useState('')
  const [wrap, setWrap] = useState(true)
  const [errorsOnly, setErrorsOnly] = useState(false)
  const body = useRef<HTMLDivElement>(null)
  const seq = useLatest()
  const load = useCallback(async () => {
    const n = seq.next()
    setLoading(true)
    try {
      const l = await api.remoteLogs(host.id, unit || null, lines)
      if (!seq.is(n)) return
      setList(l)
      setError(null)
      requestAnimationFrame(() => body.current && (body.current.scrollTop = body.current.scrollHeight))
    } catch (e) {
      if (seq.is(n)) setError(errText(e))
    } finally {
      if (seq.is(n)) setLoading(false)
    }
  }, [host.id, unit, lines, seq])
  useEffect(() => {
    if (connected) void load()
    return seq.cancel
  }, [connected, load, seq])
  const needle = q.trim().toLowerCase()
  const shown = (list ?? []).filter((l) => (!errorsOnly || (l.priority ?? 6) <= 4) && (!needle || l.text.toLowerCase().includes(needle) || (l.unit ?? '').toLowerCase().includes(needle)))

  const mark = (text: string) => {
    if (!needle) return text
    const out: ReactNode[] = []
    let i = 0
    const low = text.toLowerCase()
    let at = low.indexOf(needle)
    while (at !== -1) {
      out.push(text.slice(i, at), <mark key={at} className="rounded-sm bg-amber-400/35 text-inherit">{text.slice(at, at + needle.length)}</mark>)
      i = at + needle.length
      at = low.indexOf(needle, i)
    }
    out.push(text.slice(i))
    return out
  }

  return (
    <div className="app-log-viewer h-[34rem]">
      <div className="app-log-header flex-wrap gap-2">
        <span className="app-log-title">journalctl</span>
        <select value={unit} onChange={(e) => setUnit(e.target.value)} className="app-log-filter !ml-0 !w-56" aria-label="Unit">
          <option value="">All units</option>
          {units.map((u) => (
            <option key={u} value={u}>
              {u}
            </option>
          ))}
        </select>
        <select value={lines} onChange={(e) => setLines(Number(e.target.value))} className="app-log-filter !ml-0 !w-28" aria-label="Lines">
          {[100, 300, 1000, 3000].map((n) => (
            <option key={n} value={n}>
              last {n}
            </option>
          ))}
        </select>
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search…" className="app-log-filter" aria-label="Search logs" />
        <button type="button" onClick={() => setErrorsOnly((v) => !v)} className={`app-log-btn text-[11px] ${errorsOnly ? 'app-log-btn-active' : ''}`} aria-pressed={errorsOnly} title="Warnings and errors only">
          warn+
        </button>
        <button type="button" onClick={() => setWrap((w) => !w)} className={`app-log-btn ${wrap ? 'app-log-btn-active' : ''}`} aria-pressed={wrap} title="Wrap long lines">
          <WrapText size={14} />
        </button>
        <button type="button" onClick={() => void load()} className="app-log-btn" title="Reload" disabled={loading}>
          <RefreshCw size={14} className={loading ? 'animate-spin' : ''} />
        </button>
      </div>
      <div ref={body} className="app-log-body min-h-0 flex-1 !text-[12px]">
        {error ? (
          <p className="app-log-err">{error}</p>
        ) : !list ? (
          <p className="app-log-empty">Loading…</p>
        ) : shown.length === 0 ? (
          <p className="app-log-empty">No log lines{needle ? ` matching “${q}”` : ''}.</p>
        ) : (
          shown.map((l, i) => {
            const p = PRIO[l.priority ?? 6] ?? PRIO[6]
            return (
              <div key={i} className={`app-log-line ${wrap ? '' : 'whitespace-nowrap'}`}>
                <span className="app-log-time !min-w-[8.5rem]">{fmtDateTime(l.ts).slice(5)}</span>
                <span className="w-44 shrink-0 truncate text-[var(--log-muted)]" title={l.unit ?? ''}>
                  {l.unit?.replace(/\.service$/, '')}
                </span>
                <span className={`w-12 shrink-0 ${p.cls || 'text-[var(--log-muted)]'}`}>{p.label}</span>
                <span className={`min-w-0 ${wrap ? 'break-words whitespace-pre-wrap' : ''} ${p.cls}`}>{mark(l.text)}</span>
              </div>
            )
          })
        )}
      </div>
    </div>
  )
}

// ================================================================ tunnels

export function TunnelsPanel({ status }: { status: HostStatus | undefined }) {
  const tunnels = status?.tunnels ?? []
  if (!tunnels.length)
    return (
      <EmptyState icon={<Cable size={20} />} title="No open tunnels">
        DevFlow forwards a local port over SSH when you open a database from this server in the Explorer, or switch Containers to it (the Docker socket).
      </EmptyState>
    )
  return (
    <div className="overflow-hidden rounded-xl border border-edge bg-panel">
      <table className="w-full text-sm">
        <thead>
          <tr className="border-b border-edge text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
            <th className="px-4 py-2">Local</th>
            <th className="px-3 py-2">Remote target</th>
            <th className="px-3 py-2">Used by</th>
            <th className="px-3 py-2">Opened</th>
          </tr>
        </thead>
        <tbody>
          {tunnels.map((t) => (
            <tr key={`${t.localPort}-${t.purpose}`} className="net-row border-b border-edge/60 last:border-0">
              <td className="px-4 py-2 font-mono text-xs text-slate-200">127.0.0.1:{t.localPort}</td>
              <td className="px-3 py-2 font-mono text-xs text-slate-300">→ {t.remoteTarget}</td>
              <td className="px-3 py-2 text-xs text-slate-400">{t.purpose === 'docker' ? 'Docker (Containers)' : t.purpose.replace(/^data:remote:[^:]+:/, 'Explorer · ')}</td>
              <td className="px-3 py-2 text-xs text-slate-500">{fmtAgo(t.openedAt)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

// ================================================================ terminal

/** `ssh` session in the app terminal; disposed when the panel unmounts. */
export function HostTerminal({ host }: { host: RemoteHost }) {
  const [session, setSession] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [opening, setOpening] = useState(false)
  const [exited, setExited] = useState<number | null>(null)
  const sessionRef = useRef<string | null>(null)
  /** bumped on every open / unmount — a session that arrives for an older one is disposed at once */
  const gen = useRef(0)

  const dispose = useCallback(() => {
    if (sessionRef.current) void api.termDispose(sessionRef.current).catch(() => {})
    sessionRef.current = null
  }, [])

  const open = useCallback(async () => {
    const n = ++gen.current
    setOpening(true)
    setError(null)
    setExited(null)
    try {
      const res = await api.remoteTerminal(host.id)
      if (n !== gen.current) {
        if (res.ok && res.sessionId) void api.termDispose(res.sessionId).catch(() => {})
        return
      }
      if (res.ok && res.sessionId) {
        sessionRef.current = res.sessionId
        setSession(res.sessionId)
      } else setError(res.error ?? 'Could not open the terminal')
    } catch (e) {
      if (n === gen.current) setError(errText(e))
    } finally {
      if (n === gen.current) setOpening(false)
    }
  }, [host.id])

  useEffect(() => {
    void open()
    return () => {
      gen.current++
      dispose()
      setSession(null)
    }
  }, [open, dispose])

  const onExit = useCallback((code: number) => setExited(code), [])

  return (
    <div className="flex h-[34rem] flex-col gap-2">
      <div className="flex items-center gap-2 text-xs text-slate-400">
        <SquareTerminal size={14} className="text-emerald-400" />
        <span className="font-mono text-slate-200">
          ssh {host.user}@{host.host}
          {host.port !== 22 ? ` -p ${host.port}` : ''}
        </span>
        {exited != null && <span className="rounded bg-panel2 px-1.5 py-px text-[11px]">exited ({exited})</span>}
        <span className="flex-1" />
        {(exited != null || error) && (
          <Btn
            size="xs"
            variant="secondary"
            icon={<RotateCcw size={12} />}
            onClick={() => {
              dispose()
              setSession(null)
              void open()
            }}
          >
            Reconnect
          </Btn>
        )}
      </div>
      <div className="min-h-0 flex-1">
        {error ? (
          <ErrorBox title="Couldn’t open the SSH terminal" detail={error} />
        ) : !session || opening ? (
          <div className="flex h-full items-center justify-center rounded-lg bg-[var(--log-bg)] text-xs text-[var(--log-muted)]">
            <Loader2 size={16} className="mr-2 animate-spin" /> Connecting…
          </div>
        ) : (
          <Suspense fallback={<div className="h-full rounded-lg bg-[var(--log-bg)]" />}>
            <TerminalView key={session} sessionId={session} onExit={onExit} />
          </Suspense>
        )}
      </div>
    </div>
  )
}
