/**
 * Small shared pieces for the Containers screens: state/health badges, the
 * container tile, port chips and the action/menu logic (with confirmations).
 */
import { useState, type ReactNode } from 'react'
import {
  Box,
  Copy,
  DatabaseZap,
  ExternalLink,
  FileText,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Skull,
  Square,
  SquareTerminal,
  Trash2,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { confirmAction } from '../../state/confirm'
import { notify } from '../../state/notifications'
import { dockerWriteBlocked, useRemote } from '../../state/remote'
import { useDocker, type DockerListKind } from '../../state/docker'
import { EngineLogo } from '../data/EngineLogo'
import { Btn, Chip, copyText, type MenuItemDef } from '../data/ui'
import type { ContainerAction, ContainerState, ContainerSummary, PortBinding } from '../../shared/data'

/** "Try again" for a failed Docker list: spins until the re-fetch answers. */
export function DockerRetryBtn({ kinds, label = 'Try again' }: { kinds?: DockerListKind[]; label?: string }) {
  const [busy, setBusy] = useState(false)
  return (
    <Btn
      size="sm"
      busy={busy}
      disabled={busy}
      icon={<RefreshCw size={13} />}
      onClick={async () => {
        setBusy(true)
        try {
          await useDocker.getState().refresh(kinds)
        } finally {
          setBusy(false)
        }
      }}
    >
      {label}
    </Btn>
  )
}

export const shortId = (id: string) => id.replace(/^sha256:/, '').slice(0, 12)

export const isLive = (s: ContainerState) => s === 'running' || s === 'paused' || s === 'restarting'

/** Docker names anonymous volumes with a 64-hex id; only those are removed by `docker volume prune`. */
export const isAnonymousVolume = (name: string) => /^[a-f0-9]{48,64}$/.test(name)

// ------------------------------------------------------------------ badges

const STATE_LABEL: Record<ContainerState, string> = {
  running: 'Running',
  paused: 'Paused',
  restarting: 'Restarting',
  exited: 'Exited',
  created: 'Created',
  dead: 'Dead',
  removing: 'Removing',
}

/** "Exited (1) 2 hours ago" → exit code 1 */
export function exitCodeOf(status: string): number | null {
  const m = /Exited \((-?\d+)\)/.exec(status)
  return m ? Number(m[1]) : null
}

export function StateBadge({ state, status, compact }: { state: ContainerState; status?: string; compact?: boolean }) {
  const code = state === 'exited' && status ? exitCodeOf(status) : null
  const failed = code != null && code !== 0
  const tone =
    state === 'running'
      ? 'text-emerald-400'
      : state === 'paused' || state === 'restarting' || state === 'removing'
        ? 'text-amber-400'
        : state === 'dead' || failed
          ? 'text-rose-400'
          : 'text-slate-400'
  return (
    <span className={`inline-flex items-center gap-1.5 text-xs font-medium whitespace-nowrap ${tone}`} title={status}>
      {state === 'running' ? (
        <span className="net-pulse !h-1.5 !w-1.5" />
      ) : state === 'restarting' || state === 'removing' ? (
        <Loader2 size={11} className="animate-spin" />
      ) : state === 'paused' ? (
        <Pause size={10} strokeWidth={3} />
      ) : (
        <span className="inline-block h-1.5 w-1.5 rounded-full bg-current opacity-80" />
      )}
      {STATE_LABEL[state]}
      {!compact && code != null && <span className={failed ? 'text-rose-400' : 'text-slate-500'}>({code})</span>}
    </span>
  )
}

export function HealthBadge({ health }: { health: ContainerSummary['health'] }) {
  if (!health) return null
  if (health === 'healthy')
    return (
      <Chip tone="emerald" className="!px-1.5 !py-0 !text-[10.5px]" title="Health check passing">
        healthy
      </Chip>
    )
  if (health === 'unhealthy')
    return (
      <Chip tone="rose" className="!px-1.5 !py-0 !text-[10.5px]" title="Health check failing">
        unhealthy
      </Chip>
    )
  return (
    <Chip tone="amber" className="!px-1.5 !py-0 !text-[10.5px]" title="Health check starting">
      starting
    </Chip>
  )
}

/** Dot for compact lists (compose cards, chips). */
export function StateDot({ state }: { state: ContainerState }) {
  const c =
    state === 'running' ? 'bg-emerald-400' : state === 'paused' || state === 'restarting' ? 'bg-amber-400' : state === 'dead' ? 'bg-rose-400' : 'bg-slate-500'
  return <span className={`inline-block h-2 w-2 shrink-0 rounded-full ${c}`} aria-hidden />
}

export function ContainerTile({ c, size = 30 }: { c: Pick<ContainerSummary, 'engine' | 'state'>; size?: number }) {
  const muted = !isLive(c.state)
  if (c.engine) return <EngineLogo engine={c.engine} size={size} muted={muted} />
  const radius = size >= 32 ? 10 : size >= 22 ? 7 : 5
  return (
    <span
      className={`inline-flex shrink-0 items-center justify-center ${muted ? 'text-slate-500' : 'text-sky-400'}`}
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        background: muted ? 'color-mix(in srgb, var(--color-edge) 45%, transparent)' : 'color-mix(in srgb, currentColor 13%, transparent)',
        boxShadow: muted ? undefined : 'inset 0 0 0 1px color-mix(in srgb, currentColor 24%, transparent)',
      }}
      aria-hidden
    >
      <Box size={Math.round(size * 0.52)} strokeWidth={1.9} />
    </span>
  )
}

