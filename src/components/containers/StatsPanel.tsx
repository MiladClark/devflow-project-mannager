import type { ReactNode } from 'react'
import { Area, AreaChart, CartesianGrid, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts'
import { Activity, ArrowDown, ArrowUp, Cpu, HardDrive, MemoryStick } from 'lucide-react'
import { fmtBytes, fmtInt, fmtPercent, fmtRate } from '../../lib/data-format'
import { STATS_HISTORY, useDocker, useDockerStats, type StatSample } from '../../state/docker'
import { EmptyState } from '../network/NetUi'
import { UsageBar } from '../data/ui'

interface Series {
  key: keyof StatSample
  label: string
  color: string
  fmt: (v: number) => string
}

function ChartTip({ active, payload, series }: { active?: boolean; payload?: { payload: StatSample }[]; series: Series[] }) {
  if (!active || !payload?.length) return null
  const p = payload[0].payload
  const ago = Math.max(0, Math.round((Date.now() - p.t) / 1000))
  return (
    <div className="app-frost-popover min-w-44 rounded-xl border border-edge px-3 py-2 text-xs shadow-2xl">
      <p className="mb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{ago <= 1 ? 'Now' : `${ago} s ago`}</p>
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

function ChartCard({
  title,
  icon,
  value,
  sub,
  data,
  series,
  yFmt,
  domainMax,
  reference,
}: {
  title: string
  icon: ReactNode
  value: ReactNode
  sub?: ReactNode
  data: StatSample[]
  series: Series[]
  yFmt: (v: number) => string
  domainMax: (max: number) => number
  reference?: { y: number; label: string }
}) {
  const gid = title.replace(/\W/g, '')
  return (
    <section className="flex flex-col rounded-xl border border-edge bg-panel p-4">
      <div className="mb-2 flex items-start justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <span className="flex h-8 w-8 items-center justify-center rounded-lg bg-accent/10 text-accent">{icon}</span>
          <div>
            <h3 className="text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">{title}</h3>
            <p className="text-lg leading-tight font-semibold text-white tabular-nums">{value}</p>
          </div>
        </div>
        {sub && <div className="text-right text-[11px] text-slate-500 tabular-nums">{sub}</div>}
      </div>
      <div className="h-40">
        <ResponsiveContainer width="100%" height="100%">
          <AreaChart data={data} margin={{ top: 6, right: 4, bottom: 0, left: 0 }}>
            <defs>
              {series.map((s) => (
                <linearGradient key={s.key} id={`st-${gid}-${s.key}`} x1="0" x2="0" y1="0" y2="1">
                  <stop offset="0%" stopColor={s.color} stopOpacity={0.32} />
                  <stop offset="100%" stopColor={s.color} stopOpacity={0} />
                </linearGradient>
              ))}
            </defs>
            <CartesianGrid vertical={false} stroke="var(--color-edge)" strokeDasharray="3 4" />
            <XAxis dataKey="t" hide />
            <YAxis
              width={62}
              tickLine={false}
              axisLine={false}
              tick={{ fill: 'var(--color-slate-500)', fontSize: 10.5 }}
              tickFormatter={(v: number) => yFmt(v).replace(/ /g, '\u00a0') /* recharts wraps tick labels at spaces */}
              tickCount={4}
              domain={[0, domainMax]}
            />
            <Tooltip content={<ChartTip series={series} />} cursor={{ stroke: 'var(--color-slate-600)', strokeDasharray: '3 3' }} isAnimationActive={false} />
            {reference && (
              <ReferenceLine
                y={reference.y}
                stroke="var(--color-rose-400)"
                strokeDasharray="4 4"
                strokeOpacity={0.6}
                label={{ value: reference.label, position: 'insideTopRight', fill: 'var(--color-slate-500)', fontSize: 10 }}
              />
            )}
            {series.map((s) => (
              <Area
                key={s.key}
                type="monotone"
                dataKey={s.key}
                name={s.label}
                stroke={s.color}
                strokeWidth={1.8}
                fill={`url(#st-${gid}-${s.key})`}
                isAnimationActive={false}
                dot={false}
                activeDot={{ r: 3, strokeWidth: 0 }}
              />
            ))}
          </AreaChart>
        </ResponsiveContainer>
      </div>
      <div className="mt-1 flex justify-between pl-[58px] text-[10px] text-slate-500">
        <span>{Math.round((STATS_HISTORY * 2) / 60) || 1} min ago</span>
        <span className="flex gap-3">
          {series.length > 1 &&
            series.map((s) => (
              <span key={s.key} className="flex items-center gap-1">
                <span className="h-1.5 w-1.5 rounded-full" style={{ background: s.color }} />
                {s.label}
              </span>
            ))}
        </span>
        <span>now</span>
      </div>
    </section>
  )
}

const shortBytes = (v: number) => (v <= 0 ? '0' : fmtBytes(v, { digits: v >= 1024 * 1024 * 1024 ? 1 : 0 }))
const shortRate = (v: number) => (v <= 0 ? '0' : `${fmtBytes(v, { digits: 0 })}/s`)

/** Live resource charts for one container (fed by the shared 2 s stats poll). */
export function StatsPanel({ id, running }: { id: string; running: boolean }) {
  useDockerStats()
  const stats = useDocker((s) => s.stats[id])
  const hist = useDocker((s) => s.history[id]) ?? []

  if (!running && !stats)
    return (
      <EmptyState icon={<Activity size={20} />} title="No live stats">
        Resource usage is sampled while the container runs. Start it to see CPU, memory, network and disk activity.
      </EmptyState>
    )

  if (!stats || hist.length === 0)
    return (
      <div className="grid gap-4 lg:grid-cols-2">
        {Array.from({ length: 4 }, (_, i) => (
          <div key={i} className="skeleton h-[15.5rem] rounded-xl" />
        ))}
      </div>
    )

  const last = hist[hist.length - 1]
  const memPct = (stats.memBytes / Math.max(1, stats.memLimitBytes)) * 100
  const peakCpu = Math.max(...hist.map((h) => h.cpu))
  const avgCpu = hist.reduce((s, h) => s + h.cpu, 0) / hist.length

  return (
    <div className="flex flex-col gap-4">
      <div className="grid gap-4 lg:grid-cols-2">
        <ChartCard
          title="CPU"
          icon={<Cpu size={16} />}
          value={fmtPercent(stats.cpuPercent)}
          sub={
            <>
              avg {fmtPercent(avgCpu)}
              <br />
              peak {fmtPercent(peakCpu)}
            </>
          }
          data={hist}
          series={[{ key: 'cpu', label: 'CPU', color: 'var(--color-accent)', fmt: (v) => fmtPercent(v, 2) }]}
          yFmt={(v) => `${Math.round(v)}%`}
          domainMax={(max) => Math.max(5, Math.ceil(max * 1.2))}
        />
        <ChartCard
          title="Memory"
          icon={<MemoryStick size={16} />}
          value={
            <>
              {fmtBytes(stats.memBytes)} <span className="text-sm font-medium text-slate-500">/ {fmtBytes(stats.memLimitBytes, { digits: 0 })}</span>
            </>
          }
          sub={
            <div className="w-28">
              <span>{fmtPercent(memPct)} of limit</span>
              <UsageBar className="mt-1" value={memPct / 100} tone={memPct > 85 ? 'rose' : memPct > 60 ? 'amber' : 'accent'} />
            </div>
          }
          data={hist}
          series={[{ key: 'mem', label: 'Memory', color: 'var(--net-wifi)', fmt: (v) => fmtBytes(v) }]}
          yFmt={shortBytes}
          domainMax={(max) => Math.max(max * 1.25, 16 * 1024 * 1024)}
        />
        <ChartCard
          title="Network I/O"
          icon={<Activity size={16} />}
          value={
            <span className="flex items-baseline gap-3 text-base">
              <span className="flex items-center gap-1">
                <ArrowDown size={13} className="text-[var(--net-down)]" />
                {fmtRate(last.rxRate)}
              </span>
              <span className="flex items-center gap-1">
                <ArrowUp size={13} className="text-[var(--net-up)]" />
                {fmtRate(last.txRate)}
              </span>
            </span>
          }
          sub={
            <>
              ↓ {fmtBytes(stats.netRxBytes)} total
              <br />↑ {fmtBytes(stats.netTxBytes)} total
            </>
          }
          data={hist}
          series={[
            { key: 'rxRate', label: 'Received', color: 'var(--net-down)', fmt: fmtRate },
            { key: 'txRate', label: 'Sent', color: 'var(--net-up)', fmt: fmtRate },
          ]}
          yFmt={shortRate}
          domainMax={(max) => Math.max(max * 1.2, 4096)}
        />
        <ChartCard
          title="Block I/O"
          icon={<HardDrive size={16} />}
          value={
            <span className="flex items-baseline gap-3 text-base">
              <span>R {fmtRate(last.readRate)}</span>
              <span>W {fmtRate(last.writeRate)}</span>
            </span>
          }
          sub={
            <>
              read {fmtBytes(stats.blockReadBytes)}
              <br />
              written {fmtBytes(stats.blockWriteBytes)}
            </>
          }
          data={hist}
          series={[
            { key: 'readRate', label: 'Read', color: 'var(--net-ethernet)', fmt: fmtRate },
            { key: 'writeRate', label: 'Write', color: 'var(--net-cellular)', fmt: fmtRate },
          ]}
          yFmt={shortRate}
          domainMax={(max) => Math.max(max * 1.2, 4096)}
        />
      </div>
      <p className="text-xs text-slate-500 tabular-nums">
        {fmtInt(stats.pids)} process{stats.pids === 1 ? '' : 'es'} · sampled every 2 s · {running ? 'live' : 'paused — container is not running'}
      </p>
    </div>
  )
}
