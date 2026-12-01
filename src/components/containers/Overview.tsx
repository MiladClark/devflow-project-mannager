import { useEffect, useMemo, useRef, useState } from 'react'
import { dockerWriteBlocked } from '../../state/remote'
import { Link, useNavigate } from 'react-router-dom'
import {
  Boxes,
  Brush,
  CheckCircle2,
  Container as ContainerIcon,
  DatabaseZap,
  Eye,
  EyeOff,
  HardDrive,
  Layers,
  Loader2,
  Network,
  Play,
  Plus,
  RefreshCw,
  Sparkles,
  Wrench,
} from 'lucide-react'
import { api, isElectron } from '../../lib/ipc'
import { fmtBytes, fmtInt } from '../../lib/data-format'
import { confirmAction } from '../../state/confirm'
import { notify } from '../../state/notifications'
import { useDocker } from '../../state/docker'
import { LogViewer } from '../LogViewer'
import { EngineLogo } from '../data/EngineLogo'
import { Btn, Dialog, ErrorBox, Menu, type MenuItemDef } from '../data/ui'
import { isAnonymousVolume } from './bits'
import type { DbKind, LogLine } from '../../shared/types'

// ------------------------------------------------------------------ overview strip

function Tile({
  icon,
  label,
  value,
  sub,
  onClick,
  active,
}: {
  icon: React.ReactNode
  label: string
  value: React.ReactNode
  sub?: React.ReactNode
  onClick?: () => void
  active?: boolean
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={`group flex min-w-0 items-center gap-3 rounded-xl border bg-panel px-4 py-3 text-left transition-colors ${
        active ? 'border-accent/45' : 'border-edge hover:border-accent/35'
      }`}
    >
      <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-accent/10 text-accent">{icon}</span>
      <span className="min-w-0">
        <span className="block text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">{label}</span>
        <span className="block truncate text-lg leading-tight font-semibold text-white tabular-nums">{value}</span>
        {sub && <span className="block truncate text-[11px] text-slate-500 tabular-nums">{sub}</span>}
      </span>
    </button>
  )
}

const DISK_PARTS = [
  { key: 'imagesBytes', label: 'Images', color: 'var(--color-accent)' },
  { key: 'containersBytes', label: 'Containers', color: 'var(--net-ethernet)' },
  { key: 'volumesBytes', label: 'Volumes', color: 'var(--net-wifi)' },
  { key: 'buildCacheBytes', label: 'Build cache', color: 'var(--net-cellular)' },
] as const

