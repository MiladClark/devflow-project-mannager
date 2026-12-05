/**
 * Top of the Git workspace: branch switcher, tracking / remote state, sync
 * buttons (fetch, pull, push with their variants), the "operation in
 * progress" banner and the operation log drawer.
 */
import { useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
  CircleDot,
  Cloud,
  CloudUpload,
  Copy,
  Download,
  ExternalLink,
  GitBranch,
  GitBranchPlus,
  GitMerge,
  History,
  Loader2,
  MoreHorizontal,
  RefreshCw,
  ScrollText,
  SkipForward,
  Terminal,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { Btn, IconBtn, Menu, MenuButton, Popover, SearchInput, copyText, type MenuItemDef } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { timeAgo } from '../../lib/format'
import { Avatar, GitHubMark, openUrl } from './bits'
import { currentBranch, githubRemote, useGit, useOpLog } from './context'
import { CreateBranchDialog, MergeDialog, RebaseDialog } from './dialogs'
import type { GitBranch as Branch } from '../../shared/git'

// ------------------------------------------------------------------ branch switcher

function BranchSwitcher() {
  const { status, branches, switchTo, busy } = useGit()
  const [open, setOpen] = useState(false)
  const [q, setQ] = useState('')
  const [create, setCreate] = useState<string | null>(null)
  const [active, setActive] = useState(0)
  const ref = useRef<HTMLButtonElement>(null)
  const cur = currentBranch(status)
  const detached = !!status && !cur && !!status.headOid

  const { local, remote } = useMemo(() => {
    const s = q.trim().toLowerCase()
    const match = (b: Branch) => !s || b.name.toLowerCase().includes(s)
    const localNames = new Set((branches?.local ?? []).map((b) => b.name))
    const loc = (branches?.local ?? []).filter(match).sort((a, b) => Number(b.isCurrent) - Number(a.isCurrent) || b.date - a.date)
    // remote branches that have no local branch of the same name
    const rem = (branches?.remote ?? []).filter((b) => match(b) && !b.name.endsWith('/HEAD') && !localNames.has(b.branch)).sort((a, b) => b.date - a.date)
    return { local: loc, remote: rem }
  }, [branches, q])

  const flat = [...local, ...remote]
  const pick = (b: Branch) => {
    setOpen(false)
    setQ('')
    if (b.isCurrent) return
    if (b.isRemote) switchTo({ kind: 'remote', name: b.name })
    else switchTo({ kind: 'local', name: b.name })
  }

  const row = (b: Branch, i: number) => (
    <button
      key={b.fullRef}
      type="button"
      onMouseEnter={() => setActive(i)}
      onClick={() => pick(b)}
      className={`group flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left ${i === active ? 'bg-panel2' : ''}`}
    >
      <span className="flex w-4 shrink-0 justify-center">
        {b.isCurrent ? <Check size={13} className="text-accent" /> : <GitBranch size={13} className={b.isRemote ? 'text-violet-300' : 'text-slate-500'} />}
      </span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className={`truncate font-mono text-[12.5px] ${b.isCurrent ? 'text-accent' : 'text-slate-200'}`}>{b.name}</span>
        <span className="truncate text-[11px] text-slate-500">
          {b.subject} · {timeAgo(b.date)}
        </span>
      </span>
      {!b.isRemote && (b.ahead > 0 || b.behind > 0) && (
        <span className="flex shrink-0 items-center gap-1 font-mono text-[10.5px] text-slate-400">
          {b.ahead > 0 && (
            <span className="flex items-center text-emerald-400">
              <ArrowUp size={10} />
              {b.ahead}
            </span>
          )}
          {b.behind > 0 && (
            <span className="flex items-center text-amber-400">
              <ArrowDown size={10} />
              {b.behind}
            </span>
          )}
        </span>
      )}
      {b.gone && <span className="shrink-0 text-[10px] text-rose-400">gone</span>}
    </button>
  )

  return (
    <>
      <button
        ref={ref}
        type="button"
        disabled={!!busy && busy.startsWith('Switch')}
        onClick={() => {
          setOpen((o) => !o)
          setActive(0)
        }}
        className="press group flex h-9 min-w-0 items-center gap-2 rounded-lg border border-edge bg-bg/50 pr-2 pl-2.5 transition-colors hover:border-accent/50"
        title="Switch branch"
      >
        {detached ? <CircleDot size={15} className="shrink-0 text-rose-300" /> : <GitBranch size={15} className="shrink-0 text-accent" />}
        <span className="flex min-w-0 flex-col items-start leading-tight">
          <span className="text-[9.5px] font-semibold tracking-wider text-slate-500 uppercase">{detached ? 'Detached HEAD' : 'Current branch'}</span>
          <span className="max-w-[260px] truncate font-mono text-[13px] font-semibold text-white">{detached ? status?.headOid?.slice(0, 8) : (cur ?? status?.branch ?? '—')}</span>
        </span>
        {busy?.startsWith('Switch') ? <Loader2 size={13} className="ml-1 animate-spin text-slate-400" /> : <ChevronDown size={14} className="ml-1 shrink-0 text-slate-500 group-hover:text-slate-300" />}
      </button>
      <Popover open={open} anchor={ref.current} onClose={() => setOpen(false)} width={400} ignoreRefs={[ref]} className="max-h-[460px]" ariaLabel="Switch branch">
        <div className="sticky top-0 z-[1] flex items-center gap-2 border-b border-edge bg-[inherit] p-2">
          <SearchInput
            size="sm"
            value={q}
            onChange={(v) => {
              setQ(v)
              setActive(0)
            }}
            autoFocus
            className="flex-1"
            placeholder="Find or create a branch…"
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                setActive((a) => Math.min(a + 1, flat.length - 1))
              } else if (e.key === 'ArrowUp') {
                e.preventDefault()
                setActive((a) => Math.max(a - 1, 0))
              } else if (e.key === 'Enter') {
                e.preventDefault()
                if (flat[active]) pick(flat[active])
                else if (q.trim()) {
                  setOpen(false)
                  setCreate(q.trim())
                }
              }
            }}
          />
          <Btn
            size="sm"
            variant="secondary"
            icon={<GitBranchPlus size={13} />}
            onClick={() => {
              setOpen(false)
              setCreate(q.trim() || '')
            }}
          >
            New
          </Btn>
        </div>
        <div className="p-1">
          {local.length > 0 && <p className="px-2.5 pt-1.5 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Local · {local.length}</p>}
          {local.map((b, i) => row(b, i))}
          {remote.length > 0 && <p className="px-2.5 pt-2.5 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Remote · {remote.length}</p>}
          {remote.map((b, i) => row(b, local.length + i))}
          {!flat.length && (
            <div className="flex flex-col items-center gap-2 px-3 py-6 text-center">
              <p className="text-xs text-slate-500">{q ? `No branch matches “${q}”.` : 'No branches yet.'}</p>
              {q.trim() && (
                <Btn
                  size="sm"
                  variant="primary"
                  icon={<GitBranchPlus size={13} />}
                  onClick={() => {
                    setOpen(false)
                    setCreate(q.trim())
                  }}
                >
                  Create “{q.trim()}”
                </Btn>
              )}
            </div>
          )}
        </div>
      </Popover>
      <CreateBranchDialogPrefilled name={create} onClose={() => setCreate(null)} />
    </>
  )
}

