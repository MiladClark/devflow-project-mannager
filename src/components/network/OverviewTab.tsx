import { useMemo } from 'react'
import { Area, AreaChart, CartesianGrid, Line, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts'
import { ArrowRight, Crown, Globe, GlobeLock, Plug, Zap } from 'lucide-react'
import { formatLatency, formatLinkSpeed, formatRate, rateParts, type RateUnit } from '../../lib/net-format'
import { timeAgo } from '../../lib/format'
import { useNet, type HistoryPoint } from '../../state/network'
import { AdapterChip, AdapterTile, AppIcon, Card, CardTitle, EmptyState, Rate, Sparkline } from './NetUi'
import { adapterColor } from './net-logic'
import { describeRule } from './rule-utils'
import type { NetAdapter } from '../../shared/network'

export type NetTab = 'overview' | 'apps' | 'connections' | 'rules'

function shortRate(v: number, unit: RateUnit) {
  if (v <= 0) return '0'
  const p = rateParts(v, unit)
  const value = p.value.includes('.') ? p.value.replace(/0+$/, '').replace(/\.$/, '') : p.value
  return `${value} ${p.unit}`
}

function ChartTooltip({
  active,
  payload,
  adapters,
  unit,
}: {
  active?: boolean
  payload?: { payload: HistoryPoint }[]
  adapters: NetAdapter[]
  unit: RateUnit
}) {
  if (!active || !payload?.length) return null
  const p = payload[0].payload
  const ago = Math.max(0, Math.round((Date.now() - p.t) / 1000))
  return (
    <div className="app-frost-popover min-w-52 rounded-xl border border-edge px-3 py-2.5 text-xs shadow-2xl">
      <p className="mb-1.5 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{ago <= 1 ? 'Now' : `${ago} s ago`}</p>
      <div className="space-y-1">
        {adapters.map((a) => (
          <div key={a.id} className="flex items-center gap-2">
            <span className="h-2 w-2 rounded-full" style={{ background: adapterColor(a, adapters) }} />
            <span className="flex-1 text-slate-300">{a.alias}</span>
            <span className="text-slate-200 tabular-nums">↓ {formatRate(p[`d:${a.id}`] ?? 0, unit)}</span>
            <span className="w-20 text-right text-slate-500 tabular-nums">↑ {formatRate(p[`u:${a.id}`] ?? 0, unit)}</span>
          </div>
        ))}
      </div>
      <div className="mt-1.5 flex justify-between border-t border-edge pt-1.5 font-medium text-slate-200 tabular-nums">
        <span>Total</span>
        <span>
          ↓ {formatRate(p.down, unit)} · ↑ {formatRate(p.up, unit)}
        </span>
      </div>
    </div>
  )
}

export function ThroughputChart({ height = 240 }: { height?: number }) {
  const history = useNet((s) => s.history)
  const adapters = useNet((s) => s.adapters)
  const unit = useNet((s) => s.unit)
  const shown = adapters.filter((a) => a.enabled && a.kind !== 'loopback')

  // pad to a full 60 s window so the line grows in from the right
  const data = useMemo(() => {
    if (history.length >= 60) return history
    const first = history[0]?.t ?? Date.now()
    const pad: HistoryPoint[] = []
    for (let i = 60 - history.length; i > 0; i--) pad.push({ t: first - i * 1000, down: 0, up: 0 } as HistoryPoint)
    return [...pad, ...history]
  }, [history])

  const peak = Math.max(0, ...history.map((h) => h.down))
  const avg = history.length ? history.reduce((n, h) => n + h.down, 0) / history.length : 0

  return (
    <div>
      <div className="mb-3 flex flex-wrap items-center gap-x-5 gap-y-2">
        {shown.map((a) => (
          <span key={a.id} className="flex items-center gap-1.5 text-xs text-slate-400">
            <span className="h-2.5 w-2.5 rounded-[3px]" style={{ background: adapterColor(a, adapters) }} />
            {a.alias}
          </span>
        ))}
        <span className="flex items-center gap-1.5 text-xs text-slate-400">
          <span className="h-0 w-4 border-t-2 border-dashed" style={{ borderColor: 'var(--net-up)' }} />
          Upload (all)
        </span>
        <span className="ml-auto flex gap-4 text-xs text-slate-500 tabular-nums">
          <span>
            Peak <b className="font-semibold text-slate-300">{formatRate(peak, unit)}</b>
          </span>
          <span>
            Avg <b className="font-semibold text-slate-300">{formatRate(avg, unit)}</b>
          </span>
        </span>
      </div>
      <div style={{ height }} className="-ml-2">
        <ResponsiveContainer width="100%" height="100%">
          <AreaChart data={data} margin={{ top: 6, right: 6, bottom: 0, left: 0 }}>
            <defs>
              {shown.map((a) => (
                <linearGradient key={a.id} id={`net-g-${a.index}`} x1="0" x2="0" y1="0" y2="1">
                  <stop offset="0%" stopColor={adapterColor(a, adapters)} stopOpacity={0.3} />
                  <stop offset="100%" stopColor={adapterColor(a, adapters)} stopOpacity={0.04} />
                </linearGradient>
              ))}
            </defs>
            <CartesianGrid vertical={false} stroke="var(--color-edge)" strokeDasharray="3 4" />
            <XAxis dataKey="t" hide />
            <YAxis
              width={70}
              tickLine={false}
              axisLine={false}
              tick={{ fill: 'var(--color-slate-500)', fontSize: 11 }}
              tickFormatter={(v: number) => shortRate(v, unit)}
              tickCount={4}
              domain={[0, (max: number) => Math.max(max * 1.12, 50_000)]}
            />
            <Tooltip
              content={<ChartTooltip adapters={shown} unit={unit} />}
              cursor={{ stroke: 'var(--color-slate-600)', strokeDasharray: '3 3' }}
              isAnimationActive={false}
            />
            {shown.map((a) => (
              <Area
                key={a.id}
                type="monotone"
                name={a.alias}
                dataKey={(p: HistoryPoint) => p[`d:${a.id}`] ?? 0}
                stroke={adapterColor(a, adapters)}
                strokeWidth={2}
                fill={`url(#net-g-${a.index})`}
                isAnimationActive={false}
                dot={false}
                activeDot={{ r: 3, strokeWidth: 0 }}
              />
            ))}
            <Line
              type="monotone"
              name="Upload"
              dataKey="up"
              stroke="var(--net-up)"
              strokeWidth={1.5}
              strokeDasharray="4 3"
              dot={false}
              activeDot={false}
              isAnimationActive={false}
            />
          </AreaChart>
        </ResponsiveContainer>
      </div>
      <div className="mt-1 flex justify-between pl-[62px] text-[10px] text-slate-500">
        <span>60 s ago</span>
        <span>now</span>
      </div>
    </div>
  )
}

function AdapterSummary({ adapter, all }: { adapter: NetAdapter; all: NetAdapter[] }) {
  const history = useNet((s) => s.history)
  const unit = useNet((s) => s.unit)
  const color = adapterColor(adapter, all)
  const up = adapter.status === 'up'
  const series = history.slice(-30).map((h) => h[`d:${adapter.id}`] ?? 0)
  const latency = formatLatency(adapter.latencyMs)
  return (
    <div className={`rounded-xl border border-edge bg-panel2/60 px-3 pt-3 pb-2 ${up ? '' : 'opacity-60'}`}>
      <div className="flex items-center gap-3">
        <AdapterTile adapter={adapter} color={color} />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <p className="truncate text-sm font-semibold text-white">{adapter.alias}</p>
            {adapter.isDefaultRoute && up && (
              <span className="net-chip shrink-0 border-accent/30 bg-accent/10 !px-1.5 text-accent" title="Carries the system default route">
                <Crown size={10} /> Primary
              </span>
            )}
          </div>
          <p className="mt-0.5 flex items-center gap-1.5 truncate text-[11px] text-slate-500">
            {!up ? (
              adapter.status === 'disabled' ? 'Disabled' : 'Disconnected'
            ) : adapter.internet === 'none' ? (
              <span className="flex items-center gap-1 text-amber-400">
                <GlobeLock size={11} /> No internet
              </span>
            ) : (
              <>
                <Globe size={11} className="shrink-0 text-emerald-400" />
                {latency ?? 'Online'}
                {formatLinkSpeed(adapter.linkSpeedBps) && <span>· {formatLinkSpeed(adapter.linkSpeedBps)}</span>}
              </>
            )}
          </p>
        </div>
        <div className="flex shrink-0 flex-col items-end gap-0.5">
          <Rate value={adapter.rxRate} unit={unit} dir="down" className="text-xs" />
          <Rate value={adapter.txRate} unit={unit} dir="up" className="text-xs" />
        </div>
      </div>
      <Sparkline data={series} color={color} width={300} height={22} className="mt-2 block h-[22px] w-full" />
    </div>
  )
}

export function OverviewTab({ onTab }: { onTab: (t: NetTab) => void }) {
  const apps = useNet((s) => s.apps)
  const adapters = useNet((s) => s.adapters)
  const rules = useNet((s) => s.rules)
  const unit = useNet((s) => s.unit)
  const snapshot = useNet((s) => s.snapshot)
  const setEditingApp = useNet((s) => s.setEditingApp)
  const local = snapshot?.source === 'local'

  const top = useMemo(() => {
    const running = apps.filter((a) => a.running)
    return [...running]
      .sort((a, b) => (local ? b.connections - a.connections : b.rateDown + b.rateUp - (a.rateDown + a.rateUp)))
      .slice(0, 6)
  }, [apps, local])
  const topTotal = Math.max(1, ...top.map((a) => (local ? a.connections : a.rateDown + a.rateUp)))
  const active = rules.filter((r) => r.active)
  const visibleAdapters = adapters.filter((a) => a.kind !== 'loopback')

  return (
    <div className="flex flex-col gap-5">
      <div className="grid gap-5 xl:grid-cols-[minmax(0,1fr)_22rem]">
        <Card className="p-5">
          <CardTitle title="Live throughput" hint="Download per connection · total upload dashed" />
          <div className="mt-4">
            <ThroughputChart />
          </div>
        </Card>
        <Card className="flex flex-col gap-3 p-5">
          <CardTitle
            title="Connections"
            action={
              <button onClick={() => onTab('connections')} className="flex items-center gap-1 text-xs font-medium text-accent hover:underline">
                Manage <ArrowRight size={12} />
              </button>
            }
          />
          <div className="flex flex-col gap-2.5">
            {visibleAdapters.map((a) => (
              <AdapterSummary key={a.id} adapter={a} all={adapters} />
            ))}
            {visibleAdapters.length === 0 && <p className="py-6 text-center text-xs text-slate-500">No network adapters found.</p>}
          </div>
        </Card>
      </div>

      <div className="grid gap-5 lg:grid-cols-2">
        <Card className="p-5">
          <CardTitle
            title="Top apps right now"
            hint={local ? 'By open connections — live speeds need the network engine' : undefined}
            action={
              <button onClick={() => onTab('apps')} className="flex items-center gap-1 text-xs font-medium text-accent hover:underline">
                All apps <ArrowRight size={12} />
              </button>
            }
          />
          <div className="mt-3 flex flex-col">
            {top.map((app) => {
              const v = local ? app.connections : app.rateDown + app.rateUp
              const carriers = app.adapters.map((id) => adapters.find((a) => a.id === id)).filter((a): a is NetAdapter => !!a)
              return (
                <button
                  key={app.id}
                  type="button"
                  onClick={() => setEditingApp(app.id)}
                  className="net-row group -mx-2 flex items-center gap-3 rounded-lg px-2 py-2 text-left"
                >
                  <AppIcon name={app.name} path={app.path} size={30} />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-sm font-medium text-slate-200">{app.name}</span>
                      {carriers.slice(0, 1).map((a) => (
                        <AdapterChip key={a.id} adapter={a} all={adapters} />
                      ))}
                    </div>
                    <div className="mt-1 h-1 overflow-hidden rounded-full bg-slate-800">
                      <div
                        className="h-full rounded-full transition-[width] duration-700 ease-out"
                        style={{ width: `${(v / topTotal) * 100}%`, background: 'var(--net-down)' }}
                      />
                    </div>
                  </div>
                  {local ? (
                    <span className="w-24 text-right text-xs text-slate-400 tabular-nums">{app.connections} conn.</span>
                  ) : (
                    <div className="flex w-36 flex-col items-end">
                      <Rate value={app.rateDown} unit={unit} dir="down" className="text-xs" />
                      <Rate value={app.rateUp} unit={unit} dir="up" className="text-xs" />
                    </div>
                  )}
                </button>
              )
            })}
            {top.length === 0 && (
              <EmptyState icon={<Plug size={18} />} title="No apps online">
                Apps appear here as soon as they open a connection.
              </EmptyState>
            )}
          </div>
        </Card>

        <Card className="p-5">
          <CardTitle
            title="Rules in action"
            action={
              <button onClick={() => onTab('rules')} className="flex items-center gap-1 text-xs font-medium text-accent hover:underline">
                Rules & automation <ArrowRight size={12} />
              </button>
            }
          />
          <div className="mt-3 flex flex-col gap-2">
            {active.map((r) => {
              const d = describeRule(r, adapters, apps)
              const names = (r.activeApps ?? []).map((id) => apps.find((a) => a.id === id)?.name).filter(Boolean)
              return (
                <div key={r.id} className="flex items-start gap-3 rounded-xl border border-accent/25 bg-accent/5 p-3">
                  <span className="mt-1.5 text-accent">
                    <span className="net-pulse" />
                  </span>
                  <div className="min-w-0 flex-1">
                    <p className="text-sm font-semibold text-slate-200">{r.name}</p>
                    <p className="mt-0.5 text-xs text-slate-400">
                      <span className="text-slate-300">{d.then.charAt(0).toUpperCase() + d.then.slice(1)}</span>
                      {names.length > 0 && <> for {names.slice(0, 3).join(', ')}{names.length > 3 ? ` +${names.length - 3}` : ''}</>}
                    </p>
                  </div>
                  {r.lastTriggeredAt && <span className="shrink-0 text-[11px] text-slate-500">since {timeAgo(r.lastTriggeredAt).replace(' ago', '')}</span>}
                </div>
              )
            })}
            {active.length === 0 && (
              <EmptyState
                icon={<Zap size={18} />}
                title={rules.length ? 'No rule is active right now' : 'No rules yet'}
                action={
                  <button
                    onClick={() => onTab('rules')}
                    className="rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50"
                  >
                    {rules.length ? 'View rules' : 'Create a rule'}
                  </button>
                }
              >
                {rules.length
                  ? `${rules.filter((r) => r.enabled).length} enabled rule${rules.filter((r) => r.enabled).length === 1 ? '' : 's'} waiting for their conditions.`
                  : 'Rules switch connections, limits and blocking automatically — e.g. when Steam starts a big download.'}
              </EmptyState>
            )}
          </div>
        </Card>
      </div>
    </div>
  )
}
