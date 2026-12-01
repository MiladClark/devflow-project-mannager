import { useEffect, useMemo, useState, type KeyboardEvent, type MouseEvent } from 'react'
import { dockerWriteBlocked } from '../../state/remote'
import { Link, useNavigate } from 'react-router-dom'
import {
  ArrowDown,
  ArrowDownToLine,
  ArrowUp,
  ChevronRight,
  Container as ContainerIcon,
  FolderKanban,
  Layers,
  Loader2,
  MoreHorizontal,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  SearchX,
  Square,
  Trash2,
  X,
} from 'lucide-react'
import { useApp } from '../../state/store'
import { useDocker, useDockerStats } from '../../state/docker'
import { confirmAction } from '../../state/confirm'
import { notify } from '../../state/notifications'
import { fmtBytes, fmtPercent, readJson, writeJson } from '../../lib/data-format'
import { EmptyState, Segmented, Sparkline } from '../network/NetUi'
import { Btn, ErrorBox, IconBtn, MenuButton, SearchInput, UsageBar, useContextMenu } from '../data/ui'
import {
  ContainerTile,
  HealthBadge,
  PortChips,
  confirmOnProduction,
  StateBadge,
  containerMenuItems,
  isLive,
  runComposeAction,
  runContainerAction,
  shortId,
  type ComposeAction,
} from './bits'
import type { ContainerStats, ContainerSummary } from '../../shared/data'

type Filter = 'all' | 'running' | 'stopped' | 'databases' | 'compose'
type SortKey = 'state' | 'name' | 'cpu' | 'mem' | 'created'

const COLLAPSE_KEY = 'devflow-containers-collapsed'
const STANDALONE = '\u0000standalone'

/**
 * Narrow tables (the 1100 px minimum window, pinned sidebar) drop the Status column — it repeats
 * State + health — so the row actions stay on screen instead of behind a horizontal scroll.
 */
const COLS =
  'grid items-center gap-x-3 grid-cols-[1.5rem_minmax(0,2fr)_6.5rem_minmax(7.5rem,1.2fr)_5.75rem_6.5rem_6.5rem] @min-[62rem]:grid-cols-[1.5rem_minmax(0,2.2fr)_7.5rem_minmax(0,1.5fr)_7.25rem_8.5rem_7rem_6.5rem]'
const WIDE_ONLY = 'hidden @min-[62rem]:block'

/** memory used / limit; a 0 limit (unknown) reads as 0 instead of Infinity */
const memRatio = (st: ContainerStats) => st.memBytes / Math.max(1, st.memLimitBytes)

/** "Up 5 hours (healthy)" → "Up 5 hours"; "Exited (0) 3 days ago" → "3 days ago" */
function statusText(c: ContainerSummary): string {
  const s = c.status.replace(/\s*\((healthy|unhealthy|health: starting|Paused)\)\s*$/i, '')
  if (c.state === 'exited') return s.replace(/^Exited \(-?\d+\)\s*/, '') || s
  return s
}

function Checkbox({ checked, indeterminate, onChange, label }: { checked: boolean; indeterminate?: boolean; onChange: () => void; label: string }) {
  return (
    <input
      type="checkbox"
      aria-label={label}
      checked={checked}
      ref={(el) => {
        if (el) el.indeterminate = !!indeterminate && !checked
      }}
      onChange={onChange}
      onClick={(e) => e.stopPropagation()}
      className="h-3.5 w-3.5 cursor-pointer rounded accent-[var(--color-accent)]"
    />
  )
}