function CreateBranchDialogPrefilled({ name, onClose }: { name: string | null; onClose: () => void }) {
  // CreateBranchDialog resets its fields on open; pass the typed name through a key + effect-free prop
  return <CreateBranchDialog open={name !== null} onClose={onClose} key={name ?? 'closed'} initialName={name ?? ''} />
}

// ------------------------------------------------------------------ split button

function SplitBtn({
  label,
  icon,
  onClick,
  items,
  busy,
  disabled,
  tone = 'secondary',
  title,
  badge,
}: {
  label: string
  icon: React.ReactNode
  onClick: () => void
  items: MenuItemDef[]
  busy?: boolean
  disabled?: boolean
  tone?: 'secondary' | 'primary'
  title?: string
  badge?: React.ReactNode
}) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLButtonElement>(null)
  const base =
    tone === 'primary'
      ? 'bg-accent text-accent-fg hover:bg-cyan-300 border-transparent font-semibold'
      : 'border-edge text-slate-300 hover:border-accent/50 hover:text-white bg-bg/40'
  return (
    <div className="flex">
      <button
        type="button"
        title={title}
        disabled={disabled || busy}
        onClick={onClick}
        className={`press inline-flex h-9 items-center gap-1.5 rounded-l-lg border px-3 text-[12.5px] font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${base}`}
      >
        {busy ? <Loader2 size={14} className="animate-spin" /> : icon}
        {label}
        {badge}
      </button>
      <button
        ref={ref}
        type="button"
        aria-label={`${label} options`}
        disabled={disabled || busy}
        onClick={() => setOpen((o) => !o)}
        className={`press inline-flex h-9 w-7 items-center justify-center rounded-r-lg border border-l-0 transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${base} ${tone === 'primary' ? 'border-l border-l-black/15' : ''}`}
      >
        <ChevronDown size={13} />
      </button>
      <Menu open={open} anchor={ref.current} onClose={() => setOpen(false)} items={items} placement="bottom-end" width={260} ignoreRefs={[ref]} />
    </div>
  )
}