export function OverviewStrip({ tab, onTab }: { tab: string; onTab: (t: string) => void }) {
  const overview = useDocker((s) => s.overview)
  const containers = useDocker((s) => s.containers)
  const images = useDocker((s) => s.images)
  const volumes = useDocker((s) => s.volumes)
  const refresh = useDocker((s) => s.refresh)
  const [pruneOpen, setPruneOpen] = useState(false)
  const [pruning, setPruning] = useState<string | null>(null)
  const pruneRef = useRef<HTMLButtonElement>(null)

  const disk = overview?.disk ?? null
  const total = disk ? disk.imagesBytes + disk.containersBytes + disk.volumesBytes + disk.buildCacheBytes : 0

  const stopped = containers.filter((c) => c.state === 'exited' || c.state === 'created' || c.state === 'dead')
  const dangling = images.filter((i) => i.dangling && i.containers === 0)
  // `docker volume prune` only deletes unused *anonymous* volumes (the backend never
  // passes all=true) — named volumes hold data and are deleted one by one on the Volumes tab
  const unusedVolumes = volumes.filter((v) => v.usedBy.length === 0 && isAnonymousVolume(v.name))
  const imagesBytes = images.reduce((s, i) => s + i.sizeBytes, 0)
  const volumesBytes = volumes.reduce((s, v) => s + (v.sizeBytes ?? 0), 0)

  async function prune(what: 'containers' | 'images' | 'volumes' | 'build-cache') {
    if (dockerWriteBlocked()) return
    const spec = {
      containers: {
        title: `Remove ${stopped.length} stopped container${stopped.length === 1 ? '' : 's'}?`,
        message: `Deletes every container that isn't running (${stopped.map((c) => c.name).slice(0, 6).join(', ')}${stopped.length > 6 ? '…' : ''}) and their writable layers. Volumes are kept.`,
      },
      images: {
        title: `Remove ${dangling.length} dangling image${dangling.length === 1 ? '' : 's'}?`,
        message: `Untagged <none> images no container uses (${fmtBytes(dangling.reduce((s, i) => s + i.sizeBytes, 0))}) are deleted. Tagged images are kept.`,
      },
      volumes: {
        title: `Remove ${unusedVolumes.length} unused anonymous volume${unusedVolumes.length === 1 ? '' : 's'}?`,
        message: `Anonymous volumes no container references are deleted with all their data (${fmtBytes(unusedVolumes.reduce((s, v) => s + (v.sizeBytes ?? 0), 0))}). Stopped containers count as users; named volumes are kept. This cannot be undone.`,
      },
      'build-cache': {
        title: 'Clear the build cache?',
        message: `All BuildKit cache (${fmtBytes(disk?.buildCacheBytes ?? 0)}) is deleted. The next image builds will be slower.`,
      },
    }[what]
    const ok = await confirmAction({ ...spec, confirmLabel: 'Prune', variant: 'danger' })
    if (!ok) return
    setPruning(what)
    try {
      const res = await api.dockerPrune(what)
      if (res.ok) notify('success', 'Docker pruned', `Reclaimed ${fmtBytes(res.reclaimedBytes ?? 0)}`)
      else notify('error', 'Prune failed', res.error)
    } catch (e) {
      notify('error', 'Prune failed', String(e))
    } finally {
      setPruning(null)
      void refresh()
    }
  }

  const pruneItems: MenuItemDef[] = [
    { heading: true, label: 'Free up space' },
    {
      key: 'c',
      label: 'Stopped containers',
      icon: <ContainerIcon size={13} />,
      hint: stopped.length ? String(stopped.length) : 'none',
      disabled: !stopped.length,
      onSelect: () => void prune('containers'),
    },
    {
      key: 'i',
      label: 'Dangling images',
      icon: <Layers size={13} />,
      hint: dangling.length ? fmtBytes(dangling.reduce((s, i) => s + i.sizeBytes, 0)) : 'none',
      disabled: !dangling.length,
      onSelect: () => void prune('images'),
    },
    {
      key: 'v',
      label: 'Unused anonymous volumes',
      icon: <HardDrive size={13} />,
      hint: unusedVolumes.length ? fmtBytes(unusedVolumes.reduce((s, v) => s + (v.sizeBytes ?? 0), 0)) : 'none',
      disabled: !unusedVolumes.length,
      danger: true,
      onSelect: () => void prune('volumes'),
    },
    {
      key: 'b',
      label: 'Build cache',
      icon: <Brush size={13} />,
      hint: disk?.buildCacheBytes ? fmtBytes(disk.buildCacheBytes) : 'empty',
      disabled: !disk?.buildCacheBytes,
      onSelect: () => void prune('build-cache'),
    },
  ]

  if (!overview) return null
  const running = overview.running
  // sized by the space it gets (pinned sidebar, 1100 px minimum window), not the viewport:
  // narrow → four tiles with the disk card on its own row, wide → one row
  return (
    <div className="@container">
      <div className="grid grid-cols-2 gap-3 @2xl:grid-cols-4 @5xl:grid-cols-[repeat(4,minmax(0,1fr))_minmax(0,1.7fr)]">
        <Tile
          icon={<ContainerIcon size={17} />}
          label="Running"
          value={
            <>
              {running}
              <span className="text-sm font-medium text-slate-500"> / {overview.containers}</span>
            </>
          }
          sub={overview.containers - running > 0 ? `${overview.containers - running} not running` : 'all containers up'}
          onClick={() => onTab('containers')}
          active={tab === 'containers'}
        />
        <Tile icon={<Layers size={17} />} label="Images" value={fmtInt(overview.images)} sub={images.length ? fmtBytes(imagesBytes) : undefined} onClick={() => onTab('images')} active={tab === 'images'} />
        <Tile icon={<HardDrive size={17} />} label="Volumes" value={fmtInt(overview.volumes)} sub={volumes.length ? fmtBytes(volumesBytes) : undefined} onClick={() => onTab('volumes')} active={tab === 'volumes'} />
        <Tile icon={<Network size={17} />} label="Networks" value={fmtInt(overview.networks)} sub="bridge · host · custom" onClick={() => onTab('networks')} active={tab === 'networks'} />

        <div className="col-span-2 flex min-w-0 flex-col justify-center gap-2 rounded-xl border border-edge bg-panel px-4 py-3 @2xl:col-span-4 @5xl:col-span-1">
          <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
            <p className="text-[10.5px] font-semibold tracking-wider whitespace-nowrap text-slate-500 uppercase">
              Disk usage <span className="ml-1 text-xs font-semibold tracking-normal text-white normal-case tabular-nums">{disk ? fmtBytes(total) : '—'}</span>
            </p>
            <div className="flex items-center gap-2">
              {disk && (
                <span className="text-[11px] whitespace-nowrap text-slate-500 tabular-nums">
                  Reclaimable <span className="font-medium text-amber-400">{fmtBytes(disk.reclaimableBytes)}</span>
                </span>
              )}
              <button
                ref={pruneRef}
                type="button"
                onClick={() => setPruneOpen((o) => !o)}
                disabled={!!pruning}
                aria-haspopup="menu"
                aria-expanded={pruneOpen}
                className="press flex h-7 items-center gap-1.5 rounded-md border border-edge px-2 text-[11.5px] font-medium text-slate-300 hover:border-accent/50 hover:text-white disabled:opacity-50"
              >
                {pruning ? <Loader2 size={12} className="animate-spin" /> : <Sparkles size={12} />} Prune
              </button>
              <Menu open={pruneOpen} anchor={pruneRef.current} onClose={() => setPruneOpen(false)} items={pruneItems} placement="bottom-end" width={250} ignoreRefs={[pruneRef]} />
            </div>
          </div>
          <div className="flex h-2 overflow-hidden rounded-full bg-slate-500/15" role="img" aria-label="Disk usage by type">
            {disk &&
              total > 0 &&
              DISK_PARTS.map((p) => {
                const v = disk[p.key]
                if (!v) return null
                return <span key={p.key} style={{ width: `${(v / total) * 100}%`, background: p.color }} title={`${p.label}: ${fmtBytes(v)}`} />
              })}
          </div>
          <div className="flex flex-wrap gap-x-3 gap-y-1">
            {DISK_PARTS.map((p) => (
              <span key={p.key} className="flex items-center gap-1.5 text-[11px] text-slate-400 tabular-nums">
                <span className="h-2 w-2 rounded-sm" style={{ background: p.color }} />
                {p.label} <span className="text-slate-500">{disk ? fmtBytes(disk[p.key]) : '—'}</span>
              </span>
            ))}
          </div>
        </div>
      </div>
    </div>
  )
}

