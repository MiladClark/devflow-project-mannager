import { useEffect, useState } from 'react'
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import {
  ArrowLeft,
  Cable,
  Container,
  DatabaseZap,
  Gauge,
  KeyRound,
  ListTree,
  Loader2,
  Lock,
  MoreHorizontal,
  Pencil,
  Plug,
  Rows3,
  ScrollText,
  Server,
  ShieldAlert,
  SquareTerminal,
  Trash2,
  Unplug,
} from 'lucide-react'
import { api } from '../lib/ipc'
import { useRemote, useRemoteLive } from '../state/remote'
import { fmtAgo } from '../lib/data-format'
import { Btn, Chip, FlashHost, MenuButton } from '../components/data/ui'
import { EmptyState } from '../components/network/NetUi'
import { HostDialog } from '../components/servers/HostDialog'
import { EnvBadge, StateDot, hostAddress, isAuthError, shortFingerprint, stateLabel } from '../components/servers/bits'
import { deleteHost, openDockerOn, showDatabasesOn } from '../components/servers/actions'
import { HostTerminal, MetricsPanel, ProcessesPanel, RemoteLogsPanel, ServicesPanel, TunnelsPanel } from '../components/servers/ServerPanels'

type Tab = 'overview' | 'services' | 'processes' | 'logs' | 'tunnels' | 'terminal'
const TABS: { id: Tab; label: string; icon: typeof Gauge; needsConnection: boolean }[] = [
  { id: 'overview', label: 'Overview', icon: Gauge, needsConnection: true },
  { id: 'services', label: 'Services', icon: ListTree, needsConnection: true },
  { id: 'processes', label: 'Processes', icon: Rows3, needsConnection: true },
  { id: 'logs', label: 'Logs', icon: ScrollText, needsConnection: true },
  { id: 'tunnels', label: 'Tunnels', icon: Cable, needsConnection: false },
  { id: 'terminal', label: 'Terminal', icon: SquareTerminal, needsConnection: false },
]