// ------------------------------------------------------------------ ports

const NON_HTTP = new Set([5432, 3306, 33060, 6379, 27017, 1025, 25, 587, 5672, 11211, 9042, 1433, 1521])
const HTTP_HINT = new Set([80, 443, 3000, 3001, 4000, 4200, 5000, 5173, 5174, 8000, 8025, 8080, 8081, 8443, 8888, 9000, 9001, 9090, 15672])

export function isHttpPort(p: PortBinding, engine: ContainerSummary['engine']): boolean {
  if (p.hostPort == null || p.protocol !== 'tcp' || engine) return false
  if (NON_HTTP.has(p.containerPort)) return false
  return HTTP_HINT.has(p.containerPort) || HTTP_HINT.has(p.hostPort) || (p.containerPort >= 3000 && p.containerPort < 10000)
}

export function portUrl(p: PortBinding, host = 'localhost'): string {
  const https = p.containerPort === 443 || p.containerPort === 8443
  return `${https ? 'https' : 'http'}://${host.includes(':') ? `[${host}]` : host}:${p.hostPort}`
}

const isLoopback = (ip: string | null) => !!ip && (ip === '::1' || ip.startsWith('127.'))

/**
 * Published ports as chips; web ports open in the browser, others copy `host:port`.
 * On a remote Docker context the ports live on that server, not on localhost.
 */
export function PortChips({ ports, engine, max = 3, live = true }: { ports: PortBinding[]; engine: ContainerSummary['engine']; max?: number; live?: boolean }) {
  const remote = useRemote((s) => (s.context ? s.hosts.find((h) => h.id === s.context) : undefined))
  const host = remote?.host ?? 'localhost'
  const published = ports.filter((p) => p.hostPort != null)
  const unpublished = ports.length - published.length
  if (!ports.length) return <span className="text-xs text-slate-500">—</span>
  const shown = published.slice(0, max)
  const extra = published.length - shown.length
  return (
    <span className="flex flex-wrap items-center gap-1">
      {shown.map((p) => {
        const label = (
          <>
            <span className="text-slate-500">:</span>
            {p.hostPort}
            <span className="text-slate-500">→{p.containerPort}</span>
            {p.protocol !== 'tcp' && <span className="text-slate-500">/{p.protocol}</span>}
          </>
        )
        const http = isHttpPort(p, engine)
        // bound to the server's loopback: only reachable from that server (or through a tunnel)
        const unreachable = !!remote && isLoopback(p.hostIp)
        const addr = `${host}:${p.hostPort}`
        return (
          <button
            key={`${p.hostPort}-${p.containerPort}-${p.protocol}`}
            type="button"
            disabled={http && (!live || unreachable)}
            onClick={(e) => {
              e.stopPropagation()
              if (http) void api.openExternal(portUrl(p, host))
              else void copyText(addr, `Copied ${addr}`)
            }}
            title={
              unreachable
                ? `Bound to ${p.hostIp} on ${remote?.name} — only reachable from the server itself`
                : http
                  ? live
                    ? `Open ${portUrl(p, host)}`
                    : 'Start the container to open it'
                  : `Copy ${addr}`
            }
            className="net-chip press border-edge bg-panel2 font-mono !text-[11px] text-slate-300 tabular-nums transition-colors hover:border-accent/50 hover:text-white disabled:opacity-50"
          >
            {label}
            {http ? <ExternalLink size={10} className="text-slate-500" /> : <Copy size={10} className="text-slate-500" />}
          </button>
        )
      })}
      {extra > 0 && (
        <span className="text-[11px] text-slate-500" title={published.slice(max).map((p) => `${p.hostPort}→${p.containerPort}`).join(', ')}>
          +{extra}
        </span>
      )}
      {published.length === 0 && unpublished > 0 && (
        <span className="text-[11px] text-slate-500" title={ports.map((p) => `${p.containerPort}/${p.protocol}`).join(', ')}>
          {unpublished} internal
        </span>
      )}
    </span>
  )
}

