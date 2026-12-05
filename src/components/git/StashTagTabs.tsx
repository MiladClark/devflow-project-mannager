/**
 * Stashes (save / apply / pop / drop / branch, with files and diffs) and Tags
 * (create annotated or lightweight, push, delete locally or on the remote,
 * check out, open the GitHub release).
 */
import { useEffect, useMemo, useState } from 'react'
import { Archive, ArchiveRestore, Copy, Download, ExternalLink, GitBranchPlus, MoreHorizontal, Plus, Tag, Trash2, Upload } from 'lucide-react'
import { Btn, Dialog, MenuButton, SearchInput, copyText, type MenuItemDef } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import { timeAgo } from '../../lib/format'
import type { GitStash, GitTag } from '../../shared/git'
import { Check2, DiffStat, EmptyState, Field, LoadingRows, StatusLetter, fullDate, openUrl, useGitRead } from './bits'
import { currentBranch, githubRemote, useGit } from './context'
import { CreateBranchDialog, CreateTagDialog, branchNameProblem, slugBranch } from './dialogs'
import { DiffToolbarToggles, PatchView, useDiffPrefs } from './DiffView'

// ------------------------------------------------------------------ stashes

function NewStashDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { run, status } = useGit()
  const [message, setMessage] = useState('')
  const [untracked, setUntracked] = useState(true)
  const [keepIndex, setKeepIndex] = useState(false)
  const [stagedOnly, setStagedOnly] = useState(false)
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (open) {
      setMessage('')
      setUntracked(true)
      setKeepIndex(false)
      setStagedOnly(false)
    }
  }, [open])
  const n = (status?.staged.length ?? 0) + (status?.unstaged.length ?? 0) + (status?.untracked.length ?? 0)
  const submit = async () => {
    setBusy(true)
    const r = await run({ type: 'stashPush', message: message.trim() || undefined, includeUntracked: untracked && !stagedOnly, keepIndex: keepIndex && !stagedOnly, staged: stagedOnly }, { success: 'Changes stashed' })
    setBusy(false)
    if (r.ok) onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={460}
      icon={<Archive size={16} className="text-accent" />}
      title="Stash changes"
      description={`Shelve ${n} changed file${n === 1 ? '' : 's'} and get a clean working tree. Bring them back any time.`}
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" busy={busy} disabled={!n} onClick={submit}>
            Stash
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Message (optional)">
          <input autoFocus value={message} onChange={(e) => setMessage(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && submit()} className="net-input" placeholder={`WIP on ${currentBranch(status) ?? 'HEAD'}`} />
        </Field>
        <Check2 checked={untracked} onChange={setUntracked} disabled={stagedOnly} label="Include untracked files" hint="New files that git doesn’t track yet (--include-untracked)." />
        <Check2 checked={keepIndex} onChange={setKeepIndex} disabled={stagedOnly} label="Keep staged changes in place" hint="Stashes everything but leaves the index as it is (--keep-index)." />
        <Check2 checked={stagedOnly} onChange={setStagedOnly} label="Only stash staged changes" hint="Leaves unstaged edits in the working tree (--staged)." />
      </div>
    </Dialog>
  )
}

function StashBranchDialog({ stash, onClose }: { stash: GitStash | null; onClose: () => void }) {
  const { run, branches } = useGit()
  const [name, setName] = useState('')
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (stash) setName('')
  }, [stash])
  const problem = branchNameProblem(name, (branches?.local ?? []).map((b) => b.name))
  return (
    <Dialog
      open={!!stash}
      onClose={onClose}
      busy={busy}
      width={440}
      icon={<GitBranchPlus size={16} className="text-accent" />}
      title="New branch from stash"
      description="Creates a branch at the commit the stash was made on, applies the stash there and drops it. Handy when the stash no longer applies cleanly."
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn
            variant="primary"
            busy={busy}
            disabled={!name.trim() || !!problem}
            onClick={async () => {
              setBusy(true)
              const r = await run({ type: 'stashBranch', index: stash!.index, name: name.trim() })
              setBusy(false)
              if (r.ok) onClose()
            }}
          >
            Create branch
          </Btn>
        </>
      }
    >
      <Field label="Branch name" hint={problem ? <span className="text-rose-400">{problem}</span> : undefined}>
        <input autoFocus value={name} onChange={(e) => setName(slugBranch(e.target.value))} className="net-input font-mono" spellCheck={false} placeholder="wip/my-stash" />
      </Field>
    </Dialog>
  )
}

