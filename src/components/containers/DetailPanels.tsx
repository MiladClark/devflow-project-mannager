import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Link } from 'react-router-dom'
import { Copy, Eye, EyeOff, FolderOpen, HardDrive, KeyRound, Loader2, Lock, Play, RotateCcw, SquareTerminal, Tag, X } from 'lucide-react'
import { api } from '../../lib/ipc'
import { fmtAgo, fmtDateTime } from '../../lib/data-format'
import { notify } from '../../state/notifications'
import { EmptyState } from '../network/NetUi'
import { Btn, Chip, CopyButton, ErrorBox, SearchInput, copyText } from '../data/ui'
import { Field, PortChips, isLive, runContainerAction } from './bits'
import type { ContainerDetail } from '../../shared/data'

const TerminalView = lazy(() => import('../Terminal').then((m) => ({ default: m.TerminalView })))

// ------------------------------------------------------------------ overview

function Card({ title, children, action }: { title: string; children: React.ReactNode; action?: React.ReactNode }) {
  return (
    <section className="rounded-xl border border-edge bg-panel">
      <header className="flex items-center justify-between gap-2 border-b border-edge px-4 py-2.5">
        <h3 className="text-[11px] font-semibold tracking-wider text-slate-400 uppercase">{title}</h3>
        {action}
      </header>
      <div className="px-4 py-3">{children}</div>
    </section>
  )
}

const DL = 'grid grid-cols-[8.5rem_minmax(0,1fr)] items-baseline gap-x-4 gap-y-2'

export function OverviewPanel({ d }: { d: ContainerDetail }) {
  const ips = Object.entries(d.ipAddresses)
  const live = isLive(d.state)
  return (
    <div className="grid gap-4 xl:grid-cols-2">
      <Card title="Container">
        <dl className={DL}>
          <Field label="ID" mono>
            <span className="flex items-center gap-1">
              <span className="truncate">{d.id}</span>
              <CopyButton text={d.id} label="Copy container ID" size={12} />
            </span>
          </Field>
          <Field label="Image" mono>
            {d.image}
          </Field>
          <Field label="Command" mono>
            {d.command || <span className="text-slate-500">—</span>}
          </Field>
          <Field label="Entrypoint" mono>
            {d.entrypoint || <span className="text-slate-500">—</span>}
          </Field>
          <Field label="Working dir" mono>
            {d.workingDir || '/'}
          </Field>
          <Field label="Platform">{d.platform ?? '—'}</Field>
        </dl>
      </Card>
      <Card title="Lifecycle">
        <dl className={DL}>
          <Field label="Status">{d.status}</Field>
          <Field label="Created">
            {fmtDateTime(d.createdAt)} <span className="text-slate-500">· {fmtAgo(d.createdAt)}</span>
          </Field>
          <Field label="Started">
            {d.startedAt ? (
              <>
                {fmtDateTime(d.startedAt)} <span className="text-slate-500">· {fmtAgo(d.startedAt)}</span>
              </>
            ) : (
              <span className="text-slate-500">never</span>
            )}
          </Field>
          <Field label="Finished">
            {d.finishedAt && !live ? (
              <>
                {fmtDateTime(d.finishedAt)} <span className="text-slate-500">· {fmtAgo(d.finishedAt)}</span>
              </>
            ) : (
              <span className="text-slate-500">—</span>
            )}
          </Field>
          <Field label="Exit code">
            {d.exitCode == null || live ? (
              <span className="text-slate-500">—</span>
            ) : d.exitCode === 0 ? (
              <span className="text-emerald-400">0 · clean exit</span>
            ) : (
              <span className="text-rose-400">
                {d.exitCode}
                {d.exitCode === 137 ? ' · killed (SIGKILL / out of memory)' : d.exitCode === 143 ? ' · terminated (SIGTERM)' : ' · error'}
              </span>
            )}
          </Field>
          <Field label="Restart policy">
            <span className="font-mono text-[12px]">{d.restartPolicy || 'no'}</span>
          </Field>
        </dl>
      </Card>
      <Card title="Network">
        <dl className={DL}>
          <Field label="Ports">
            <PortChips ports={d.ports} engine={d.engine} max={8} live={d.state === 'running'} />
          </Field>
          <Field label="Networks">
            <span className="flex flex-wrap gap-1">
              {d.networks.length ? d.networks.map((n) => <Chip key={n}>{n}</Chip>) : <span className="text-slate-500">—</span>}
            </span>
          </Field>
          {ips.length ? (
            ips.map(([net, ip]) => (
              <Field key={net} label={`IP · ${net}`} mono>
                <span className="flex items-center gap-1">
                  {ip || <span className="text-slate-500">not attached</span>}
                  {ip && <CopyButton text={ip} label="Copy IP" size={12} />}
                </span>
              </Field>
            ))
          ) : (
            <Field label="IP addresses">
              <span className="text-slate-500">Assigned while running</span>
            </Field>
          )}
        </dl>
      </Card>
      <Card title="Compose & storage">
        <dl className={DL}>
          <Field label="Compose project">{d.composeProject ?? <span className="text-slate-500">standalone</span>}</Field>
          <Field label="Service">{d.composeService ?? <span className="text-slate-500">—</span>}</Field>
          <Field label="Mounts">
            {d.mounts.length ? `${d.mounts.length} (${d.mounts.filter((m) => m.type === 'volume').length} volume${d.mounts.filter((m) => m.type === 'volume').length === 1 ? '' : 's'})` : <span className="text-slate-500">none</span>}
          </Field>
          <Field label="Environment">{d.env.length} variables{d.env.some((e) => e.secret) ? ` · ${d.env.filter((e) => e.secret).length} secret` : ''}</Field>
          <Field label="Labels">{Object.keys(d.labels).length}</Field>
        </dl>
      </Card>
    </div>
  )
}