// ------------------------------------------------------------------ header

export function RepoHeader({ onShowLog }: { onShowLog: () => void }) {
  const { status, remotes, run, busy, refresh, go, branches } = useGit()
  const [merge, setMerge] = useState(false)
  const [rebase, setRebase] = useState(false)
  const [createBranch, setCreateBranch] = useState(false)
  const [refreshing, setRefreshing] = useState(false)
  const cur = currentBranch(status)
  const gh = githubRemote(remotes)
  const origin = remotes?.find((r) => r.name === 'origin') ?? remotes?.[0]
  const hasRemote = !!remotes?.length
  const ahead = status?.ahead ?? 0
  const behind = status?.behind ?? 0
  const upstream = status?.upstream
  const localBranch = branches?.local.find((b) => b.isCurrent)
  const busyIs = (prefix: string) => !!busy && busy.startsWith(prefix)

  const doPush = async (force: 'none' | 'lease' | 'force' = 'none', followTags = false) => {
    if (force !== 'none') {
      const ok = await confirmAction({
        title: force === 'lease' ? 'Force push (with lease)?' : 'Force push?',
        message:
          force === 'lease'
            ? `Overwrites ${upstream ?? 'the remote branch'} with your local history, unless someone else pushed to it since your last fetch.`
            : `Overwrites ${upstream ?? 'the remote branch'} with your local history, even if others pushed to it. Their commits may be lost.`,
        confirmLabel: 'Force push',
        variant: 'danger',
      })
      if (!ok) return
    }
    await run({ type: 'push', force, followTags, setUpstream: !status?.hasUpstream }, { success: status?.hasUpstream ? `Pushed ${cur}` : `Published ${cur} to ${origin?.name ?? 'origin'}` })
  }

  const pushLabel = !hasRemote ? 'Publish' : !status?.hasUpstream ? 'Publish branch' : 'Push'
  const pushItems: MenuItemDef[] = [
    { heading: true, label: 'Push' },
    { label: 'Push', icon: <Upload size={14} />, hint: ahead ? `↑${ahead}` : undefined, onSelect: () => doPush() },
    { label: 'Push with tags', icon: <Upload size={14} />, onSelect: () => doPush('none', true) },
    { separator: true },
    { label: 'Force push (with lease)', icon: <AlertTriangle size={14} />, onSelect: () => doPush('lease') },
    { label: 'Force push', icon: <AlertTriangle size={14} />, danger: true, onSelect: () => doPush('force') },
  ]
  const pullItems: MenuItemDef[] = [
    { heading: true, label: 'Pull strategy' },
    { label: 'Pull (default)', icon: <Download size={14} />, hint: 'git pull', onSelect: () => run({ type: 'pull' }) },
    { label: 'Pull with merge', icon: <GitMerge size={14} />, hint: '--no-rebase', onSelect: () => run({ type: 'pull', mode: 'merge' }) },
    { label: 'Pull with rebase', icon: <History size={14} />, hint: '--rebase', onSelect: () => run({ type: 'pull', mode: 'rebase' }) },
    { label: 'Fast-forward only', icon: <SkipForward size={14} />, hint: '--ff-only', onSelect: () => run({ type: 'pull', mode: 'ffOnly' }) },
    { separator: true },
    { label: 'Pull, stashing my changes', icon: <Download size={14} />, hint: '--autostash', onSelect: () => run({ type: 'pull', mode: 'rebase', autostash: true }) },
  ]
  const fetchItems: MenuItemDef[] = [
    { label: 'Fetch origin', icon: <RefreshCw size={14} />, hint: '--prune', onSelect: () => run({ type: 'fetch', prune: true }) },
    { label: 'Fetch all remotes', icon: <Cloud size={14} />, hint: '--all', onSelect: () => run({ type: 'fetch', all: true, prune: true }) },
    { label: 'Fetch tags', icon: <Download size={14} />, hint: '--tags', onSelect: () => run({ type: 'fetch', tags: true }) },
  ]
  const moreItems: MenuItemDef[] = [
    { label: 'New branch…', icon: <GitBranchPlus size={14} />, onSelect: () => setCreateBranch(true) },
    { label: `Merge into ${cur ?? 'HEAD'}…`, icon: <GitMerge size={14} />, onSelect: () => setMerge(true), disabled: !cur },
    { label: `Rebase ${cur ?? 'HEAD'}…`, icon: <History size={14} />, onSelect: () => setRebase(true), disabled: !cur },
    { separator: true },
    { label: 'Open repository on GitHub', icon: <GitHubMark size={14} />, disabled: !gh?.webUrl, onSelect: () => openUrl(gh?.webUrl) },
    { label: 'Open this branch on GitHub', icon: <ExternalLink size={14} />, disabled: !gh?.webUrl || !cur, onSelect: () => openUrl(`${gh?.webUrl}/tree/${cur}`) },
    { label: 'Copy branch name', icon: <Copy size={14} />, disabled: !cur, onSelect: () => copyText(cur ?? '', 'Branch name copied') },
    { label: 'Copy remote URL', icon: <Copy size={14} />, disabled: !origin, onSelect: () => copyText(origin?.fetchUrl ?? '', 'Remote URL copied') },
    { separator: true },
    { label: 'Operation log', icon: <ScrollText size={14} />, onSelect: onShowLog },
    { label: 'Repository settings', icon: <Terminal size={14} />, onSelect: () => go({ tab: 'settings' }) },
  ]

  return (
    <div className="flex flex-col gap-3 border-b border-edge px-4 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <BranchSwitcher />
        {upstream ? (
          <span
            className="flex h-9 items-center gap-2 rounded-lg border border-edge bg-bg/30 px-2.5 text-[12px] text-slate-400"
            title={`Tracking ${upstream}: ${ahead} ahead, ${behind} behind`}
          >
            <Cloud size={13} className="text-slate-500" />
            <span className="font-mono">{upstream}</span>
            <span className={`flex items-center font-mono ${ahead ? 'text-emerald-400' : 'text-slate-600'}`}>
              <ArrowUp size={11} />
              {ahead}
            </span>
            <span className={`flex items-center font-mono ${behind ? 'text-amber-400' : 'text-slate-600'}`}>
              <ArrowDown size={11} />
              {behind}
            </span>
            {localBranch?.gone && <span className="text-rose-400">upstream gone</span>}
          </span>
        ) : cur && hasRemote ? (
          <span className="flex h-9 items-center gap-1.5 rounded-lg border border-dashed border-edge px-2.5 text-[12px] text-slate-500" title="This branch has not been pushed yet">
            <CloudUpload size={13} /> Not published
          </span>
        ) : null}
        {gh?.github ? (
          <button
            type="button"
            onClick={() => openUrl(gh.webUrl)}
            className="press flex h-9 items-center gap-2 rounded-lg border border-edge bg-bg/30 px-2.5 text-[12px] text-slate-300 hover:border-accent/50 hover:text-white"
            title={gh.fetchUrl}
          >
            <GitHubMark size={14} />
            <span className="font-medium">
              {gh.github.owner}/{gh.github.name}
            </span>
            <ExternalLink size={11} className="text-slate-500" />
          </button>
        ) : origin ? (
          <span className="flex h-9 max-w-[280px] items-center gap-2 rounded-lg border border-edge bg-bg/30 px-2.5 text-[12px] text-slate-400" title={origin.fetchUrl}>
            <Cloud size={13} />
            <span className="truncate font-mono">{origin.fetchUrl}</span>
          </span>
        ) : null}

        <span className="flex-1" />

        {hasRemote ? (
          <>
            <SplitBtn label="Fetch" icon={<RefreshCw size={14} />} onClick={() => run({ type: 'fetch', prune: true })} items={fetchItems} busy={busyIs('Fetch')} title="git fetch --prune" />
            <SplitBtn
              label="Pull"
              icon={<Download size={14} />}
              onClick={() => run({ type: 'pull' })}
              items={pullItems}
              busy={busyIs('Pull')}
              disabled={!status?.hasUpstream}
              tone={behind > 0 ? 'primary' : 'secondary'}
              title={status?.hasUpstream ? `Pull from ${upstream}` : 'Publish the branch first'}
              badge={behind > 0 ? <span className="ml-0.5 rounded-full bg-black/15 px-1.5 font-mono text-[10.5px]">↓{behind}</span> : undefined}
            />
            <SplitBtn
              label={pushLabel}
              icon={status?.hasUpstream ? <Upload size={14} /> : <CloudUpload size={14} />}
              onClick={() => doPush()}
              items={pushItems}
              busy={busyIs('Push') || busyIs('Force')}
              disabled={!cur}
              tone={(ahead > 0 && behind === 0) || (!status?.hasUpstream && !!cur) ? 'primary' : 'secondary'}
              title={status?.hasUpstream ? `Push to ${upstream}` : `Push ${cur} to ${origin?.name ?? 'origin'} and track it`}
              badge={ahead > 0 ? <span className="ml-0.5 rounded-full bg-black/15 px-1.5 font-mono text-[10.5px]">↑{ahead}</span> : undefined}
            />
          </>
        ) : (
          <Btn size="md" variant="primary" icon={<CloudUpload size={14} />} onClick={() => go({ tab: 'settings' })}>
            Add a remote
          </Btn>
        )}
        <IconBtn
          label="Refresh"
          onClick={async () => {
            setRefreshing(true)
            await refresh()
            setRefreshing(false)
          }}
        >
          <RefreshCw size={15} className={refreshing ? 'animate-spin' : ''} />
        </IconBtn>
        <LogButton onClick={onShowLog} />
        <MoreButton items={moreItems} />
      </div>

      {status?.lastCommit && (
        <div className="flex min-w-0 items-center gap-2 text-[12px] text-slate-500">
          <Avatar name={status.lastCommit.author} size={18} />
          <span className="text-slate-400">{status.lastCommit.author}</span>
          <span className="min-w-0 truncate text-slate-300">{status.lastCommit.subject}</span>
          <button type="button" onClick={() => go({ tab: 'history', sha: status.headOid })} className="shrink-0 font-mono text-accent/80 hover:text-accent hover:underline" title="Show in history">
            {status.lastCommit.hash}
          </button>
          <span className="shrink-0">· {timeAgo(Date.parse(status.lastCommit.dateIso))}</span>
          <span className="flex-1" />
          {status.fetchedAt > 0 && <span className="shrink-0 text-[11px] text-slate-600">updated {timeAgo(status.fetchedAt)}</span>}
        </div>
      )}

      <OperationBanner />

      <MergeDialog open={merge} onClose={() => setMerge(false)} />
      <RebaseDialog open={rebase} onClose={() => setRebase(false)} />
      <CreateBranchDialog open={createBranch} onClose={() => setCreateBranch(false)} />
    </div>
  )
}

