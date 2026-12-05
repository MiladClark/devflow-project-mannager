/**
 * Changes: conflicts / staged / unstaged / untracked file lists with
 * multi-select, a diff with hunk- and line-level staging, conflict resolution
 * and the commit composer (summary + description, amend, sign-off, skip hooks,
 * commit & push).
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react'
import {
  AlertTriangle,
  Archive,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  EyeOff,
  FileCode2,
  FolderClosed,
  GitCommitHorizontal,
  History,
  Minus,
  Plus,
  Settings2,
  Undo2,
  Upload,
} from 'lucide-react'
import { Btn, IconBtn, Menu, Popover, SearchInput, SplitHandle, copyText, useContextMenu, useSplitter, type MenuItemDef } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import { timeAgo } from '../../lib/format'
import type { GitFileEntry } from '../../shared/types'
import { Check2, EmptyState, StatusLetter, useGitRead } from './bits'
import { currentBranch, useGit } from './context'
import { DiffToolbarToggles, PatchView, useDiffPrefs, type DiffActions } from './DiffView'

type Section = 'conflicts' | 'staged' | 'changes'

interface Row {
  key: string
  path: string
  section: Section
  code: string
  origPath?: string
  untracked: boolean
  conflict?: string
}

function rowsOf(st: { staged: GitFileEntry[]; unstaged: GitFileEntry[]; untracked: string[] }) {
  const conflicts: Row[] = []
  const staged: Row[] = []
  const changes: Row[] = []
  for (const f of st.unstaged) {
    if (f.conflict) conflicts.push({ key: `c:${f.path}`, path: f.path, section: 'conflicts', code: 'U', untracked: false, conflict: f.conflict })
    else changes.push({ key: `w:${f.path}`, path: f.path, section: 'changes', code: f.worktree, untracked: false })
  }
  for (const f of st.staged) staged.push({ key: `i:${f.path}`, path: f.path, section: 'staged', code: f.index, origPath: f.origPath, untracked: false })
  for (const p of st.untracked) changes.push({ key: `u:${p}`, path: p, section: 'changes', code: '?', untracked: true })
  const byPath = (a: Row, b: Row) => a.path.localeCompare(b.path)
  return { conflicts: conflicts.sort(byPath), staged: staged.sort(byPath), changes: changes.sort(byPath) }
}

function splitPath(p: string): [string, string] {
  const clean = p.endsWith('/') ? p.slice(0, -1) : p
  const i = clean.lastIndexOf('/')
  return i < 0 ? [clean, ''] : [clean.slice(i + 1), clean.slice(0, i)]
}

const CONFLICT_LABEL: Record<string, string> = {
  UU: 'both modified',
  AA: 'both added',
  DD: 'both deleted',
  AU: 'added by us',
  UA: 'added by them',
  DU: 'deleted by us',
  UD: 'deleted by them',
}

// ------------------------------------------------------------------ commit composer

const DRAFT_KEY = (pid: string) => `devflow.git.draft.${pid}`

function CommitBox({ stagedCount, hasChanges }: { stagedCount: number; hasChanges: boolean }) {
  const { projectId, status, run, busy, go } = useGit()
  const [summary, setSummary] = useState('')
  const [body, setBody] = useState('')
  const [amend, setAmend] = useState(false)
  const [signoff, setSignoff] = useState(false)
  const [noVerify, setNoVerify] = useState(false)
  const [optsOpen, setOptsOpen] = useState(false)
  const [menuOpen, setMenuOpen] = useState(false)
  const optsRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLButtonElement>(null)
  const cur = currentBranch(status)

  useEffect(() => {
    try {
      const d = JSON.parse(localStorage.getItem(DRAFT_KEY(projectId)) ?? 'null')
      setSummary(d?.summary ?? '')
      setBody(d?.body ?? '')
    } catch {
      setSummary('')
      setBody('')
    }
    setAmend(false)
  }, [projectId])

  useEffect(() => {
    const t = setTimeout(() => {
      try {
        if (summary || body) localStorage.setItem(DRAFT_KEY(projectId), JSON.stringify({ summary, body }))
        else localStorage.removeItem(DRAFT_KEY(projectId))
      } catch {
        /* ignore */
      }
    }, 300)
    return () => clearTimeout(t)
  }, [summary, body, projectId])

  const toggleAmend = (v: boolean) => {
    setAmend(v)
    if (v && !summary && status?.lastCommit) setSummary(status.lastCommit.subject)
  }

  const canCommit = !busy && (amend || (stagedCount > 0 && !!summary.trim())) && status?.operation !== 'rebase'
  const commit = async (push = false) => {
    if (!canCommit) return
    const res = await run(
      { type: 'commit', message: summary.trim(), body: body.trim() || undefined, amend, signoff, noVerify },
      { success: amend ? 'Commit amended' : `Committed to ${cur ?? 'HEAD'}` },
    )
    if (!res.ok) return
    setSummary('')
    setBody('')
    setAmend(false)
    if (push) await run({ type: 'push', setUpstream: !status?.hasUpstream, force: amend && status?.hasUpstream ? 'lease' : 'none' })
  }
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      void commit(e.shiftKey)
    }
  }
  const over = summary.length > 72
  const menuItems: MenuItemDef[] = [
    { label: 'Commit', icon: <GitCommitHorizontal size={14} />, hint: 'Ctrl+Enter', onSelect: () => commit(false), disabled: !canCommit },
    { label: amend ? 'Commit & force push (lease)' : 'Commit & push', icon: <Upload size={14} />, hint: 'Ctrl+Shift+Enter', onSelect: () => commit(true), disabled: !canCommit },
    { separator: true },
    { label: 'Stash all changes', icon: <Archive size={14} />, disabled: !hasChanges && !stagedCount, onSelect: () => run({ type: 'stashPush', includeUntracked: true }) },
    { label: 'Undo last commit', icon: <Undo2 size={14} />, disabled: !status?.headOid, onSelect: () => undoLast() },
  ]
  const undoLast = async () => {
    const ok = await confirmAction({
      title: 'Undo the last commit?',
      message: `“${status?.lastCommit?.subject ?? ''}” is removed from ${cur ?? 'HEAD'}; its changes come back as staged files. If it was already pushed, you'll need to force push.`,
      confirmLabel: 'Undo commit',
      variant: 'warning',
    })
    if (!ok) return
    const msg = status?.lastCommit?.subject ?? ''
    const res = await run({ type: 'undoLastCommit' })
    if (res.ok && msg && !summary) setSummary(msg)
  }

  return (
    <div className="flex flex-col gap-2 border-t border-edge bg-panel2/40 p-3">
      <div className="relative">
        <input
          value={summary}
          onChange={(e) => setSummary(e.target.value)}
          onKeyDown={onKey}
          placeholder={amend ? 'Amend message (leave empty to keep it)' : stagedCount ? 'Summary (required)' : 'Stage changes to commit'}
          className={`net-input w-full !pr-10 font-medium ${over ? '!border-amber-500/60' : ''}`}
          aria-label="Commit summary"
        />
        <span className={`pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 font-mono text-[10.5px] ${over ? 'text-amber-400' : summary.length > 50 ? 'text-slate-400' : 'text-slate-600'}`}>
          {72 - summary.length}
        </span>
      </div>
      <textarea
        value={body}
        onChange={(e) => setBody(e.target.value)}
        onKeyDown={onKey}
        rows={3}
        placeholder="Description — why this change? (optional)"
        className="net-input min-h-[64px] resize-y !text-[12.5px]"
        aria-label="Commit description"
      />
      <div className="flex items-center gap-2">
        <button
          ref={optsRef}
          type="button"
          onClick={() => setOptsOpen((o) => !o)}
          className={`press inline-flex h-9 items-center gap-1.5 rounded-lg border px-2.5 text-[12px] transition-colors ${amend || signoff || noVerify ? 'border-accent/40 text-accent' : 'border-edge text-slate-400 hover:text-slate-200'}`}
          title="Commit options"
        >
          <Settings2 size={13} />
          {amend ? 'Amend' : 'Options'}
          {(signoff || noVerify) && <span className="h-1.5 w-1.5 rounded-full bg-accent" />}
        </button>
        <Popover open={optsOpen} anchor={optsRef.current} onClose={() => setOptsOpen(false)} placement="top-start" width={300} ignoreRefs={[optsRef]}>
          <div className="flex flex-col gap-3 p-3.5">
            <Check2 checked={amend} onChange={toggleAmend} disabled={!status?.headOid} label="Amend the last commit" hint="Rewrites the previous commit with the staged changes and this message." />
            <Check2 checked={signoff} onChange={setSignoff} label="Add Signed-off-by" hint="Appends a DCO sign-off line (--signoff)." />
            <Check2 checked={noVerify} onChange={setNoVerify} label="Skip commit hooks" hint="Bypasses pre-commit and commit-msg hooks (--no-verify)." />
          </div>
        </Popover>
        <div className="flex min-w-0 flex-1">
          <button
            type="button"
            disabled={!canCommit}
            onClick={() => commit(false)}
            className="press inline-flex h-9 min-w-0 flex-1 items-center justify-center gap-2 rounded-l-lg bg-accent px-3 text-[12.5px] font-semibold text-accent-fg transition-colors hover:bg-cyan-300 disabled:cursor-not-allowed disabled:opacity-45"
            title="Ctrl+Enter"
          >
            <GitCommitHorizontal size={15} className="shrink-0" />
            <span className="truncate">
              {amend ? 'Amend last commit' : stagedCount ? `Commit ${stagedCount} file${stagedCount === 1 ? '' : 's'} to ` : 'Commit to '}
              {!amend && <span className="font-mono">{cur ?? 'HEAD'}</span>}
            </span>
          </button>
          <button
            ref={menuRef}
            type="button"
            onClick={() => setMenuOpen((o) => !o)}
            aria-label="More commit actions"
            className="press inline-flex h-9 w-8 items-center justify-center rounded-r-lg border-l border-black/15 bg-accent text-accent-fg hover:bg-cyan-300"
          >
            <ChevronDown size={14} />
          </button>
          <Menu open={menuOpen} anchor={menuRef.current} onClose={() => setMenuOpen(false)} items={menuItems} placement="top-start" width={270} ignoreRefs={[menuRef]} />
        </div>
      </div>
      {status?.lastCommit && (
        <div className="flex items-center gap-1.5 text-[11px] text-slate-500">
          <History size={11} />
          <span className="min-w-0 truncate">
            Last: <button type="button" className="text-slate-400 hover:text-accent hover:underline" onClick={() => go({ tab: 'history', sha: status.headOid })}>{status.lastCommit.subject}</button>
          </span>
          <span className="shrink-0">· {timeAgo(Date.parse(status.lastCommit.dateIso))}</span>
          <span className="flex-1" />
          <button type="button" className="shrink-0 hover:text-slate-300 hover:underline" onClick={undoLast}>
            Undo
          </button>
        </div>
      )}
    </div>
  )
}

