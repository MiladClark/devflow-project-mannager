/**
 * Git workspace state: status / branches / remotes / GitHub status for one
 * project, the operation runner (every mutation lands in a per-project
 * operation log with the exact git command), cross-tab navigation and the
 * "you have local changes" branch-switch flow.
 */
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { create } from 'zustand'
import { api } from '../../lib/ipc'
import { flash } from '../data/ui'
import type { GitActionResult, GitStatus } from '../../shared/types'
import type { GhOp, GhStatus, GitBranches, GitOp, GitRemote } from '../../shared/git'

// ------------------------------------------------------------------ operation log

export interface OpLogEntry {
  id: number
  at: number
  label: string
  command?: string
  ok: boolean
  output?: string
  error?: string
}

interface OpLogState {
  byProject: Record<string, OpLogEntry[]>
  push: (projectId: string, e: Omit<OpLogEntry, 'id' | 'at'>) => void
  clear: (projectId: string) => void
}

let logSeq = 0
export const useOpLog = create<OpLogState>((set) => ({
  byProject: {},
  push: (projectId, e) =>
    set((s) => ({
      byProject: { ...s.byProject, [projectId]: [{ ...e, id: ++logSeq, at: Date.now() }, ...(s.byProject[projectId] ?? [])].slice(0, 200) },
    })),
  clear: (projectId) => set((s) => ({ byProject: { ...s.byProject, [projectId]: [] } })),
}))

// ------------------------------------------------------------------ navigation

export type GitTab = 'changes' | 'history' | 'branches' | 'prs' | 'github' | 'stashes' | 'tags' | 'settings'

export interface GitNav {
  tab: GitTab
  /** history: select this commit */
  sha?: string
  /** history: filter to this path */
  path?: string
  /** branches: open the compare view */
  compare?: { base: string; head: string }
  /** prs: open this pull request */
  pr?: number
  /** prs: open the create dialog */
  createPr?: { head?: string; base?: string }
  /** bump to re-trigger the same nav */
  nonce?: number
}

export type SwitchTarget = { kind: 'local'; name: string } | { kind: 'remote'; name: string; localName?: string } | { kind: 'detached'; rev: string; label?: string }

// ------------------------------------------------------------------ labels

export function opLabel(op: GitOp): string {
  switch (op.type) {
    case 'stage':
      return op.all ? 'Stage all' : `Stage ${op.paths?.length === 1 ? op.paths[0] : `${op.paths?.length ?? 0} files`}`
    case 'unstage':
      return op.all ? 'Unstage all' : `Unstage ${op.paths?.length === 1 ? op.paths[0] : `${op.paths?.length ?? 0} files`}`
    case 'discard':
      return 'Discard changes'
    case 'discardAll':
      return 'Discard all changes'
    case 'applyPatch':
      return op.cached ? (op.reverse ? 'Unstage hunk' : 'Stage hunk') : 'Discard hunk'
    case 'commit':
      return op.amend ? 'Amend commit' : 'Commit'
    case 'undoLastCommit':
      return 'Undo last commit'
    case 'checkout':
      return `Switch to ${op.branch}`
    case 'checkoutRemote':
      return `Check out ${op.remoteBranch}`
    case 'checkoutDetached':
      return `Check out ${op.rev.slice(0, 10)}`
    case 'createBranch':
      return `Create branch ${op.name}`
    case 'renameBranch':
      return `Rename ${op.from} → ${op.to}`
    case 'deleteBranch':
      return `Delete branch ${op.name}`
    case 'deleteRemoteBranch':
      return `Delete ${op.remote}/${op.branch}`
    case 'setUpstream':
      return op.upstream ? `Track ${op.upstream}` : 'Stop tracking'
    case 'merge':
      return `Merge ${op.rev}`
    case 'rebase':
      return `Rebase onto ${op.onto}`
    case 'continueOp':
      return `Continue ${op.op}`
    case 'abortOp':
      return `Abort ${op.op}`
    case 'skipOp':
      return `Skip commit (${op.op})`
    case 'cherryPick':
      return `Cherry-pick ${op.revs.length === 1 ? op.revs[0].slice(0, 7) : `${op.revs.length} commits`}`
    case 'revert':
      return `Revert ${op.rev.slice(0, 7)}`
    case 'reset':
      return `Reset (${op.mode}) to ${op.rev.slice(0, 7)}`
    case 'stashPush':
      return 'Stash changes'
    case 'stashApply':
      return op.pop ? `Pop stash@{${op.index}}` : `Apply stash@{${op.index}}`
    case 'stashDrop':
      return `Drop stash@{${op.index}}`
    case 'stashBranch':
      return `Branch ${op.name} from stash`
    case 'createTag':
      return `Create tag ${op.name}`
    case 'deleteTag':
      return `Delete tag ${op.name}`
    case 'pushTag':
      return `Push tag ${op.name}`
    case 'pushTags':
      return 'Push all tags'
    case 'deleteRemoteTag':
      return `Delete remote tag ${op.name}`
    case 'fetch':
      return op.all ? 'Fetch all remotes' : 'Fetch'
    case 'pull':
      return op.mode === 'rebase' ? 'Pull (rebase)' : op.mode === 'ffOnly' ? 'Pull (fast-forward only)' : 'Pull'
    case 'push':
      return op.force === 'lease' ? 'Force push (with lease)' : op.force === 'force' ? 'Force push' : 'Push'
    case 'addRemote':
      return `Add remote ${op.name}`
    case 'removeRemote':
      return `Remove remote ${op.name}`
    case 'renameRemote':
      return `Rename remote ${op.from}`
    case 'setRemoteUrl':
      return `Set ${op.name} URL`
    case 'setConfig':
      return `Set ${op.key}`
    case 'resolve':
      return `Resolve ${op.path} (${op.side})`
    case 'addIgnore':
      return `Ignore ${op.pattern}`
  }
}

