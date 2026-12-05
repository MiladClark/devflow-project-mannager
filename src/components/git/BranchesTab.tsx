/**
 * Branches: local and remote branches with tracking state and every branch
 * action, plus a compare view (base ← head: ahead / behind, commits, files)
 * that can open a pull request.
 */
import { useEffect, useMemo, useState } from 'react'
import {
  ArrowDown,
  ArrowLeft,
  ArrowLeftRight,
  ArrowUp,
  Check,
  Cloud,
  CloudUpload,
  Copy,
  ExternalLink,
  GitBranch,
  GitBranchPlus,
  GitCommitHorizontal,
  GitMerge,
  GitPullRequest,
  History,
  Link2,
  Link2Off,
  MoreHorizontal,
  Pencil,
  Trash2,
} from 'lucide-react'
import { Btn, Dialog, MenuButton, SearchInput, copyText, useContextMenu, type MenuItemDef } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import { timeAgo } from '../../lib/format'
import type { GitBranch as Branch } from '../../shared/git'
import { Avatar, DiffStat, EmptyState, GitHubMark, LoadingRows, Seg, StatusLetter, fullDate, openUrl, useGitRead } from './bits'
import { currentBranch, githubRemote, useGit } from './context'
import { CreateBranchDialog, MergeDialog, RebaseDialog, RefPicker, RenameBranchDialog, useRefOptions } from './dialogs'
import { DiffToolbarToggles, PatchView, useDiffPrefs } from './DiffView'

// ------------------------------------------------------------------ helpers

export function defaultBranchName(local: Branch[] | undefined, remote: Branch[] | undefined): string {
  const names = new Set((local ?? []).map((b) => b.name))
  for (const n of ['main', 'master', 'develop', 'trunk']) if (names.has(n)) return n
  const r = (remote ?? []).find((b) => /^origin\/(main|master)$/.test(b.name))
  return r?.name ?? local?.[0]?.name ?? 'main'
}

function TrackBar({ ahead, behind }: { ahead: number; behind: number }) {
  const max = Math.max(ahead, behind, 1)
  return (
    <span className="flex w-28 items-center gap-1" title={`${ahead} ahead, ${behind} behind upstream`}>
      <span className="flex w-1/2 items-center justify-end gap-1">
        {behind > 0 && <span className="font-mono text-[10.5px] text-amber-400">{behind}</span>}
        <span className="flex h-1.5 flex-1 justify-end overflow-hidden rounded-l-full bg-slate-500/10">
          <span className="h-full rounded-l-full bg-amber-400/70" style={{ width: `${(behind / max) * 100}%` }} />
        </span>
      </span>
      <span className="h-3 w-px bg-slate-500/40" />
      <span className="flex w-1/2 items-center gap-1">
        <span className="flex h-1.5 flex-1 overflow-hidden rounded-r-full bg-slate-500/10">
          <span className="h-full rounded-r-full bg-emerald-400/70" style={{ width: `${(ahead / max) * 100}%` }} />
        </span>
        {ahead > 0 && <span className="font-mono text-[10.5px] text-emerald-400">{ahead}</span>}
      </span>
    </span>
  )
}

function SetUpstreamDialog({ branch, onClose }: { branch: string | null; onClose: () => void }) {
  const { run } = useGit()
  const options = useRefOptions({ local: false, remote: true })
  const [up, setUp] = useState('')
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (branch) setUp(options.find((o) => o.value.endsWith(`/${branch}`))?.value ?? '')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [branch])
  return (
    <Dialog
      open={!!branch}
      onClose={onClose}
      busy={busy}
      width={440}
      icon={<Link2 size={16} className="text-accent" />}
      title={
        <>
          Track an upstream for <span className="font-mono">{branch}</span>
        </>
      }
      description="Pull and push use the upstream by default, and ahead / behind counts are measured against it."
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn
            variant="primary"
            disabled={!up}
            busy={busy}
            onClick={async () => {
              setBusy(true)
              const r = await run({ type: 'setUpstream', branch: branch!, upstream: up })
              setBusy(false)
              if (r.ok) onClose()
            }}
          >
            Set upstream
          </Btn>
        </>
      }
    >
      <RefPicker value={up} onChange={setUp} options={options} allowCustom={false} placeholder="Choose a remote branch…" ariaLabel="Upstream" />
    </Dialog>
  )
}