/** `onNew` is omitted on a remote engine — quick-create only targets this computer. */
export function ContainersTab({ onNew }: { onNew?: () => void }) {
  useDockerStats()
  const navigate = useNavigate()
  const projects = useApp((s) => s.projects)
  const containers = useDocker((s) => s.containers)
  const compose = useDocker((s) => s.compose)
  const loaded = useDocker((s) => s.loaded.containers)
  const error = useDocker((s) => s.errors.containers)
  const stats = useDocker((s) => s.stats)
  const history = useDocker((s) => s.history)
  const busy = useDocker((s) => s.busy)
  const refresh = useDocker((s) => s.refresh)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<Filter>('all')
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 }>({ key: 'state', dir: 1 })
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [collapsed, setCollapsed] = useState<string[]>(() => readJson<string[]>(COLLAPSE_KEY, []))
  const [bulkBusy, setBulkBusy] = useState<string | null>(null)
  const ctx = useContextMenu()

  // drop selections that no longer exist
  useEffect(() => {
    setSelected((sel) => {
      const ids = new Set(containers.map((c) => c.id))
      const next = new Set([...sel].filter((id) => ids.has(id)))
      return next.size === sel.size ? sel : next
    })
  }, [containers])

  const counts = useMemo(
    () => ({
      all: containers.length,
      running: containers.filter((c) => isLive(c.state)).length,
      stopped: containers.filter((c) => !isLive(c.state)).length,
      databases: containers.filter((c) => c.engine).length,
      compose: containers.filter((c) => c.composeProject).length,
    }),
    [containers],
  )

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase()
    // ":5432" or "5432" matches published / container ports
    const portQ = /^:?\d+$/.test(q) ? q.replace(/^:/, '') : null
    const list = containers.filter((c) => {
      if (filter === 'running' && !isLive(c.state)) return false
      if (filter === 'stopped' && isLive(c.state)) return false
      if (filter === 'databases' && !c.engine) return false
      if (filter === 'compose' && !c.composeProject) return false
      if (!q) return true
      return (
        c.name.toLowerCase().includes(q) ||
        c.image.toLowerCase().includes(q) ||
        c.id.startsWith(q) ||
        (c.composeProject ?? '').toLowerCase().includes(q) ||
        (c.composeService ?? '').toLowerCase().includes(q) ||
        (c.engine ?? '').includes(q) ||
        (portQ !== null && c.ports.some((p) => String(p.hostPort ?? '').startsWith(portQ) || String(p.containerPort).startsWith(portQ)))
      )
    })
    const rank = (c: ContainerSummary) => (c.state === 'running' ? 0 : c.state === 'restarting' ? 1 : c.state === 'paused' ? 2 : 3)
    const val = (c: ContainerSummary): number | string => {
      switch (sort.key) {
        case 'name':
          return c.name.toLowerCase()
        case 'cpu':
          return stats[c.id]?.cpuPercent ?? -1
        case 'mem':
          return stats[c.id]?.memBytes ?? -1
        case 'created':
          return c.createdAt
        case 'state':
          return rank(c)
      }
    }
    return [...list].sort((a, b) => {
      const va = val(a)
      const vb = val(b)
      const cmp = va < vb ? -1 : va > vb ? 1 : 0
      return cmp * sort.dir || a.name.localeCompare(b.name)
    })
  }, [containers, filter, query, sort, stats])

  const groups = useMemo(() => {
    const map = new Map<string, ContainerSummary[]>()
    for (const c of visible) {
      const key = c.composeProject ?? STANDALONE
      if (!map.has(key)) map.set(key, [])
      map.get(key)!.push(c)
    }
    return [...map.entries()].sort(([a], [b]) => (a === STANDALONE ? 1 : b === STANDALONE ? -1 : a.localeCompare(b)))
  }, [visible])

  function toggleGroup(key: string) {
    setCollapsed((cur) => {
      const next = cur.includes(key) ? cur.filter((k) => k !== key) : [...cur, key]
      writeJson(COLLAPSE_KEY, next)
      return next
    })
  }

  function toggleSel(id: string) {
    setSelected((s) => {
      const n = new Set(s)
      if (n.has(id)) n.delete(id)
      else n.add(id)
      return n
    })
  }

  const allVisibleSelected = visible.length > 0 && visible.every((c) => selected.has(c.id))
  const someSelected = visible.some((c) => selected.has(c.id))
  const selection = containers.filter((c) => selected.has(c.id))

  function setSortKey(key: SortKey) {
    setSort((s) => (s.key === key ? { key, dir: s.dir === 1 ? -1 : 1 } : { key, dir: key === 'cpu' || key === 'mem' || key === 'created' ? -1 : 1 }))
  }

  const openDetail = (c: ContainerSummary, tab?: string) => navigate(`/containers/${c.id}${tab ? `?tab=${tab}` : ''}`)
  const openExplorer = (c: ContainerSummary) => c.sourceId && navigate(`/data?source=${encodeURIComponent(c.sourceId)}`)
  const menuFor = (c: ContainerSummary) => containerMenuItems(c, { openDetail: (t) => openDetail(c, t), openExplorer: () => openExplorer(c) }, !!busy[c.id])

  async function bulk(action: 'start' | 'stop' | 'restart' | 'remove') {
    if (dockerWriteBlocked()) return
    const targets =
      action === 'start'
        ? selection.filter((c) => !isLive(c.state))
        : action === 'stop'
          ? selection.filter((c) => isLive(c.state))
          : action === 'restart'
            ? selection.filter((c) => c.state !== 'paused')
            : selection
    if (!targets.length) {
      notify('info', `Nothing to ${action}`, action === 'start' ? 'All selected containers are already running.' : action === 'stop' ? 'None of the selected containers is running.' : undefined)
      return
    }
    if (action === 'remove' || action === 'stop') {
      const live = targets.filter((c) => isLive(c.state)).length
      const ok = await confirmAction({
        title: action === 'remove' ? `Remove ${targets.length} container${targets.length === 1 ? '' : 's'}?` : `Stop ${targets.length} container${targets.length === 1 ? '' : 's'}?`,
        message:
          action === 'remove'
            ? `${targets.map((c) => c.name).join(', ')} will be deleted with their writable layers${live ? ` (${live} running — stopped first)` : ''}. Named volumes are kept.`
            : `${targets.map((c) => c.name).join(', ')} will be stopped.`,
        confirmLabel: action === 'remove' ? 'Remove' : 'Stop',
        variant: action === 'remove' ? 'danger' : 'warning',
      })
      if (!ok) return
    }
    if (action === 'restart') {
      const ok = await confirmOnProduction(`Restart ${targets.length} container${targets.length === 1 ? '' : 's'}`, `${targets.map((c) => c.name).join(', ')} stop serving until they are back up.`, 'Restart')
      if (!ok) return
    }
    setBulkBusy(action)
    const act = useDocker.getState().act
    let failed = 0
    await Promise.all(
      targets.map(async (c) => {
        if (action === 'remove' && isLive(c.state)) {
          const ok = await act(c.id, c.state === 'paused' ? 'kill' : 'stop', c.name)
          if (!ok) {
            failed++
            return
          }
        }
        const ok = await act(c.id, action, c.name)
        if (!ok) failed++
      }),
    )
    setBulkBusy(null)
    const done = targets.length - failed
    if (done) notify('success', `${done} container${done === 1 ? '' : 's'} ${{ start: 'started', stop: 'stopped', restart: 'restarted', remove: 'removed' }[action]}`)
    if (action === 'remove') setSelected(new Set())
  }

  function onRowKey(e: KeyboardEvent<HTMLDivElement>, c: ContainerSummary) {
    if (e.target !== e.currentTarget) return
    if (e.key === 'Enter') {
      e.preventDefault()
      openDetail(c)
    } else if (e.key === ' ') {
      e.preventDefault()
      toggleSel(c.id)
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      const rows = Array.from(document.querySelectorAll<HTMLElement>('[data-ctr-row]'))
      const i = rows.indexOf(e.currentTarget)
      rows[e.key === 'ArrowDown' ? Math.min(rows.length - 1, i + 1) : Math.max(0, i - 1)]?.focus()
    } else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
      e.preventDefault()
      const r = e.currentTarget.getBoundingClientRect()
      ctx.open({ clientX: r.left + 48, clientY: r.top + r.height / 2 }, menuFor(c))
    }
  }

  const sortHead = (k: SortKey, label: string) => (
    <button
      type="button"
      onClick={() => setSortKey(k)}
      className={`flex items-center gap-1 text-[10.5px] font-semibold tracking-wider uppercase transition-colors hover:text-slate-200 ${
        sort.key === k ? 'text-slate-200' : 'text-slate-500'
      }`}
      aria-label={`Sort by ${label}${sort.key === k ? (sort.dir === 1 ? ', ascending' : ', descending') : ''}`}
    >
      {label}
      {sort.key === k && (sort.dir === 1 ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
    </button>
  )

  if (error && !containers.length)
    return (
      <ErrorBox
        title="Couldn’t list containers"
        detail={error}
        action={
          <Btn size="sm" icon={<RefreshCw size={13} />} onClick={() => void refresh()}>
            Try again
          </Btn>
        }
      />
    )

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2.5">
        <SearchInput value={query} onChange={setQuery} placeholder="Search name, image, port, project…" className="w-72" ariaLabel="Search containers" />
        <Segmented
          size="sm"
          ariaLabel="Filter containers"
          value={filter}
          onChange={setFilter}
          options={(
            [
              ['all', 'All'],
              ['running', 'Running'],
              ['stopped', 'Stopped'],
              ['databases', 'Databases'],
              ['compose', 'Compose'],
            ] as [Filter, string][]
          ).map(([id, label]) => ({
            id,
            label: (
              <>
                {label}
                <span className="text-slate-500 tabular-nums">{counts[id]}</span>
              </>
            ),
          }))}
        />
        <div className="ml-auto flex items-center gap-2">
          {selection.length > 0 ? (
            <div className="flex animate-fade-in items-center gap-1 rounded-lg border border-accent/30 bg-accent/5 py-0.5 pr-1 pl-2.5">
              <span className="mr-1 text-xs font-medium text-slate-200 tabular-nums">{selection.length} selected</span>
              <Btn size="xs" variant="ghost" icon={<Play size={12} />} onClick={() => void bulk('start')} busy={bulkBusy === 'start'} disabled={!!bulkBusy}>
                Start
              </Btn>
              <Btn size="xs" variant="ghost" icon={<Square size={12} />} onClick={() => void bulk('stop')} busy={bulkBusy === 'stop'} disabled={!!bulkBusy}>
                Stop
              </Btn>
              <Btn size="xs" variant="ghost" icon={<RotateCcw size={12} />} onClick={() => void bulk('restart')} busy={bulkBusy === 'restart'} disabled={!!bulkBusy}>
                Restart
              </Btn>
              <Btn size="xs" variant="danger-soft" icon={<Trash2 size={12} />} onClick={() => void bulk('remove')} busy={bulkBusy === 'remove'} disabled={!!bulkBusy}>
                Remove
              </Btn>
              <IconBtn label="Clear selection" size="sm" onClick={() => setSelected(new Set())}>
                <X size={13} />
              </IconBtn>
            </div>
          ) : (
            <span className="text-xs text-slate-500 tabular-nums">
              {visible.length === containers.length ? `${containers.length} containers` : `${visible.length} of ${containers.length}`}
            </span>
          )}
        </div>
      </div>

      <div className="@container overflow-x-auto rounded-xl border border-edge bg-panel">
        <div className="min-w-[46rem]" aria-label="Containers">
          <div className={`${COLS} border-b border-edge px-4 py-2.5`}>
            <Checkbox
              label="Select all visible containers"
              checked={allVisibleSelected}
              indeterminate={someSelected}
              onChange={() => setSelected(allVisibleSelected ? new Set() : new Set(visible.map((c) => c.id)))}
            />
            {sortHead('name', 'Name')}
            {sortHead('state', 'State')}
            <span className="text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">Ports</span>
            {sortHead('cpu', 'CPU')}
            {sortHead('mem', 'Memory')}
            <span className={`${WIDE_ONLY} text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase`}>Status</span>
            <span className="text-right text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">Actions</span>
          </div>

          {!loaded ? (
            <div className="flex flex-col">
              {Array.from({ length: 6 }, (_, i) => (
                <div key={i} className={`${COLS} border-b border-edge/60 px-4 py-3 last:border-0`}>
                  <span className="skeleton h-3.5 w-3.5 rounded" />
                  <span className="flex items-center gap-3">
                    <span className="skeleton h-8 w-8 rounded-lg" />
                    <span className="flex-1 space-y-1.5">
                      <span className="skeleton block h-3 w-32" />
                      <span className="skeleton block h-2.5 w-24" />
                    </span>
                  </span>
                  <span className="skeleton h-3 w-16" />
                  <span className="skeleton h-5 w-24 rounded-full" />
                  <span className="skeleton h-4 w-20" />
                  <span className="skeleton h-4 w-24" />
                  <span className={`${WIDE_ONLY} skeleton h-3 w-16`} />
                  <span className="skeleton ml-auto h-6 w-20" />
                </div>
              ))}
            </div>
          ) : containers.length === 0 ? (
            <div className="p-6">
              <EmptyState
                icon={<ContainerIcon size={20} />}
                title="No containers yet"
                action={
                  onNew && (
                    <Btn variant="primary" size="sm" icon={<Plus size={14} />} onClick={onNew}>
                      New database container
                    </Btn>
                  )
                }
              >
                {onNew ? (
                  <>
                    Create a PostgreSQL or MySQL container here, or run <span className="font-mono">docker compose up</span> in a project — containers show up automatically.
                  </>
                ) : (
                  <>
                    Run <span className="font-mono">docker compose up</span> or <span className="font-mono">docker run</span> on the server — containers show up automatically.
                  </>
                )}
              </EmptyState>
            </div>
          ) : visible.length === 0 ? (
            <div className="p-6">
              <EmptyState
                icon={<SearchX size={20} />}
                title="No containers match"
                action={
                  <Btn
                    size="sm"
                    onClick={() => {
                      setQuery('')
                      setFilter('all')
                    }}
                  >
                    Clear filters
                  </Btn>
                }
              >
                Nothing matches {query ? `“${query}”` : 'this filter'}.
              </EmptyState>
            </div>
          ) : (
            groups.map(([key, rows]) => {
              const isStandalone = key === STANDALONE
              const isCollapsed = collapsed.includes(key)
              const proj = isStandalone ? null : compose.find((p) => p.name === key)
              const devflow = proj?.projectId ? projects.find((p) => p.id === proj.projectId) : null
              const all = isStandalone ? rows : containers.filter((c) => c.composeProject === key)
              const up = all.filter((c) => c.state === 'running').length
              const groupBusy = !!busy[`compose:${key}`]
              const groupSel = rows.every((c) => selected.has(c.id))
              const composeBtn = (action: ComposeAction, label: string, icon: React.ReactNode, danger?: boolean) => (
                <IconBtn
                  label={`${label} ${key}`}
                  size="sm"
                  tone={danger ? 'danger' : undefined}
                  disabled={groupBusy}
                  onClick={(e: MouseEvent) => {
                    e.stopPropagation()
                    void runComposeAction(key, action)
                  }}
                >
                  {icon}
                </IconBtn>
              )
              return (
                <div key={key} role="group" aria-label={isStandalone ? 'Standalone containers' : `Compose project ${key}`}>
                  {(groups.length > 1 || !isStandalone) && (
                    <div className="flex items-center gap-2.5 border-b border-edge bg-panel2/40 px-4 py-1.5">
                      <Checkbox
                        label={`Select ${isStandalone ? 'standalone containers' : key}`}
                        checked={groupSel}
                        indeterminate={rows.some((c) => selected.has(c.id))}
                        onChange={() =>
                          setSelected((s) => {
                            const n = new Set(s)
                            if (groupSel) rows.forEach((c) => n.delete(c.id))
                            else rows.forEach((c) => n.add(c.id))
                            return n
                          })
                        }
                      />
                      <button
                        type="button"
                        onClick={() => toggleGroup(key)}
                        aria-expanded={!isCollapsed}
                        className="flex min-w-0 items-center gap-2 rounded-md py-1 pr-2 text-left text-xs font-semibold text-slate-200 hover:text-white"
                      >
                        <ChevronRight size={14} className={`shrink-0 text-slate-500 transition-transform duration-200 ${isCollapsed ? '' : 'rotate-90'}`} />
                        {isStandalone ? <ContainerIcon size={13} className="text-slate-500" /> : <Layers size={13} className="text-accent" />}
                        <span className="truncate">{isStandalone ? 'Standalone containers' : key}</span>
                        <span className="font-normal text-slate-500 tabular-nums">
                          {isStandalone ? rows.length : `${up}/${all.length} running`}
                        </span>
                      </button>
                      {devflow && (
                        <Link
                          to={`/projects/${devflow.id}`}
                          onClick={(e) => e.stopPropagation()}
                          className="net-chip border-emerald-500/25 bg-emerald-500/10 text-emerald-400 hover:border-emerald-500/50"
                          title={`Open the DevFlow project ${devflow.name}`}
                        >
                          <FolderKanban size={11} /> {devflow.name}
                        </Link>
                      )}
                      {proj?.configFiles[0] && (
                        <span className="hidden min-w-0 truncate font-mono text-[11px] text-slate-500 xl:inline" title={proj.configFiles.join('\n')}>
                          {proj.configFiles[0]}
                        </span>
                      )}
                      {!isStandalone && (
                        <span className="ml-auto flex items-center gap-0.5">
                          {groupBusy && <Loader2 size={13} className="mr-1 animate-spin text-slate-500" />}
                          {composeBtn('up', 'Up', <Play size={13} />)}
                          {composeBtn('restart', 'Restart', <RotateCcw size={13} />)}
                          {composeBtn('stop', 'Stop', <Square size={13} />)}
                          {composeBtn('down', 'Down', <ArrowDownToLine size={13} />, true)}
                        </span>
                      )}
                    </div>
                  )}
                  {!isCollapsed &&
                    rows.map((c) => {
                      const st = stats[c.id]
                      const hist = history[c.id]
                      const b = busy[c.id]
                      const live = isLive(c.state)
                      return (
                        <div
                          key={c.id}
                          data-ctr-row
                          tabIndex={0}
                          aria-label={`${c.name}, ${c.state}${selected.has(c.id) ? ', selected' : ''} — Enter opens details, Space selects`}
                          onClick={() => openDetail(c)}
                          onKeyDown={(e) => onRowKey(e, c)}
                          onContextMenu={(e) => ctx.open(e, menuFor(c))}
                          className={`${COLS} net-row cursor-pointer border-b border-edge/60 px-4 py-2.5 outline-none last:border-0 focus-visible:bg-accent/5 focus-visible:shadow-[inset_2px_0_0_var(--color-accent)] ${
                            selected.has(c.id) ? 'bg-accent/[0.06]' : ''
                          }`}
                        >
                          <Checkbox label={`Select ${c.name}`} checked={selected.has(c.id)} onChange={() => toggleSel(c.id)} />
                          <div className="flex min-w-0 items-center gap-3">
                            <ContainerTile c={c} size={30} />
                            <div className="min-w-0">
                              <div className="flex min-w-0 items-center gap-1.5">
                                <span className="truncate text-sm font-semibold text-white" title={c.name}>
                                  {c.name}
                                </span>
                                {/* narrow table: the badge moves under State so the name keeps its room */}
                                <span className="hidden shrink-0 @min-[62rem]:inline-flex">
                                  <HealthBadge health={c.health} />
                                </span>
                              </div>
                              <p className="truncate font-mono text-[11px] text-slate-500" title={`${c.image} · ${shortId(c.id)}`}>
                                {c.image}
                                <span className="text-slate-600"> · {shortId(c.id)}</span>
                              </p>
                            </div>
                          </div>
                          <div className="min-w-0">
                            {b ? (
                              <span className="inline-flex items-center gap-1.5 text-xs text-amber-400">
                                <Loader2 size={11} className="animate-spin" />
                                {b === 'stop' ? 'Stopping' : b === 'start' ? 'Starting' : b === 'restart' ? 'Restarting' : b === 'remove' ? 'Removing' : b === 'kill' ? 'Killing' : b === 'pause' ? 'Pausing' : 'Working'}…
                              </span>
                            ) : (
                              <span className="flex flex-col items-start gap-0.5">
                                <StateBadge state={c.state} status={c.status} />
                                {c.health && (
                                  <span className="@min-[62rem]:hidden">
                                    <HealthBadge health={c.health} />
                                  </span>
                                )}
                              </span>
                            )}
                          </div>
                          <div className="min-w-0">
                            <PortChips ports={c.ports} engine={c.engine} max={2} live={c.state === 'running'} />
                          </div>
                          <div className="flex items-center gap-2">
                            {st && c.state === 'running' ? (
                              <>
                                <Sparkline data={(hist ?? []).map((h) => h.cpu)} width={44} height={18} color="var(--color-accent)" max={Math.max(5, ...(hist ?? []).map((h) => h.cpu)) * 1.15} />
                                <span className="text-xs text-slate-300 tabular-nums">{fmtPercent(st.cpuPercent)}</span>
                              </>
                            ) : (
                              <span className="text-xs text-slate-500">{c.state === 'paused' ? 'paused' : '—'}</span>
                            )}
                          </div>
                          <div className="min-w-0">
                            {st ? (
                              <div className="flex flex-col gap-1" title={`${fmtBytes(st.memBytes)} of ${fmtBytes(st.memLimitBytes)}`}>
                                <span className="text-xs text-slate-300 tabular-nums">
                                  {fmtBytes(st.memBytes)}
                                  <span className="text-slate-500"> / {fmtBytes(st.memLimitBytes, { digits: 0 })}</span>
                                </span>
                                <UsageBar value={memRatio(st)} tone={memRatio(st) > 0.85 ? 'rose' : memRatio(st) > 0.6 ? 'amber' : 'accent'} />
                              </div>
                            ) : (
                              <span className="text-xs text-slate-500">—</span>
                            )}
                          </div>
                          <span className={`${WIDE_ONLY} truncate text-xs text-slate-400`} title={c.status}>
                            {statusText(c)}
                          </span>
                          <div className="flex items-center justify-end gap-0.5" onClick={(e) => e.stopPropagation()}>
                            {c.state === 'paused' ? (
                              <IconBtn label={`Resume ${c.name}`} size="sm" disabled={!!b} onClick={() => void runContainerAction(c, 'unpause')}>
                                <Play size={14} />
                              </IconBtn>
                            ) : live ? (
                              <IconBtn label={`Stop ${c.name}`} size="sm" disabled={!!b} onClick={() => void runContainerAction(c, 'stop')}>
                                {b === 'stop' ? <Loader2 size={14} className="animate-spin" /> : <Square size={13} />}
                              </IconBtn>
                            ) : (
                              <IconBtn label={`Start ${c.name}`} size="sm" disabled={!!b} onClick={() => void runContainerAction(c, 'start')}>
                                {b === 'start' ? <Loader2 size={14} className="animate-spin" /> : <Play size={14} className="text-emerald-400" />}
                              </IconBtn>
                            )}
                            <IconBtn label={`Restart ${c.name}`} size="sm" disabled={!!b || c.state === 'paused'} onClick={() => void runContainerAction(c, 'restart')}>
                              {b === 'restart' ? <Loader2 size={14} className="animate-spin" /> : <RotateCcw size={13} />}
                            </IconBtn>
                            <MenuButton
                              items={() => menuFor(c)}
                              placement="bottom-end"
                              width={210}
                              ariaLabel={`More actions for ${c.name}`}
                              title="More actions"
                              className="press inline-flex h-7 w-7 items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-panel2 hover:text-slate-100"
                            >
                              <MoreHorizontal size={15} />
                            </MenuButton>
                          </div>
                        </div>
                      )
                    })}
                </div>
              )
            })
          )}
        </div>
      </div>
      {ctx.element}
    </div>
  )
}
