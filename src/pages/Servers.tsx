import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import {
  Container,
  DatabaseZap,
  KeyRound,
  Loader2,
  MoreHorizontal,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  Server,
  ShieldCheck,
  SquareTerminal,
  Trash2,
  Unplug,
  Cable,
  Gauge,
} from 'lucide-react'
import { isElectron } from '../lib/ipc'
import { useRemote, useRemoteLive } from '../state/remote'
import { fmtAgo } from '../lib/data-format'
import type { RemoteHost } from '../shared/remote'
import { Btn, Chip, ErrorBox, FlashHost, IconBtn, MenuButton } from '../components/data/ui'
import { EmptyState } from '../components/network/NetUi'
import { HostDialog } from '../components/servers/HostDialog'
import { EnvBadge, StateDot, hostAddress, isAuthError, shortFingerprint, stateLabel } from '../components/servers/bits'
import { deleteHost, openDockerOn, showDatabasesOn } from '../components/servers/actions'

/** Saved SSH servers: status, environment, quick actions. */
export function Servers() {
  useRemoteLive()
  const navigate = useNavigate()
  const hosts = useRemote((s) => s.hosts)
  const loaded = useRemote((s) => s.loaded)
  const error = useRemote((s) => s.error)
  const [editing, setEditing] = useState<RemoteHost | null>(null)
  const [adding, setAdding] = useState(false)
  const [refreshing, setRefreshing] = useState(false)

  const order = { production: 0, staging: 1, development: 2 }
  const sorted = [...hosts].sort((a, b) => order[a.environment] - order[b.environment] || a.name.localeCompare(b.name))

  return (
    <div className="mx-auto flex w-full max-w-[96rem] flex-col gap-5 p-6 pb-12">
      <header className="flex flex-wrap items-start justify-between gap-x-6 gap-y-4">
        <div className="min-w-0 space-y-1.5">
          <h2 className="flex items-center gap-2.5 text-2xl font-bold text-white">
            <Server size={22} className="text-accent" /> Servers
            {!isElectron && (
              <Chip tone="amber" title="Browser preview — simulated SSH hosts">
                Preview data
              </Chip>
            )}
          </h2>
          <p className="max-w-2xl text-sm text-slate-500">
            Remote machines over SSH — live health, systemd services, logs and a terminal; their Docker engines in Containers and their databases in the Explorer, through encrypted tunnels.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <IconBtn
            label="Refresh"
            disabled={refreshing}
            onClick={async () => {
              setRefreshing(true)
              try {
                await useRemote.getState().load()
              } finally {
                setRefreshing(false)
              }
            }}
          >
            <RefreshCw size={15} className={refreshing ? 'animate-spin' : ''} />
          </IconBtn>
          <Btn variant="primary" icon={<Plus size={15} />} onClick={() => setAdding(true)}>
            Add server
          </Btn>
        </div>
      </header>

      {error && !hosts.length ? (
        <ErrorBox title="Couldn’t load servers" detail={error} action={<Btn size="sm" onClick={() => void useRemote.getState().load()}>Try again</Btn>} />
      ) : !loaded ? (
        <div className="grid gap-4 md:grid-cols-2 2xl:grid-cols-3">
          {[0, 1, 2].map((i) => (
            <div key={i} className="skeleton h-56 rounded-xl" />
          ))}
        </div>
      ) : !hosts.length ? (
        <EmptyState
          icon={<Server size={20} />}
          title="No servers yet"
          action={
            <Btn variant="primary" icon={<Plus size={15} />} onClick={() => setAdding(true)}>
              Add your first server
            </Btn>
          }
        >
          Add a VPS or any machine you can reach with SSH. DevFlow verifies its host key, then shows its health, services, Docker containers and databases.
        </EmptyState>
      ) : (
        <div className="grid gap-4 md:grid-cols-2 2xl:grid-cols-3">
          {sorted.map((h) => (
            <HostCard key={h.id} host={h} onEdit={() => setEditing(h)} onOpen={() => navigate(`/servers/${encodeURIComponent(h.id)}`)} />
          ))}
        </div>
      )}

      <HostDialog open={adding || !!editing} host={editing} onClose={() => (setAdding(false), setEditing(null))} onSaved={(h) => adding && navigate(`/servers/${encodeURIComponent(h.id)}`)} />
      <FlashHost />
    </div>
  )
}