// ------------------------------------------------------------------ file list

function FileRowView({
  row,
  selected,
  focused,
  onClick,
  onContext,
  onPrimary,
  onDiscard,
}: {
  row: Row
  selected: boolean
  focused: boolean
  onClick: (e: MouseEvent) => void
  onContext: (e: MouseEvent) => void
  onPrimary: () => void
  onDiscard?: () => void
}) {
  const [name, dir] = splitPath(row.path)
  const folder = row.path.endsWith('/')
  return (
    <div
      role="option"
      aria-selected={selected}
      tabIndex={-1}
      onClick={onClick}
      onContextMenu={onContext}
      onDoubleClick={onPrimary}
      className={`group flex h-[30px] cursor-default items-center gap-2 rounded-md pr-1 pl-2 text-[12.5px] ${
        selected ? (focused ? 'bg-accent/15 text-white' : 'bg-slate-500/15') : 'hover:bg-slate-500/10'
      }`}
    >
      {folder ? <FolderClosed size={14} className="shrink-0 text-slate-500" /> : <FileCode2 size={14} className="shrink-0 text-slate-500" />}
      <span className="flex min-w-0 flex-1 items-baseline gap-1.5">
        <span className={`truncate ${row.code === 'D' ? 'text-slate-500 line-through' : 'text-slate-200'}`}>{name}</span>
        {dir && <span className="truncate text-[11px] text-slate-500">{dir}</span>}
        {row.origPath && <span className="truncate text-[11px] text-sky-400/80">← {splitPath(row.origPath)[0]}</span>}
        {row.conflict && <span className="shrink-0 text-[10.5px] text-orange-400">{CONFLICT_LABEL[row.conflict] ?? row.conflict}</span>}
      </span>
      <span className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
        {onDiscard && (
          <button
            type="button"
            className="rounded p-1 text-slate-500 hover:bg-rose-500/15 hover:text-rose-300"
            title={row.untracked ? 'Delete file' : 'Discard changes'}
            onClick={(e) => {
              e.stopPropagation()
              onDiscard()
            }}
          >
            <Undo2 size={13} />
          </button>
        )}
        <button
          type="button"
          className="rounded p-1 text-slate-500 hover:bg-accent/15 hover:text-accent"
          title={row.section === 'staged' ? 'Unstage' : row.section === 'conflicts' ? 'Mark as resolved' : 'Stage'}
          onClick={(e) => {
            e.stopPropagation()
            onPrimary()
          }}
        >
          {row.section === 'staged' ? <Minus size={13} /> : <Plus size={13} />}
        </button>
      </span>
      <StatusLetter code={row.code} />
    </div>
  )
}

