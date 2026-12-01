import { useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { Link, useNavigate } from 'react-router-dom'
import { ArrowLeftRight, Check, ChevronDown, Gauge, Loader2, Lock, Monitor, Plug, Server, Settings2, ShieldAlert } from 'lucide-react'
import { useRemote } from '../../state/remote'
import { Btn, Popover } from '../data/ui'
import { EnvBadge, StateDot, hostAddress } from '../servers/bits'

/**
 * One switch at a time (guarded in the remote store, shared with Servers and
 * the Explorer): a slow "connect host A" racing a quick "back to this computer"
 * could otherwise land on whichever answered last, not the user's last choice.
 */
function switchDockerContext(id: string | null): Promise<boolean> {
  return useRemote.getState().setContext(id)
}

const useSwitchBusy = () => useRemote((s) => s.switching !== undefined)

/**
 * Which Docker engine the Containers workspace talks to: this computer or a
 * saved SSH server (connected on demand, Docker socket forwarded).
 */
export function DockerContextSwitcher() {
  const navigate = useNavigate()
  const hosts = useRemote((s) => s.hosts)
  const status = useRemote((s) => s.status)
  const context = useRemote((s) => s.context)
  const [open, setOpen] = useState(false)
  const switching = useSwitchBusy()
  const ref = useRef<HTMLButtonElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const current = context ? hosts.find((h) => h.id === context) : undefined

  // keyboard: the list renders in a portal, so move focus into it (selected option first)
  useEffect(() => {
    if (!open) return
    const t = setTimeout(() => {
      const list = listRef.current
      const opt = list?.querySelector<HTMLElement>('[role="option"][aria-selected="true"]:not(:disabled)') ?? list?.querySelector<HTMLElement>('button:not(:disabled)')
      opt?.focus({ preventScroll: true })
    }, 0)
    return () => clearTimeout(t)
  }, [open])

  function close() {
    // a keyboard user was inside the list: give focus back to the trigger
    const inside = !!listRef.current?.contains(document.activeElement)
    setOpen(false)
    if (inside) ref.current?.focus({ preventScroll: true })
  }

  function onListKey(e: KeyboardEvent) {
    const items = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [])
    if (!items.length) return
    const i = items.indexOf(document.activeElement as HTMLButtonElement)
    const go = (n: number) => {
      e.preventDefault()
      items[(n + items.length) % items.length]?.focus()
    }
    if (e.key === 'ArrowDown') go(i + 1)
    else if (e.key === 'ArrowUp') go(i < 0 ? items.length - 1 : i - 1)
    else if (e.key === 'Home') go(0)
    else if (e.key === 'End') go(items.length - 1)
    else if (e.key === 'Tab') {
      e.preventDefault()
      close()
    }
  }

  async function choose(id: string | null) {
    close()
    if (id === context) return
    await switchDockerContext(id)
  }

  return (
    <>
      <button
        ref={ref}
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-busy={switching}
        className={`press flex h-9 max-w-[20rem] items-center gap-2 rounded-xl border px-3 text-sm transition-colors ${
          current?.environment === 'production' ? 'border-rose-500/40 bg-rose-500/8 hover:border-rose-500/60' : 'border-edge bg-panel hover:border-accent/50'
        }`}
        title="Switch Docker engine"
      >
        {switching ? <Loader2 size={15} className="animate-spin text-accent" /> : current ? <Server size={15} className="text-slate-400" /> : <Monitor size={15} className="text-slate-400" />}
        <span className="truncate font-medium text-slate-200">{current ? current.name : 'This computer'}</span>
        {current && <EnvBadge env={current.environment} readOnly={current.readOnly} size="sm" />}
        {current && <StateDot state={status[current.id]?.state} />}
        <ChevronDown size={14} className={`shrink-0 text-slate-500 transition-transform ${open ? 'rotate-180' : ''}`} />
      </button>
      <Popover open={open} anchor={ref.current} onClose={close} placement="bottom-end" width={330} ignoreRefs={[ref]} role="listbox" ariaLabel="Docker engines">
        <div ref={listRef} className="p-1.5" onKeyDown={onListKey}>
          <p className="px-2.5 pt-1 pb-1.5 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Docker engine</p>
          <button type="button" role="option" aria-selected={!context} disabled={switching} onClick={() => void choose(null)} className="app-menu-item !py-2">
            <span className="app-menu-item-icon">
              <Monitor size={14} />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block text-slate-200">This computer</span>
              <span className="block text-[11px] text-slate-500">Docker Desktop</span>
            </span>
            {!context && <Check size={14} className="text-accent" />}
          </button>
          {hosts.length > 0 && <div className="app-menu-sep" />}
          {hosts.map((h) => {
            const st = status[h.id]?.state
            const noDocker = h.dockerAvailable === false
            return (
              <button
                key={h.id}
                type="button"
                role="option"
                aria-selected={context === h.id}
                disabled={noDocker || switching}
                title={noDocker ? `Docker isn’t installed on ${h.name}` : st === 'connected' ? undefined : 'Connects over SSH first'}
                onClick={() => void choose(h.id)}
                className="app-menu-item !py-2"
              >
                <span className="app-menu-item-icon">
                  <Server size={14} />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5 text-slate-200">
                    <span className="truncate">{h.name}</span>
                    <EnvBadge env={h.environment} readOnly={h.readOnly} size="sm" />
                  </span>
                  <span className="flex items-center gap-1.5 text-[11px] text-slate-500">
                    <StateDot state={st} className="!h-1.5 !w-1.5" />
                    {noDocker ? 'no Docker' : st === 'connected' ? 'connected' : st === 'error' ? 'connection failed' : 'not connected — connects on select'}
                  </span>
                </span>
                {context === h.id ? <Check size={14} className="text-accent" /> : st !== 'connected' && !noDocker ? <Plug size={13} className="text-slate-500" /> : null}
              </button>
            )
          })}
          <div className="app-menu-sep" />
          <button
            type="button"
            onClick={() => {
              close()
              navigate('/servers')
            }}
            className="app-menu-item !py-1.5 !text-[12px] !text-slate-500"
          >
            <span className="app-menu-item-icon">
              <Settings2 size={13} />
            </span>
            {hosts.length ? 'Manage servers…' : 'Add an SSH server…'}
          </button>
        </div>
      </Popover>
    </>
  )
}