export function ghOpLabel(op: GhOp): string {
  switch (op.type) {
    case 'prCreate':
      return `Open pull request: ${op.title}`
    case 'prCheckout':
      return `Check out #${op.number}`
    case 'prMerge':
      return op.auto ? `Enable auto-merge for #${op.number}` : `Merge #${op.number} (${op.method})`
    case 'prReview':
      return op.event === 'approve' ? `Approve #${op.number}` : op.event === 'requestChanges' ? `Request changes on #${op.number}` : `Review #${op.number}`
    case 'prComment':
      return `Comment on #${op.number}`
    case 'prClose':
      return `Close #${op.number}`
    case 'prReopen':
      return `Reopen #${op.number}`
    case 'prReady':
      return op.undo ? `Convert #${op.number} to draft` : `Mark #${op.number} ready`
    case 'prEdit':
      return `Edit #${op.number}`
    case 'runRerun':
      return `Re-run workflow ${op.id}`
    case 'runCancel':
      return `Cancel workflow ${op.id}`
  }
}

// ------------------------------------------------------------------ context

export interface RunOpts {
  /** override the log / toast label */
  label?: string
  /** flash this on success (default: the label) — `false` for silence */
  success?: string | false
  /** don't raise the error banner (the caller shows the error itself) */
  quietError?: boolean
  /** skip the status refresh afterwards */
  noRefresh?: boolean
}

export interface GitError {
  title: string
  detail?: string
  command?: string
}

interface GitCtx {
  projectId: string
  status: GitStatus | null
  branches: GitBranches | null
  remotes: GitRemote[] | null
  gh: GhStatus | null
  ghError: string | null
  ghLoading: boolean
  /** bumps after every mutation / refresh — tabs re-read when it changes */
  epoch: number
  busy: string | null
  error: GitError | null
  setError: (e: GitError | null) => void
  refresh: (opts?: { quiet?: boolean }) => Promise<GitStatus | null>
  loadGh: (force?: boolean) => Promise<void>
  run: (op: GitOp, opts?: RunOpts) => Promise<GitActionResult>
  runGh: (op: GhOp, opts?: RunOpts) => Promise<GitActionResult>
  nav: GitNav
  go: (nav: GitNav) => void
  switchTo: (target: SwitchTarget) => void
  pendingSwitch: SwitchTarget | null
  setPendingSwitch: (t: SwitchTarget | null) => void
  dirtyCount: number
}

const Ctx = createContext<GitCtx | null>(null)

export function useGit(): GitCtx {
  const v = useContext(Ctx)
  if (!v) throw new Error('useGit outside GitProvider')
  return v
}

const TAB_KEY = 'devflow.git.tab'