function HostCard({ host: h, onEdit, onOpen }: { host: RemoteHost; onEdit: () => void; onOpen: () => void }) {
  const navigate = useNavigate()
  const status = useRemote((s) => s.status[h.id])
  const busy = useRemote((s) => !!s.busy[h.id])
  const isContext = useRemote((s) => s.context === h.id)
  const switching = useRemote((s) => s.switching !== undefined)
  const state = status?.state ?? 'disconnected'
  const connected = state === 'connected'
  const prod = h.environment === 'production'

  return (
    <article
      className={`lift group relative flex flex-col rounded-xl border bg-panel p-4 ${prod ? 'border-rose-500/30' : 'border-edge'}`}
      aria-label={h.name}
    >
      {prod && <span className="absolute inset-y-3 left-0 w-[3px] rounded-r bg-rose-500/70" aria-hidden />}
      <div className="flex items-start gap-3">
        <span className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl ${connected ? 'bg-emerald-500/10 text-emerald-400' : 'bg-panel2 text-slate-500'}`}>
          <Server size={19} />
        </span>
        <div className="min-w-0 flex-1">
          <button type="button" onClick={onOpen} className="flex max-w-full items-center gap-2 text-left">
            <h3 className="truncate text-base font-semibold text-white hover:text-accent">{h.name}</h3>
            <EnvBadge env={h.environment} readOnly={h.readOnly} />
          </button>
          <p className="truncate font-mono text-xs text-slate-500">{hostAddress(h)}</p>
        </div>
        <MenuButton
          ariaLabel={`More actions for ${h.name}`}
          placement="bottom-end"
          className="press flex h-8 w-8 items-center justify-center rounded-lg text-slate-500 hover:bg-panel2 hover:text-slate-200"
          items={() => [
            { label: 'Open dashboard', icon: <Gauge size={13} />, onSelect: onOpen },
            { label: 'Edit…', icon: <Pencil size={13} />, onSelect: onEdit },
            { label: 'SSH terminal', icon: <SquareTerminal size={13} />, onSelect: () => navigate(`/servers/${encodeURIComponent(h.id)}?tab=terminal`) },
            { separator: true },
            { label: 'Remove server…', icon: <Trash2 size={13} />, danger: true, onSelect: () => void deleteHost(h) },
          ]}
        >
          <MoreHorizontal size={16} />
        </MenuButton>
      </div>

      <div className="mt-3 flex items-center gap-2 text-xs">
        <StateDot state={state} />
        <span className={state === 'error' ? 'text-rose-400' : connected ? 'text-emerald-400' : 'text-slate-400'}>{stateLabel(state, status?.latencyMs)}</span>
        {status?.tunnels.length ? (
          <span className="flex items-center gap-1 text-slate-500" title="Open SSH port forwards">
            · <Cable size={11} /> {status.tunnels.length} tunnel{status.tunnels.length > 1 ? 's' : ''}
          </span>
        ) : null}
        {isContext && <Chip tone="accent" className="ml-auto !py-0">Docker context</Chip>}
      </div>
      {state === 'error' && status?.error && (
        <div className="mt-1.5 flex items-start gap-2">
          <p className="line-clamp-2 min-w-0 flex-1 text-[11.5px] leading-snug text-rose-400/90" title={status.error}>
            {status.error}
          </p>
          {isAuthError(status.error) && (
            <Btn size="xs" variant="secondary" icon={<KeyRound size={12} />} onClick={onEdit} className="shrink-0">
              Edit credentials
            </Btn>
          )}
        </div>
      )}

      <dl className="mt-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
        <dt className="text-slate-500">OS</dt>
        <dd className="truncate text-slate-300" title={h.os ?? ''}>
          {h.os ?? <span className="text-slate-500">detected on first connect</span>}
        </dd>
        <dt className="text-slate-500">Docker</dt>
        <dd className="text-slate-300">{h.dockerAvailable == null ? <span className="text-slate-500">unknown</span> : h.dockerAvailable ? 'available' : 'not installed'}</dd>
        <dt className="text-slate-500">Auth</dt>
        <dd className="flex min-w-0 items-center gap-1 text-slate-300">
          <KeyRound size={11} className="shrink-0 text-slate-500" />
          <span className="truncate">{h.auth === 'key' ? (h.keyPath?.split(/[\\/]/).pop() ?? 'key') : h.auth === 'password' ? (h.hasSecret ? 'password (stored)' : 'password (not stored)') : 'SSH agent'}</span>
        </dd>
        <dt className="text-slate-500">Host key</dt>
        <dd className="flex min-w-0 items-center gap-1 font-mono text-[11px] text-slate-400" title={h.hostKeyFingerprint ?? 'not trusted yet'}>
          {h.hostKeyFingerprint ? <ShieldCheck size={11} className="shrink-0 text-emerald-400" /> : null}
          <span className="truncate">{h.hostKeyFingerprint ? shortFingerprint(h.hostKeyFingerprint) : <span className="font-sans text-amber-400">not trusted yet</span>}</span>
        </dd>
        <dt className="text-slate-500">Last seen</dt>
        <dd className="text-slate-300">{connected ? 'now' : h.lastConnectedAt ? fmtAgo(h.lastConnectedAt) : 'never'}</dd>
      </dl>
      {h.tags.length > 0 && (
        <div className="mt-3 flex flex-wrap gap-1">
          {h.tags.map((t) => (
            <span key={t} className="rounded-md bg-panel2 px-1.5 py-0.5 text-[10.5px] text-slate-400">
              #{t}
            </span>
          ))}
        </div>
      )}

      <div className="h-3 shrink-0" aria-hidden />
      <div className="mt-auto flex flex-wrap items-center gap-1.5 border-t border-edge/70 pt-3">
        {connected ? (
          <Btn size="xs" variant="ghost" icon={busy ? <Loader2 size={12} className="animate-spin" /> : <Unplug size={12} />} onClick={() => void useRemote.getState().disconnect(h.id)} disabled={busy}>
            Disconnect
          </Btn>
        ) : (
          <Btn size="xs" variant="primary" icon={busy || state === 'connecting' ? <Loader2 size={12} className="animate-spin" /> : <Plug size={12} />} onClick={() => void useRemote.getState().connect(h.id)} disabled={busy || state === 'connecting'}>
            Connect
          </Btn>
        )}
        <Btn size="xs" variant="secondary" icon={<Gauge size={12} />} onClick={onOpen}>
          Dashboard
        </Btn>
        <Btn size="xs" variant="ghost" icon={<SquareTerminal size={12} />} onClick={() => navigate(`/servers/${encodeURIComponent(h.id)}?tab=terminal`)}>
          Terminal
        </Btn>
        <span className="flex-1" />
        <IconBtn label="Databases on this server" size="sm" onClick={() => showDatabasesOn(h, navigate)}>
          <DatabaseZap size={14} />
        </IconBtn>
        <IconBtn label={h.dockerAvailable === false ? 'No Docker on this server' : 'Open Docker on this server'} size="sm" disabled={h.dockerAvailable === false || switching} onClick={() => void openDockerOn(h, navigate)}>
          <Container size={14} />
        </IconBtn>
      </div>
    </article>
  )
}
