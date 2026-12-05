/**
 * Git workspace dialogs: switch-with-changes, create / rename branch, merge,
 * rebase, reset, create tag — plus a searchable ref picker they share.
 */
import { useEffect, useMemo, useRef, useState } from 'react'
import { AlertTriangle, ArrowRightLeft, Check, ChevronDown, GitBranch, GitBranchPlus, GitMerge, History, Pencil, Tag } from 'lucide-react'
import { Btn, Dialog, Popover, SearchInput } from '../data/ui'
import { Check2, Field } from './bits'
import { currentBranch, useGit, type SwitchTarget } from './context'

// ------------------------------------------------------------------ ref picker

export interface RefOption {
  value: string
  label: string
  kind: 'branch' | 'remote' | 'tag' | 'commit'
  hint?: string
}

export function useRefOptions(opts: { local?: boolean; remote?: boolean; tags?: string[] } = { local: true, remote: true }): RefOption[] {
  const { branches } = useGit()
  return useMemo(() => {
    const out: RefOption[] = []
    if (opts.local !== false)
      for (const b of branches?.local ?? []) out.push({ value: b.name, label: b.name, kind: 'branch', hint: b.isCurrent ? 'current' : undefined })
    if (opts.remote !== false)
      for (const b of branches?.remote ?? []) if (!b.name.endsWith('/HEAD')) out.push({ value: b.name, label: b.name, kind: 'remote' })
    for (const t of opts.tags ?? []) out.push({ value: t, label: t, kind: 'tag' })
    return out
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [branches, opts.local, opts.remote, (opts.tags ?? []).join(',')])
}

export function RefPicker({
  value,
  onChange,
  options,
  placeholder = 'Choose a branch…',
  allowCustom = true,
  className = '',
  ariaLabel,
}: {
  value: string
  onChange: (v: string) => void
  options: RefOption[]
  placeholder?: string
  /** accept any typed revision (sha, HEAD~2 …) */
  allowCustom?: boolean
  className?: string
  ariaLabel?: string
}) {
  const [open, setOpen] = useState(false)
  const [q, setQ] = useState('')
  const ref = useRef<HTMLButtonElement>(null)
  const filtered = useMemo(() => {
    const s = q.trim().toLowerCase()
    return s ? options.filter((o) => o.label.toLowerCase().includes(s)) : options
  }, [q, options])
  const pick = (v: string) => {
    onChange(v)
    setOpen(false)
    setQ('')
  }
  const groups: Array<[RefOption['kind'], string]> = [
    ['branch', 'Local branches'],
    ['remote', 'Remote branches'],
    ['tag', 'Tags'],
  ]
  return (
    <>
      <button
        ref={ref}
        type="button"
        aria-label={ariaLabel}
        onClick={() => setOpen((o) => !o)}
        className={`net-input flex !h-9 items-center gap-2 text-left ${className}`}
      >
        <GitBranch size={13} className="shrink-0 text-slate-500" />
        <span className={`min-w-0 flex-1 truncate font-mono text-[12.5px] ${value ? 'text-slate-200' : 'text-slate-500'}`}>{value || placeholder}</span>
        <ChevronDown size={13} className="shrink-0 text-slate-500" />
      </button>
      <Popover open={open} anchor={ref.current} onClose={() => setOpen(false)} width={Math.max(280, ref.current?.offsetWidth ?? 0)} ignoreRefs={[ref]} className="max-h-[360px]">
        <div className="sticky top-0 z-[1] border-b border-edge bg-[inherit] p-2">
          <SearchInput
            size="sm"
            value={q}
            onChange={setQ}
            autoFocus
            placeholder={allowCustom ? 'Filter, or type a commit / revision…' : 'Filter…'}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                if (filtered[0]) pick(filtered[0].value)
                else if (allowCustom && q.trim()) pick(q.trim())
              }
            }}
          />
        </div>
        <div className="p-1">
          {groups.map(([kind, title]) => {
            const items = filtered.filter((o) => o.kind === kind)
            if (!items.length) return null
            return (
              <div key={kind}>
                <p className="px-2.5 pt-2 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{title}</p>
                {items.map((o) => (
                  <button
                    key={`${o.kind}:${o.value}`}
                    type="button"
                    onClick={() => pick(o.value)}
                    className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12.5px] hover:bg-panel2 ${o.value === value ? 'text-accent' : 'text-slate-300'}`}
                  >
                    {o.kind === 'tag' ? <Tag size={12} className="shrink-0 text-amber-400" /> : <GitBranch size={12} className={`shrink-0 ${o.kind === 'remote' ? 'text-violet-300' : 'text-sky-300'}`} />}
                    <span className="min-w-0 flex-1 truncate font-mono">{o.label}</span>
                    {o.hint && <span className="text-[10.5px] text-slate-500">{o.hint}</span>}
                    {o.value === value && <Check size={12} />}
                  </button>
                ))}
              </div>
            )
          })}
          {!filtered.length && (
            <div className="px-3 py-4 text-center text-xs text-slate-500">
              {allowCustom && q.trim() ? (
                <button type="button" className="text-accent hover:underline" onClick={() => pick(q.trim())}>
                  Use “{q.trim()}”
                </button>
              ) : (
                'Nothing matches.'
              )}
            </div>
          )}
        </div>
      </Popover>
    </>
  )
}

// ------------------------------------------------------------------ branch names

export function branchNameProblem(name: string, existing: string[]): string | null {
  const n = name.trim()
  if (!n) return null
  if (/\s/.test(n)) return 'Branch names cannot contain spaces.'
  if (n.startsWith('-') || n.startsWith('/') || n.endsWith('/') || n.endsWith('.')) return 'Cannot start with “-” or “/”, or end with “/” or “.”.'
  if (n.includes('..') || n.includes('//') || n.includes('@{') || /[~^:?*[\\\x00-\x1f]/.test(n)) return 'Contains characters git does not allow (.. ~ ^ : ? * [ \\).'
  if (n.endsWith('.lock')) return 'Cannot end with “.lock”.'
  if (n === 'HEAD') return '“HEAD” is reserved.'
  if (existing.includes(n)) return 'A branch with this name already exists.'
  return null
}

/** "Feature: add thing!" → "feature/add-thing" style slug */
export function slugBranch(s: string): string {
  return s
    .trim()
    .replace(/\s+/g, '-')
    .replace(/[~^:?*[\\]+/g, '')
    .replace(/\.\.+/g, '.')
    .replace(/-+/g, '-')
}

// ------------------------------------------------------------------ switch with local changes

export function SwitchDialog() {
  const { pendingSwitch, setPendingSwitch, status, run, dirtyCount } = useGit()
  const [mode, setMode] = useState<'stash' | 'carry' | 'force'>('stash')
  const [busy, setBusy] = useState(false)
  const [carryErr, setCarryErr] = useState<string | null>(null)
  useEffect(() => {
    if (pendingSwitch) {
      setMode('stash')
      setCarryErr(null)
    }
  }, [pendingSwitch])
  if (!pendingSwitch) return null
  const t: SwitchTarget = pendingSwitch
  const name = t.kind === 'local' ? t.name : t.kind === 'remote' ? t.localName || t.name.split('/').slice(1).join('/') : t.label ?? t.rev.slice(0, 10)
  const cur = currentBranch(status) ?? 'the current commit'
  const go = async () => {
    setBusy(true)
    const res =
      t.kind === 'local'
        ? await run({ type: 'checkout', branch: t.name, mode }, { success: `Switched to ${t.name}`, quietError: mode === 'carry' })
        : t.kind === 'remote'
          ? await run({ type: 'checkoutRemote', remoteBranch: t.name, localName: t.localName, mode }, { quietError: mode === 'carry' })
          : await run({ type: 'checkoutDetached', rev: t.rev, mode }, { quietError: mode === 'carry' })
    setBusy(false)
    if (res.ok) setPendingSwitch(null)
    else if (mode === 'carry') {
      // the changes collide with the target — offer the stash route instead
      setMode('stash')
      setCarryErr(res.error ?? 'Your changes conflict with the target branch.')
    }
  }
  return (
    <SwitchDialogBody name={name} cur={cur} count={dirtyCount} mode={mode} setMode={setMode} busy={busy} onGo={go} onClose={() => setPendingSwitch(null)} carryErr={carryErr} />
  )
}

function SwitchDialogBody({
  name,
  cur,
  count,
  mode,
  setMode,
  busy,
  onGo,
  onClose,
  carryErr,
}: {
  carryErr: string | null
  name: string
  cur: string
  count: number
  mode: 'stash' | 'carry' | 'force'
  setMode: (m: 'stash' | 'carry' | 'force') => void
  busy: boolean
  onGo: () => void
  onClose: () => void
}) {
  const choice = (m: typeof mode, title: string, desc: string, danger = false) => (
    <button type="button" onClick={() => setMode(m)} className={`net-choice ${mode === m ? 'net-choice-active' : ''} ${danger && mode === m ? '!border-rose-500/50' : ''}`}>
      <span className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border ${mode === m ? (danger ? 'border-rose-400' : 'border-accent') : 'border-slate-500'}`}>
        {mode === m && <span className={`h-2 w-2 rounded-full ${danger ? 'bg-rose-400' : 'bg-accent'}`} />}
      </span>
      <span className="flex min-w-0 flex-col">
        <span className={`text-[13px] font-medium ${danger ? 'text-rose-300' : 'text-slate-200'}`}>{title}</span>
        <span className="text-[11.5px] leading-snug text-slate-500">{desc}</span>
      </span>
    </button>
  )
  return (
    <Dialog
      open
      onClose={onClose}
      busy={busy}
      width={500}
      icon={<ArrowRightLeft size={17} className="text-accent" />}
      title={
        <>
          Switch to <span className="font-mono text-accent">{name}</span>
        </>
      }
      description={`You have ${count} changed file${count === 1 ? '' : 's'} on ${cur}. What should happen to them?`}
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant={mode === 'force' ? 'danger' : 'primary'} busy={busy} onClick={onGo}>
            Switch branch
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-2">
        {choice('stash', `Leave my changes on ${cur}`, 'They are stashed and can be restored from the Stashes tab at any time.')}
        {choice('carry', `Bring my changes to ${name}`, 'Git carries them over — this stops if they collide with the other branch.')}
        {choice('force', 'Discard my changes', 'Uncommitted edits to tracked files are thrown away. Untracked files stay.', true)}
      </div>
      {carryErr && (
        <div className="mt-3 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[12px] text-amber-300">
          <p className="font-medium">Your changes can’t be carried over:</p>
          <p className="mt-1 font-mono text-[11px] whitespace-pre-wrap text-amber-200/80 select-text">{carryErr}</p>
        </div>
      )}
    </Dialog>
  )
}

// ------------------------------------------------------------------ create branch

export function CreateBranchDialog({
  open,
  onClose,
  start,
  startLabel,
  initialName = '',
}: {
  open: boolean
  onClose: () => void
  start?: string
  startLabel?: string
  initialName?: string
}) {
  const { branches, status, run } = useGit()
  const [name, setName] = useState('')
  const [from, setFrom] = useState('')
  const [checkout, setCheckout] = useState(true)
  const [busy, setBusy] = useState(false)
  const options = useRefOptions()
  const existing = (branches?.local ?? []).map((b) => b.name)
  useEffect(() => {
    if (open) {
      setName(slugBranch(initialName))
      setFrom(start ?? currentBranch(status) ?? 'HEAD')
      setCheckout(true)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, start])
  const problem = branchNameProblem(name, existing)
  const ok = !!name.trim() && !problem
  const submit = async () => {
    if (!ok) return
    setBusy(true)
    const res = await run({ type: 'createBranch', name: name.trim(), start: from && from !== 'HEAD' ? from : undefined, checkout }, { success: checkout ? `Switched to new branch ${name.trim()}` : `Created ${name.trim()}` })
    setBusy(false)
    if (res.ok) onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={480}
      icon={<GitBranchPlus size={17} className="text-accent" />}
      title="Create a branch"
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" disabled={!ok} busy={busy} onClick={submit}>
            {checkout ? 'Create & switch' : 'Create branch'}
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Name" hint={problem ? <span className="text-rose-400">{problem}</span> : 'e.g. feature/login-page, fix/123-crash'}>
          <input
            autoFocus
            value={name}
            onChange={(e) => setName(slugBranch(e.target.value))}
            onKeyDown={(e) => e.key === 'Enter' && submit()}
            spellCheck={false}
            className="net-input font-mono"
            placeholder="feature/my-change"
          />
        </Field>
        <Field label="Start from" hint={startLabel ?? 'A branch, tag, or any commit / revision.'}>
          <RefPicker value={from} onChange={setFrom} options={options} ariaLabel="Start point" />
        </Field>
        <Check2 checked={checkout} onChange={setCheckout} label="Switch to the new branch" />
      </div>
    </Dialog>
  )
}

export function RenameBranchDialog({ open, onClose, from }: { open: boolean; onClose: () => void; from: string }) {
  const { branches, run } = useGit()
  const [to, setTo] = useState(from)
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (open) setTo(from)
  }, [open, from])
  const problem = to !== from ? branchNameProblem(to, (branches?.local ?? []).map((b) => b.name)) : null
  const ok = !!to.trim() && to !== from && !problem
  const submit = async () => {
    if (!ok) return
    setBusy(true)
    const res = await run({ type: 'renameBranch', from, to: to.trim() })
    setBusy(false)
    if (res.ok) onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={440}
      icon={<Pencil size={16} className="text-accent" />}
      title={
        <>
          Rename <span className="font-mono">{from}</span>
        </>
      }
      description="Only the local branch is renamed. Push it again to publish the new name."
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" disabled={!ok} busy={busy} onClick={submit}>
            Rename
          </Btn>
        </>
      }
    >
      <Field label="New name" hint={problem ? <span className="text-rose-400">{problem}</span> : undefined}>
        <input autoFocus value={to} onChange={(e) => setTo(slugBranch(e.target.value))} onKeyDown={(e) => e.key === 'Enter' && submit()} className="net-input font-mono" spellCheck={false} />
      </Field>
    </Dialog>
  )
}

// ------------------------------------------------------------------ merge / rebase

type MergeStrategy = 'default' | 'noFf' | 'ffOnly' | 'squash'

export function MergeDialog({ open, onClose, source }: { open: boolean; onClose: () => void; source?: string }) {
  const { status, run } = useGit()
  const options = useRefOptions()
  const [rev, setRev] = useState('')
  const [strategy, setStrategy] = useState<MergeStrategy>('default')
  const [message, setMessage] = useState('')
  const [busy, setBusy] = useState(false)
  const cur = currentBranch(status)
  useEffect(() => {
    if (open) {
      setRev(source ?? '')
      setStrategy('default')
      setMessage('')
    }
  }, [open, source])
  const submit = async () => {
    if (!rev) return
    setBusy(true)
    const res = await run({ type: 'merge', rev, strategy, message: message.trim() || undefined }, { success: strategy === 'squash' ? `Squashed ${rev} — review and commit` : `Merged ${rev}` })
    setBusy(false)
    if (res.ok || /CONFLICT/.test(res.error ?? '')) onClose()
  }
  const strategies: Array<[MergeStrategy, string, string]> = [
    ['default', 'Merge', 'Fast-forward when possible, otherwise create a merge commit.'],
    ['noFf', 'Always create a merge commit', 'Keeps the branch visible in history (--no-ff).'],
    ['ffOnly', 'Fast-forward only', 'Refuses if the histories have diverged (--ff-only).'],
    ['squash', 'Squash', 'Stages all changes as one — you write the commit (--squash).'],
  ]
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={520}
      icon={<GitMerge size={17} className="text-violet-300" />}
      title={
        <>
          Merge into <span className="font-mono text-accent">{cur ?? 'HEAD'}</span>
        </>
      }
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" disabled={!rev || rev === cur} busy={busy} onClick={submit}>
            Merge {rev ? <span className="font-mono">{rev}</span> : ''}
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Branch to merge">
          <RefPicker value={rev} onChange={setRev} options={options.filter((o) => o.value !== cur)} ariaLabel="Branch to merge" />
        </Field>
        <div className="flex flex-col gap-1.5">
          <span className="text-[11.5px] font-medium text-slate-400">Strategy</span>
          {strategies.map(([v, t, d]) => (
            <button key={v} type="button" onClick={() => setStrategy(v)} className={`net-choice !py-2 ${strategy === v ? 'net-choice-active' : ''}`}>
              <span className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border ${strategy === v ? 'border-accent' : 'border-slate-500'}`}>
                {strategy === v && <span className="h-2 w-2 rounded-full bg-accent" />}
              </span>
              <span className="flex flex-col">
                <span className="text-[12.5px] font-medium text-slate-200">{t}</span>
                <span className="text-[11px] text-slate-500">{d}</span>
              </span>
            </button>
          ))}
        </div>
        {(strategy === 'default' || strategy === 'noFf') && (
          <Field label="Merge commit message (optional)">
            <input value={message} onChange={(e) => setMessage(e.target.value)} className="net-input" placeholder={`Merge branch '${rev || '…'}' into ${cur ?? 'HEAD'}`} />
          </Field>
        )}
      </div>
    </Dialog>
  )
}

export function RebaseDialog({ open, onClose, onto }: { open: boolean; onClose: () => void; onto?: string }) {
  const { status, run } = useGit()
  const options = useRefOptions()
  const [target, setTarget] = useState('')
  const [autostash, setAutostash] = useState(true)
  const [busy, setBusy] = useState(false)
  const cur = currentBranch(status)
  useEffect(() => {
    if (open) {
      setTarget(onto ?? '')
      setAutostash(true)
    }
  }, [open, onto])
  const submit = async () => {
    if (!target) return
    setBusy(true)
    const res = await run({ type: 'rebase', onto: target, autostash }, { success: `Rebased ${cur ?? 'HEAD'} onto ${target}` })
    setBusy(false)
    if (res.ok || /CONFLICT|could not apply/i.test(res.error ?? '')) onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={500}
      icon={<History size={17} className="text-amber-300" />}
      tone="warning"
      title={
        <>
          Rebase <span className="font-mono text-accent">{cur ?? 'HEAD'}</span>
        </>
      }
      description="Replays your commits on top of another branch. It rewrites history — if this branch is already pushed, you will need to force push."
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" disabled={!target || target === cur} busy={busy} onClick={submit}>
            Rebase
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Onto">
          <RefPicker value={target} onChange={setTarget} options={options.filter((o) => o.value !== cur)} ariaLabel="Rebase onto" />
        </Field>
        <Check2 checked={autostash} onChange={setAutostash} label="Stash my local changes during the rebase (--autostash)" />
      </div>
    </Dialog>
  )
}

// ------------------------------------------------------------------ reset

export function ResetDialog({ open, onClose, rev, label }: { open: boolean; onClose: () => void; rev: string; label: string }) {
  const { status, run } = useGit()
  const [mode, setMode] = useState<'soft' | 'mixed' | 'hard'>('mixed')
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (open) setMode('mixed')
  }, [open])
  const cur = currentBranch(status) ?? 'HEAD'
  const modes: Array<['soft' | 'mixed' | 'hard', string, string]> = [
    ['soft', 'Soft', 'Move the branch; keep every change staged.'],
    ['mixed', 'Mixed', 'Move the branch; keep changes in the working tree, unstaged.'],
    ['hard', 'Hard', 'Move the branch and throw away all changes after this commit. Cannot be undone from here.'],
  ]
  const submit = async () => {
    setBusy(true)
    const res = await run({ type: 'reset', rev, mode })
    setBusy(false)
    if (res.ok) onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={500}
      tone={mode === 'hard' ? 'danger' : 'warning'}
      icon={<AlertTriangle size={17} className={mode === 'hard' ? 'text-rose-400' : 'text-amber-300'} />}
      title={
        <>
          Reset <span className="font-mono">{cur}</span> to <span className="font-mono text-accent">{label}</span>
        </>
      }
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant={mode === 'hard' ? 'danger' : 'primary'} busy={busy} onClick={submit}>
            Reset ({mode})
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-1.5">
        {modes.map(([v, t, d]) => (
          <button key={v} type="button" onClick={() => setMode(v)} className={`net-choice !py-2 ${mode === v ? 'net-choice-active' : ''} ${v === 'hard' && mode === v ? '!border-rose-500/50' : ''}`}>
            <span className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full border ${mode === v ? (v === 'hard' ? 'border-rose-400' : 'border-accent') : 'border-slate-500'}`}>
              {mode === v && <span className={`h-2 w-2 rounded-full ${v === 'hard' ? 'bg-rose-400' : 'bg-accent'}`} />}
            </span>
            <span className="flex flex-col">
              <span className={`text-[12.5px] font-medium ${v === 'hard' ? 'text-rose-300' : 'text-slate-200'}`}>{t}</span>
              <span className="text-[11px] text-slate-500">{d}</span>
            </span>
          </button>
        ))}
      </div>
    </Dialog>
  )
}