// ------------------------------------------------------------------ environment

export function EnvPanel({ d }: { d: ContainerDetail }) {
  const [revealAll, setRevealAll] = useState(false)
  const [revealed, setRevealed] = useState<Set<string>>(new Set())
  const [query, setQuery] = useState('')
  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    return d.env.filter((e) => !q || e.key.toLowerCase().includes(q) || (!e.secret && e.value.toLowerCase().includes(q)))
  }, [d.env, query])
  const secrets = d.env.filter((e) => e.secret).length
  const shown = (key: string) => revealAll || revealed.has(key)

  if (!d.env.length) return <EmptyState icon={<KeyRound size={20} />} title="No environment variables" />

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2.5">
        <SearchInput value={query} onChange={setQuery} placeholder="Filter variables…" className="w-64" ariaLabel="Filter environment variables" />
        <span className="text-xs text-slate-500 tabular-nums">
          {d.env.length} variables
          {secrets > 0 && (
            <>
              {' '}
              · <Lock size={11} className="-mt-0.5 inline" /> {secrets} masked
            </>
          )}
        </span>
        <div className="ml-auto flex gap-2">
          {secrets > 0 && (
            <Btn size="sm" variant="secondary" icon={revealAll ? <EyeOff size={13} /> : <Eye size={13} />} onClick={() => setRevealAll((v) => !v)}>
              {revealAll ? 'Hide secrets' : 'Reveal all'}
            </Btn>
          )}
          <Btn
            size="sm"
            variant="secondary"
            icon={<Copy size={13} />}
            onClick={() => void copyText(d.env.map((e) => `${e.key}=${/[\s#"']/.test(e.value) ? JSON.stringify(e.value) : e.value}`).join('\n'), `Copied ${d.env.length} variables${secrets ? ' (incl. secrets)' : ''}`)}
            title="Copies every variable in .env format, secrets included"
          >
            Copy as .env
          </Btn>
        </div>
      </div>
      <div className="overflow-hidden rounded-xl border border-edge bg-panel">
        {rows.map((e) => (
          <div key={e.key} className="net-row grid grid-cols-[minmax(0,16rem)_minmax(0,1fr)_4.5rem] items-center gap-4 border-b border-edge/60 px-4 py-2 last:border-0">
            <span className="flex min-w-0 items-center gap-1.5 font-mono text-[12.5px] font-medium text-slate-200">
              {e.secret && <Lock size={11} className="shrink-0 text-amber-400" aria-label="Secret" />}
              <span className="truncate" title={e.key}>
                {e.key}
              </span>
            </span>
            <span className={`min-w-0 font-mono text-[12.5px] break-all ${e.secret && !shown(e.key) ? 'tracking-widest text-slate-500' : 'text-slate-300 select-text'}`}>
              {e.secret && !shown(e.key) ? '••••••••••••' : e.value || <span className="text-slate-500 italic">empty</span>}
            </span>
            <span className="flex justify-end gap-0.5">
              {e.secret && (
                <button
                  type="button"
                  onClick={() =>
                    setRevealed((s) => {
                      const n = new Set(s)
                      if (n.has(e.key)) n.delete(e.key)
                      else n.add(e.key)
                      return n
                    })
                  }
                  className="press rounded-md p-1 text-slate-500 hover:bg-panel2 hover:text-slate-200"
                  aria-label={shown(e.key) ? `Hide ${e.key}` : `Reveal ${e.key}`}
                  title={shown(e.key) ? 'Hide' : 'Reveal'}
                >
                  {shown(e.key) ? <EyeOff size={13} /> : <Eye size={13} />}
                </button>
              )}
              <CopyButton text={e.value} label={`Copy value of ${e.key}`} />
            </span>
          </div>
        ))}
        {!rows.length && <p className="px-4 py-6 text-center text-xs text-slate-500">No variables match “{query}”.</p>}
      </div>
    </div>
  )
}

