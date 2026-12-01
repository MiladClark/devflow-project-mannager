import { useState } from 'react'
import { useShallow } from 'zustand/react/shallow'
import { useSearchParams } from 'react-router-dom'
import { AlertTriangle, Boxes, Container as ContainerIcon, HardDrive, Layers, Network as NetworkIcon, Plus, RefreshCw, Rows3 } from 'lucide-react'
import { isElectron } from '../lib/ipc'
import { useDocker, useDockerLive } from '../state/docker'
import { useRemote, useRemoteLive } from '../state/remote'
import { DockerContextSwitcher, RemoteContextBanner, RemoteDockerUnavailable } from '../components/containers/ContextSwitcher'
import { Btn, Chip, ErrorBox, FlashHost, IconBtn } from '../components/data/ui'
import { DockerOffline, NewDbContainerDialog, OverviewSkeleton, OverviewStrip } from '../components/containers/Overview'
import { ContainersTab } from '../components/containers/ContainersTab'
import { ImagesTab } from '../components/containers/ImagesTab'
import { VolumesTab } from '../components/containers/VolumesTab'
import { NetworksTab } from '../components/containers/NetworksTab'
import { ComposeTab } from '../components/containers/ComposeTab'

/** `?tab=` values — the sidebar deep-links to these. */
export type ContainersTabId = 'containers' | 'images' | 'volumes' | 'networks' | 'compose'

const TABS: { id: ContainersTabId; label: string; icon: typeof Rows3 }[] = [
  { id: 'containers', label: 'Containers', icon: Rows3 },
  { id: 'images', label: 'Images', icon: Layers },
  { id: 'volumes', label: 'Volumes', icon: HardDrive },
  { id: 'networks', label: 'Networks', icon: NetworkIcon },
  { id: 'compose', label: 'Compose', icon: Boxes },
]

function StatusPill() {
  const overview = useDocker((s) => s.overview)
  const ready = useDocker((s) => s.ready)
  if (!ready) return <span className="skeleton h-7 w-36 rounded-full" />
  const st = overview?.status
  if (!st) return null
  return (
    <span
      className={`flex items-center gap-2 rounded-full border px-3 py-1 text-xs font-semibold ${
        st.running ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-400' : st.installed ? 'border-amber-500/35 bg-amber-500/10 text-amber-400' : 'border-edge bg-panel2 text-slate-400'
      }`}
    >
      {st.running ? <span className="net-pulse !h-1.5 !w-1.5" /> : <span className="inline-block h-1.5 w-1.5 rounded-full bg-current" />}
      {st.running ? `Docker ${st.version ?? ''}`.trim() : st.installed ? 'Engine stopped' : 'Docker not installed'}
    </span>
  )
}