// ------------------------------------------------------------------ tags

export function CreateTagDialog({ open, onClose, rev, revLabel, existing = [] }: { open: boolean; onClose: () => void; rev?: string; revLabel?: string; existing?: string[] }) {
  const { run, remotes } = useGit()
  const options = useRefOptions()
  const [name, setName] = useState('')
  const [target, setTarget] = useState('')
  const [annotated, setAnnotated] = useState(true)
  const [message, setMessage] = useState('')
  const [push, setPush] = useState(false)
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (open) {
      setName('')
      setTarget(rev ?? 'HEAD')
      setAnnotated(true)
      setMessage('')
      setPush(false)
    }
  }, [open, rev])
  const n = name.trim()
  const problem = n && (/\s/.test(n) || /[~^:?*[\\]/.test(n) || n.includes('..')) ? 'Tag names cannot contain spaces or ~ ^ : ? * [ \\ ..' : existing.includes(n) ? 'That tag already exists.' : null
  const ok = !!n && !problem && (!annotated || !!message.trim())
  const remote = remotes?.find((r) => r.name === 'origin')?.name ?? remotes?.[0]?.name
  const submit = async () => {
    if (!ok) return
    setBusy(true)
    const res = await run({ type: 'createTag', name: n, rev: target && target !== 'HEAD' ? target : undefined, message: annotated ? message.trim() : undefined })
    if (res.ok && push && remote) await run({ type: 'pushTag', remote, name: n })
    setBusy(false)
    if (res.ok) onClose()
  }
  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={480}
      icon={<Tag size={16} className="text-amber-300" />}
      title="Create a tag"
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" disabled={!ok} busy={busy} onClick={submit}>
            {push ? 'Create & push' : 'Create tag'}
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Tag name" hint={problem ? <span className="text-rose-400">{problem}</span> : 'e.g. v1.4.0'}>
          <input autoFocus value={name} onChange={(e) => setName(e.target.value.replace(/\s+/g, '-'))} className="net-input font-mono" spellCheck={false} placeholder="v1.0.0" />
        </Field>
        <Field label="Target" hint={revLabel}>
          <RefPicker value={target} onChange={setTarget} options={options} ariaLabel="Tag target" />
        </Field>
        <Check2 checked={annotated} onChange={setAnnotated} label="Annotated tag" hint="Stores a message, the tagger and a date — recommended for releases." />
        {annotated && (
          <Field label="Message">
            <textarea value={message} onChange={(e) => setMessage(e.target.value)} rows={3} className="net-input resize-y" placeholder={n ? `Release ${n.replace(/^v/, '')}` : 'Release notes…'} />
          </Field>
        )}
        {remote && <Check2 checked={push} onChange={setPush} label={`Push the tag to ${remote}`} />}
      </div>
    </Dialog>
  )
}