// ------------------------------------------------------------------ mounts

export function MountsPanel({ d }: { d: ContainerDetail }) {
  if (!d.mounts.length)
    return (
      <EmptyState icon={<HardDrive size={20} />} title="No mounts">
        Data written inside this container lives in its writable layer and is lost when the container is removed.
      </EmptyState>
    )
  const head = 'text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase'
  const cols = 'grid items-center gap-x-4 grid-cols-[5.5rem_minmax(0,1.4fr)_minmax(0,1.2fr)_4rem_4.5rem]'
  return (
    <div className="overflow-x-auto rounded-xl border border-edge bg-panel">
      <div className="min-w-[44rem]">
        <div className={`${cols} border-b border-edge px-4 py-2.5`}>
          <span className={head}>Type</span>
          <span className={head}>Source</span>
          <span className={head}>Destination</span>
          <span className={head}>Mode</span>
          <span className={head}>Access</span>
        </div>
        {d.mounts.map((m) => (
          <div key={`${m.source}-${m.destination}`} className={`${cols} net-row border-b border-edge/60 px-4 py-2.5 last:border-0`}>
            <span>
              <Chip tone={m.type === 'volume' ? 'violet' : m.type === 'bind' ? 'sky' : 'neutral'}>
                {m.type === 'volume' ? <HardDrive size={11} /> : <FolderOpen size={11} />}
                {m.type}
              </Chip>
            </span>
            <span className="flex min-w-0 items-center gap-1">
              {m.type === 'volume' ? (
                <Link to="/containers?tab=volumes" className="truncate font-mono text-[12px] text-slate-200 hover:text-accent" title={`${m.source} — open Volumes`}>
                  {m.source}
                </Link>
              ) : (
                <span className="truncate font-mono text-[12px] text-slate-200 select-text" title={m.source}>
                  {m.source}
                </span>
              )}
              <CopyButton text={m.source} label="Copy source" size={12} />
            </span>
            <span className="flex min-w-0 items-center gap-1">
              <span className="truncate font-mono text-[12px] text-slate-300 select-text" title={m.destination}>
                {m.destination}
              </span>
              <CopyButton text={m.destination} label="Copy destination" size={12} />
            </span>
            <span className="font-mono text-[11.5px] text-slate-400">{m.mode || '—'}</span>
            <span>{m.rw ? <Chip tone="emerald">read-write</Chip> : <Chip tone="amber">read-only</Chip>}</span>
          </div>
        ))}
      </div>
    </div>
  )
}

// ------------------------------------------------------------------ labels

export function LabelsPanel({ d }: { d: ContainerDetail }) {
  const [query, setQuery] = useState('')
  const entries = useMemo(() => {
    const q = query.trim().toLowerCase()
    return Object.entries(d.labels)
      .filter(([k, v]) => !q || k.toLowerCase().includes(q) || v.toLowerCase().includes(q))
      .sort(([a], [b]) => a.localeCompare(b))
  }, [d.labels, query])
  if (!Object.keys(d.labels).length) return <EmptyState icon={<Tag size={20} />} title="No labels" />
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-2.5">
        <SearchInput value={query} onChange={setQuery} placeholder="Filter labels…" className="w-64" ariaLabel="Filter labels" />
        <span className="text-xs text-slate-500 tabular-nums">{Object.keys(d.labels).length} labels</span>
      </div>
      <div className="overflow-hidden rounded-xl border border-edge bg-panel">
        {entries.map(([k, v]) => (
          <div key={k} className="net-row grid grid-cols-[minmax(0,22rem)_minmax(0,1fr)_2rem] items-center gap-4 border-b border-edge/60 px-4 py-2 last:border-0">
            <span className="truncate font-mono text-[12px] text-slate-400" title={k}>
              {k}
            </span>
            <span className="min-w-0 font-mono text-[12px] break-all text-slate-200 select-text">{v || <span className="text-slate-500 italic">empty</span>}</span>
            <CopyButton text={`${k}=${v}`} label={`Copy ${k}`} size={12} />
          </div>
        ))}
        {!entries.length && <p className="px-4 py-6 text-center text-xs text-slate-500">No labels match “{query}”.</p>}
      </div>
    </div>
  )
}

// ------------------------------------------------------------------ terminal