/** Shown while Containers manages a remote engine — makes the target unmissable. */
export function RemoteContextBanner() {
  const context = useRemote((s) => s.context)
  const host = useRemote((s) => (context ? s.hosts.find((h) => h.id === context) : undefined))
  const latency = useRemote((s) => (context ? s.status[context]?.latencyMs : null))
  const switching = useSwitchBusy()
  if (!host) return null
  const prod = host.environment === 'production'
  return (
    <div
      className={`flex flex-wrap items-center gap-x-3 gap-y-2 rounded-xl border px-4 py-2.5 text-sm ${
        prod ? 'border-rose-500/35 bg-rose-500/8' : host.environment === 'staging' ? 'border-amber-500/30 bg-amber-500/6' : 'border-accent/30 bg-accent/6'
      }`}
      role="status"
    >
      <Server size={16} className={prod ? 'text-rose-400' : 'text-accent'} />
      <p className="min-w-0 flex-1 text-slate-300">
        Managing Docker on <b className="text-white">{host.name}</b> <span className="font-mono text-xs text-slate-500">{hostAddress(host)}</span> over SSH
        {latency != null && <span className="text-xs text-slate-500"> · {latency} ms</span>}
        {host.readOnly && (
          <span className="ml-2 inline-flex items-center gap-1 text-xs font-semibold text-rose-400">
            <Lock size={11} /> read-only — changes are disabled
          </span>
        )}
      </p>
      <Link to={`/servers/${encodeURIComponent(host.id)}`} className="flex items-center gap-1 text-xs text-slate-400 hover:text-accent">
        <Gauge size={12} /> Server dashboard
      </Link>
      <Btn size="xs" variant="secondary" icon={<ArrowLeftRight size={12} />} disabled={switching} onClick={() => void switchDockerContext(null)}>
        This computer
      </Btn>
    </div>
  )
}

/** The remote engine can't be reached: disconnected host, no Docker, or an SSH error. */
export function RemoteDockerUnavailable({ error }: { error: string | null }) {
  const context = useRemote((s) => s.context)
  const host = useRemote((s) => (context ? s.hosts.find((h) => h.id === context) : undefined))
  const state = useRemote((s) => (context ? s.status[context]?.state : undefined))
  const hostBusy = useRemote((s) => (context ? !!s.busy[context] : false))
  const switching = useSwitchBusy()
  const busy = hostBusy || switching
  if (!host) return null
  const disconnected = state !== 'connected'
  return (
    <div className="flex flex-col items-center gap-4 rounded-2xl border border-dashed border-edge px-6 py-14 text-center">
      <span className={`flex h-14 w-14 items-center justify-center rounded-2xl ${disconnected ? 'bg-panel2 text-slate-500' : 'bg-rose-500/10 text-rose-400'}`}>
        {disconnected ? <Plug size={26} /> : <ShieldAlert size={26} />}
      </span>
      <div className="max-w-md">
        <p className="text-base font-semibold text-white">{disconnected ? `${host.name} isn’t connected` : `Docker on ${host.name} can’t be reached`}</p>
        <p className="mt-1.5 text-sm leading-relaxed text-slate-500">
          {disconnected ? 'Connect over SSH to manage its containers, images and volumes.' : 'DevFlow reached the server, but not its Docker engine.'}
        </p>
        {error && <p className="mt-2 font-mono text-xs break-words text-slate-500 select-text">{error}</p>}
      </div>
      <div className="flex gap-2">
        {disconnected && (
          <Btn variant="primary" icon={busy ? <Loader2 size={14} className="animate-spin" /> : <Plug size={14} />} disabled={busy} onClick={() => void switchDockerContext(host.id)}>
            Connect {host.name}
          </Btn>
        )}
        <Btn variant="secondary" icon={<Monitor size={14} />} disabled={switching} onClick={() => void switchDockerContext(null)}>
          Back to this computer
        </Btn>
      </div>
    </div>
  )
}