export function StashesTab() {
  const { projectId, run, epoch, busy, dirtyCount } = useGit()
  const ignoreWs = useDiffPrefs((s) => s.ignoreWs)
  const list = useGitRead(() => api.gitStashes(projectId), [projectId, epoch])
  const [sel, setSel] = useState<number | null>(null)
  const [create, setCreate] = useState(false)
  const [branchFrom, setBranchFrom] = useState<GitStash | null>(null)
  const stashes = list.data ?? []
  useEffect(() => {
    if (sel !== null && !stashes.some((s) => s.index === sel)) setSel(stashes[0]?.index ?? null)
    if (sel === null && stashes.length) setSel(stashes[0].index)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [list.data])
  const current = stashes.find((s) => s.index === sel) ?? null
  const files = useGitRead(current ? () => api.gitStashFiles(projectId, current.index) : null, [projectId, current?.sha])
  const diff = useGitRead(current ? () => api.gitDiff(projectId, { kind: 'stash', index: current.index }, { ignoreWhitespace: ignoreWs }) : null, [projectId, current?.sha, ignoreWs])
  const untrackedPatch = useGitRead(
    current && files.data?.files.some((f) => f.untracked) ? () => api.gitDiff(projectId, { kind: 'stash', index: current.index, untracked: true }) : null,
    [projectId, current?.sha, files.data],
  )

  const drop = async (s: GitStash) => {
    const ok = await confirmAction({ title: `Drop ${s.ref}?`, message: `“${s.message}” is deleted. This cannot be undone from here.`, confirmLabel: 'Drop stash', variant: 'danger' })
    if (ok) await run({ type: 'stashDrop', index: s.index })
  }
  const items = (s: GitStash): MenuItemDef[] => [
    { label: 'Apply', icon: <ArchiveRestore size={14} />, hint: 'keep stash', onSelect: () => run({ type: 'stashApply', index: s.index }) },
    { label: 'Apply with staged state', icon: <ArchiveRestore size={14} />, hint: '--index', onSelect: () => run({ type: 'stashApply', index: s.index, reinstateIndex: true }) },
    { label: 'Pop', icon: <Download size={14} />, hint: 'apply & drop', onSelect: () => run({ type: 'stashApply', index: s.index, pop: true }) },
    { label: 'New branch from stash…', icon: <GitBranchPlus size={14} />, onSelect: () => setBranchFrom(s) },
    { separator: true },
    { label: 'Copy message', icon: <Copy size={14} />, onSelect: () => copyText(s.message, 'Message copied') },
    { label: 'Drop…', icon: <Trash2 size={14} />, danger: true, onSelect: () => drop(s) },
  ]

  return (
    <div className="flex min-h-0 flex-1">
      <div className="flex w-[340px] shrink-0 flex-col border-r border-edge">
        <div className="flex items-center gap-2 border-b border-edge px-3 py-2.5">
          <span className="flex-1 text-[12px] text-slate-500">
            {stashes.length} stash{stashes.length === 1 ? '' : 'es'}
          </span>
          <Btn size="sm" variant="primary" icon={<Plus size={13} />} disabled={!dirtyCount || !!busy} title={dirtyCount ? undefined : 'Nothing to stash'} onClick={() => setCreate(true)}>
            Stash changes
          </Btn>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
          {!list.data && list.loading ? (
            <LoadingRows rows={4} />
          ) : !stashes.length ? (
            <EmptyState icon={<Archive size={20} />} title="No stashes">
              Stash unfinished work to switch branches with a clean tree, then bring it back here.
            </EmptyState>
          ) : (
            stashes.map((s) => (
              <button
                key={s.sha}
                type="button"
                onClick={() => setSel(s.index)}
                className={`flex w-full flex-col gap-0.5 rounded-lg px-3 py-2 text-left ${sel === s.index ? 'bg-accent/12' : 'hover:bg-slate-500/10'}`}
              >
                <span className="flex items-center gap-2">
                  <Archive size={13} className={sel === s.index ? 'text-accent' : 'text-slate-500'} />
                  <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-slate-200">{s.message.replace(/^(WIP on|On) [^:]+:\s*/, '')}</span>
                </span>
                <span className="pl-[21px] text-[11px] text-slate-500">
                  <span className="font-mono">{s.ref}</span>
                  {s.branch ? (
                    <>
                      {' '}
                      · on <span className="font-mono">{s.branch}</span>
                    </>
                  ) : null}{' '}
                  · {timeAgo(s.date)}
                </span>
              </button>
            ))
          )}
        </div>
      </div>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        {current ? (
          <>
            <div className="flex flex-wrap items-center gap-2 border-b border-edge px-4 py-2.5">
              <div className="min-w-0 flex-1">
                <p className="truncate text-[13.5px] font-semibold text-white">{current.message}</p>
                <p className="text-[11.5px] text-slate-500">
                  <span className="font-mono">{current.ref}</span> · {fullDate(current.date)}
                  {files.data && (
                    <>
                      {' '}
                      · {files.data.stats.files} file{files.data.stats.files === 1 ? '' : 's'} · <DiffStat add={files.data.stats.additions} del={files.data.stats.deletions} bar={false} />
                    </>
                  )}
                </p>
              </div>
              <Btn size="sm" variant="secondary" icon={<ArchiveRestore size={13} />} disabled={!!busy} onClick={() => run({ type: 'stashApply', index: current.index })}>
                Apply
              </Btn>
              <Btn size="sm" variant="primary" icon={<Download size={13} />} disabled={!!busy} onClick={() => run({ type: 'stashApply', index: current.index, pop: true })}>
                Pop
              </Btn>
              <MenuButton items={() => items(current)} placement="bottom-end" width={250} ariaLabel="Stash actions" className="press inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-400 hover:bg-panel2 hover:text-white">
                <MoreHorizontal size={16} />
              </MenuButton>
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto p-3">
              {files.data && files.data.files.length > 0 && (
                <div className="mb-3 rounded-xl border border-edge bg-panel p-2">
                  {files.data.files.map((f) => (
                    <div key={`${f.untracked ? 'u' : 't'}:${f.path}`} className="flex items-center gap-2 px-2 py-0.5 text-[12px]">
                      <StatusLetter code={f.untracked ? '?' : f.status} />
                      <span className="min-w-0 flex-1 truncate font-mono text-slate-300">{f.path}</span>
                      {f.untracked && <span className="text-[10.5px] text-slate-500">untracked</span>}
                      <DiffStat add={f.additions} del={f.deletions} />
                    </div>
                  ))}
                </div>
              )}
              <div className="mb-2 flex justify-end">
                <DiffToolbarToggles />
              </div>
              {diff.data ? (
                <PatchView patch={diff.data.patch + (untrackedPatch.data?.patch ?? '')} truncated={diff.data.truncated} />
              ) : diff.error ? (
                <p className="font-mono text-xs text-rose-300">{diff.error}</p>
              ) : (
                <div className="h-40 animate-pulse rounded-xl bg-slate-500/10" />
              )}
            </div>
          </>
        ) : (
          <EmptyState icon={<Archive size={20} />} title="Select a stash" className="flex-1" />
        )}
      </div>
      <NewStashDialog open={create} onClose={() => setCreate(false)} />
      <StashBranchDialog stash={branchFrom} onClose={() => setBranchFrom(null)} />
    </div>
  )
}

// ------------------------------------------------------------------ tags

export function TagsTab() {
  const { projectId, run, epoch, remotes, switchTo, go } = useGit()
  const list = useGitRead(() => api.gitTags(projectId), [projectId, epoch])
  const [q, setQ] = useState('')
  const [create, setCreate] = useState(false)
  const [branchFrom, setBranchFrom] = useState<GitTag | null>(null)
  const gh = githubRemote(remotes)
  const remote = remotes?.find((r) => r.name === 'origin')?.name ?? remotes?.[0]?.name
  const tags = useMemo(() => (list.data ?? []).filter((t) => !q || t.name.toLowerCase().includes(q.toLowerCase()) || t.subject.toLowerCase().includes(q.toLowerCase())), [list.data, q])

  const items = (t: GitTag): MenuItemDef[] => [
    { label: `Push to ${remote ?? 'remote'}`, icon: <Upload size={14} />, disabled: !remote, onSelect: () => run({ type: 'pushTag', remote: remote!, name: t.name }) },
    { label: 'Check out (detached)', icon: <Download size={14} />, onSelect: () => switchTo({ kind: 'detached', rev: t.name, label: t.name }) },
    { label: 'New branch from tag…', icon: <GitBranchPlus size={14} />, onSelect: () => setBranchFrom(t) },
    { label: 'Show commit', icon: <Tag size={14} />, onSelect: () => go({ tab: 'history', sha: t.sha }) },
    { label: 'Open release on GitHub', icon: <ExternalLink size={14} />, disabled: !gh?.webUrl, onSelect: () => openUrl(`${gh?.webUrl}/releases/tag/${encodeURIComponent(t.name)}`) },
    { label: 'Copy name', icon: <Copy size={14} />, onSelect: () => copyText(t.name, 'Tag copied') },
    { separator: true },
    {
      label: 'Delete locally…',
      icon: <Trash2 size={14} />,
      danger: true,
      onSelect: async () => {
        const ok = await confirmAction({ title: `Delete tag ${t.name}?`, message: 'The tag is removed from this repository. It stays on the remote if it was pushed.', confirmLabel: 'Delete tag', variant: 'danger' })
        if (ok) await run({ type: 'deleteTag', name: t.name })
      },
    },
    {
      label: `Delete on ${remote ?? 'remote'}…`,
      icon: <Trash2 size={14} />,
      danger: true,
      disabled: !remote,
      onSelect: async () => {
        const ok = await confirmAction({ title: `Delete ${t.name} on ${remote}?`, message: 'The tag is removed from the remote for everyone. A GitHub release using it becomes a draft.', confirmLabel: 'Delete remote tag', variant: 'danger' })
        if (ok) await run({ type: 'deleteRemoteTag', remote: remote!, name: t.name })
      },
    },
  ]

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-edge px-4 py-2.5">
        <SearchInput size="sm" value={q} onChange={setQ} placeholder="Filter tags…" className="w-64" />
        <span className="flex-1" />
        <Btn size="sm" variant="secondary" icon={<Upload size={13} />} disabled={!remote || !list.data?.length} onClick={() => run({ type: 'pushTags', remote: remote! })}>
          Push all tags
        </Btn>
        <Btn size="sm" variant="primary" icon={<Plus size={13} />} onClick={() => setCreate(true)}>
          New tag
        </Btn>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {!list.data && list.loading ? (
          <LoadingRows rows={5} />
        ) : !tags.length ? (
          <EmptyState icon={<Tag size={20} />} title={q ? 'No tags match' : 'No tags yet'}>
            Tags mark releases — e.g. <span className="font-mono">v1.0.0</span>. Create one on the current commit or any commit from History.
          </EmptyState>
        ) : (
          tags.map((t) => (
            <div key={t.name} className="net-row group flex items-center gap-3 border-b border-edge/60 px-4 py-2.5">
              <Tag size={15} className={`shrink-0 ${t.annotated ? 'text-amber-300' : 'text-slate-500'}`} />
              <div className="flex min-w-0 flex-1 flex-col">
                <span className="flex items-center gap-2">
                  <span className="font-mono text-[13px] font-semibold text-white">{t.name}</span>
                  <span className={`rounded-md px-1.5 text-[10px] font-semibold ${t.annotated ? 'bg-amber-500/15 text-amber-300' : 'bg-slate-500/15 text-slate-400'}`}>{t.annotated ? 'ANNOTATED' : 'LIGHTWEIGHT'}</span>
                </span>
                <span className="truncate text-[11.5px] text-slate-500">{t.subject}</span>
              </div>
              <button type="button" onClick={() => go({ tab: 'history', sha: t.sha })} className="font-mono text-[11px] text-slate-500 hover:text-accent">
                {t.sha.slice(0, 7)}
              </button>
              {t.tagger && <span className="w-28 truncate text-[11.5px] text-slate-400">{t.tagger}</span>}
              <span className="w-16 text-right text-[11px] text-slate-500" title={fullDate(t.date)}>
                {t.date ? timeAgo(t.date) : ''}
              </span>
              <MenuButton items={() => items(t)} placement="bottom-end" width={250} ariaLabel={`Actions for ${t.name}`} className="press inline-flex h-7 w-7 items-center justify-center rounded-md text-slate-400 hover:bg-panel2 hover:text-white">
                <MoreHorizontal size={15} />
              </MenuButton>
            </div>
          ))
        )}
      </div>
      <CreateTagDialog open={create} onClose={() => setCreate(false)} existing={(list.data ?? []).map((t) => t.name)} />
      <CreateBranchDialog open={!!branchFrom} onClose={() => setBranchFrom(null)} start={branchFrom?.name} startLabel={branchFrom ? `Tag ${branchFrom.name} — ${branchFrom.subject}` : undefined} />
    </div>
  )
}
