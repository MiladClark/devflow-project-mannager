import { useMemo, useState } from 'react'
import { dockerWriteBlocked } from '../../state/remote'
import { Link } from 'react-router-dom'
import { Copy, HardDrive, Loader2, RefreshCw, SearchX, Sparkles, Trash2 } from 'lucide-react'
import { api } from '../../lib/ipc'
import { fmtAgo, fmtBytes, fmtDateTime } from '../../lib/data-format'
import { confirmAction } from '../../state/confirm'
import { notify } from '../../state/notifications'
import { useDocker } from '../../state/docker'
import { EmptyState, Segmented } from '../network/NetUi'
import { Btn, Chip, CopyButton, ErrorBox, IconBtn, SearchInput, copyText, useContextMenu } from '../data/ui'
import { StateDot, isAnonymousVolume } from './bits'
import type { VolumeInfo } from '../../shared/data'

const COLS = 'grid items-center gap-x-4 grid-cols-[minmax(0,1.6fr)_5rem_minmax(0,1.5fr)_6.5rem_7.5rem_minmax(0,1.3fr)_2.25rem]'
const isAnon = isAnonymousVolume

export function VolumesTab() {
  const volumes = useDocker((s) => s.volumes)
  const containers = useDocker((s) => s.containers)
  const loaded = useDocker((s) => s.loaded.volumes)
  const error = useDocker((s) => s.errors.volumes)
  const refresh = useDocker((s) => s.refresh)
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<'all' | 'used' | 'unused'>('all')
  const [busy, setBusy] = useState<string | null>(null)
  const [pruning, setPruning] = useState(false)
  const ctx = useContextMenu()

  const unused = volumes.filter((v) => v.usedBy.length === 0)
  // `docker volume prune` (as the backend runs it) only deletes unused *anonymous*
  // volumes — unused named volumes stay and are deleted one by one
  const prunable = unused.filter((v) => isAnon(v.name))
  const prunableBytes = prunable.reduce((s, v) => s + (v.sizeBytes ?? 0), 0)
  const total = volumes.reduce((s, v) => s + (v.sizeBytes ?? 0), 0)

  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    return volumes
      .filter((v) => (filter === 'used' ? v.usedBy.length > 0 : filter === 'unused' ? v.usedBy.length === 0 : true))
      .filter((v) => !q || v.name.toLowerCase().includes(q) || v.usedBy.some((u) => u.toLowerCase().includes(q)) || v.mountpoint.toLowerCase().includes(q))
      .sort((a, b) => Number(isAnon(a.name)) - Number(isAnon(b.name)) || (b.sizeBytes ?? 0) - (a.sizeBytes ?? 0))
  }, [volumes, query, filter])

  async function remove(v: VolumeInfo) {
    if (dockerWriteBlocked()) return
    const ok = await confirmAction({
      title: `Delete volume ${isAnon(v.name) ? v.name.slice(0, 12) + '…' : v.name}?`,
      message: `All data in this volume${v.sizeBytes != null ? ` (${fmtBytes(v.sizeBytes)})` : ''} is permanently deleted. This cannot be undone.`,
      confirmLabel: 'Delete volume',
      variant: 'danger',
    })
    if (!ok) return
    setBusy(v.name)
    try {
      const res = await api.dockerRemoveVolume(v.name)
      if (res.ok) notify('info', 'Volume deleted', v.name)
      else notify('error', 'Could not delete the volume', res.error)
    } catch (e) {
      notify('error', 'Could not delete the volume', String(e))
    } finally {
      setBusy(null)
      void refresh(['volumes'])
    }
  }

  async function pruneUnused() {
    if (dockerWriteBlocked()) return
    const kept = unused.length - prunable.length
    const ok = await confirmAction({
      title: `Delete ${prunable.length} unused anonymous volume${prunable.length === 1 ? '' : 's'}?`,
      message: `Anonymous volumes no container references are deleted with all their data (${fmtBytes(prunableBytes)}): ${prunable
        .map((v) => v.name.slice(0, 12) + '…')
        .slice(0, 6)
        .join(', ')}${prunable.length > 6 ? '…' : ''}.${kept ? ` ${kept} unused named volume${kept === 1 ? ' is' : 's are'} kept — delete ${kept === 1 ? 'it' : 'them'} individually.` : ''} This cannot be undone.`,
      confirmLabel: 'Delete unused',
      variant: 'danger',
    })
    if (!ok) return
    setPruning(true)
    try {
      const res = await api.dockerPrune('volumes')
      if (res.ok) notify('success', 'Unused volumes deleted', `Reclaimed ${fmtBytes(res.reclaimedBytes ?? 0)}`)
      else notify('error', 'Could not delete unused volumes', res.error)
    } catch (e) {
      notify('error', 'Could not delete unused volumes', String(e))
    } finally {
      setPruning(false)
      void refresh()
    }
  }

  if (error && !volumes.length)
    return (
      <ErrorBox
        title="Couldn’t list volumes"
        detail={error}
        action={
          <Btn size="sm" icon={<RefreshCw size={13} />} onClick={() => void refresh(['volumes'])}>
            Try again
          </Btn>
        }
      />
    )

  const head = 'text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase'
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2.5">
        <SearchInput value={query} onChange={setQuery} placeholder="Search volumes or containers…" className="w-72" ariaLabel="Search volumes" />
        <Segmented
          size="sm"
          ariaLabel="Filter volumes"
          value={filter}
          onChange={setFilter}
          options={[
            { id: 'all', label: <>All <span className="text-slate-500 tabular-nums">{volumes.length}</span></> },
            { id: 'used', label: <>In use <span className="text-slate-500 tabular-nums">{volumes.length - unused.length}</span></> },
            { id: 'unused', label: <>Unused <span className="text-slate-500 tabular-nums">{unused.length}</span></> },
          ]}
        />
        <span className="text-xs text-slate-500 tabular-nums">{fmtBytes(total)} total</span>
        <Btn
          size="sm"
          variant="danger-soft"
          className="ml-auto"
          icon={<Sparkles size={13} />}
          busy={pruning}
          disabled={!prunable.length || pruning}
          title={
            prunable.length
              ? 'Deletes unused anonymous volumes; named volumes are kept'
              : unused.length
                ? 'Only anonymous volumes are pruned — delete unused named volumes individually'
                : 'Every volume is used by a container'
          }
          onClick={() => void pruneUnused()}
        >
          Remove unused anonymous{prunable.length ? ` · ${fmtBytes(prunableBytes)}` : ''}
        </Btn>
      </div>

      <div className="overflow-x-auto rounded-xl border border-edge bg-panel">
        <div className="min-w-[48rem]">
          <div className={`${COLS} border-b border-edge px-4 py-2.5`}>
            <span className={head}>Name</span>
            <span className={head}>Driver</span>
            <span className={head}>Used by</span>
            <span className={head}>Size</span>
            <span className={head}>Created</span>
            <span className={head}>Mountpoint</span>
            <span />
          </div>
          {!loaded ? (
            Array.from({ length: 5 }, (_, i) => (
              <div key={i} className={`${COLS} border-b border-edge/60 px-4 py-3 last:border-0`}>
                <span className="skeleton h-3.5 w-36" />
                <span className="skeleton h-3 w-10" />
                <span className="skeleton h-4 w-24 rounded-full" />
                <span className="skeleton h-3 w-14" />
                <span className="skeleton h-3 w-16" />
                <span className="skeleton h-3 w-40" />
                <span />
              </div>
            ))
          ) : rows.length === 0 ? (
            <div className="p-6">
              {volumes.length === 0 ? (
                <EmptyState icon={<HardDrive size={20} />} title="No volumes">
                  Named volumes keep database data across container rebuilds. They appear here once a container creates one.
                </EmptyState>
              ) : (
                <EmptyState
                  icon={<SearchX size={20} />}
                  title="No volumes match"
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
                />
              )}
            </div>
          ) : (
            rows.map((v) => {
              const used = v.usedBy.length > 0
              const anon = isAnon(v.name)
              return (
                <div
                  key={v.name}
                  className={`${COLS} net-row border-b border-edge/60 px-4 py-2.5 last:border-0`}
                  onContextMenu={(e) =>
                    ctx.open(e, [
                      { key: 'name', label: 'Copy name', icon: <Copy size={13} />, onSelect: () => void copyText(v.name, 'Copied volume name') },
                      { key: 'mp', label: 'Copy mountpoint', icon: <Copy size={13} />, onSelect: () => void copyText(v.mountpoint, 'Copied mountpoint') },
                      { separator: true },
                      {
                        key: 'rm',
                        label: 'Delete volume…',
                        icon: <Trash2 size={13} />,
                        danger: true,
                        disabled: used,
                        title: used ? `In use by ${v.usedBy.join(', ')}` : undefined,
                        onSelect: () => void remove(v),
                      },
                    ])
                  }
                >
                  <div className="flex min-w-0 items-center gap-3">
                    <span className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${used ? 'bg-violet-500/10 text-violet-300' : 'bg-panel2 text-slate-500'}`}>
                      <HardDrive size={15} />
                    </span>
                    <div className="min-w-0">
                      <p className={`truncate font-mono text-[12.5px] ${anon ? 'text-slate-400' : 'text-white'}`} title={v.name}>
                        {anon ? `${v.name.slice(0, 16)}…` : v.name}
                      </p>
                      {anon && <p className="text-[11px] text-slate-500">anonymous volume</p>}
                    </div>
                  </div>
                  <span className="text-xs text-slate-400">{v.driver}</span>
                  <div className="flex min-w-0 flex-wrap gap-1">
                    {used ? (
                      v.usedBy.map((name) => {
                        const c = containers.find((x) => x.name === name)
                        return c ? (
                          <Link key={name} to={`/containers/${c.id}?tab=mounts`} className="net-chip border-edge bg-panel2 text-slate-300 hover:border-accent/50 hover:text-white" title={`Open ${name}`}>
                            <StateDot state={c.state} />
                            {name}
                          </Link>
                        ) : (
                          <Chip key={name}>{name}</Chip>
                        )
                      })
                    ) : (
                      <Chip tone="amber">unused</Chip>
                    )}
                  </div>
                  <span className="text-xs text-slate-200 tabular-nums">{fmtBytes(v.sizeBytes)}</span>
                  <span className="text-xs text-slate-400" title={fmtDateTime(v.createdAt)}>
                    {fmtAgo(v.createdAt)}
                  </span>
                  <div className="flex min-w-0 items-center gap-1">
                    <span className="truncate font-mono text-[11px] text-slate-500" title={v.mountpoint}>
                      {v.mountpoint}
                    </span>
                    <CopyButton text={v.mountpoint} label="Copy mountpoint" size={12} />
                  </div>
                  <div className="flex justify-end">
                    <IconBtn
                      label={used ? `In use by ${v.usedBy.join(', ')} — remove those containers first` : `Delete ${v.name}`}
                      size="sm"
                      tone="danger"
                      disabled={used || busy === v.name}
                      onClick={() => void remove(v)}
                    >
                      {busy === v.name ? <Loader2 size={13} className="animate-spin" /> : <Trash2 size={13} />}
                    </IconBtn>
                  </div>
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