function SectionHeader({
  title,
  count,
  open,
  onToggle,
  actions,
  tone,
}: {
  title: string
  count: number
  open: boolean
  onToggle: () => void
  actions?: React.ReactNode
  tone?: 'orange'
}) {
  return (
    <div className="group sticky top-0 z-[1] flex h-8 items-center gap-1 bg-panel px-1">
      <button type="button" onClick={onToggle} className="flex min-w-0 flex-1 items-center gap-1 text-left">
        {open ? <ChevronDown size={13} className="text-slate-500" /> : <ChevronRight size={13} className="text-slate-500" />}
        <span className={`text-[11px] font-semibold tracking-wider uppercase ${tone === 'orange' ? 'text-orange-400' : 'text-slate-400'}`}>{title}</span>
        <span className="rounded-full bg-slate-500/15 px-1.5 text-[10px] font-semibold text-slate-400">{count}</span>
      </button>
      <span className="flex items-center gap-0.5">{actions}</span>
    </div>
  )
}

// ------------------------------------------------------------------ diff pane

function ConflictPanel({ row }: { row: Row }) {
  const { projectId, run, busy, epoch } = useGit()
  const { data, loading } = useGitRead(() => api.gitDiff(projectId, { kind: 'worktree', path: row.path }), [projectId, row.path, epoch])
  const lines = (data?.patch ?? '').split('\n')
  return (
    <div className="flex flex-col gap-3 p-4">
      <div className="rounded-xl border border-orange-500/35 bg-orange-500/10 p-4">
        <div className="flex items-start gap-3">
          <AlertTriangle size={18} className="mt-0.5 shrink-0 text-orange-400" />
          <div className="min-w-0 flex-1">
            <p className="text-sm font-semibold text-white">Merge conflict — {CONFLICT_LABEL[row.conflict ?? ''] ?? 'conflicted'}</p>
            <p className="mt-1 text-[12.5px] leading-relaxed text-slate-400">
              Pick one side for the whole file, or edit the file in your editor (remove the <span className="font-mono">{'<<<<<<<'}</span> /{' '}
              <span className="font-mono">=======</span> / <span className="font-mono">{'>>>>>>>'}</span> markers) and mark it resolved.
            </p>
          </div>
        </div>
        <div className="mt-3 flex flex-wrap gap-2 pl-[30px]">
          <Btn size="sm" variant="secondary" disabled={!!busy} onClick={() => run({ type: 'resolve', path: row.path, side: 'ours' })}>
            Keep my version (ours)
          </Btn>
          <Btn size="sm" variant="secondary" disabled={!!busy} onClick={() => run({ type: 'resolve', path: row.path, side: 'theirs' })}>
            Take their version (theirs)
          </Btn>
          <Btn size="sm" variant="primary" icon={<CheckCircle2 size={13} />} disabled={!!busy} onClick={() => run({ type: 'stage', paths: [row.path] }, { success: `Marked ${row.path} as resolved` })}>
            Mark as resolved
          </Btn>
        </div>
      </div>
      <div className="overflow-hidden rounded-xl border border-edge bg-panel">
        <div className="border-b border-edge bg-panel2/60 px-3 py-2 font-mono text-[12px] text-slate-300">{row.path}</div>
        {loading && !data ? (
          <p className="px-4 py-6 text-xs text-slate-500">Loading…</p>
        ) : (
          <pre className="max-h-[60vh] overflow-auto px-3 py-2 font-mono text-[12px] leading-[19px] select-text">
            {lines.map((l, i) => {
              const body = l.replace(/^[ +-]{1,2}/, '')
              const marker = /^(<{7}|={7}|>{7}|\|{7})/.test(body)
              return (
                <div key={i} className={marker ? 'bg-orange-500/15 font-semibold text-orange-400' : l.startsWith('++') || l.startsWith(' +') || l.startsWith('+ ') ? 'text-emerald-300/90' : l.startsWith('--') || l.startsWith(' -') || l.startsWith('- ') ? 'text-rose-300/90' : 'text-slate-400'}>
                  {l || ' '}
                </div>
              )
            })}
          </pre>
        )}
      </div>
    </div>
  )
}