export function OverviewSkeleton() {
  return (
    <div className="@container">
      <div className="grid grid-cols-2 gap-3 @2xl:grid-cols-4 @5xl:grid-cols-[repeat(4,minmax(0,1fr))_minmax(0,1.7fr)]">
        {Array.from({ length: 5 }, (_, i) => (
          <div key={i} className={`skeleton h-[4.25rem] rounded-xl ${i === 4 ? 'col-span-2 @2xl:col-span-4 @5xl:col-span-1' : ''}`} />
        ))}
      </div>
    </div>
  )
}

// ------------------------------------------------------------------ engine offline

export function DockerOffline() {
  const overview = useDocker((s) => s.overview)
  const refresh = useDocker((s) => s.refresh)
  const [launching, setLaunching] = useState(false)
  const [elapsed, setElapsed] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const alive = useRef(true)

  useEffect(
    () => () => {
      alive.current = false
    },
    [],
  )

  const installed = overview?.status.installed ?? false

  async function launch() {
    setLaunching(true)
    setError(null)
    setElapsed(0)
    try {
      const res = await api.dockerLaunch()
      if (!res.ok) {
        setError(res.error ?? 'Docker Desktop could not be started.')
        notify('error', 'Could not start Docker Desktop', res.error)
        return
      }
      const started = Date.now()
      // Docker Desktop boots slowly — poll the engine until it answers (~90 s max)
      while (alive.current && Date.now() - started < 90_000) {
        await new Promise((r) => setTimeout(r, 3000))
        if (!alive.current) return
        setElapsed(Math.round((Date.now() - started) / 1000))
        const st = await api.dockerStatus().catch(() => null)
        if (st?.running) {
          notify('success', 'Docker is ready')
          await refresh()
          return
        }
      }
      if (alive.current) {
        setError('Docker Desktop is taking longer than expected. It may still be starting — refresh in a moment.')
        notify('warn', 'Docker is taking longer than expected', 'Refresh once Docker Desktop finishes starting.')
      }
    } catch (e) {
      setError(String(e))
    } finally {
      if (alive.current) setLaunching(false)
    }
  }

  return (
    <div className="flex flex-col items-center gap-4 rounded-2xl border border-dashed border-edge px-6 py-14 text-center">
      <span className={`flex h-14 w-14 items-center justify-center rounded-2xl ${installed ? 'bg-amber-500/10 text-amber-400' : 'bg-panel2 text-slate-500'}`}>
        <Boxes size={26} />
      </span>
      {installed ? (
        <>
          <div className="max-w-md">
            <p className="text-base font-semibold text-white">The Docker engine isn’t running</p>
            <p className="mt-1.5 text-sm leading-relaxed text-slate-500">
              Docker is installed{overview?.status.version ? ` (v${overview.status.version})` : ''}, but DevFlow can’t reach the engine. Start Docker Desktop to manage
              containers, images, volumes and compose projects here.
            </p>
          </div>
          <div className="flex flex-wrap items-center justify-center gap-2">
            <Btn variant="primary" onClick={launch} busy={launching} icon={<Play size={15} />} disabled={launching}>
              {launching ? `Starting Docker… ${elapsed ? `${elapsed}s` : ''}` : 'Start Docker Desktop'}
            </Btn>
            <Btn variant="secondary" icon={<RefreshCw size={14} />} onClick={() => void refresh()} disabled={launching}>
              Check again
            </Btn>
          </div>
          {launching && (
            <div className="w-full max-w-xs">
              <div className="relative h-1 overflow-hidden rounded-full bg-slate-500/15">
                <span className="absolute inset-y-0 left-0 rounded-full bg-accent transition-[width] duration-700" style={{ width: `${Math.min(96, (elapsed / 60) * 100)}%` }} />
              </div>
              <p className="mt-2 text-[11px] text-slate-500">The engine usually needs 20–60 seconds to come up.</p>
            </div>
          )}
          {!isElectron && <p className="text-[11px] text-slate-500">Preview: the simulated engine starts after ~4 s.</p>}
        </>
      ) : (
        <>
          <div className="max-w-md">
            <p className="text-base font-semibold text-white">Docker isn’t installed</p>
            <p className="mt-1.5 text-sm leading-relaxed text-slate-500">
              Install Docker Desktop for Windows to run databases and services in containers and manage them from this page.
            </p>
          </div>
          <Link
            to="/tools"
            className="press inline-flex h-9 items-center gap-2 rounded-lg bg-accent px-3.5 text-sm font-semibold text-accent-fg hover:bg-cyan-300"
          >
            <Wrench size={15} /> Open App and Tools
          </Link>
        </>
      )}
      {error && <ErrorBox className="w-full max-w-md text-left" title="Docker didn’t start" detail={error} />}
    </div>
  )
}