export function ShellPanel({ d }: { d: ContainerDetail }) {
  const alpine = /alpine/.test(d.image)
  const [shell, setShell] = useState<'sh' | 'bash'>(alpine ? 'sh' : 'bash')
  const [session, setSession] = useState<string | null>(null)
  const [opening, setOpening] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [exited, setExited] = useState<number | null>(null)
  const sessionRef = useRef<string | null>(null)
  /** bumped by every open / close / unmount — a shell that answers late for a superseded request is closed at once */
  const openSeq = useRef(0)

  const dispose = useCallback(() => {
    openSeq.current++
    const s = sessionRef.current
    sessionRef.current = null
    if (s) void api.termDispose(s).catch(() => {})
  }, [])

  // leaving the tab / page closes the exec session
  useEffect(() => dispose, [dispose])

  // the container stopped / paused: its exec session is gone with it
  const running = d.state === 'running'
  useEffect(() => {
    if (running) return
    dispose()
    setSession(null)
    setOpening(false)
  }, [running, dispose])

  async function open() {
    dispose()
    const seq = openSeq.current
    setSession(null)
    setOpening(true)
    setError(null)
    setExited(null)
    try {
      const res = await api.dockerShell(d.id, shell)
      if (seq !== openSeq.current) {
        // closed, reopened or unmounted while the shell was starting — don't leak the PTY
        if (res.ok && res.sessionId) void api.termDispose(res.sessionId).catch(() => {})
        return
      }
      if (res.ok && res.sessionId) {
        sessionRef.current = res.sessionId
        setSession(res.sessionId)
      } else {
        setError(res.error ?? 'Could not open a shell in this container.')
      }
    } catch (e) {
      if (seq === openSeq.current) setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (seq === openSeq.current) setOpening(false)
    }
  }

  const onExit = useCallback((code: number) => setExited(code), [])

  if (d.state !== 'running')
    return (
      <EmptyState
        icon={<SquareTerminal size={20} />}
        title={d.state === 'paused' ? 'Container is paused' : 'Container isn’t running'}
        action={
          <Btn
            variant="primary"
            size="sm"
            icon={<Play size={13} />}
            onClick={async () => {
              const ok = await runContainerAction(d, d.state === 'paused' ? 'unpause' : 'start')
              if (!ok) notify('error', 'The shell needs a running container')
            }}
          >
            {d.state === 'paused' ? 'Resume container' : 'Start container'}
          </Btn>
        }
      >
        A shell runs <span className="font-mono">docker exec</span> inside the container, so it has to be running.
      </EmptyState>
    )

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="net-seg" role="radiogroup" aria-label="Shell">
          {(['sh', 'bash'] as const).map((s) => (
            <button
              key={s}
              type="button"
              role="radio"
              aria-checked={shell === s}
              onClick={() => setShell(s)}
              className={`net-seg-btn !px-2.5 !py-1 font-mono !text-[11.5px] ${shell === s ? 'net-seg-btn-active' : ''}`}
            >
              {s === 'sh' ? '/bin/sh' : '/bin/bash'}
            </button>
          ))}
        </div>
        {session ? (
          <>
            <Btn size="sm" variant="secondary" icon={<RotateCcw size={13} />} onClick={() => void open()} busy={opening}>
              New session
            </Btn>
            <Btn
              size="sm"
              variant="ghost"
              icon={<X size={13} />}
              onClick={() => {
                dispose()
                setSession(null)
                setExited(null)
              }}
            >
              Close
            </Btn>
          </>
        ) : (
          <Btn size="sm" variant="primary" icon={opening ? undefined : <SquareTerminal size={13} />} busy={opening} onClick={() => void open()}>
            Open shell
          </Btn>
        )}
        <span className="ml-auto font-mono text-[11px] text-slate-500">
          docker exec -it {d.name} {shell}
        </span>
      </div>
      {error && (
        <ErrorBox
          title="Couldn’t open a shell"
          detail={error}
          action={
            shell === 'bash' ? (
              <Btn
                size="sm"
                onClick={() => {
                  setShell('sh')
                  setError(null)
                }}
              >
                Try /bin/sh instead
              </Btn>
            ) : undefined
          }
        />
      )}
      {exited != null && (
        <p className="flex items-center gap-2 text-xs text-slate-500">
          Session ended (exit code {exited}).
          <button type="button" onClick={() => void open()} className="font-medium text-accent hover:underline">
            Reconnect
          </button>
        </p>
      )}
      <div className="h-[calc(100vh-23rem)] min-h-[22rem]">
        {session ? (
          <Suspense
            fallback={
              <div className="flex h-full items-center justify-center rounded-lg bg-[var(--log-bg)] text-xs text-[var(--log-muted)]">
                <Loader2 size={16} className="animate-spin" />
              </div>
            }
          >
            <TerminalView key={session} sessionId={session} onExit={onExit} />
          </Suspense>
        ) : (
          <div className="flex h-full flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-edge text-center">
            <SquareTerminal size={24} className="text-slate-500" />
            <p className="text-sm text-slate-400">Open an interactive shell inside {d.name}</p>
            <p className="text-xs text-slate-500">Runs as the container’s default user. Closing the tab ends the session.</p>
          </div>
        )}
      </div>
    </div>
  )
}