function MoreButton({ items }: { items: MenuItemDef[] }) {
  return (
    <MenuButton
      items={items}
      placement="bottom-end"
      width={270}
      ariaLabel="More actions"
      title="More actions"
      className="press inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-panel2 hover:text-white"
    >
      <MoreHorizontal size={16} />
    </MenuButton>
  )
}

function LogButton({ onClick }: { onClick: () => void }) {
  const { projectId } = useGit()
  const entries = useOpLog((s) => s.byProject[projectId])
  const n = entries?.length ?? 0
  const failed = entries?.[0] && !entries[0].ok
  return (
    <IconBtn label="Operation log" onClick={onClick} className="relative">
      <ScrollText size={15} />
      {n > 0 && (
        <span className={`absolute -top-0.5 -right-0.5 min-w-[15px] rounded-full px-1 text-[9px] leading-[15px] font-bold ${failed ? 'bg-rose-500 text-white' : 'bg-accent text-accent-fg'}`}>
          {n > 99 ? '99+' : n}
        </span>
      )}
    </IconBtn>
  )
}

// ------------------------------------------------------------------ operation in progress

function OperationBanner() {
  const { status, run, busy, go } = useGit()
  const op = status?.operation
  if (!op || op === 'bisect') {
    if (op === 'bisect')
      return (
        <div className="flex items-center gap-2 rounded-lg border border-sky-500/30 bg-sky-500/10 px-3 py-2 text-[12.5px] text-sky-300">
          <AlertTriangle size={14} /> A bisect session is running — finish it from a terminal with <span className="font-mono">git bisect reset</span>.
        </div>
      )
    return null
  }
  const conflicts = status?.conflictedCount ?? 0
  const name = op === 'cherry-pick' ? 'Cherry-pick' : op[0].toUpperCase() + op.slice(1)
  const step = op === 'rebase' && status?.rebaseStep && status?.rebaseTotal ? ` — commit ${status.rebaseStep} of ${status.rebaseTotal}` : ''
  return (
    <div className={`flex flex-wrap items-center gap-3 rounded-xl border px-3.5 py-2.5 ${conflicts ? 'border-orange-500/40 bg-orange-500/10' : 'border-sky-500/30 bg-sky-500/10'}`}>
      <AlertTriangle size={16} className={conflicts ? 'text-orange-400' : 'text-sky-300'} />
      <div className="min-w-0 flex-1">
        <p className="text-[13px] font-semibold text-white">
          {name} in progress{step}
        </p>
        <p className="text-[12px] text-slate-400">
          {conflicts
            ? `${conflicts} file${conflicts === 1 ? ' has' : 's have'} conflicts. Resolve them in the Changes tab, stage the result, then continue.`
            : 'All conflicts are resolved — continue to finish, or abort to go back.'}
        </p>
      </div>
      {conflicts > 0 && (
        <Btn size="sm" variant="secondary" onClick={() => go({ tab: 'changes' })}>
          Show conflicts
        </Btn>
      )}
      {op === 'rebase' && (
        <Btn size="sm" variant="ghost" icon={<SkipForward size={13} />} disabled={!!busy} onClick={() => run({ type: 'skipOp', op })}>
          Skip commit
        </Btn>
      )}
      <Btn
        size="sm"
        variant="danger-soft"
        icon={<X size={13} />}
        disabled={!!busy}
        onClick={async () => {
          const ok = await confirmAction({ title: `Abort the ${op}?`, message: `Everything goes back to how it was before the ${op} started.`, confirmLabel: `Abort ${op}`, variant: 'warning' })
          if (ok) await run({ type: 'abortOp', op })
        }}
      >
        Abort
      </Btn>
      <Btn size="sm" variant="primary" icon={<Check size={13} />} disabled={!!busy || conflicts > 0} busy={busy?.startsWith('Continue')} onClick={() => run({ type: 'continueOp', op })}>
        Continue {op}
      </Btn>
    </div>
  )
}