// ------------------------------------------------------------------ new database container

const NAME_RE = /^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/

function randomPassword() {
  const chars = 'abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789'
  const buf = new Uint32Array(20)
  crypto.getRandomValues(buf)
  return Array.from(buf, (n) => chars[n % chars.length]).join('')
}

export function NewDbContainerDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const navigate = useNavigate()
  const containers = useDocker((s) => s.containers)
  const refresh = useDocker((s) => s.refresh)
  const [kind, setKind] = useState<DbKind>('postgres')
  const [name, setName] = useState('postgres-dev')
  const [port, setPort] = useState('5432')
  const [password, setPassword] = useState('')
  const [showPw, setShowPw] = useState(false)
  const [portFree, setPortFree] = useState<boolean | null>(null)
  const [checking, setChecking] = useState(false)
  const [creating, setCreating] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [lines, setLines] = useState<LogLine[]>([])
  const [created, setCreated] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    setError(null)
    setLines([])
    setCreated(null)
    setCreating(false)
    // a fresh dialog never shows the previous container's password
    setPassword('')
    setShowPw(false)
  }, [open])

  useEffect(() => {
    if (!open) return
    return api.onDockerLog((line) => setLines((l) => [...l.slice(-2000), line]))
  }, [open])

  useEffect(() => {
    if (!open) return
    const n = Number(port)
    if (!Number.isInteger(n) || n < 1 || n > 65535) {
      setPortFree(null)
      return
    }
    let cancelled = false
    setChecking(true)
    const t = setTimeout(async () => {
      try {
        const res = await api.checkPort(n)
        if (!cancelled) setPortFree(res.free)
      } catch {
        if (!cancelled) setPortFree(null)
      } finally {
        if (!cancelled) setChecking(false)
      }
    }, 300)
    return () => {
      cancelled = true
      clearTimeout(t)
    }
  }, [port, open])

  function switchKind(k: DbKind) {
    setKind(k)
    setName(k === 'postgres' ? 'postgres-dev' : 'mysql-dev')
    setPort(k === 'postgres' ? '5432' : '3306')
  }

  const nameTaken = useMemo(() => containers.some((c) => c.name === name.trim()), [containers, name])
  const portNum = Number(port)
  const nameError = !name.trim() ? 'Required' : !NAME_RE.test(name.trim()) ? 'Letters, digits, _ . - only' : nameTaken ? 'A container with this name exists' : null
  const portError = !port ? 'Required' : !Number.isInteger(portNum) || portNum < 1 || portNum > 65535 ? '1–65535' : portFree === false ? 'Port is in use' : null
  const valid = !nameError && !portError && password.length > 0

  async function create() {
    if (!valid) return
    setCreating(true)
    setError(null)
    setLines([])
    try {
      const res = await api.dockerCreateContainer({ kind, name: name.trim(), hostPort: portNum, password })
      if (res.ok) {
        setCreated(name.trim())
        notify('success', 'Database container created', `${name.trim()} on port ${portNum}`)
        void refresh()
      } else {
        setError(res.error ?? 'Failed to create the container')
        notify('error', 'Could not create the container', res.error)
      }
    } catch (e) {
      setError(String(e))
    } finally {
      setCreating(false)
    }
  }

  const engineLabel = kind === 'postgres' ? 'PostgreSQL 16' : 'MySQL 8.4'

  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={creating}
      width={600}
      icon={<DatabaseZap size={17} className="text-accent" />}
      title="New database container"
      description="Runs a fresh database server in Docker with its data in a named volume."
      footer={
        created ? (
          <>
            <Btn variant="secondary" onClick={onClose}>
              Close
            </Btn>
            <Btn
              variant="primary"
              icon={<DatabaseZap size={15} />}
              onClick={() => {
                onClose()
                navigate(`/data?source=${encodeURIComponent(`docker:${created}`)}`)
              }}
            >
              Open in Explorer
            </Btn>
          </>
        ) : (
          <>
            <Btn variant="secondary" onClick={onClose} disabled={creating}>
              Cancel
            </Btn>
            <Btn variant="primary" onClick={create} disabled={!valid || creating} busy={creating} icon={<Plus size={15} />}>
              {creating ? 'Creating… (image pull may take a while)' : `Create ${engineLabel}`}
            </Btn>
          </>
        )
      }
    >
      <div className="flex flex-col gap-4">
        <div className="grid grid-cols-2 gap-2" role="radiogroup" aria-label="Engine">
          {(['postgres', 'mysql'] as DbKind[]).map((k) => (
            <button
              key={k}
              type="button"
              role="radio"
              aria-checked={kind === k}
              disabled={creating || !!created}
              onClick={() => switchKind(k)}
              className={`net-choice ${kind === k ? 'net-choice-active' : ''}`}
            >
              <EngineLogo engine={k} size={30} />
              <span>
                <span className="block text-sm font-semibold text-white">{k === 'postgres' ? 'PostgreSQL 16' : 'MySQL 8.4'}</span>
                <span className="block text-[11px] text-slate-500">{k === 'postgres' ? 'postgres:16 · user postgres' : 'mysql:8.4 · user root'}</span>
              </span>
            </button>
          ))}
        </div>
        <div className="grid gap-3 sm:grid-cols-[minmax(0,1.3fr)_7rem]">
          <label className="block">
            <span className="mb-1 block text-xs font-medium text-slate-400">Container name</span>
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              disabled={creating || !!created}
              spellCheck={false}
              aria-invalid={!!nameError}
              className={`net-input w-full font-mono ${nameError && name ? '!border-rose-500/60' : ''}`}
            />
            {nameError && name && <span className="mt-1 block text-[11px] text-rose-400">{nameError}</span>}
          </label>
          <label className="block">
            <span className="mb-1 flex items-center gap-1.5 text-xs font-medium text-slate-400">
              Host port {checking && <Loader2 size={11} className="animate-spin text-slate-500" />}
              {!checking && portFree === true && <CheckCircle2 size={11} className="text-emerald-400" />}
            </span>
            <input
              value={port}
              onChange={(e) => setPort(e.target.value.replace(/\D/g, '').slice(0, 5))}
              disabled={creating || !!created}
              inputMode="numeric"
              aria-invalid={!!portError}
              className={`net-input w-full font-mono tabular-nums ${portError && port ? '!border-rose-500/60' : ''}`}
            />
            {portError && port && <span className="mt-1 block text-[11px] text-rose-400">{portError}</span>}
          </label>
        </div>
        <label className="block">
          <span className="mb-1 block text-xs font-medium text-slate-400">{kind === 'postgres' ? 'postgres' : 'root'} password</span>
          <div className="flex gap-2">
            <div className="relative flex-1">
              <input
                type={showPw ? 'text' : 'password'}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                disabled={creating || !!created}
                spellCheck={false}
                autoComplete="new-password"
                className="net-input w-full !pr-9 font-mono"
              />
              <button
                type="button"
                onClick={() => setShowPw((s) => !s)}
                className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-slate-500 hover:text-slate-200"
                aria-label={showPw ? 'Hide password' : 'Show password'}
              >
                {showPw ? <EyeOff size={14} /> : <Eye size={14} />}
              </button>
            </div>
            <Btn
              variant="secondary"
              size="md"
              onClick={() => {
                setPassword(randomPassword())
                setShowPw(true)
              }}
              disabled={creating || !!created}
              icon={<Sparkles size={14} />}
            >
              Generate
            </Btn>
          </div>
          <span className="mt-1 block text-[11px] text-slate-500">Stored in the container’s environment — Explorer picks it up automatically.</span>
        </label>
        {error && <ErrorBox title="Container wasn’t created" detail={error} />}
        {created && (
          <div className="flex items-center gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2.5 text-sm text-emerald-300">
            <CheckCircle2 size={15} /> {created} is running on localhost:{portNum}.
          </div>
        )}
        {(creating || lines.length > 0) && <LogViewer lines={lines} height="h-44" />}
      </div>
    </Dialog>
  )
}