// ------------------------------------------------------------------ actions

/** The Containers workspace targets a production server (read-only ones are refused before this). */
function productionHost() {
  const { context, hosts } = useRemote.getState()
  const h = context ? hosts.find((x) => x.id === context) : undefined
  return h?.environment === 'production' ? h : undefined
}

/** Extra confirmation for disruptive (not otherwise confirmed) actions on a production server; true = go ahead. */
export async function confirmOnProduction(title: string, message: string, confirmLabel: string): Promise<boolean> {
  const prod = productionHost()
  if (!prod) return true
  return confirmAction({ title: `${title} on ${prod.name}?`, message: `${prod.name} is a production server. ${message}`, confirmLabel, variant: 'warning' })
}

/**
 * Runs a container action with the right confirmation:
 * kill → warning, remove → danger (running containers are stopped first);
 * stop / restart / pause too when the engine is a production server.
 * Returns true when the action completed.
 */
export async function runContainerAction(c: Pick<ContainerSummary, 'id' | 'name' | 'state'>, action: ContainerAction): Promise<boolean> {
  if (dockerWriteBlocked()) return false
  const { act } = useDocker.getState()
  const prod = productionHost()
  const onProd = prod ? `${prod.name} is a production server. ` : ''
  if (action === 'stop' || action === 'restart' || action === 'pause') {
    const verb = { stop: 'Stop', restart: 'Restart', pause: 'Pause' }[action]
    const ok = await confirmOnProduction(`${verb} ${c.name}`, `${c.name} stops serving ${action === 'restart' ? 'until it is back up' : 'until it is started again'}.`, verb)
    if (!ok) return false
  }
  if (action === 'kill') {
    const ok = await confirmAction({
      title: `Kill ${c.name}?`,
      message: `${onProd}Sends SIGKILL immediately — the process gets no chance to shut down cleanly. In-flight writes and unsaved data can be lost.`,
      confirmLabel: 'Kill',
      variant: 'warning',
    })
    if (!ok) return false
  }
  if (action === 'remove') {
    const live = isLive(c.state)
    const ok = await confirmAction({
      title: live ? `Stop and remove ${c.name}?` : `Remove ${c.name}?`,
      message: live
        ? `${onProd}The container is still running. It will be stopped and deleted, including its writable layer. Named volumes are kept.`
        : `${onProd}The container and its writable layer are deleted. Named volumes are kept. This cannot be undone.`,
      confirmLabel: live ? 'Stop & remove' : 'Remove',
      variant: 'danger',
    })
    if (!ok) return false
    if (live) {
      const stopped = await act(c.id, c.state === 'paused' ? 'kill' : 'stop', c.name)
      if (!stopped) return false
    }
  }
  const ok = await act(c.id, action, c.name)
  if (ok) {
    const done: Record<ContainerAction, string> = {
      start: 'started',
      stop: 'stopped',
      restart: 'restarted',
      pause: 'paused',
      unpause: 'resumed',
      kill: 'killed',
      remove: 'removed',
    }
    notify(action === 'remove' || action === 'kill' ? 'info' : 'success', `${c.name} ${done[action]}`)
  }
  return ok
}

interface MenuHandlers {
  openDetail?: (tab?: string) => void
  openExplorer?: () => void
  /** container is the one currently shown (detail page hides "Open details") */
  inDetail?: boolean
}