export function Containers() {
  useDockerLive()
  useRemoteLive()
  const remoteHost = useRemote((s) => (s.context ? s.hosts.find((h) => h.id === s.context) : undefined))
  const [params, setParams] = useSearchParams()
  const tabParam = params.get('tab') as ContainersTabId | null
  const tab: ContainersTabId = TABS.some((t) => t.id === tabParam) ? (tabParam as ContainersTabId) : 'containers'
  const ready = useDocker((s) => s.ready)
  const overview = useDocker((s) => s.overview)
  const overviewError = useDocker((s) => s.overviewError)
  const refreshing = useDocker((s) => s.refreshing)
  const refresh = useDocker((s) => s.refresh)
  const counts = useDocker(
    useShallow((s) => ({
    containers: s.loaded.containers ? s.containers.length : null,
    images: s.loaded.images ? s.images.length : null,
    volumes: s.loaded.volumes ? s.volumes.length : null,
    networks: s.loaded.networks ? s.networks.length : null,
    compose: s.loaded.compose ? s.compose.length : null,
    })),
  )
  const [newOpen, setNewOpen] = useState(false)
  const [manualRefresh, setManualRefresh] = useState(false)

  const running = !!overview?.status.running

  function setTab(t: string) {
    setParams(t === 'containers' ? {} : { tab: t }, { replace: true })
  }

  return (
    <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-5 p-6 pb-12">
      <header className="flex flex-wrap items-start justify-between gap-x-6 gap-y-4">
        <div className="min-w-0 space-y-1.5">
          <h2 className="flex items-center gap-2.5 text-2xl font-bold text-white">
            <ContainerIcon size={22} className="text-accent" /> Containers
            {!isElectron && (
              <Chip tone="amber" title="Browser preview — simulated Docker engine">
                Preview data
              </Chip>
            )}
          </h2>
          <p className="max-w-2xl text-sm text-slate-500">
            Every Docker container, image, volume, network and compose project {remoteHost ? <>on <b className="text-slate-300">{remoteHost.name}</b></> : 'on this machine'} — with live stats, logs and shells.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <DockerContextSwitcher />
          <StatusPill />
          <IconBtn
            label="Refresh"
            disabled={manualRefresh || (refreshing && !ready)}
            onClick={async () => {
              setManualRefresh(true)
              try {
                await refresh()
              } finally {
                setManualRefresh(false)
              }
            }}
          >
            <RefreshCw size={15} className={manualRefresh ? 'animate-spin' : ''} />
          </IconBtn>
          <Btn
            variant="primary"
            icon={<Plus size={15} />}
            onClick={() => setNewOpen(true)}
            disabled={!running || !!remoteHost}
            title={remoteHost ? `Quick-create targets this computer — on ${remoteHost.name}, use its compose file or the terminal` : undefined}
          >
            New database container
          </Btn>
        </div>
      </header>

      <RemoteContextBanner />

      {!ready ? (
        <>
          <OverviewSkeleton />
          <div className="skeleton h-80 rounded-xl" />
        </>
      ) : remoteHost && ((overviewError && !overview) || !running) ? (
        <RemoteDockerUnavailable error={overviewError} />
      ) : overviewError && !overview ? (
        <ErrorBox
          title="Couldn’t reach Docker"
          detail={overviewError}
          action={
            <Btn size="sm" icon={<RefreshCw size={13} />} onClick={() => void refresh()}>
              Try again
            </Btn>
          }
        />
      ) : !running ? (
        <DockerOffline />
      ) : (
        <>
          <OverviewStrip tab={tab} onTab={setTab} />
          {overviewError && (
            <p className="flex items-center gap-2 text-xs text-amber-400">
              <AlertTriangle size={13} /> Last refresh failed: {overviewError}
            </p>
          )}
          <nav className="flex gap-6 overflow-x-auto border-b border-edge" role="tablist" aria-label="Docker sections">
            {TABS.map((t) => {
              const Icon = t.icon
              const active = tab === t.id
              const n = counts[t.id]
              return (
                <button
                  key={t.id}
                  role="tab"
                  aria-selected={active}
                  aria-controls={`docker-panel-${t.id}`}
                  onClick={() => setTab(t.id)}
                  className={`net-tab shrink-0 ${active ? 'net-tab-active' : ''}`}
                >
                  <Icon size={15} className={active ? 'text-accent' : ''} />
                  {t.label}
                  {n != null && <span className="rounded-full bg-panel2 px-1.5 py-px text-[11px] font-medium text-slate-400 tabular-nums">{n}</span>}
                </button>
              )
            })}
          </nav>
          <div key={tab} id={`docker-panel-${tab}`} className="animate-fade-in" role="tabpanel">
            {tab === 'containers' ? (
              <ContainersTab onNew={remoteHost ? undefined : () => setNewOpen(true)} />
            ) : tab === 'images' ? (
              <ImagesTab />
            ) : tab === 'volumes' ? (
              <VolumesTab />
            ) : tab === 'networks' ? (
              <NetworksTab />
            ) : (
              <ComposeTab />
            )}
          </div>
        </>
      )}

      <NewDbContainerDialog open={newOpen} onClose={() => setNewOpen(false)} />
      <FlashHost />
    </div>
  )
}