// ------------------------------------------------------------------ compare

export function CompareView({ base: base0, head: head0, onBack }: { base: string; head: string; onBack?: () => void }) {
  const { projectId, epoch, go, remotes, branches } = useGit()
  const options = useRefOptions()
  const ignoreWs = useDiffPrefs((s) => s.ignoreWs)
  const [base, setBase] = useState(base0)
  const [head, setHead] = useState(head0)
  const [tab, setTab] = useState<'commits' | 'files'>('commits')
  useEffect(() => {
    setBase(base0)
    setHead(head0)
  }, [base0, head0])
  const cmp = useGitRead(base && head ? () => api.gitCompare(projectId, base, head) : null, [projectId, base, head, epoch])
  const diff = useGitRead(
    base && head && tab === 'files' ? () => api.gitDiff(projectId, { kind: 'range', from: base, to: head, threeDot: true }, { ignoreWhitespace: ignoreWs }) : null,
    [projectId, base, head, tab, epoch, ignoreWs],
  )
  const gh = githubRemote(remotes)
  const headIsBranch = !!branches?.local.some((b) => b.name === head) || !!branches?.remote.some((b) => b.name === head)
  // GitHub wants plain branch names (no `origin/` prefix)
  const strip = (r: string) => (branches?.remote.some((b) => b.name === r) ? r.split('/').slice(1).join('/') : r)
  const baseName = strip(base)
  const headName = strip(head)
  const c = cmp.data

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-edge px-4 py-3">
        {onBack && (
          <Btn size="sm" variant="ghost" icon={<ArrowLeft size={14} />} onClick={onBack}>
            Branches
          </Btn>
        )}
        <span className="text-[11.5px] text-slate-500">base</span>
        <RefPicker value={base} onChange={setBase} options={options} className="w-52" ariaLabel="Base" />
        <button
          type="button"
          onClick={() => {
            setBase(head)
            setHead(base)
          }}
          className="press rounded-lg p-2 text-slate-400 hover:bg-panel2 hover:text-white"
          title="Swap base and compare"
          aria-label="Swap"
        >
          <ArrowLeftRight size={14} />
        </button>
        <span className="text-[11.5px] text-slate-500">compare</span>
        <RefPicker value={head} onChange={setHead} options={options} className="w-52" ariaLabel="Compare" />
        <span className="flex-1" />
        {gh && headIsBranch && c && c.ahead > 0 && (
          <Btn size="sm" variant="primary" icon={<GitPullRequest size={14} />} onClick={() => go({ tab: 'prs', createPr: { head: headName, base: baseName } })}>
            Create pull request
          </Btn>
        )}
      </div>
      {cmp.error ? (
        <div className="p-4">
          <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{cmp.error}</p>
        </div>
      ) : !c ? (
        <LoadingRows rows={6} />
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-4 border-b border-edge bg-panel2/30 px-4 py-3">
            <div className="flex items-center gap-3">
              <span className="flex items-center gap-1.5 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 text-[12px] text-emerald-300">
                <ArrowUp size={13} /> {c.ahead} ahead
              </span>
              <span className="flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-[12px] text-amber-300">
                <ArrowDown size={13} /> {c.behind} behind
              </span>
            </div>
            <p className="text-[12.5px] text-slate-400">
              {c.ahead === 0 && c.behind === 0 ? (
                'These refs point at the same history.'
              ) : c.ahead === 0 ? (
                <>
                  <span className="font-mono text-slate-200">{head}</span> has nothing that isn’t already in <span className="font-mono text-slate-200">{base}</span>.
                </>
              ) : (
                <>
                  <span className="font-mono text-slate-200">{head}</span> has {c.ahead} commit{c.ahead === 1 ? '' : 's'} · {c.stats.files} file{c.stats.files === 1 ? '' : 's'} ·{' '}
                  <DiffStat add={c.stats.additions} del={c.stats.deletions} bar={false} />
                  {c.behind > 0 && <span className="text-amber-300/80"> — {c.behind} new commit{c.behind === 1 ? '' : 's'} on the base since it branched</span>}
                </>
              )}
            </p>
            <span className="flex-1" />
            {c.mergeBase && <span className="font-mono text-[11px] text-slate-500">merge base {c.mergeBase.slice(0, 7)}</span>}
          </div>
          <div className="flex items-center gap-3 border-b border-edge px-4 py-2">
            <Seg
              value={tab}
              onChange={setTab}
              options={[
                { value: 'commits', label: 'Commits', count: c.commits.length },
                { value: 'files', label: 'Files changed', count: c.files.length },
              ]}
            />
            <span className="flex-1" />
            {tab === 'files' && <DiffToolbarToggles />}
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto">
            {tab === 'commits' ? (
              c.commits.length ? (
                <div className="p-2">
                  {c.commits.map((cm) => (
                    <button
                      key={cm.sha}
                      type="button"
                      onClick={() => go({ tab: 'history', sha: cm.sha })}
                      className="flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-left hover:bg-slate-500/10"
                    >
                      <GitCommitHorizontal size={14} className="shrink-0 text-slate-500" />
                      <span className="min-w-0 flex-1 truncate text-[12.5px] text-slate-200">{cm.subject}</span>
                      <Avatar name={cm.author} size={18} />
                      <span className="w-28 truncate text-[11.5px] text-slate-400">{cm.author}</span>
                      <span className="w-16 text-right text-[11px] text-slate-500">{timeAgo(cm.date)}</span>
                      <span className="w-16 text-right font-mono text-[11px] text-slate-500">{cm.shortSha}</span>
                    </button>
                  ))}
                </div>
              ) : (
                <EmptyState icon={<GitCommitHorizontal size={20} />} title="No commits to compare" />
              )
            ) : (
              <div className="p-3">
                {c.files.length > 0 && (
                  <div className="mb-3 rounded-xl border border-edge bg-panel p-2">
                    {c.files.map((f, i) => (
                      <div key={`${i}:${f.path}`} className="flex items-center gap-2 px-2 py-0.5 text-[12px]">
                        <StatusLetter code={f.status} />
                        <span className="min-w-0 flex-1 truncate font-mono text-slate-300">{f.path}</span>
                        <DiffStat add={f.additions} del={f.deletions} />
                      </div>
                    ))}
                  </div>
                )}
                {diff.data ? <PatchView patch={diff.data.patch} truncated={diff.data.truncated} /> : diff.error ? <p className="font-mono text-xs text-rose-300">{diff.error}</p> : <div className="h-40 animate-pulse rounded-xl bg-slate-500/10" />}
              </div>
            )}
          </div>
        </>
      )}
    </div>
  )
}