function DiffPane({ row }: { row: Row }) {
  const { projectId, run, busy, epoch } = useGit()
  const ignoreWs = useDiffPrefs((s) => s.ignoreWs)
  const req = row.section === 'staged' ? ({ kind: 'index', path: row.path, origPath: row.origPath } as const) : ({ kind: 'worktree', path: row.path, untracked: row.untracked } as const)
  const { data, error, loading } = useGitRead(() => api.gitDiff(projectId, req, { ignoreWhitespace: ignoreWs }), [projectId, row.key, ignoreWs, epoch])

  const actions: DiffActions | undefined =
    ignoreWs || row.untracked
      ? undefined
      : {
          kind: row.section === 'staged' ? 'index' : 'worktree',
          busy: !!busy,
          apply: async (patch, action) => {
            if (action === 'discard') {
              const ok = await confirmAction({ title: 'Discard these changes?', message: 'The selected changes are removed from the file on disk. This cannot be undone.', confirmLabel: 'Discard', variant: 'danger' })
              if (!ok) return
            }
            await run(
              { type: 'applyPatch', patch, cached: action !== 'discard', reverse: action !== 'stage' },
              { label: action === 'stage' ? 'Stage selection' : action === 'unstage' ? 'Unstage selection' : 'Discard selection', success: action === 'stage' ? 'Staged' : action === 'unstage' ? 'Unstaged' : 'Discarded' },
            )
          },
        }

  if (row.section === 'conflicts') return <ConflictPanel row={row} />
  return (
    <div className="p-4">
      {error ? (
        <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>
      ) : !data && loading ? (
        <div className="h-40 animate-pulse rounded-xl bg-slate-500/10" />
      ) : data ? (
        <>
          {(ignoreWs || row.untracked) && row.code !== 'D' && (
            <p className="mb-2 text-[11.5px] text-slate-500">
              {row.untracked ? 'New file — stage it as a whole.' : 'Hunk staging is off while whitespace changes are hidden.'}
            </p>
          )}
          <PatchView patch={data.patch} truncated={data.truncated} actions={actions} empty={ignoreWs ? 'Only whitespace changed.' : 'No textual changes.'} />
        </>
      ) : null}
    </div>
  )
}