// ------------------------------------------------------------------ operation log

const NO_ENTRIES: never[] = []

export function OpLogDrawer({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { projectId } = useGit()
  const entries = useOpLog((s) => s.byProject[projectId]) ?? NO_ENTRIES
  const clear = useOpLog((s) => s.clear)
  if (!open) return null
  return (
    <div className="net-drawer absolute inset-y-0 right-0 z-30 flex w-[440px] max-w-full flex-col border-l border-edge bg-panel shadow-2xl">
      <div className="flex items-center gap-2 border-b border-edge px-4 py-3">
        <ScrollText size={15} className="text-accent" />
        <p className="flex-1 text-sm font-semibold text-white">Operation log</p>
        <Btn size="xs" variant="ghost" icon={<Trash2 size={12} />} onClick={() => clear(projectId)} disabled={!entries.length}>
          Clear
        </Btn>
        <IconBtn label="Close" size="sm" onClick={onClose}>
          <X size={15} />
        </IconBtn>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {!entries.length ? (
          <p className="px-2 py-10 text-center text-xs text-slate-500">Every git and GitHub command this workspace runs shows up here, with its output.</p>
        ) : (
          <div className="flex flex-col gap-2">
            {entries.map((e) => (
              <div key={e.id} className={`rounded-lg border px-3 py-2 ${e.ok ? 'border-edge bg-bg/30' : 'border-rose-500/30 bg-rose-500/5'}`}>
                <div className="flex items-center gap-2">
                  {e.ok ? <Check size={13} className="shrink-0 text-emerald-400" /> : <X size={13} className="shrink-0 text-rose-400" />}
                  <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-slate-200">{e.label}</span>
                  <span className="shrink-0 text-[10.5px] text-slate-500">{new Date(e.at).toLocaleTimeString([], { hour12: false })}</span>
                </div>
                {e.command && (
                  <div className="group mt-1.5 flex items-start gap-1 rounded-md bg-bg/60 px-2 py-1">
                    <span className="mt-px text-[11px] text-slate-600 select-none">$</span>
                    <pre className="min-w-0 flex-1 font-mono text-[11px] whitespace-pre-wrap break-all text-slate-300 select-text">{e.command}</pre>
                    <button type="button" className="opacity-0 group-hover:opacity-100" onClick={() => copyText(e.command ?? '', 'Command copied')} aria-label="Copy command">
                      <Copy size={11} className="text-slate-500 hover:text-slate-200" />
                    </button>
                  </div>
                )}
                {(e.output || e.error) && (
                  <pre className={`mt-1.5 max-h-40 overflow-auto font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words select-text ${e.ok ? 'text-slate-400' : 'text-rose-300'}`}>
                    {(e.ok ? e.output : e.error)?.trim()}
                  </pre>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