/** One server: live metrics, services, processes, journald, tunnels and an SSH terminal. */
export function ServerDetail() {
  useRemoteLive()
  const { id = '' } = useParams()
  const navigate = useNavigate()
  const [params, setParams] = useSearchParams()
  const host = useRemote((s) => s.hosts.find((h) => h.id === id))
  const loaded = useRemote((s) => s.loaded)
  const status = useRemote((s) => s.status[id])
  const busy = useRemote((s) => !!s.busy[id])
  const isContext = useRemote((s) => s.context === id)
  /** a Docker engine switch in flight (one at a time): its target, undefined = none */
  const switchingTo = useRemote((s) => s.switching)
  const switching = switchingTo !== undefined
  const [editing, setEditing] = useState(false)
  const [units, setUnits] = useState<string[]>([])
  const tabParam = params.get('tab') as Tab | null
  const tab: Tab = TABS.some((t) => t.id === tabParam) ? (tabParam as Tab) : 'overview'
  const state = status?.state ?? 'disconnected'
  const connected = state === 'connected'
  const setTab = (t: Tab) => setParams(t === 'overview' ? {} : { tab: t }, { replace: true })

  // another server (sidebar / back-forward): drop the previous one's units and dialog
  useEffect(() => {
    setUnits([])
    setEditing(false)
  }, [id])

  // unit names for the log filter
  useEffect(() => {
    if (!connected || !id) return
    let alive = true
    api
      .remoteServices(id)
      .then((l) => alive && setUnits(l.map((s) => s.name).sort()))
      .catch(() => {})
    return () => {
      alive = false
    }
  }, [connected, id])

  if (!host) {
    return (
      <div className="mx-auto max-w-3xl p-6">
        {!loaded ? (
          <div className="skeleton h-40 rounded-xl" />
        ) : (
          <EmptyState icon={<Server size={20} />} title="Server not found" action={<Btn onClick={() => navigate('/servers')}>Back to servers</Btn>}>
            It may have been removed.
          </EmptyState>
        )}
      </div>
    )
  }

  const current = TABS.find((t) => t.id === tab)!
  const prod = host.environment === 'production'

  return (
    <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-5 p-6 pb-12">
      <Link to="/servers" className="flex w-fit items-center gap-1.5 text-xs text-slate-500 hover:text-accent">
        <ArrowLeft size={13} /> Servers
      </Link>

      <header className="flex flex-wrap items-start gap-4">
        <span className={`flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl ${connected ? 'bg-emerald-500/10 text-emerald-400' : 'bg-panel2 text-slate-500'}`}>
          <Server size={23} />
        </span>
        <div className="min-w-0 flex-1">
          <h2 className="flex flex-wrap items-center gap-2.5 text-2xl font-bold text-white">
            <span className="truncate">{host.name}</span>
            <EnvBadge env={host.environment} readOnly={host.readOnly} />
            <span className="flex items-center gap-1.5 text-xs font-medium">
              <StateDot state={state} />
              <span className={state === 'error' ? 'text-rose-400' : connected ? 'text-emerald-400' : 'text-slate-400'}>{stateLabel(state, status?.latencyMs)}</span>
            </span>
          </h2>
          <p className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-500">
            <span className="font-mono">{hostAddress(host)}</span>
            {host.os && (
              <>
                <span>·</span>
                <span>{host.os}</span>
              </>
            )}
            <span>·</span>
            <span className="flex items-center gap-1" title={host.hostKeyFingerprint ?? ''}>
              <KeyRound size={11} />
              {host.hostKeyAlgorithm ?? 'host key'} {shortFingerprint(host.hostKeyFingerprint)}
            </span>
            {!connected && host.lastConnectedAt && (
              <>
                <span>·</span>
                <span>last connected {fmtAgo(host.lastConnectedAt)}</span>
              </>
            )}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {connected ? (
            <Btn variant="secondary" size="sm" icon={busy ? <Loader2 size={13} className="animate-spin" /> : <Unplug size={13} />} onClick={() => void useRemote.getState().disconnect(host.id)} disabled={busy}>
              Disconnect
            </Btn>
          ) : (
            <Btn variant="primary" size="sm" icon={busy || state === 'connecting' ? <Loader2 size={13} className="animate-spin" /> : <Plug size={13} />} onClick={() => void useRemote.getState().connect(host.id)} disabled={busy || state === 'connecting'}>
              Connect
            </Btn>
          )}
          <Btn variant="secondary" size="sm" icon={<Container size={13} />} onClick={() => void openDockerOn(host, navigate)} disabled={host.dockerAvailable === false || switching} busy={switchingTo === host.id} title={host.dockerAvailable === false ? 'Docker isn’t installed on this server' : 'Manage this server’s Docker engine in Containers'}>
            {isContext ? 'Docker (active)' : 'Open Docker'}
          </Btn>
          <Btn variant="secondary" size="sm" icon={<DatabaseZap size={13} />} onClick={() => showDatabasesOn(host, navigate)}>
            Databases
          </Btn>
          <MenuButton
            ariaLabel="More actions"
            placement="bottom-end"
            className="press flex h-8 w-8 items-center justify-center rounded-lg border border-edge text-slate-400 hover:text-slate-200"
            items={() => [
              { label: 'Edit server…', icon: <Pencil size={13} />, onSelect: () => setEditing(true) },
              { label: 'SSH terminal', icon: <SquareTerminal size={13} />, onSelect: () => setTab('terminal') },
              { separator: true },
              {
                label: 'Remove server…',
                icon: <Trash2 size={13} />,
                danger: true,
                onSelect: () =>
                  void deleteHost(host).then((ok) => {
                    if (ok) navigate('/servers')
                  }),
              },
            ]}
          >
            <MoreHorizontal size={15} />
          </MenuButton>
        </div>
      </header>

      {prod && host.readOnly && (
        <div className="flex items-start gap-3 rounded-xl border border-rose-500/30 bg-rose-500/6 px-4 py-3 text-sm">
          <Lock size={16} className="mt-0.5 shrink-0 text-rose-400" />
          <p className="text-slate-300">
            <b className="text-rose-400">Production · read-only.</b> DevFlow refuses writes here — database edits, container actions and service control. You can still look at everything and use the
            terminal.{' '}
            <button type="button" className="text-accent hover:underline" onClick={() => setEditing(true)}>
              Change in settings
            </button>
          </p>
        </div>
      )}
      {state === 'error' && status?.error && (
        <div className="flex items-start gap-3 rounded-xl border border-rose-500/30 bg-rose-500/5 px-4 py-3 text-sm">
          <ShieldAlert size={16} className="mt-0.5 shrink-0 text-rose-400" />
          <div className="min-w-0 flex-1">
            <p className="font-medium text-rose-400">{isAuthError(status.error) ? 'Login failed' : 'Couldn’t connect'}</p>
            <p className="mt-0.5 text-xs break-words text-slate-400 select-text">{status.error}</p>
          </div>
          {isAuthError(status.error) ? (
            <div className="flex shrink-0 flex-wrap items-center gap-2">
              <Btn size="sm" variant="primary" icon={<KeyRound size={13} />} onClick={() => setEditing(true)}>
                Edit credentials
              </Btn>
              <Btn size="sm" variant="secondary" onClick={() => void useRemote.getState().connect(host.id)} disabled={busy}>
                Retry
              </Btn>
            </div>
          ) : (
            <Btn size="sm" variant="secondary" onClick={() => void useRemote.getState().connect(host.id)} disabled={busy}>
              Review & retry
            </Btn>
          )}
        </div>
      )}

      <nav className="flex gap-6 overflow-x-auto border-b border-edge" role="tablist" aria-label="Server sections">
        {TABS.map((t) => {
          const Icon = t.icon
          const active = tab === t.id
          return (
            <button key={t.id} role="tab" aria-selected={active} onClick={() => setTab(t.id)} className={`net-tab shrink-0 ${active ? 'net-tab-active' : ''}`}>
              <Icon size={15} className={active ? 'text-accent' : ''} />
              {t.label}
              {t.id === 'tunnels' && status?.tunnels.length ? <span className="rounded-full bg-panel2 px-1.5 py-px text-[11px] text-slate-400 tabular-nums">{status.tunnels.length}</span> : null}
            </button>
          )
        })}
      </nav>

      {/* keyed by server too: panels never show (or act on) the previous server's lists */}
      <div key={`${id}:${tab}`} className="animate-fade-in" role="tabpanel">
        {current.needsConnection && !connected ? (
          <EmptyState
            icon={<Plug size={20} />}
            title={state === 'connecting' ? 'Connecting…' : `Connect to see ${current.label.toLowerCase()}`}
            action={
              state !== 'connecting' && (
                <Btn variant="primary" icon={<Plug size={14} />} onClick={() => void useRemote.getState().connect(host.id)} disabled={busy}>
                  Connect to {host.name}
                </Btn>
              )
            }
          >
            DevFlow reads metrics, services, processes and journald over the SSH connection.
          </EmptyState>
        ) : tab === 'overview' ? (
          <div className="flex flex-col gap-4">
            {isContext && (
              <Chip tone="accent" className="w-fit">
                Containers is managing this server’s Docker engine
              </Chip>
            )}
            <MetricsPanel host={host} connected={connected} />
          </div>
        ) : tab === 'services' ? (
          <ServicesPanel host={host} connected={connected} onTerminal={() => setTab('terminal')} />
        ) : tab === 'processes' ? (
          <ProcessesPanel host={host} connected={connected} />
        ) : tab === 'logs' ? (
          <RemoteLogsPanel host={host} connected={connected} units={units} />
        ) : tab === 'tunnels' ? (
          <TunnelsPanel status={status} />
        ) : (
          <HostTerminal host={host} />
        )}
      </div>

      <HostDialog open={editing} host={host} onClose={() => setEditing(false)} />
      <FlashHost />
    </div>
  )
}
