/**
 * The project page's Git tab: a full Git client — repo header with branch
 * switcher and sync, sub-tabs for changes, history, branches, pull requests,
 * GitHub, stashes, tags and settings, an error banner and an operation log.
 */
import { useEffect, useState, type ReactNode } from 'react'
import { Link } from 'react-router-dom'
import { AlertTriangle, Archive, GitBranch, GitCommitHorizontal, GitPullRequest, History, Loader2, ScrollText, Settings2, Tag, X } from 'lucide-react'
import { Btn, FlashHost } from '../data/ui'
import { api } from '../../lib/ipc'
import { SkeletonGitPanel } from '../Skeleton'
import { GitHubMark } from './bits'
import { GitProvider, useGit, type GitTab } from './context'
import { SwitchDialog } from './dialogs'
import { OpLogDrawer, RepoHeader } from './RepoHeader'
import { ChangesTab } from './ChangesTab'
import { HistoryTab } from './HistoryTab'
import { BranchesTab } from './BranchesTab'
import { PullRequestsTab } from './PullRequestsTab'
import { GitHubTab } from './GitHubTab'
import { StashesTab, TagsTab } from './StashTagTabs'
import { SettingsTab } from './SettingsTab'

const TABS: Array<{ id: GitTab; label: string; icon: ReactNode }> = [
  { id: 'changes', label: 'Changes', icon: <GitCommitHorizontal size={14} /> },
  { id: 'history', label: 'History', icon: <History size={14} /> },
  { id: 'branches', label: 'Branches', icon: <GitBranch size={14} /> },
  { id: 'prs', label: 'Pull requests', icon: <GitPullRequest size={14} /> },
  { id: 'github', label: 'GitHub', icon: <GitHubMark size={13} /> },
  { id: 'stashes', label: 'Stashes', icon: <Archive size={14} /> },
  { id: 'tags', label: 'Tags', icon: <Tag size={14} /> },
  { id: 'settings', label: 'Settings', icon: <Settings2 size={14} /> },
]

function ErrorBanner({ onShowLog }: { onShowLog: () => void }) {
  const { error, setError } = useGit()
  if (!error) return null
  return (
    <div className="mx-4 mt-3 flex items-start gap-3 rounded-xl border border-rose-500/35 bg-rose-500/[0.07] px-3.5 py-2.5" role="alert">
      <AlertTriangle size={16} className="mt-0.5 shrink-0 text-rose-400" />
      <div className="min-w-0 flex-1">
        <p className="text-[13px] font-semibold text-rose-300">{error.title}</p>
        {error.detail && <pre className="mt-1 max-h-36 overflow-auto font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap break-words text-slate-400 select-text">{error.detail.trim()}</pre>}
        {error.command && (
          <p className="mt-1 truncate font-mono text-[11px] text-slate-600" title={error.command}>
            $ {error.command.split('\n').join('  &&  ')}
          </p>
        )}
      </div>
      <Btn size="xs" variant="ghost" icon={<ScrollText size={12} />} onClick={onShowLog}>
        Log
      </Btn>
      <button type="button" onClick={() => setError(null)} className="rounded p-1 text-slate-500 hover:text-slate-200" aria-label="Dismiss">
        <X size={14} />
      </button>
    </div>
  )
}

function TabBar() {
  const { nav, go, status, branches } = useGit()
  const counts: Partial<Record<GitTab, number>> = {
    changes: status ? status.staged.length + status.unstaged.length + status.untracked.length : undefined,
    branches: branches?.local.length,
  }
  return (
    <div className="flex items-end gap-4 overflow-x-auto border-b border-edge px-4" role="tablist" aria-label="Git sections">
      {TABS.map((t, i) => {
        const active = nav.tab === t.id
        const n = counts[t.id]
        const conflicts = t.id === 'changes' && (status?.conflictedCount ?? 0) > 0
        return (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={active}
            title={`${t.label} (Alt+${i + 1})`}
            onClick={() => go({ tab: t.id })}
            className={`net-tab shrink-0 !pt-2.5 ${active ? 'net-tab-active' : ''}`}
          >
            {t.icon}
            {t.label}
            {n != null && n > 0 && (
              <span className={`rounded-full px-1.5 text-[10.5px] font-semibold ${conflicts ? 'bg-orange-500/20 text-orange-400' : active ? 'bg-accent/15 text-accent' : 'bg-slate-500/15 text-slate-400'}`}>{n}</span>
            )}
          </button>
        )
      })}
    </div>
  )
}