/** The full action list used by the row "more" menu, the context menu and the detail page. */
export function containerMenuItems(c: ContainerSummary, h: MenuHandlers, busy?: boolean): MenuItemDef[] {
  const live = isLive(c.state)
  const items: MenuItemDef[] = []
  if (c.state === 'paused') items.push({ key: 'unpause', label: 'Resume', icon: <Play size={13} />, onSelect: () => void runContainerAction(c, 'unpause'), disabled: busy })
  else if (live) {
    items.push({ key: 'stop', label: 'Stop', icon: <Square size={13} />, onSelect: () => void runContainerAction(c, 'stop'), disabled: busy })
    items.push({ key: 'pause', label: 'Pause', icon: <Pause size={13} />, onSelect: () => void runContainerAction(c, 'pause'), disabled: busy || c.state !== 'running' })
  } else items.push({ key: 'start', label: 'Start', icon: <Play size={13} />, onSelect: () => void runContainerAction(c, 'start'), disabled: busy })
  items.push({ key: 'restart', label: 'Restart', icon: <RotateCcw size={13} />, onSelect: () => void runContainerAction(c, 'restart'), disabled: busy || c.state === 'paused' })
  items.push({ key: 'kill', label: 'Kill', icon: <Skull size={13} />, onSelect: () => void runContainerAction(c, 'kill'), disabled: busy || !live, title: live ? undefined : 'Not running' })
  items.push({ separator: true })
  if (h.openDetail && !h.inDetail) items.push({ key: 'details', label: 'Open details', icon: <Box size={13} />, onSelect: () => h.openDetail?.(), hint: 'Enter' })
  if (h.openDetail) {
    items.push({ key: 'logs', label: 'View logs', icon: <FileText size={13} />, onSelect: () => h.openDetail?.('logs') })
    items.push({
      key: 'term',
      label: 'Open terminal',
      icon: <SquareTerminal size={13} />,
      onSelect: () => h.openDetail?.('terminal'),
      disabled: c.state !== 'running',
      title: c.state !== 'running' ? 'Start the container first' : undefined,
    })
  }
  if (c.engine && c.sourceId && h.openExplorer)
    items.push({ key: 'explorer', label: 'Open in Explorer', icon: <DatabaseZap size={13} />, onSelect: () => h.openExplorer?.() })
  items.push({ key: 'copy', label: 'Copy container ID', icon: <Copy size={13} />, onSelect: () => void copyText(c.id, `Copied ${shortId(c.id)}`) })
  items.push({ key: 'copyname', label: 'Copy name', icon: <Copy size={13} />, onSelect: () => void copyText(c.name, `Copied ${c.name}`) })
  items.push({ separator: true })
  items.push({ key: 'remove', label: live ? 'Stop & remove…' : 'Remove…', icon: <Trash2 size={13} />, danger: true, onSelect: () => void runContainerAction(c, 'remove'), disabled: busy })
  return items
}

/** Labelled key/value row used by overview grids. */
export function Field({ label, children, mono }: { label: string; children: ReactNode; mono?: boolean }) {
  return (
    <>
      <dt className="text-xs text-slate-500">{label}</dt>
      <dd className={`min-w-0 text-[13px] break-words text-slate-200 select-text ${mono ? 'font-mono text-[12px]' : ''}`}>{children}</dd>
    </>
  )
}

// ------------------------------------------------------------------ compose

export type ComposeAction = 'up' | 'down' | 'restart' | 'stop'

/** Compose project actions — `down` is confirmed (it deletes the project's containers and networks). */
export async function runComposeAction(name: string, action: ComposeAction): Promise<boolean> {
  if (dockerWriteBlocked()) return false
  if (action === 'down') {
    const ok = await confirmAction({
      title: `Take down ${name}?`,
      message: `docker compose down stops and deletes every container and network of “${name}”. Named volumes (your data) are kept; run Up to recreate the project.`,
      confirmLabel: 'Down',
      variant: 'danger',
    })
    if (!ok) return false
  }
  if (action === 'stop') {
    const ok = await confirmAction({
      title: `Stop ${name}?`,
      message: `All running containers of “${name}” are stopped. Nothing is deleted.`,
      confirmLabel: 'Stop',
      variant: 'warning',
    })
    if (!ok) return false
  }
  if (action === 'up' || action === 'restart') {
    const ok = await confirmOnProduction(
      action === 'up' ? `docker compose up ${name}` : `Restart ${name}`,
      action === 'up' ? `Changed services of “${name}” are recreated, which restarts them.` : `Every container of “${name}” restarts and stops serving briefly.`,
      action === 'up' ? 'Up' : 'Restart',
    )
    if (!ok) return false
  }
  const st = useDocker.getState()
  const key = `compose:${name}`
  st.setBusy(key, 'compose')
  try {
    const res = await api.dockerComposeAction(name, action)
    if (!res.ok) {
      notify('error', `docker compose ${action} failed`, res.error)
      return false
    }
    const done = { up: 'is up', down: 'was taken down', restart: 'restarted', stop: 'stopped' }[action]
    notify(action === 'down' ? 'info' : 'success', `${name} ${done}`)
    return true
  } catch (e) {
    notify('error', `docker compose ${action} failed`, String(e))
    return false
  } finally {
    st.setBusy(key, undefined)
    void useDocker.getState().refresh()
  }
}
