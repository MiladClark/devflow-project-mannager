import { useEffect, useMemo, type ReactNode } from 'react'
import { AlertTriangle, KeyRound, Loader2, Play, Plug, RefreshCw, Server, Unplug } from 'lucide-react'
import { useRemote } from '../../state/remote'
import { useData, useSource } from '../../state/data'
import type { DataSource } from '../../shared/data'
import { engineMeta } from '../../lib/data-format'
import { EngineLogo } from './EngineLogo'
import { Btn } from './ui'
import { startSource } from './actions'

function Center({ children }: { children: ReactNode }) {
  return <div className="flex h-full min-h-[16rem] flex-col items-center justify-center gap-3 p-8 text-center">{children}</div>
}

/**
 * Renders its children once the tab's source is connected; otherwise the
 * right state: missing source, stopped (with Start), connecting, credentials
 * required (Sign in) or a connection error (Retry). Never pops a dialog on its
 * own — restoring tabs after a reload must stay quiet.
 */
export function SourceGate({ sourceId, children }: { sourceId: string; children: (src: DataSource) => ReactNode }) {
  const src = useSource(sourceId)
  const loaded = useData((s) => s.sourcesLoaded)
  const c = useData((s) => s.conn[sourceId])
  const connect = useData((s) => s.connect)
  const host = useRemote((s) => (src?.hostId ? s.hosts.find((h) => h.id === src.hostId) : undefined))
  const hostState = useRemote((s) => (src?.hostId ? (s.status[src.hostId]?.state ?? 'disconnected') : 'connected'))
  const hostBusy = useRemote((s) => (src?.hostId ? !!s.busy[src.hostId] : false))
  const hostDown = !!src?.hostId && hostState !== 'connected'
  // a read-only SSH server makes every database on it read-only — panels gate writes on src.readOnly,
  // so fold the host flag in (the source list only catches up on the next rescan)
  const hostRo = !!host?.readOnly
  const effective = useMemo(() => (src && hostRo && !src.readOnly ? { ...src, readOnly: true } : src), [src, hostRo])

  useEffect(() => {
    if (!src || src.status === 'stopped' || hostDown) return
    if (!c || c.status === 'idle') void connect(sourceId, { interactive: false })
  }, [src, c, sourceId, connect, hostDown])

  if (!loaded) {
    return (
      <Center>
        <Loader2 size={20} className="animate-spin text-slate-500" />
      </Center>
    )
  }
  if (!src) {
    return (
      <Center>
        <Unplug size={26} className="text-slate-600" />
        <div>
          <p className="text-sm font-semibold text-slate-200">This source is no longer available</p>
          <p className="mt-1 max-w-sm text-xs leading-relaxed text-slate-500">The container, service or connection was removed — or Docker isn’t running. Rescan to look again.</p>
        </div>
        <Btn variant="secondary" size="sm" icon={<RefreshCw size={13} />} onClick={() => void useData.getState().loadSources({ rescan: true })}>
          Rescan sources
        </Btn>
      </Center>
    )
  }
  if (hostDown) {
    return (
      <Center>
        <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-panel2 text-slate-500">
          <Server size={20} />
        </span>
        <div>
          <p className="text-sm font-semibold text-slate-200">{host?.name ?? 'The server'} isn’t connected</p>
          <p className="mt-1 max-w-sm text-xs leading-relaxed text-slate-500">
            {src.name} lives on this SSH server. Connect it — DevFlow opens an encrypted tunnel to the database.
          </p>
        </div>
        <Btn
          variant="primary"
          size="sm"
          icon={hostBusy || hostState === 'connecting' ? <Loader2 size={13} className="animate-spin" /> : <Plug size={13} />}
          disabled={hostBusy || hostState === 'connecting'}
          onClick={async () => {
            if (src.hostId && (await useRemote.getState().connect(src.hostId))) {
              await useData.getState().loadSources()
              useData.setState((s) => ({ conn: { ...s.conn, [sourceId]: { status: 'idle' } } }))
            }
          }}
        >
          Connect server
        </Btn>
      </Center>
    )
  }
  if (src.status === 'stopped') {
    return (
      <Center>
        <EngineLogo engine={src.engine} size={40} muted />
        <div>
          <p className="text-sm font-semibold text-slate-200">{src.name} is not running</p>
          <p className="mt-1 max-w-sm text-xs leading-relaxed text-slate-500">
            {src.origin === 'docker' ? `Start the ${src.containerName ?? src.name} container to browse it.` : src.origin === 'service' ? `Start the ${src.serviceName} Windows service to connect.` : 'Start the server to connect.'}
          </p>
        </div>
        {src.canStart && (
          <Btn variant="primary" size="sm" icon={<Play size={13} />} onClick={() => void startSource(src)}>
            Start {src.origin === 'docker' ? 'container' : 'service'}
          </Btn>
        )}
      </Center>
    )
  }
  if (!c || c.status === 'idle' || c.status === 'connecting') {
    return (
      <Center>
        <Loader2 size={20} className="animate-spin text-accent" />
        <p className="text-xs text-slate-500">
          Connecting to {src.name} ({engineMeta(src.engine).label})…
        </p>
      </Center>
    )
  }
  if (c.status === 'auth') {
    return (
      <Center>
        <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-amber-500/10 text-amber-400">
          <KeyRound size={20} />
        </span>
        <div>
          <p className="text-sm font-semibold text-slate-200">Sign in to {src.name}</p>
          <p className="mt-1 max-w-sm text-xs leading-relaxed text-slate-500">{c.error ?? 'The server needs a user name and password.'}</p>
        </div>
        <Btn variant="primary" size="sm" icon={<KeyRound size={13} />} onClick={() => void connect(sourceId, { interactive: true })}>
          Enter credentials
        </Btn>
      </Center>
    )
  }
  if (c.status === 'error') {
    return (
      <Center>
        <AlertTriangle size={24} className="text-rose-400" />
        <div>
          <p className="text-sm font-semibold text-slate-200">Couldn’t connect to {src.name}</p>
          <p className="mt-1 max-w-md font-mono text-xs leading-relaxed break-words text-slate-500 select-text">{c.error}</p>
        </div>
        <Btn
          variant="secondary"
          size="sm"
          icon={<RefreshCw size={13} />}
          onClick={() => {
            useData.setState((s) => ({ conn: { ...s.conn, [sourceId]: { status: 'idle' } } }))
          }}
        >
          Retry
        </Btn>
      </Center>
    )
  }
  return <>{children(effective ?? src)}</>
}