function Body() {
  const { status, nav, go, refresh, busy } = useGit()
  const [log, setLog] = useState(false)
  const [initBusy, setInitBusy] = useState(false)
  const [initErr, setInitErr] = useState<string | null>(null)
  const { projectId } = useGit()

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!e.altKey || e.ctrlKey || e.metaKey) return
      const n = Number(e.key)
      if (n >= 1 && n <= TABS.length) {
        e.preventDefault()
        go({ tab: TABS[n - 1].id })
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [go])

  if (!status) return <SkeletonGitPanel />
  if (!status.gitInstalled)
    return (
      <div className="rounded-2xl border border-dashed border-edge p-10 text-center text-sm text-slate-500">
        Git is not installed.{' '}
        <Link to="/tools" className="font-semibold text-accent hover:underline">
          Install it from App and Tools
        </Link>
        .
      </div>
    )
  if (!status.isRepo)
    return (
      <div className="flex flex-col items-center gap-4 rounded-2xl border border-dashed border-edge px-6 py-14 text-center">
        <span className="flex h-12 w-12 items-center justify-center rounded-2xl border border-edge bg-panel2 text-accent">
          <GitBranch size={22} />
        </span>
        <div>
          <p className="text-[15px] font-semibold text-white">This project isn’t a git repository yet</p>
          <p className="mt-1 max-w-md text-[12.5px] text-slate-500">Initialize one to track changes, branch, and publish to GitHub. Nothing in your files changes except a new .git folder.</p>
        </div>
        <Btn
          variant="primary"
          busy={initBusy}
          icon={<GitBranch size={15} />}
          onClick={async () => {
            setInitBusy(true)
            setInitErr(null)
            const r = await api.gitInit(projectId)
            setInitBusy(false)
            if (!r.ok) setInitErr(r.error ?? 'git init failed')
            await refresh()
          }}
        >
          Initialize repository
        </Btn>
        {initErr && <p className="font-mono text-xs text-rose-300">{initErr}</p>}
      </div>
    )

  return (
    <div className="relative flex h-[max(620px,calc(100vh-250px))] flex-col overflow-hidden rounded-2xl border border-edge bg-panel">
      <RepoHeader onShowLog={() => setLog(true)} />
      <ErrorBanner onShowLog={() => setLog(true)} />
      <TabBar />
      <div className="flex min-h-0 flex-1 flex-col">
        {nav.tab === 'changes' && <ChangesTab />}
        {nav.tab === 'history' && <HistoryTab />}
        {nav.tab === 'branches' && <BranchesTab />}
        {nav.tab === 'prs' && <PullRequestsTab />}
        {nav.tab === 'github' && <GitHubTab />}
        {nav.tab === 'stashes' && <StashesTab />}
        {nav.tab === 'tags' && <TagsTab />}
        {nav.tab === 'settings' && <SettingsTab />}
      </div>
      {busy && (
        <div className="pointer-events-none absolute right-4 bottom-3 flex items-center gap-2 rounded-full border border-edge bg-panel/95 px-3 py-1.5 text-[11.5px] text-slate-300 shadow-lg">
          <Loader2 size={12} className="animate-spin text-accent" />
          {busy}…
        </div>
      )}
      <OpLogDrawer open={log} onClose={() => setLog(false)} />
      <SwitchDialog />
    </div>
  )
}

export function GitWorkspace({ projectId }: { projectId: string }) {
  return (
    <GitProvider projectId={projectId}>
      <Body />
      <FlashHost />
    </GitProvider>
  )
}