export function GitProvider({ projectId, children }: { projectId: string; children: ReactNode }) {
  const [status, setStatus] = useState<GitStatus | null>(null)
  const [branches, setBranches] = useState<GitBranches | null>(null)
  const [remotes, setRemotes] = useState<GitRemote[] | null>(null)
  const [gh, setGh] = useState<GhStatus | null>(null)
  const [ghError, setGhError] = useState<string | null>(null)
  const [ghLoading, setGhLoading] = useState(false)
  const [epoch, setEpoch] = useState(0)
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<GitError | null>(null)
  const [pendingSwitch, setPendingSwitch] = useState<SwitchTarget | null>(null)
  const [nav, setNav] = useState<GitNav>(() => {
    let tab: GitTab = 'changes'
    try {
      const t = localStorage.getItem(TAB_KEY) as GitTab | null
      if (t) tab = t
    } catch {
      /* ignore */
    }
    return { tab }
  })
  const pushLog = useOpLog((s) => s.push)
  const pid = useRef(projectId)
  pid.current = projectId
  const ghLoaded = useRef(false)

  const refresh = useCallback(
    async (opts?: { quiet?: boolean }) => {
      const id = projectId
      const [st, br, rm] = await Promise.all([
        api.gitStatus(id, { refresh: true }),
        api.gitBranches(id).catch(() => null),
        api.gitRemotes(id).catch(() => null),
      ])
      if (pid.current !== id) return null
      setStatus(st)
      if (br && br.ok) setBranches(br.data)
      else if (st && st.isRepo === false) setBranches(null)
      if (rm && rm.ok) setRemotes(rm.data)
      if (!opts?.quiet) setEpoch((e) => e + 1)
      return st
    },
    [projectId],
  )

  const loadGh = useCallback(
    async (force = false) => {
      if (ghLoaded.current && !force) return
      ghLoaded.current = true
      setGhLoading(true)
      try {
        const r = await api.ghStatus(projectId)
        if (r.ok) {
          setGh(r.data)
          setGhError(null)
        } else setGhError(r.error)
      } catch (e) {
        setGhError(e instanceof Error ? e.message : String(e))
      } finally {
        setGhLoading(false)
      }
    },
    [projectId],
  )

  // project switch → start over
  useEffect(() => {
    setStatus(null)
    setBranches(null)
    setRemotes(null)
    setGh(null)
    setGhError(null)
    setError(null)
    ghLoaded.current = false
    void refresh()
  }, [refresh])

  // keep the status fresh: on focus, and a light poll while visible
  useEffect(() => {
    let last = Date.now()
    const onFocus = () => {
      if (Date.now() - last < 1500) return
      last = Date.now()
      void refresh()
    }
    window.addEventListener('focus', onFocus)
    const t = setInterval(() => {
      if (document.visibilityState === 'visible' && !document.hidden) {
        void api.gitStatus(projectId).then((st) => {
          if (st && pid.current === projectId) setStatus(st)
        })
      }
    }, 15_000)
    return () => {
      window.removeEventListener('focus', onFocus)
      clearInterval(t)
    }
  }, [projectId, refresh])

  const finish = useCallback(
    async (label: string, res: GitActionResult, opts?: RunOpts) => {
      pushLog(projectId, { label, command: res.command, ok: res.ok, output: res.output, error: res.error })
      const st = opts?.noRefresh ? null : await refresh()
      // A merge, rebase, cherry-pick or revert that stopped on conflicts "fails",
      // but the operation banner already says so and offers the way out; the
      // git output stays in the operation log.
      const stoppedOnConflicts = !!st?.operation && (st.conflictedCount ?? 0) > 0
      if (res.ok) {
        if (opts?.success !== false) flash(opts?.success ?? label)
      } else if (!opts?.quietError && !stoppedOnConflicts) {
        setError({ title: `${label} failed`, detail: res.error, command: res.command })
      }
      return res
    },
    [projectId, pushLog, refresh],
  )

  const run = useCallback(
    async (op: GitOp, opts?: RunOpts) => {
      const label = opts?.label ?? opLabel(op)
      setBusy(label)
      setError(null)
      try {
        const res = await api.gitOp(projectId, op)
        return await finish(label, res, opts)
      } catch (e) {
        return await finish(label, { ok: false, error: e instanceof Error ? e.message : String(e) }, opts)
      } finally {
        setBusy(null)
      }
    },
    [projectId, finish],
  )

  const runGh = useCallback(
    async (op: GhOp, opts?: RunOpts) => {
      const label = opts?.label ?? ghOpLabel(op)
      setBusy(label)
      setError(null)
      try {
        const res = await api.ghOp(projectId, op, gh?.repo?.remote)
        return await finish(label, res, opts)
      } catch (e) {
        return await finish(label, { ok: false, error: e instanceof Error ? e.message : String(e) }, opts)
      } finally {
        setBusy(null)
      }
    },
    [projectId, finish, gh?.repo?.remote],
  )

  const go = useCallback((n: GitNav) => {
    setNav({ ...n, nonce: Date.now() })
    try {
      localStorage.setItem(TAB_KEY, n.tab)
    } catch {
      /* ignore */
    }
  }, [])

  const dirtyCount = status ? status.staged.length + status.unstaged.length + status.untracked.length : 0

  const switchTo = useCallback(
    (target: SwitchTarget) => {
      if (dirtyCount > 0) {
        setPendingSwitch(target)
        return
      }
      if (target.kind === 'local') void run({ type: 'checkout', branch: target.name }, { success: `Switched to ${target.name}` })
      else if (target.kind === 'remote') void run({ type: 'checkoutRemote', remoteBranch: target.name, localName: target.localName })
      else void run({ type: 'checkoutDetached', rev: target.rev })
    },
    [dirtyCount, run],
  )

  const value = useMemo<GitCtx>(
    () => ({
      projectId,
      status,
      branches,
      remotes,
      gh,
      ghError,
      ghLoading,
      epoch,
      busy,
      error,
      setError,
      refresh,
      loadGh,
      run,
      runGh,
      nav,
      go,
      switchTo,
      pendingSwitch,
      setPendingSwitch,
      dirtyCount,
    }),
    [projectId, status, branches, remotes, gh, ghError, ghLoading, epoch, busy, error, refresh, loadGh, run, runGh, nav, go, switchTo, pendingSwitch, dirtyCount],
  )

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>
}

/** The GitHub repo a remote points at (origin first). */
export function githubRemote(remotes: GitRemote[] | null): GitRemote | undefined {
  if (!remotes) return undefined
  return remotes.find((r) => r.name === 'origin' && r.github) ?? remotes.find((r) => r.github)
}

export function currentBranch(status: GitStatus | null): string | null {
  if (!status?.branch || status.branch === '(detached)' || status.branch === 'HEAD') return null
  return status.branch
}