// ------------------------------------------------------------------ the tab

export function ChangesTab() {
  const { status, run, busy, go, remotes } = useGit()
  const [filter, setFilter] = useState('')
  const [sel, setSel] = useState<{ section: Section; keys: Set<string>; focus: string } | null>(null)
  const [open, setOpen] = useState<Record<Section, boolean>>({ conflicts: true, staged: true, changes: true })
  const [listFocused, setListFocused] = useState(false)
  const anchor = useRef<string | null>(null)
  const ctx = useContextMenu()
  const split = useSplitter({ storageKey: 'devflow.git.changes.split', initial: 360, min: 260, max: () => Math.max(320, window.innerWidth * 0.5) })

  const all = useMemo(() => (status ? rowsOf(status) : { conflicts: [], staged: [], changes: [] }), [status])
  const f = filter.trim().toLowerCase()
  const lists = useMemo(() => {
    const m = (r: Row) => !f || r.path.toLowerCase().includes(f)
    return { conflicts: all.conflicts.filter(m), staged: all.staged.filter(m), changes: all.changes.filter(m) }
  }, [all, f])
  const byKey = useMemo(() => {
    const m = new Map<string, Row>()
    for (const r of [...all.conflicts, ...all.staged, ...all.changes]) m.set(r.key, r)
    return m
  }, [all])

  // keep the selection valid as files move between sections
  useEffect(() => {
    if (!sel) return
    if (byKey.has(sel.focus)) return
    // the focused file moved (staged ↔ unstaged): follow it
    const path = sel.focus.slice(2)
    const moved = [...byKey.values()].find((r) => r.path === path)
    if (moved) setSel({ section: moved.section, keys: new Set([moved.key]), focus: moved.key })
    else setSel(null)
  }, [byKey, sel])

  const focusRow = sel ? byKey.get(sel.focus) : undefined
  const total = all.conflicts.length + all.staged.length + all.changes.length

  const selectedRows = (section: Section): Row[] => (sel && sel.section === section ? [...sel.keys].map((k) => byKey.get(k)).filter((r): r is Row => !!r) : [])

  const click = (row: Row, list: Row[], e: MouseEvent) => {
    if (e.shiftKey && sel && sel.section === row.section && anchor.current) {
      const a = list.findIndex((r) => r.key === anchor.current)
      const b = list.findIndex((r) => r.key === row.key)
      if (a >= 0 && b >= 0) {
        const [lo, hi] = a < b ? [a, b] : [b, a]
        setSel({ section: row.section, keys: new Set(list.slice(lo, hi + 1).map((r) => r.key)), focus: row.key })
        return
      }
    }
    if ((e.ctrlKey || e.metaKey) && sel && sel.section === row.section) {
      const keys = new Set(sel.keys)
      if (keys.has(row.key)) keys.delete(row.key)
      else keys.add(row.key)
      anchor.current = row.key
      setSel({ section: row.section, keys, focus: row.key })
      return
    }
    anchor.current = row.key
    setSel({ section: row.section, keys: new Set([row.key]), focus: row.key })
  }

  const stage = (rows: Row[]) => rows.length && run({ type: 'stage', paths: rows.map((r) => r.path) }, { success: rows.length === 1 ? `Staged ${splitPath(rows[0].path)[0]}` : `Staged ${rows.length} files` })
  const unstage = (rows: Row[]) => rows.length && run({ type: 'unstage', paths: rows.map((r) => r.path) }, { success: rows.length === 1 ? `Unstaged ${splitPath(rows[0].path)[0]}` : `Unstaged ${rows.length} files` })
  const discard = async (rows: Row[]) => {
    if (!rows.length) return
    const untracked = rows.filter((r) => r.untracked).map((r) => r.path)
    const tracked = rows.filter((r) => !r.untracked).map((r) => r.path)
    const ok = await confirmAction({
      title: rows.length === 1 ? `Discard changes to ${splitPath(rows[0].path)[0]}?` : `Discard changes to ${rows.length} files?`,
      message: untracked.length
        ? `${untracked.length} untracked file${untracked.length === 1 ? ' is' : 's are'} deleted from disk${tracked.length ? `, and edits to ${tracked.length} file${tracked.length === 1 ? '' : 's'} are thrown away` : ''}. This cannot be undone.`
        : 'Your uncommitted edits are thrown away. This cannot be undone.',
      confirmLabel: 'Discard',
      variant: 'danger',
    })
    if (ok) await run({ type: 'discard', paths: tracked, untracked }, { success: 'Changes discarded' })
  }
  const primary = (row: Row) => (row.section === 'staged' ? unstage([row]) : stage([row]))

  const ignoreItems = (row: Row): MenuItemDef[] => {
    const [name, dir] = splitPath(row.path)
    const ext = name.includes('.') ? name.slice(name.lastIndexOf('.')) : ''
    const items: MenuItemDef[] = [{ label: `Ignore ${name}`, icon: <EyeOff size={14} />, onSelect: () => run({ type: 'addIgnore', pattern: `/${row.path}` }) }]
    if (ext) items.push({ label: `Ignore all *${ext} files`, icon: <EyeOff size={14} />, onSelect: () => run({ type: 'addIgnore', pattern: `*${ext}` }) })
    if (dir) items.push({ label: `Ignore folder ${dir}/`, icon: <EyeOff size={14} />, onSelect: () => run({ type: 'addIgnore', pattern: `/${dir}/` }) })
    return items
  }

  const onContext = (row: Row, list: Row[], e: MouseEvent) => {
    if (!sel || sel.section !== row.section || !sel.keys.has(row.key)) click(row, list, { ...e, shiftKey: false, ctrlKey: false, metaKey: false } as MouseEvent)
    const rows = sel && sel.section === row.section && sel.keys.has(row.key) ? selectedRows(row.section) : [row]
    const n = rows.length
    const items: MenuItemDef[] = []
    if (row.section === 'staged') items.push({ label: n > 1 ? `Unstage ${n} files` : 'Unstage', icon: <Minus size={14} />, onSelect: () => unstage(rows) })
    else if (row.section === 'conflicts') {
      items.push(
        { label: 'Mark as resolved', icon: <CheckCircle2 size={14} />, onSelect: () => stage(rows) },
        { label: 'Keep my version (ours)', onSelect: () => run({ type: 'resolve', path: row.path, side: 'ours' }) },
        { label: 'Take their version (theirs)', onSelect: () => run({ type: 'resolve', path: row.path, side: 'theirs' }) },
      )
    } else {
      items.push({ label: n > 1 ? `Stage ${n} files` : 'Stage', icon: <Plus size={14} />, onSelect: () => stage(rows) })
      items.push({ label: n > 1 ? `Discard ${n} files…` : row.untracked ? 'Delete file…' : 'Discard changes…', icon: <Undo2 size={14} />, danger: true, onSelect: () => discard(rows) })
    }
    if (row.section === 'changes' && row.untracked && n === 1) items.push({ separator: true }, ...ignoreItems(row))
    items.push(
      { separator: true },
      { label: 'Stash this file', icon: <Archive size={14} />, disabled: row.section === 'conflicts', onSelect: () => run({ type: 'stashPush', paths: rows.map((r) => r.path), includeUntracked: rows.some((r) => r.untracked) }) },
      { label: 'File history', icon: <History size={14} />, disabled: row.untracked, onSelect: () => go({ tab: 'history', path: row.path }) },
      { label: 'Copy path', icon: <Copy size={14} />, onSelect: () => copyText(rows.map((r) => r.path).join('\n'), n > 1 ? 'Paths copied' : 'Path copied') },
    )
    ctx.open(e, items)
  }

  const listKey = (e: KeyboardEvent) => {
    const flat = [...(open.conflicts ? lists.conflicts : []), ...(open.staged ? lists.staged : []), ...(open.changes ? lists.changes : [])]
    if (!flat.length) return
    const i = sel ? flat.findIndex((r) => r.key === sel.focus) : -1
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      const next = flat[Math.max(0, Math.min(flat.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))]
      anchor.current = next.key
      setSel({ section: next.section, keys: new Set([next.key]), focus: next.key })
    } else if ((e.key === ' ' || e.key === 'Enter') && sel) {
      e.preventDefault()
      const rows = selectedRows(sel.section)
      if (sel.section === 'staged') void unstage(rows)
      else void stage(rows)
    } else if ((e.key === 'Delete' || e.key === 'Backspace') && sel && sel.section === 'changes') {
      e.preventDefault()
      void discard(selectedRows('changes'))
    }
  }

  if (!status) return null

  const renderList = (section: Section, list: Row[]) =>
    open[section] &&
    list.map((r) => (
      <FileRowView
        key={r.key}
        row={r}
        selected={!!sel && sel.section === section && sel.keys.has(r.key)}
        focused={listFocused}
        onClick={(e) => click(r, list, e)}
        onContext={(e) => onContext(r, list, e)}
        onPrimary={() => primary(r)}
        onDiscard={section === 'changes' ? () => discard([r]) : undefined}
      />
    ))

  const selCount = (s: Section) => (sel && sel.section === s && sel.keys.size > 1 ? sel.keys.size : 0)

  return (
    <div className="flex min-h-0 flex-1">
      <div className="flex min-h-0 shrink-0 flex-col" style={{ width: split.size }}>
        <div className="flex items-center gap-1.5 border-b border-edge p-2">
          <SearchInput size="sm" value={filter} onChange={setFilter} placeholder={`Filter ${total} changed file${total === 1 ? '' : 's'}…`} className="flex-1" />
          <IconBtn label="Stash all changes" size="sm" disabled={!total || !!busy} onClick={() => run({ type: 'stashPush', includeUntracked: true }, { success: 'Changes stashed' })}>
            <Archive size={14} />
          </IconBtn>
        </div>
        <div
          className="min-h-0 flex-1 overflow-y-auto px-1.5 pb-2 outline-none"
          tabIndex={0}
          role="listbox"
          aria-label="Changed files"
          aria-multiselectable
          onKeyDown={listKey}
          onFocus={() => setListFocused(true)}
          onBlur={() => setListFocused(false)}
        >
          {total === 0 ? (
            <EmptyState icon={<CheckCircle2 size={20} className="text-emerald-400" />} title="Working tree clean">
              Nothing to commit. Edit files in your project and they show up here.
            </EmptyState>
          ) : (
            <>
              {all.conflicts.length > 0 && (
                <>
                  <SectionHeader
                    title="Conflicts"
                    tone="orange"
                    count={lists.conflicts.length}
                    open={open.conflicts}
                    onToggle={() => setOpen((o) => ({ ...o, conflicts: !o.conflicts }))}
                  />
                  {renderList('conflicts', lists.conflicts)}
                </>
              )}
              <SectionHeader
                title="Staged"
                count={lists.staged.length}
                open={open.staged}
                onToggle={() => setOpen((o) => ({ ...o, staged: !o.staged }))}
                actions={
                  lists.staged.length > 0 && (
                    <>
                      {selCount('staged') > 0 && (
                        <Btn size="xs" variant="ghost" onClick={() => unstage(selectedRows('staged'))}>
                          Unstage {selCount('staged')}
                        </Btn>
                      )}
                      <IconBtn label="Unstage all" size="sm" disabled={!!busy} onClick={() => run({ type: 'unstage', all: true }, { success: 'Unstaged everything' })}>
                        <Minus size={14} />
                      </IconBtn>
                    </>
                  )
                }
              />
              {renderList('staged', lists.staged)}
              {open.staged && !lists.staged.length && <p className="px-7 py-1.5 text-[11.5px] text-slate-600">Nothing staged yet — use + on a file, a hunk or selected lines.</p>}
              <SectionHeader
                title="Changes"
                count={lists.changes.length}
                open={open.changes}
                onToggle={() => setOpen((o) => ({ ...o, changes: !o.changes }))}
                actions={
                  lists.changes.length > 0 && (
                    <>
                      {selCount('changes') > 0 && (
                        <Btn size="xs" variant="ghost" onClick={() => stage(selectedRows('changes'))}>
                          Stage {selCount('changes')}
                        </Btn>
                      )}
                      <IconBtn
                        label="Discard all changes"
                        size="sm"
                        tone="danger"
                        disabled={!!busy}
                        onClick={async () => {
                          const ok = await confirmAction({
                            title: 'Discard all unstaged changes?',
                            message: `Edits to ${all.changes.filter((r) => !r.untracked).length} tracked file(s) are reverted and ${all.changes.filter((r) => r.untracked).length} untracked file(s) are deleted. Staged changes stay. This cannot be undone.`,
                            confirmLabel: 'Discard all',
                            variant: 'danger',
                          })
                          if (ok) await run({ type: 'discardAll' }, { success: 'All changes discarded' })
                        }}
                      >
                        <Undo2 size={14} />
                      </IconBtn>
                      <IconBtn label="Stage all" size="sm" disabled={!!busy} onClick={() => run({ type: 'stage', all: true }, { success: 'Staged everything' })}>
                        <Plus size={14} />
                      </IconBtn>
                    </>
                  )
                }
              />
              {renderList('changes', lists.changes)}
            </>
          )}
        </div>
        <CommitBox stagedCount={all.staged.length} hasChanges={all.changes.length > 0} />
      </div>
      <SplitHandle onPointerDown={split.onPointerDown} onKeyDown={split.onKeyDown} dragging={split.dragging} label="Resize file list" value={split.size} />
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        {focusRow ? (
          <>
            <div className="flex items-center gap-2 border-b border-edge px-4 py-2">
              <StatusLetter code={focusRow.code} />
              <span className="min-w-0 flex-1 truncate font-mono text-[12.5px] text-slate-200 select-text" title={focusRow.path}>
                {focusRow.path}
              </span>
              <span className="text-[11px] text-slate-500">{focusRow.section === 'staged' ? 'Staged' : focusRow.section === 'conflicts' ? 'Conflict' : focusRow.untracked ? 'Untracked' : 'Unstaged'}</span>
              <span className="mx-1 h-4 w-px bg-edge" />
              {focusRow.section !== 'conflicts' && <DiffToolbarToggles />}
              {focusRow.section === 'changes' && (
                <>
                  <Btn size="xs" variant="ghost" icon={<Undo2 size={12} />} onClick={() => discard([focusRow])} className="hover:!text-rose-300">
                    Discard
                  </Btn>
                  <Btn size="xs" variant="success-soft" icon={<Plus size={12} />} onClick={() => stage([focusRow])}>
                    Stage file
                  </Btn>
                </>
              )}
              {focusRow.section === 'staged' && (
                <Btn size="xs" variant="ghost" icon={<Minus size={12} />} onClick={() => unstage([focusRow])}>
                  Unstage file
                </Btn>
              )}
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto">
              <DiffPane row={focusRow} />
            </div>
          </>
        ) : total ? (
          <EmptyState icon={<FileCode2 size={20} />} title="Select a file to see its diff" className="flex-1">
            Stage whole files with <span className="font-mono">+</span>, or open a file to stage single hunks and lines. Shift / Ctrl-click to pick several files. ↑↓ to move, Space to stage.
          </EmptyState>
        ) : (
          <EmptyState icon={<GitCommitHorizontal size={20} />} title="Everything is committed" className="flex-1" action={
            remotes?.length ? (
              <div className="flex gap-2">
                <Btn size="sm" variant="secondary" onClick={() => go({ tab: 'history' })}>View history</Btn>
                <Btn size="sm" variant="secondary" onClick={() => go({ tab: 'prs' })}>Pull requests</Btn>
              </div>
            ) : undefined
          }>
            {status.ahead > 0 ? `You have ${status.ahead} commit${status.ahead === 1 ? '' : 's'} to push.` : 'Your branch is in sync.'}
          </EmptyState>
        )}
      </div>
      {ctx.element}
    </div>
  )
}
