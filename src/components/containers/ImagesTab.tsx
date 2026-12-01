import { useEffect, useMemo, useRef, useState } from 'react'
import { dockerWriteBlocked } from '../../state/remote'
import { ArrowDown, ArrowUp, CheckCircle2, CloudDownload, Copy, Layers, Loader2, RefreshCw, SearchX, Trash2 } from 'lucide-react'
import { api } from '../../lib/ipc'
import { fmtAgo, fmtBytes, fmtDateTime } from '../../lib/data-format'
import { confirmAction } from '../../state/confirm'
import { notify } from '../../state/notifications'
import { useDocker } from '../../state/docker'
import { EmptyState } from '../network/NetUi'
import { Btn, Chip, Dialog, ErrorBox, IconBtn, SearchInput, copyText, useContextMenu } from '../data/ui'
import { shortId } from './bits'
import type { ImageInfo, PullProgress } from '../../shared/data'

type SortKey = 'name' | 'size' | 'created'
const COLS = 'grid items-center gap-x-4 grid-cols-[minmax(0,2fr)_7.5rem_minmax(0,1.1fr)_8rem_8rem_4.5rem]'

export function ImagesTab() {
  const images = useDocker((s) => s.images)
  const containers = useDocker((s) => s.containers)
  const loaded = useDocker((s) => s.loaded.images)
  const error = useDocker((s) => s.errors.images)
  const refresh = useDocker((s) => s.refresh)
  const [query, setQuery] = useState('')
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 }>({ key: 'size', dir: -1 })
  const [busy, setBusy] = useState<string | null>(null)
  const [pullOpen, setPullOpen] = useState(false)
  const ctx = useContextMenu()

  const maxSize = Math.max(1, ...images.map((i) => i.sizeBytes))
  const total = images.reduce((s, i) => s + i.sizeBytes, 0)
  const danglingCount = images.filter((i) => i.dangling).length

  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    const list = images.filter((i) => !q || i.repoTags.some((t) => t.toLowerCase().includes(q)) || i.id.replace('sha256:', '').startsWith(q))
    const val = (i: ImageInfo) => (sort.key === 'size' ? i.sizeBytes : sort.key === 'created' ? i.createdAt : i.repoTags[0]?.toLowerCase() ?? '')
    return [...list].sort((a, b) => {
      const va = val(a)
      const vb = val(b)
      return (va < vb ? -1 : va > vb ? 1 : 0) * sort.dir
    })
  }, [images, query, sort])

  async function remove(img: ImageInfo) {
    if (dockerWriteBlocked()) return
    const name = img.dangling ? shortId(img.id) : img.repoTags.join(', ')
    const users = containers.filter((c) => img.repoTags.includes(c.image))
    const runningUsers = users.filter((c) => c.state === 'running' || c.state === 'paused' || c.state === 'restarting')
    if (runningUsers.length) {
      notify('warn', 'Image is in use', `${runningUsers.map((c) => c.name).join(', ')} ${runningUsers.length === 1 ? 'is' : 'are'} running from ${name}. Stop and remove ${runningUsers.length === 1 ? 'it' : 'them'} first.`)
      return
    }
    let force = false
    if (users.length) {
      const ok = await confirmAction({
        title: `${name} is used by ${users.length} stopped container${users.length === 1 ? '' : 's'}`,
        message: `${users.map((c) => c.name).join(', ')} still reference${users.length === 1 ? 's' : ''} this image. Force-removing untags it; those containers can no longer be recreated from it.`,
        confirmLabel: 'Force remove',
        variant: 'danger',
      })
      if (!ok) return
      force = true
    } else {
      const ok = await confirmAction({
        title: `Remove ${name}?`,
        message: `The image (${fmtBytes(img.sizeBytes)}) is deleted from this Docker engine. You can pull it again later.`,
        confirmLabel: 'Remove',
        variant: 'danger',
      })
      if (!ok) return
    }
    setBusy(img.id)
    try {
      const res = await api.dockerRemoveImage(img.id, force)
      if (res.ok) notify('info', 'Image removed', name)
      else notify('error', 'Could not remove the image', res.error)
    } catch (e) {
      notify('error', 'Could not remove the image', String(e))
    } finally {
      setBusy(null)
      void refresh(['images', 'containers'])
    }
  }

  const sortHead = (k: SortKey, label: string) => (
    <button
      type="button"
      onClick={() => setSort((s) => (s.key === k ? { key: k, dir: s.dir === 1 ? -1 : 1 } : { key: k, dir: k === 'name' ? 1 : -1 }))}
      className={`flex items-center gap-1 text-[10.5px] font-semibold tracking-wider uppercase hover:text-slate-200 ${sort.key === k ? 'text-slate-200' : 'text-slate-500'}`}
    >
      {label}
      {sort.key === k && (sort.dir === 1 ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
    </button>
  )

  if (error && !images.length)
    return (
      <ErrorBox
        title="Couldn’t list images"
        detail={error}
        action={
          <Btn size="sm" icon={<RefreshCw size={13} />} onClick={() => void refresh(['images'])}>
            Try again
          </Btn>
        }
      />
    )

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2.5">
        <SearchInput value={query} onChange={setQuery} placeholder="Search repository, tag or ID…" className="w-72" ariaLabel="Search images" />
        <span className="text-xs text-slate-500 tabular-nums">
          {images.length} images · {fmtBytes(total)}
          {danglingCount > 0 && <span className="text-amber-400"> · {danglingCount} dangling</span>}
        </span>
        <Btn variant="primary" size="sm" className="ml-auto" icon={<CloudDownload size={14} />} onClick={() => setPullOpen(true)}>
          Pull image
        </Btn>
      </div>

      <div className="overflow-x-auto rounded-xl border border-edge bg-panel">
        <div className="min-w-[48rem]">
          <div className={`${COLS} border-b border-edge px-4 py-2.5`}>
            {sortHead('name', 'Repository : tag')}
            <span className="text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">Image ID</span>
            {sortHead('size', 'Size')}
            {sortHead('created', 'Created')}
            <span className="text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">Usage</span>
            <span />
          </div>
          {!loaded ? (
            Array.from({ length: 6 }, (_, i) => (
              <div key={i} className={`${COLS} border-b border-edge/60 px-4 py-3 last:border-0`}>
                <span className="skeleton h-3.5 w-48" />
                <span className="skeleton h-3 w-20" />
                <span className="skeleton h-3 w-32" />
                <span className="skeleton h-3 w-20" />
                <span className="skeleton h-4 w-16 rounded-full" />
                <span />
              </div>
            ))
          ) : rows.length === 0 ? (
            <div className="p-6">
              {images.length === 0 ? (
                <EmptyState
                  icon={<Layers size={20} />}
                  title="No images"
                  action={
                    <Btn variant="primary" size="sm" icon={<CloudDownload size={14} />} onClick={() => setPullOpen(true)}>
                      Pull image
                    </Btn>
                  }
                >
                  Pull an image from Docker Hub or build one with <span className="font-mono">docker build</span>.
                </EmptyState>
              ) : (
                <EmptyState icon={<SearchX size={20} />} title="No images match" action={<Btn size="sm" onClick={() => setQuery('')}>Clear search</Btn>}>
                  Nothing matches “{query}”.
                </EmptyState>
              )}
            </div>
          ) : (
            rows.map((img) => {
              const tags = img.dangling ? [] : img.repoTags
              return (
                <div
                  key={img.id}
                  className={`${COLS} net-row border-b border-edge/60 px-4 py-2.5 last:border-0`}
                  onContextMenu={(e) =>
                    ctx.open(e, [
                      { key: 'id', label: 'Copy image ID', icon: <Copy size={13} />, onSelect: () => void copyText(img.id, 'Copied image ID') },
                      ...(tags[0] ? [{ key: 'tag', label: `Copy ${tags[0]}`, icon: <Copy size={13} />, onSelect: () => void copyText(tags[0], `Copied ${tags[0]}`) }] : []),
                      { separator: true },
                      { key: 'rm', label: 'Remove…', icon: <Trash2 size={13} />, danger: true, onSelect: () => void remove(img) },
                    ])
                  }
                >
                  <div className="flex min-w-0 items-center gap-3">
                    <span className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${img.dangling ? 'bg-panel2 text-slate-500' : 'bg-sky-500/10 text-sky-400'}`}>
                      <Layers size={15} />
                    </span>
                    <div className="flex min-w-0 flex-wrap items-center gap-1">
                      {img.dangling ? (
                        <span className="font-mono text-[12.5px] text-slate-500 italic">&lt;none&gt;:&lt;none&gt;</span>
                      ) : (
                        tags.map((t, i) => {
                          const [repo, tag] = t.includes(':') ? [t.slice(0, t.lastIndexOf(':')), t.slice(t.lastIndexOf(':') + 1)] : [t, 'latest']
                          return i === 0 ? (
                            <span key={t} className="truncate font-mono text-[12.5px] text-white" title={t}>
                              {repo}
                              <span className="text-accent">:{tag}</span>
                            </span>
                          ) : (
                            <Chip key={t} className="!py-0 font-mono !text-[10.5px]">
                              {tag}
                            </Chip>
                          )
                        })
                      )}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => void copyText(img.id, 'Copied image ID')}
                    className="truncate text-left font-mono text-[11.5px] text-slate-400 hover:text-white"
                    title={`${img.id} — click to copy`}
                  >
                    {shortId(img.id)}
                  </button>
                  <div className="flex min-w-0 items-center gap-2.5">
                    <span className="w-16 shrink-0 text-xs text-slate-200 tabular-nums">{fmtBytes(img.sizeBytes)}</span>
                    <span className="relative h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-slate-500/15">
                      <span className="absolute inset-y-0 left-0 rounded-full bg-sky-400/70" style={{ width: `${(img.sizeBytes / maxSize) * 100}%` }} />
                    </span>
                  </div>
                  <span className="text-xs text-slate-400" title={fmtDateTime(img.createdAt)}>
                    {fmtAgo(img.createdAt)}
                  </span>
                  <span>
                    {img.dangling ? (
                      <Chip tone="amber" title="Untagged layer left over from a rebuild — safe to prune">
                        dangling
                      </Chip>
                    ) : img.containers > 0 ? (
                      <Chip tone="emerald" title={containers.filter((c) => img.repoTags.includes(c.image)).map((c) => c.name).join(', ')}>
                        <CheckCircle2 size={11} /> in use · {img.containers}
                      </Chip>
                    ) : (
                      <Chip>unused</Chip>
                    )}
                  </span>
                  <div className="flex justify-end">
                    <IconBtn label={`Remove ${tags[0] ?? shortId(img.id)}`} size="sm" tone="danger" disabled={busy === img.id} onClick={() => void remove(img)}>
                      {busy === img.id ? <Loader2 size={13} className="animate-spin" /> : <Trash2 size={13} />}
                    </IconBtn>
                  </div>
                </div>
              )
            })
          )}
        </div>
      </div>
      {ctx.element}
      <PullDialog open={pullOpen} onClose={() => setPullOpen(false)} />
    </div>
  )
}

// ------------------------------------------------------------------ pull

const SUGGESTIONS = ['postgres:17-alpine', 'mysql:8.4', 'redis:7.4-alpine', 'mongo:7.0', 'mariadb:11.4', 'nginx:alpine']

export function PullDialog({ open, onClose, initial = '' }: { open: boolean; onClose: () => void; initial?: string }) {
  const refresh = useDocker((s) => s.refresh)
  const [image, setImage] = useState(initial)
  const [pulling, setPulling] = useState(false)
  const [progress, setProgress] = useState<PullProgress | null>(null)
  const [log, setLog] = useState<string[]>([])
  const [result, setResult] = useState<{ ok: boolean; error?: string } | null>(null)
  const target = useRef('')
  const logRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    setImage(initial)
    setProgress(null)
    setLog([])
    setResult(null)
    setPulling(false)
  }, [open, initial])

  useEffect(() => {
    if (!open) return
    return api.onDockerPullProgress((p) => {
      const want = target.current
      if (!want || (p.image !== want && p.image !== `${want}:latest` && !p.image.startsWith(want))) return
      setProgress(p)
      setLog((l) => {
        const last = l[l.length - 1] ?? ''
        // progress ticks rewrite the previous "Downloading" line instead of flooding the log
        const replace = last === p.status || (/^Downloading/.test(p.status) && /^Downloading/.test(last)) || (p.status === 'Extracting' && last === 'Extracting')
        return (replace ? [...l.slice(0, -1), p.status] : [...l, p.status]).slice(-200)
      })
    })
  }, [open])

  useEffect(() => {
    if (logRef.current) logRef.current.scrollTop = logRef.current.scrollHeight
  }, [log])

  const trimmed = image.trim()
  const invalid = trimmed && !/^[a-z0-9][a-z0-9._/-]*(:[\w.-]+|@sha256:[a-f0-9]+)?$/.test(trimmed) ? 'Use lowercase repository[:tag], e.g. postgres:17-alpine' : null

  async function pull() {
    if (dockerWriteBlocked()) return
    if (!trimmed || invalid) return
    target.current = trimmed
    setPulling(true)
    setResult(null)
    setProgress(null)
    setLog([`Pulling ${trimmed}${trimmed.includes(':') ? '' : ':latest'}…`])
    try {
      const res = await api.dockerPull(trimmed)
      setResult(res)
      if (res.ok) notify('success', 'Image pulled', trimmed)
      else notify('error', 'Pull failed', res.error)
    } catch (e) {
      setResult({ ok: false, error: String(e) })
    } finally {
      setPulling(false)
      void refresh(['images'])
    }
  }

  const pct = progress?.percent ?? null
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={pulling}
      width={540}
      icon={<CloudDownload size={17} className="text-accent" />}
      title="Pull image"
      description="Download an image from Docker Hub or another registry you’re logged in to."
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={pulling}>
            {result?.ok ? 'Done' : 'Cancel'}
          </Btn>
          <Btn variant="primary" onClick={pull} disabled={!trimmed || !!invalid || pulling} busy={pulling} icon={<CloudDownload size={15} />}>
            {pulling ? 'Pulling…' : result ? 'Pull again' : 'Pull'}
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <label className="block">
          <span className="mb-1 block text-xs font-medium text-slate-400">Image</span>
          <input
            value={image}
            onChange={(e) => setImage(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && void pull()}
            disabled={pulling}
            placeholder="postgres:17-alpine"
            spellCheck={false}
            autoComplete="off"
            aria-invalid={!!invalid}
            className={`net-input w-full font-mono ${invalid ? '!border-rose-500/60' : ''}`}
          />
          {invalid && <span className="mt-1 block text-[11px] text-rose-400">{invalid}</span>}
        </label>
        {!pulling && !result && (
          <div className="flex flex-wrap gap-1.5">
            {SUGGESTIONS.map((s) => (
              <button key={s} type="button" onClick={() => setImage(s)} className="net-chip press border-edge bg-panel2 font-mono text-slate-300 hover:border-accent/50 hover:text-white">
                {s}
              </button>
            ))}
          </div>
        )}
        {(pulling || result || log.length > 0) && (
          <div className="flex flex-col gap-2">
            <div className="flex items-center justify-between text-xs">
              <span className={result ? (result.ok ? 'text-emerald-400' : 'text-rose-400') : 'text-slate-300'}>
                {result ? (result.ok ? 'Pull complete' : 'Pull failed') : (progress?.status ?? 'Contacting registry…')}
              </span>
              <span className="text-slate-500 tabular-nums">{pct != null ? `${pct}%` : pulling ? '' : ''}</span>
            </div>
            <div className="relative h-1.5 overflow-hidden rounded-full bg-slate-500/15">
              {pct == null && pulling ? (
                <span className="absolute inset-y-0 w-1/3 animate-pulse rounded-full bg-accent/60" />
              ) : (
                <span
                  className={`absolute inset-y-0 left-0 rounded-full transition-[width] duration-300 ${result && !result.ok ? 'bg-rose-400' : result?.ok ? 'bg-emerald-400' : 'bg-accent'}`}
                  style={{ width: `${result?.ok ? 100 : (pct ?? 0)}%` }}
                />
              )}
            </div>
            <div ref={logRef} className="max-h-40 overflow-y-auto rounded-lg border border-edge bg-bg/60 px-3 py-2 font-mono text-[11.5px] leading-relaxed text-slate-400 select-text">
              {log.map((l, i) => (
                <div key={i}>{l}</div>
              ))}
            </div>
          </div>
        )}
        {result && !result.ok && <ErrorBox title="The image wasn’t pulled" detail={result.error} />}
      </div>
    </Dialog>
  )
}
