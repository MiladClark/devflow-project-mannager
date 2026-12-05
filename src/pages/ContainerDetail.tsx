import { useCallback, useEffect, useRef, useState } from 'react'
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import {
  Activity,
  ArrowLeft,
  Box,
  DatabaseZap,
  FileText,
  HardDrive,
  KeyRound,
  Loader2,
  MoreHorizontal,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Square,
  SquareTerminal,
  Tag,
} from 'lucide-react'
import { api, isElectron } from '../lib/ipc'
import { useDocker, useDockerLive, useDockerStats } from '../state/docker'
import { useRemote } from '../state/remote'
import { fmtBytes, fmtPercent } from '../lib/data-format'
import { Btn, Chip, ErrorBox, FlashHost, MenuButton } from '../components/data/ui'
import { EmptyState } from '../components/network/NetUi'
import { ContainerTile, HealthBadge, StateBadge, containerMenuItems, isLive, runContainerAction, shortId } from '../components/containers/bits'
import { EnvPanel, LabelsPanel, MountsPanel, OverviewPanel, ShellPanel } from '../components/containers/DetailPanels'
import { LogsPanel } from '../components/containers/LogsPanel'
import { StatsPanel } from '../components/containers/StatsPanel'
import { RemoteContextBanner } from '../components/containers/ContextSwitcher'
import type { ContainerDetail as Detail } from '../shared/data'

type TabId = 'overview' | 'logs' | 'stats' | 'env' | 'mounts' | 'labels' | 'terminal'
const TABS: { id: TabId; label: string; icon: typeof Box }[] = [
  { id: 'overview', label: 'Overview', icon: Box },
  { id: 'logs', label: 'Logs', icon: FileText },
  { id: 'stats', label: 'Stats', icon: Activity },
  { id: 'env', label: 'Environment', icon: KeyRound },
  { id: 'mounts', label: 'Mounts', icon: HardDrive },
  { id: 'labels', label: 'Labels', icon: Tag },
  { id: 'terminal', label: 'Terminal', icon: SquareTerminal },
]

function LiveNumbers({ id }: { id: string }) {
  useDockerStats()
  const st = useDocker((s) => s.stats[id])
  if (!st) return null
  return (
    <span className="flex items-center gap-3 rounded-lg border border-edge bg-panel px-3 py-1.5 text-xs text-slate-400 tabular-nums">
      <span>
        CPU <span className="font-semibold text-slate-100">{fmtPercent(st.cpuPercent)}</span>
      </span>
      <span className="h-3.5 w-px bg-edge" />
      <span>
        MEM <span className="font-semibold text-slate-100">{fmtBytes(st.memBytes)}</span>
      </span>
      <span className="h-3.5 w-px bg-edge" />
      <span>
        PIDs <span className="font-semibold text-slate-100">{st.pids}</span>
      </span>
    </span>
  )
}