// ------------------------------------------------------------------ the tab

export function BranchesTab() {
  const { status, branches, remotes, run, nav, go, switchTo, refresh } = useGit()
  const [kind, setKind] = useState<'local' | 'remote'>('local')
  const [q, setQ] = useState('')
  const [compare, setCompare] = useState<{ base: string; head: string } | null>(null)
  const [create, setCreate] = useState<{ start?: string } | null>(null)
  const [rename, setRename] = useState<string | null>(null)
  const [merge, setMerge] = useState<string | null>(null)
  const [rebase, setRebase] = useState<string | null>(null)
  const [upstreamFor, setUpstreamFor] = useState<string | null>(null)
  const ctx = useContextMenu()
  const cur = currentBranch(status)
  const gh = githubRemote(remotes)
  const def = defaultBranchName(branches?.local, branches?.remote)

  useEffect(() => {
    if (nav.tab === 'branches' && nav.compare) setCompare(nav.compare)
  }, [nav])
  useEffect(() => {
    void refresh({ quiet: true })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const filter = (b: Branch) => !q.trim() || b.name.toLowerCase().includes(q.trim().toLowerCase())
  const local = useMemo(() => (branches?.local ?? []).filter(filter).sort((a, b) => Number(b.isCurrent) - Number(a.isCurrent) || b.date - a.date), [branches, q])
  const remoteGroups = useMemo(() => {
    const m = new Map<string, Branch[]>()
    for (const b of (branches?.remote ?? []).filter((b) => filter(b) && !b.name.endsWith('/HEAD'))) {
      const r = b.remote ?? b.name.split('/')[0]
      m.set(r, [...(m.get(r) ?? []), b])
    }
    for (const list of m.values()) list.sort((a, b) => b.date - a.date)
    return [...m.entries()]
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [branches, q])

  const deleteLocal = async (b: Branch) => {
    const ok = await confirmAction({ title: `Delete ${b.name}?`, message: 'The local branch is removed. Its commits stay reachable from other branches or the remote, if they are there.', confirmLabel: 'Delete branch', variant: 'danger' })
    if (!ok) return
    const res = await run({ type: 'deleteBranch', name: b.name }, { quietError: true })
    if (!res.ok && /not fully merged/i.test(res.error ?? '')) {
      const force = await confirmAction({
        title: `${b.name} is not fully merged`,
        message: 'It has commits that are not on your current branch or its upstream. Deleting it anyway can lose that work.',
        confirmLabel: 'Delete anyway',
        variant: 'danger',
      })
      if (force) await run({ type: 'deleteBranch', name: b.name, force: true })
    } else if (!res.ok) {
      await run({ type: 'deleteBranch', name: b.name })
    }
  }

  const localItems = (b: Branch): MenuItemDef[] => [
    { label: 'Switch to branch', icon: <Check size={14} />, disabled: b.isCurrent, onSelect: () => switchTo({ kind: 'local', name: b.name }) },
    { label: `Merge into ${cur ?? 'HEAD'}…`, icon: <GitMerge size={14} />, disabled: b.isCurrent || !cur, onSelect: () => setMerge(b.name) },
    { label: `Rebase ${cur ?? 'HEAD'} onto this…`, icon: <History size={14} />, disabled: b.isCurrent || !cur, onSelect: () => setRebase(b.name) },
    { label: 'New branch from here…', icon: <GitBranchPlus size={14} />, onSelect: () => setCreate({ start: b.name }) },
    { separator: true },
    { label: `Compare with ${def}`, icon: <ArrowLeftRight size={14} />, disabled: b.name === def, onSelect: () => setCompare({ base: def, head: b.name }) },
    { label: 'Create pull request', icon: <GitPullRequest size={14} />, disabled: !gh || b.name === def, onSelect: () => go({ tab: 'prs', createPr: { head: b.name, base: def } }) },
    { label: b.upstream ? 'Push' : 'Publish branch', icon: <CloudUpload size={14} />, disabled: !remotes?.length, onSelect: () => run({ type: 'push', branch: b.name, setUpstream: !b.upstream }) },
    b.upstream
      ? { label: `Stop tracking ${b.upstream}`, icon: <Link2Off size={14} />, onSelect: () => run({ type: 'setUpstream', branch: b.name, upstream: null }) }
      : { label: 'Set upstream…', icon: <Link2 size={14} />, disabled: !remotes?.length, onSelect: () => setUpstreamFor(b.name) },
    { separator: true },
    { label: 'Rename…', icon: <Pencil size={14} />, onSelect: () => setRename(b.name) },
    { label: 'Copy name', icon: <Copy size={14} />, onSelect: () => copyText(b.name, 'Branch name copied') },
    { label: 'Open on GitHub', icon: <ExternalLink size={14} />, disabled: !gh?.webUrl || !b.upstream, onSelect: () => openUrl(`${gh?.webUrl}/tree/${b.name}`) },
    { label: 'Delete…', icon: <Trash2 size={14} />, danger: true, disabled: b.isCurrent, title: b.isCurrent ? 'Switch to another branch first' : undefined, onSelect: () => deleteLocal(b) },
  ]

  const remoteItems = (b: Branch): MenuItemDef[] => [
    { label: 'Check out as local branch', icon: <GitBranch size={14} />, onSelect: () => switchTo({ kind: 'remote', name: b.name }) },
    { label: `Merge into ${cur ?? 'HEAD'}…`, icon: <GitMerge size={14} />, disabled: !cur, onSelect: () => setMerge(b.name) },
    { label: `Compare with ${cur ?? 'HEAD'}`, icon: <ArrowLeftRight size={14} />, onSelect: () => setCompare({ base: b.name, head: cur ?? 'HEAD' }) },
    { label: 'Create pull request', icon: <GitPullRequest size={14} />, disabled: !gh, onSelect: () => go({ tab: 'prs', createPr: { head: b.branch, base: def } }) },
    { separator: true },
    { label: 'Copy name', icon: <Copy size={14} />, onSelect: () => copyText(b.name, 'Branch name copied') },
    { label: 'Open on GitHub', icon: <ExternalLink size={14} />, disabled: !gh?.webUrl || b.remote !== gh?.name, onSelect: () => openUrl(`${gh?.webUrl}/tree/${b.branch}`) },
    {
      label: `Delete from ${b.remote}…`,
      icon: <Trash2 size={14} />,
      danger: true,
      onSelect: async () => {
        const ok = await confirmAction({
          title: `Delete ${b.branch} on ${b.remote}?`,
          message: `The branch is deleted on the remote for everyone (git push ${b.remote} --delete ${b.branch}). Open pull requests from it are closed.`,
          confirmLabel: 'Delete remote branch',
          variant: 'danger',
        })
        if (ok) await run({ type: 'deleteRemoteBranch', remote: b.remote ?? 'origin', branch: b.branch })
      },
    },
  ]

  if (compare) return <CompareView base={compare.base} head={compare.head} onBack={() => setCompare(null)} />

  const rowCls = 'group flex items-center gap-3 border-b border-edge/60 px-4 py-2.5 net-row'
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-edge px-4 py-2.5">
        <Seg
          value={kind}
          onChange={setKind}
          options={[
            { value: 'local', label: 'Local', count: branches?.local.length ?? 0 },
            { value: 'remote', label: 'Remote', count: branches?.remote.filter((b) => !b.name.endsWith('/HEAD')).length ?? 0 },
          ]}
        />
        <SearchInput size="sm" value={q} onChange={setQ} placeholder="Filter branches…" className="w-64" />
        <span className="flex-1" />
        <Btn size="sm" variant="secondary" icon={<ArrowLeftRight size={13} />} onClick={() => setCompare({ base: def, head: cur ?? 'HEAD' })}>
          Compare
        </Btn>
        <Btn size="sm" variant="primary" icon={<GitBranchPlus size={13} />} onClick={() => setCreate({})}>
          New branch
        </Btn>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {!branches ? (
          <LoadingRows rows={6} />
        ) : kind === 'local' ? (
          local.length ? (
            local.map((b) => (
              <div key={b.fullRef} className={`${rowCls} ${b.isCurrent ? 'bg-accent/[0.05]' : ''}`} onContextMenu={(e) => ctx.open(e, localItems(b))} onDoubleClick={() => !b.isCurrent && switchTo({ kind: 'local', name: b.name })}>
                <GitBranch size={15} className={`shrink-0 ${b.isCurrent ? 'text-accent' : 'text-slate-500'}`} />
                <div className="flex min-w-0 flex-1 flex-col">
                  <span className="flex min-w-0 items-center gap-2">
                    <span className={`truncate font-mono text-[13px] ${b.isCurrent ? 'font-semibold text-accent' : 'text-white'}`}>{b.name}</span>
                    {b.isCurrent && <span className="rounded-md bg-accent/15 px-1.5 text-[10px] font-semibold text-accent">CURRENT</span>}
                    {b.name === def && !b.isCurrent && <span className="rounded-md bg-slate-500/15 px-1.5 text-[10px] font-semibold text-slate-400">DEFAULT</span>}
                  </span>
                  <span className="truncate text-[11.5px] text-slate-500">{b.subject}</span>
                </div>
                <span className="flex w-48 shrink-0 items-center gap-1.5 text-[11.5px] text-slate-500">
                  {b.upstream ? (
                    <>
                      <Cloud size={12} className={b.gone ? 'text-rose-400' : ''} />
                      <span className={`truncate font-mono ${b.gone ? 'text-rose-400 line-through' : ''}`} title={b.gone ? 'The upstream branch was deleted' : b.upstream}>
                        {b.upstream}
                      </span>
                    </>
                  ) : (
                    <span className="text-slate-600 italic">not published</span>
                  )}
                </span>
                {b.upstream && !b.gone ? <TrackBar ahead={b.ahead} behind={b.behind} /> : <span className="w-28" />}
                <span className="flex w-32 shrink-0 items-center gap-1.5 text-[11.5px] text-slate-400">
                  <Avatar name={b.author} size={18} />
                  <span className="truncate">{b.author}</span>
                </span>
                <span className="w-16 shrink-0 text-right text-[11px] text-slate-500" title={fullDate(b.date)}>
                  {timeAgo(b.date)}
                </span>
                <span className="flex w-[118px] shrink-0 items-center justify-end gap-1">
                  {!b.isCurrent && (
                    <Btn size="xs" variant="secondary" className="opacity-0 group-hover:opacity-100" onClick={() => switchTo({ kind: 'local', name: b.name })}>
                      Switch
                    </Btn>
                  )}
                  <MenuButton items={() => localItems(b)} placement="bottom-end" width={260} ariaLabel={`Actions for ${b.name}`} className="press inline-flex h-7 w-7 items-center justify-center rounded-md text-slate-400 hover:bg-panel2 hover:text-white">
                    <MoreHorizontal size={15} />
                  </MenuButton>
                </span>
              </div>
            ))
          ) : (
            <EmptyState icon={<GitBranch size={20} />} title={q ? 'No branch matches' : 'No branches yet'} />
          )
        ) : remoteGroups.length ? (
          remoteGroups.map(([remote, list]) => (
            <div key={remote}>
              <div className="sticky top-0 z-[1] flex items-center gap-2 border-b border-edge bg-panel px-4 py-1.5 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
                {remotes?.find((r) => r.name === remote)?.github ? <GitHubMark size={12} /> : <Cloud size={12} />}
                {remote}
                <span className="font-normal normal-case">· {list.length}</span>
                <span className="flex-1" />
                <span className="font-mono font-normal normal-case">{remotes?.find((r) => r.name === remote)?.fetchUrl}</span>
              </div>
              {list.map((b) => {
                const tracked = branches.local.some((l) => l.upstream === b.name)
                return (
                  <div key={b.fullRef} className={rowCls} onContextMenu={(e) => ctx.open(e, remoteItems(b))}>
                    <GitBranch size={15} className="shrink-0 text-violet-300" />
                    <div className="flex min-w-0 flex-1 flex-col">
                      <span className="flex items-center gap-2">
                        <span className="truncate font-mono text-[13px] text-white">{b.branch}</span>
                        {tracked && <span className="rounded-md bg-slate-500/15 px-1.5 text-[10px] font-semibold text-slate-400">TRACKED</span>}
                      </span>
                      <span className="truncate text-[11.5px] text-slate-500">{b.subject}</span>
                    </div>
                    <span className="flex w-32 shrink-0 items-center gap-1.5 text-[11.5px] text-slate-400">
                      <Avatar name={b.author} size={18} />
                      <span className="truncate">{b.author}</span>
                    </span>
                    <span className="w-16 shrink-0 text-right text-[11px] text-slate-500">{timeAgo(b.date)}</span>
                    <span className="flex w-[118px] shrink-0 items-center justify-end gap-1">
                      {!tracked && (
                        <Btn size="xs" variant="secondary" className="opacity-0 group-hover:opacity-100" onClick={() => switchTo({ kind: 'remote', name: b.name })}>
                          Check out
                        </Btn>
                      )}
                      <MenuButton items={() => remoteItems(b)} placement="bottom-end" width={260} ariaLabel={`Actions for ${b.name}`} className="press inline-flex h-7 w-7 items-center justify-center rounded-md text-slate-400 hover:bg-panel2 hover:text-white">
                        <MoreHorizontal size={15} />
                      </MenuButton>
                    </span>
                  </div>
                )
              })}
            </div>
          ))
        ) : (
          <EmptyState icon={<Cloud size={20} />} title={remotes?.length ? 'No remote branches' : 'No remote configured'}>
            {remotes?.length ? 'Fetch to see the branches on your remotes.' : 'Add a remote in Settings to publish your branches.'}
          </EmptyState>
        )}
      </div>
      {ctx.element}
      <CreateBranchDialog open={!!create} onClose={() => setCreate(null)} start={create?.start} />
      <RenameBranchDialog open={!!rename} onClose={() => setRename(null)} from={rename ?? ''} />
      <MergeDialog open={!!merge} onClose={() => setMerge(null)} source={merge ?? undefined} />
      <RebaseDialog open={!!rebase} onClose={() => setRebase(null)} onto={rebase ?? undefined} />
      <SetUpstreamDialog branch={upstreamFor} onClose={() => setUpstreamFor(null)} />
    </div>
  )
}