export function ContainerDetail() {
  useDockerLive()
  const { id = '' } = useParams()
  const navigate = useNavigate()
  const [params, setParams] = useSearchParams()
  const tabParam = params.get('tab') as TabId | null
  const tab: TabId = TABS.some((t) => t.id === tabParam) ? (tabParam as TabId) : 'overview'
  const [detail, setDetail] = useState<Detail | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)
  const [gone, setGone] = useState(false)
  const summary = useDocker((s) => s.containers.find((c) => c.id === id || c.id === detail?.id))
  const listLoaded = useDocker((s) => s.loaded.containers)
  const engineUp = useDocker((s) => s.overview?.status.running ?? true)
  const busy = useDocker((s) => (detail ? s.busy[detail.id] : undefined))
  const reqRef = useRef(0)

  const load = useCallback(async () => {
    const seq = ++reqRef.current
    try {
      const d = await api.dockerContainer(id)
      if (seq !== reqRef.current) return
      setDetail(d)
      setError(null)
      setGone(false)
    } catch (e) {
      if (seq !== reqRef.current) return
      const msg = e instanceof Error ? e.message : String(e)
      if (/no such container/i.test(msg)) setGone(true)
      else setError(msg)
    } finally {
      if (seq === reqRef.current) setLoading(false)
    }
  }, [id])

  useEffect(() => {
    setLoading(true)
    setDetail(null)
    setError(null)
    setGone(false)
    void load()
  }, [load])

  // the Docker engine changed (switched elsewhere, or the remote host dropped and
  // the backend fell back to this computer): this id belongs to the old engine
  const ctxKey = useRemote((s) => (s.loaded ? (s.context ?? '') : null))
  const ctxAtMount = useRef(ctxKey)
  useEffect(() => {
    if (ctxKey == null) return
    if (ctxAtMount.current == null) ctxAtMount.current = ctxKey
    else if (ctxKey !== ctxAtMount.current) navigate('/containers', { replace: true })
  }, [ctxKey, navigate])

  // refetch the detail whenever the list reports a change for this container
  const sig = summary ? `${summary.state}|${summary.status}|${summary.health}` : listLoaded ? 'missing' : ''
  useEffect(() => {
    if (!sig) return
    if (sig === 'missing' && detail) {
      setGone(true)
      return
    }
    void load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sig])

  function setTab(t: TabId) {
    setParams(t === 'overview' ? {} : { tab: t }, { replace: true })
  }

  const back = (
    <Link to="/containers" className="inline-flex w-fit items-center gap-1.5 text-xs font-medium text-slate-400 hover:text-accent">
      <ArrowLeft size={13} /> Containers
    </Link>
  )

  if (!engineUp)
    return (
      <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-4 p-6">
        {back}
        <EmptyState icon={<Box size={20} />} title="Docker isn’t running" action={<Btn size="sm" onClick={() => navigate('/containers')}>Go to Containers</Btn>}>
          Start Docker Desktop from the Containers page to inspect this container.
        </EmptyState>
      </div>
    )

  if (gone)
    return (
      <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-4 p-6">
        {back}
        <EmptyState icon={<Box size={20} />} title="This container no longer exists" action={<Btn size="sm" onClick={() => navigate('/containers')}>Back to Containers</Btn>}>
          {detail ? `${detail.name} was removed.` : `No container matches “${id}”.`}
        </EmptyState>
      </div>
    )

  if (loading && !detail)
    return (
      <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-5 p-6">
        {back}
        <div className="flex items-center gap-4">
          <span className="skeleton h-12 w-12 rounded-xl" />
          <div className="space-y-2">
            <span className="skeleton block h-5 w-56" />
            <span className="skeleton block h-3 w-72" />
          </div>
        </div>
        <span className="skeleton h-10 w-full rounded-lg" />
        <div className="grid gap-4 xl:grid-cols-2">
          <span className="skeleton h-56 rounded-xl" />
          <span className="skeleton h-56 rounded-xl" />
        </div>
      </div>
    )

  if (!detail)
    return (
      <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-4 p-6">
        {back}
        <ErrorBox
          title="Couldn’t load the container"
          detail={error}
          action={
            <Btn
              size="sm"
              icon={<RefreshCw size={13} />}
              onClick={() => {
                // show the skeleton while it retries, so the click visibly does something
                setLoading(true)
                void load()
              }}
            >
              Try again
            </Btn>
          }
        />
      </div>
    )

  // the live list is fresher than the detail for state/status/health
  const d: Detail = summary ? { ...detail, state: summary.state, status: summary.status, health: summary.health } : detail
  const live = isLive(d.state)
  const actionMenu = () =>
    containerMenuItems(
      d,
      {
        inDetail: true,
        openDetail: (t) => setTab((t as TabId) ?? 'overview'),
        openExplorer: () => d.sourceId && navigate(`/data?source=${encodeURIComponent(d.sourceId)}`),
      },
      !!busy,
    ).map((it) => (it.key === 'remove' ? { ...it, onSelect: () => void runContainerAction(d, 'remove').then((ok) => ok && navigate('/containers')) } : it))

  return (
    <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-5 p-6 pb-12">
      {back}
      {/* a container on a remote server (possibly production / read-only) must say so here too */}
      <RemoteContextBanner />
      <header className="flex flex-wrap items-start justify-between gap-x-6 gap-y-4">
        <div className="flex min-w-0 items-center gap-4">
          <ContainerTile c={d} size={48} />
          <div className="min-w-0 space-y-1">
            <h2 className="flex flex-wrap items-center gap-2.5 text-2xl font-bold text-white">
              <span className="truncate">{d.name}</span>
              <StateBadge state={d.state} status={d.status} />
              <HealthBadge health={d.health} />
              {!isElectron && <Chip tone="amber">Preview data</Chip>}
            </h2>
            <p className="flex flex-wrap items-center gap-x-2 text-sm text-slate-500">
              <span className="font-mono text-[12.5px] text-slate-400">{d.image}</span>
              <span>·</span>
              <span className="font-mono text-[12px]" title={d.id}>
                {shortId(d.id)}
              </span>
              <span>·</span>
              <span>{d.status}</span>
              {d.composeProject && (
                <>
                  <span>·</span>
                  <Link to="/containers?tab=compose" className="hover:text-accent">
                    {d.composeProject}/{d.composeService}
                  </Link>
                </>
              )}
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {d.state === 'running' && <LiveNumbers id={d.id} />}
          {d.engine && d.sourceId && (
            <Btn variant="secondary" icon={<DatabaseZap size={14} />} onClick={() => navigate(`/data?source=${encodeURIComponent(d.sourceId!)}`)}>
              Open in Explorer
            </Btn>
          )}
          {d.state === 'paused' ? (
            <Btn variant="primary" icon={<Play size={14} />} busy={busy === 'unpause'} disabled={!!busy} onClick={() => void runContainerAction(d, 'unpause')}>
              Resume
            </Btn>
          ) : live ? (
            <>
              <Btn variant="secondary" icon={<Square size={13} />} busy={busy === 'stop'} disabled={!!busy} onClick={() => void runContainerAction(d, 'stop')}>
                Stop
              </Btn>
              <Btn variant="secondary" icon={<Pause size={13} />} busy={busy === 'pause'} disabled={!!busy || d.state !== 'running'} onClick={() => void runContainerAction(d, 'pause')}>
                Pause
              </Btn>
            </>
          ) : (
            <Btn variant="primary" icon={<Play size={14} />} busy={busy === 'start'} disabled={!!busy} onClick={() => void runContainerAction(d, 'start')}>
              Start
            </Btn>
          )}
          <Btn variant="secondary" icon={<RotateCcw size={13} />} busy={busy === 'restart'} disabled={!!busy || d.state === 'paused'} onClick={() => void runContainerAction(d, 'restart')}>
            Restart
          </Btn>
          <MenuButton
            items={actionMenu}
            placement="bottom-end"
            width={220}
            ariaLabel="More container actions"
            title="More actions"
            className="press inline-flex h-9 w-9 items-center justify-center rounded-lg border border-edge text-slate-300 hover:border-accent/50 hover:text-white"
          >
            {busy && busy !== 'start' && busy !== 'stop' && busy !== 'restart' && busy !== 'pause' && busy !== 'unpause' ? <Loader2 size={15} className="animate-spin" /> : <MoreHorizontal size={16} />}
          </MenuButton>
        </div>
      </header>

      {/* seven tabs: tighter spacing when the page is narrow (1100 px window, pinned sidebar) so Terminal isn't cut off behind a scrollbar */}
      <div className="@container">
        <nav className="flex gap-4 overflow-x-auto border-b border-edge @4xl:gap-6" role="tablist" aria-label="Container sections">
          {TABS.map((t) => {
            const Icon = t.icon
            const active = tab === t.id
            const count = t.id === 'env' ? d.env.length : t.id === 'mounts' ? d.mounts.length : t.id === 'labels' ? Object.keys(d.labels).length : null
            return (
              <button key={t.id} role="tab" aria-selected={active} onClick={() => setTab(t.id)} className={`net-tab shrink-0 ${active ? 'net-tab-active' : ''}`}>
                <Icon size={15} className={active ? 'text-accent' : ''} />
                {t.label}
                {count != null && count > 0 && <span className="rounded-full bg-panel2 px-1.5 py-px text-[11px] font-medium text-slate-400 tabular-nums">{count}</span>}
                {t.id === 'logs' && d.state === 'running' && <span className="net-pulse !h-1.5 !w-1.5 text-emerald-400" />}
              </button>
            )
          })}
        </nav>
      </div>

      {/* keyed by container too: revealed secrets, log buffers and shell sessions never carry over to another container */}
      <div key={`${d.id}:${tab}`} className="animate-fade-in" role="tabpanel">
        {tab === 'overview' ? (
          <OverviewPanel d={d} />
        ) : tab === 'logs' ? (
          <LogsPanel id={d.id} name={d.name} running={d.state === 'running' || d.state === 'restarting'} startedAt={d.startedAt} />
        ) : tab === 'stats' ? (
          <StatsPanel id={d.id} running={d.state === 'running'} />
        ) : tab === 'env' ? (
          <EnvPanel d={d} />
        ) : tab === 'mounts' ? (
          <MountsPanel d={d} />
        ) : tab === 'labels' ? (
          <LabelsPanel d={d} />
        ) : (
          <ShellPanel d={d} />
        )}
      </div>
      <FlashHost />
    </div>
  )
}
