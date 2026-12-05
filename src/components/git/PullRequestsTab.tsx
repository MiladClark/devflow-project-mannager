/**
 * Pull requests through the GitHub CLI (gh): list with state / filter /
 * search, a detail view (conversation, commits, checks, files) with review,
 * comment, merge (merge / squash / rebase, auto-merge, delete branch),
 * checkout, ready / draft, close / reopen — and a create dialog that pushes
 * the branch first when needed.
 */
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import {
  AlertTriangle,
  ArrowLeft,
  Check,
  ChevronDown,
  CircleDot,
  Copy,
  Download,
  ExternalLink,
  FileDiff,
  GitBranch,
  GitCommitHorizontal,
  GitMerge,
  GitPullRequest,
  GitPullRequestClosed,
  GitPullRequestDraft,
  ListChecks,
  Loader2,
  MessageSquare,
  MoreHorizontal,
  Plus,
  RefreshCw,
  ShieldCheck,
  Tag,
  Terminal,
  Users,
  X,
} from 'lucide-react'
import { Btn, Dialog, IconBtn, MenuButton, Popover, SearchInput, copyText, useDebounced, type MenuItemDef } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import type { GhCheck, GhLabel, GhPullRequest, GhPullRequestDetail, GhRepoMeta } from '../../shared/git'
import { Avatar, AvatarStack, Check2, CheckIcon, DiffStat, EmptyState, Field, GitHubMark, LoadingRows, Markdown, Seg, fullDate, isoAgo, openUrl, useGitRead } from './bits'
import { currentBranch, useGit } from './context'
import { RefPicker, useRefOptions } from './dialogs'
import { defaultBranchName } from './BranchesTab'
import { DiffToolbarToggles, PatchView } from './DiffView'

// ------------------------------------------------------------------ gh gate

export function GhGate({ children, feature = 'pull requests' }: { children: ReactNode; feature?: string }) {
  const { gh, ghError, ghLoading, loadGh, remotes } = useGit()
  useEffect(() => {
    void loadGh()
  }, [loadGh])
  if (!gh && ghLoading) return <LoadingRows rows={5} />
  const hasGithubRemote = !!remotes?.some((r) => r.github)
  const cmd = (text: string) => (
    <div className="flex items-center gap-2 rounded-lg border border-edge bg-bg/60 px-3 py-2">
      <Terminal size={13} className="shrink-0 text-slate-500" />
      <code className="min-w-0 flex-1 truncate font-mono text-[12.5px] text-slate-200 select-text">{text}</code>
      <button type="button" onClick={() => copyText(text, 'Command copied')} className="rounded p-1 text-slate-500 hover:text-slate-200" aria-label="Copy command">
        <Copy size={12} />
      </button>
    </div>
  )
  const card = (title: string, body: ReactNode, action?: ReactNode) => (
    <div className="flex flex-1 items-center justify-center p-8">
      <div className="w-full max-w-lg rounded-2xl border border-edge bg-panel2/40 p-6">
        <div className="mb-4 flex items-center gap-3">
          <span className="flex h-10 w-10 items-center justify-center rounded-xl bg-slate-500/15 text-slate-200">
            <GitHubMark size={20} />
          </span>
          <p className="text-[15px] font-semibold text-white">{title}</p>
        </div>
        <div className="flex flex-col gap-3 text-[12.5px] leading-relaxed text-slate-400">{body}</div>
        <div className="mt-5 flex items-center gap-2">
          <Btn size="sm" variant="primary" icon={<RefreshCw size={13} />} busy={ghLoading} onClick={() => loadGh(true)}>
            Check again
          </Btn>
          {action}
        </div>
      </div>
    </div>
  )
  if (ghError && !gh) return card('Could not reach the GitHub CLI', <p className="font-mono text-xs text-rose-300 select-text">{ghError}</p>)
  if (!gh) return null
  if (!gh.installed)
    return card(
      'Install the GitHub CLI',
      <>
        <p>
          {feature[0].toUpperCase() + feature.slice(1)} use GitHub’s official command-line tool, <span className="font-mono text-slate-200">gh</span>. DevFlow never stores your GitHub token — gh keeps it in the system keychain.
        </p>
        {cmd('winget install --id GitHub.cli')}
        <p>Then sign in once:</p>
        {cmd('gh auth login')}
      </>,
      <Btn size="sm" variant="secondary" icon={<ExternalLink size={13} />} onClick={() => openUrl('https://cli.github.com/')}>
        cli.github.com
      </Btn>,
    )
  if (!gh.authenticated)
    return card(
      'Sign in to GitHub',
      <>
        <p>
          The GitHub CLI is installed{gh.version ? ` (${gh.version.replace(/^gh version /, '').split(' ')[0]})` : ''} but not signed in. Run this in a terminal and follow the prompts (choose HTTPS and “Login with a web browser”):
        </p>
        {cmd(`gh auth login --hostname ${gh.host ?? 'github.com'} --git-protocol https --web`)}
        {gh.accounts.some((a) => a.error) && <p className="font-mono text-xs text-amber-300">{gh.accounts.find((a) => a.error)?.error}</p>}
      </>,
    )
  if (!gh.repo || !hasGithubRemote)
    return card(
      'No GitHub repository',
      <>
        <p>
          Signed in as <span className="font-medium text-slate-200">{gh.login}</span>, but this project has no remote pointing at GitHub{gh.repoError ? ` (${gh.repoError})` : ''}.
        </p>
        <p>Add one in the Settings tab (e.g. https://github.com/you/repo.git), or create the repository on GitHub first:</p>
        {cmd('gh repo create --source . --private --push')}
      </>,
    )
  return <>{children}</>
}

// ------------------------------------------------------------------ helpers

type CheckState = 'success' | 'failure' | 'pending' | 'neutral' | 'skipped'

export function checkState(c: GhCheck): CheckState {
  if (c.__typename === 'StatusContext' || (c.state && !c.status)) {
    const s = (c.state ?? '').toUpperCase()
    return s === 'SUCCESS' ? 'success' : s === 'PENDING' || s === 'EXPECTED' ? 'pending' : s === 'FAILURE' || s === 'ERROR' ? 'failure' : 'neutral'
  }
  if ((c.status ?? '').toUpperCase() !== 'COMPLETED') return 'pending'
  const k = (c.conclusion ?? '').toUpperCase()
  if (k === 'SUCCESS') return 'success'
  if (k === 'SKIPPED') return 'skipped'
  if (k === 'NEUTRAL') return 'neutral'
  return 'failure'
}

export function checksSummary(list: GhCheck[] | null | undefined) {
  const s = { success: 0, failure: 0, pending: 0, other: 0, total: list?.length ?? 0 }
  for (const c of list ?? []) {
    const st = checkState(c)
    if (st === 'success') s.success++
    else if (st === 'failure') s.failure++
    else if (st === 'pending') s.pending++
    else s.other++
  }
  const overall: CheckState | null = !s.total ? null : s.failure ? 'failure' : s.pending ? 'pending' : 'success'
  return { ...s, overall }
}

export function labelStyle(color?: string): React.CSSProperties {
  const c = /^[0-9a-f]{6}$/i.test(color ?? '') ? `#${color}` : '#8b949e'
  return { color: `color-mix(in srgb, ${c} 70%, white)`, background: `color-mix(in srgb, ${c} 18%, transparent)`, borderColor: `color-mix(in srgb, ${c} 40%, transparent)` }
}

export function LabelChip({ label }: { label: GhLabel }) {
  return (
    <span className="inline-flex max-w-[160px] items-center rounded-full border px-2 py-px text-[10.5px] leading-4 font-medium" style={labelStyle(label.color)} title={label.description ?? label.name}>
      <span className="truncate">{label.name}</span>
    </span>
  )
}

function PrStateIcon({ pr, size = 16 }: { pr: Pick<GhPullRequest, 'state' | 'isDraft'>; size?: number }) {
  if (pr.state === 'MERGED') return <GitMerge size={size} className="shrink-0 text-violet-300" />
  if (pr.state === 'CLOSED') return <GitPullRequestClosed size={size} className="shrink-0 text-rose-400" />
  if (pr.isDraft) return <GitPullRequestDraft size={size} className="shrink-0 text-slate-400" />
  return <GitPullRequest size={size} className="shrink-0 text-emerald-400" />
}

function PrStateBadge({ pr }: { pr: Pick<GhPullRequest, 'state' | 'isDraft'> }) {
  const [cls, label] =
    pr.state === 'MERGED'
      ? ['bg-violet-500/90 text-white', 'Merged']
      : pr.state === 'CLOSED'
        ? ['bg-rose-500/90 text-white', 'Closed']
        : pr.isDraft
          ? ['bg-slate-500/70 text-white', 'Draft']
          : ['bg-emerald-600/90 text-white', 'Open']
  return (
    <span className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[12px] font-semibold ${cls}`}>
      <PrStateIcon pr={pr} size={13} />
      {label}
    </span>
  )
}

function ReviewDecision({ d }: { d: GhPullRequest['reviewDecision'] }) {
  if (d === 'APPROVED')
    return (
      <span className="inline-flex items-center gap-1 text-[11px] text-emerald-400" title="Approved">
        <ShieldCheck size={12} /> Approved
      </span>
    )
  if (d === 'CHANGES_REQUESTED')
    return (
      <span className="inline-flex items-center gap-1 text-[11px] text-rose-400" title="Changes requested">
        <AlertTriangle size={12} /> Changes requested
      </span>
    )
  if (d === 'REVIEW_REQUIRED')
    return (
      <span className="inline-flex items-center gap-1 text-[11px] text-amber-300/80" title="Review required">
        <Users size={12} /> Review required
      </span>
    )
  return null
}

function ChecksBadge({ list }: { list: GhCheck[] | null | undefined }) {
  const s = checksSummary(list)
  if (!s.overall) return null
  return (
    <span className="inline-flex items-center gap-1 text-[11px] text-slate-400" title={`${s.success} passed, ${s.failure} failed, ${s.pending} running`}>
      <CheckIcon state={s.overall} size={13} />
      {s.success}/{s.total}
    </span>
  )
}

// ------------------------------------------------------------------ token picker (reviewers / labels / assignees)

function TokenPicker({
  label,
  icon,
  options,
  value,
  onChange,
  render,
}: {
  label: string
  icon: ReactNode
  options: Array<{ value: string; label: string; color?: string; hint?: string }>
  value: string[]
  onChange: (v: string[]) => void
  render?: (v: string) => ReactNode
}) {
  const [open, setOpen] = useState(false)
  const [q, setQ] = useState('')
  const ref = useRef<HTMLButtonElement>(null)
  const list = options.filter((o) => !q || o.label.toLowerCase().includes(q.toLowerCase()))
  return (
    <div className="flex flex-col gap-1.5">
      <button ref={ref} type="button" onClick={() => setOpen((o) => !o)} className="flex items-center gap-1.5 text-left text-[11.5px] font-medium text-slate-400 hover:text-slate-200">
        {icon}
        <span className="flex-1">{label}</span>
        <Plus size={12} />
      </button>
      <div className="flex flex-wrap gap-1">
        {value.length ? (
          value.map((v) => (
            <span key={v} className="inline-flex items-center gap-1">
              {render ? render(v) : <span className="rounded-full bg-slate-500/15 px-2 py-px text-[11px] text-slate-300">{v}</span>}
              <button type="button" onClick={() => onChange(value.filter((x) => x !== v))} className="text-slate-500 hover:text-slate-200" aria-label={`Remove ${v}`}>
                <X size={11} />
              </button>
            </span>
          ))
        ) : (
          <span className="text-[11.5px] text-slate-600">None</span>
        )}
      </div>
      <Popover open={open} anchor={ref.current} onClose={() => setOpen(false)} width={260} ignoreRefs={[ref]} className="max-h-[300px]">
        <div className="sticky top-0 border-b border-edge bg-[inherit] p-2">
          <SearchInput size="sm" value={q} onChange={setQ} autoFocus placeholder={`Filter ${label.toLowerCase()}…`} />
        </div>
        <div className="p-1">
          {list.map((o) => {
            const on = value.includes(o.value)
            return (
              <button
                key={o.value}
                type="button"
                onClick={() => onChange(on ? value.filter((x) => x !== o.value) : [...value, o.value])}
                className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[12.5px] text-slate-300 hover:bg-panel2"
              >
                <span className={`flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded border ${on ? 'border-accent bg-accent text-accent-fg' : 'border-slate-500'}`}>{on && <Check size={10} strokeWidth={3} />}</span>
                {o.color !== undefined ? <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ background: `#${o.color}` }} /> : <Avatar name={o.label} size={18} />}
                <span className="min-w-0 flex-1 truncate">{o.label}</span>
                {o.hint && <span className="truncate text-[11px] text-slate-500">{o.hint}</span>}
              </button>
            )
          })}
          {!list.length && <p className="px-2 py-3 text-center text-xs text-slate-500">Nothing found.</p>}
        </div>
      </Popover>
    </div>
  )
}

// ------------------------------------------------------------------ create dialog

export function CreatePrDialog({ open, onClose, head: head0, base: base0, onCreated }: { open: boolean; onClose: () => void; head?: string; base?: string; onCreated?: () => void }) {
  const { projectId, status, branches, runGh, run, gh } = useGit()
  const localOptions = useRefOptions({ local: true, remote: false })
  const remoteBranchNames = useMemo(() => [...new Set((branches?.remote ?? []).filter((b) => !b.name.endsWith('/HEAD')).map((b) => b.branch))], [branches])
  const baseOptions = useMemo(() => {
    const names = new Set([...(branches?.local ?? []).map((b) => b.name), ...remoteBranchNames])
    return [...names].map((n) => ({ value: n, label: n, kind: 'branch' as const }))
  }, [branches, remoteBranchNames])
  const [base, setBase] = useState('')
  const [head, setHead] = useState('')
  const [title, setTitle] = useState('')
  const [body, setBody] = useState('')
  const [draft, setDraft] = useState(false)
  const [reviewers, setReviewers] = useState<string[]>([])
  const [assignees, setAssignees] = useState<string[]>([])
  const [labels, setLabels] = useState<string[]>([])
  const [push, setPush] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const meta = useGitRead<GhRepoMeta>(open ? () => api.ghRepoMeta(projectId, gh?.repo?.remote) : null, [projectId, open])
  const cmp = useGitRead(open && base && head ? () => api.gitCompare(projectId, branches?.local.some((b) => b.name === base) ? base : `origin/${base}`, head) : null, [projectId, open, base, head])

  useEffect(() => {
    if (!open) return
    const cur = currentBranch(status)
    const def = defaultBranchName(branches?.local, branches?.remote).replace(/^origin\//, '')
    setHead(head0 ?? cur ?? '')
    setBase(base0 ?? def)
    setTitle('')
    setBody('')
    setDraft(false)
    setReviewers([])
    setAssignees([])
    setLabels([])
    setPush(true)
    setError(null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  // prefill title / body from the commits and the repo's PR template
  useEffect(() => {
    if (!open || !cmp.data) return
    const commits = cmp.data.commits
    if (!title) {
      if (commits.length === 1) setTitle(commits[0].subject)
      else if (head) setTitle(head.replace(/^[^/]+\//, '').replace(/[-_]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase()))
    }
    if (!body) {
      const tpl = meta.data?.pullRequestTemplates?.[0]?.body
      if (tpl) setBody(tpl)
      else if (commits.length > 1) setBody(commits.map((c) => `- ${c.subject}`).join('\n'))
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cmp.data, meta.data, open])

  const headBranch = branches?.local.find((b) => b.name === head)
  const needsPush = !!headBranch && (!headBranch.upstream || headBranch.ahead > 0)
  const ok = !!base && !!head && base !== head && !!title.trim()

  const submit = async (asDraft: boolean) => {
    if (!ok) return
    setDraft(asDraft)
    setBusy(true)
    setError(null)
    if (needsPush && push) {
      const p = await run({ type: 'push', branch: head, setUpstream: !headBranch?.upstream }, { quietError: true, success: `Pushed ${head}` })
      if (!p.ok) {
        setBusy(false)
        setError(p.error ?? 'Push failed')
        return
      }
    }
    const res = await runGh(
      { type: 'prCreate', base, head, title: title.trim(), body, draft: asDraft, reviewers, assignees, labels },
      { quietError: true, success: asDraft ? 'Draft pull request opened' : 'Pull request opened' },
    )
    setBusy(false)
    if (res.ok) {
      onClose()
      onCreated?.()
    } else setError(res.error ?? 'Could not create the pull request')
  }

  const users = (meta.data?.assignableUsers ?? []).map((u) => ({ value: u.login, label: u.login, hint: u.name }))
  const labelOpts = (meta.data?.labels ?? []).map((l) => ({ value: l.name, label: l.name, color: l.color ?? '8b949e', hint: l.description }))

  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={820}
      icon={<GitPullRequest size={17} className="text-emerald-400" />}
      title="Open a pull request"
      footer={
        <>
          <span className="mr-auto text-[11.5px] text-slate-500">
            on <span className="font-mono text-slate-400">{gh?.repo?.slug}</span>
          </span>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="secondary" disabled={!ok} busy={busy && draft} onClick={() => submit(true)} icon={<GitPullRequestDraft size={14} />}>
            Create draft
          </Btn>
          <Btn variant="primary" disabled={!ok} busy={busy && !draft} onClick={() => submit(false)} icon={<GitPullRequest size={14} />}>
            Create pull request
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <div className="flex flex-wrap items-center gap-2 rounded-xl border border-edge bg-bg/40 p-2.5">
          <span className="text-[11.5px] text-slate-500">base</span>
          <RefPicker value={base} onChange={setBase} options={baseOptions} allowCustom={false} className="w-48" ariaLabel="Base branch" />
          <ArrowLeft size={14} className="text-slate-500" />
          <span className="text-[11.5px] text-slate-500">compare</span>
          <RefPicker value={head} onChange={setHead} options={localOptions} allowCustom={false} className="w-56" ariaLabel="Head branch" />
          <span className="flex-1" />
          {cmp.data ? (
            cmp.data.ahead > 0 ? (
              <span className="flex items-center gap-1.5 text-[12px] text-emerald-400">
                <Check size={13} /> {cmp.data.ahead} commit{cmp.data.ahead === 1 ? '' : 's'} · {cmp.data.stats.files} file{cmp.data.stats.files === 1 ? '' : 's'}
                <DiffStat add={cmp.data.stats.additions} del={cmp.data.stats.deletions} bar={false} className="ml-1" />
              </span>
            ) : (
              <span className="text-[12px] text-amber-300">Nothing to compare — {head} has no new commits.</span>
            )
          ) : cmp.loading ? (
            <Loader2 size={13} className="animate-spin text-slate-500" />
          ) : null}
        </div>
        {needsPush && (
          <div className="flex items-start gap-2.5 rounded-lg border border-sky-500/30 bg-sky-500/10 px-3 py-2">
            <Check2
              checked={push}
              onChange={setPush}
              label={headBranch?.upstream ? `Push ${headBranch.ahead} new commit${headBranch.ahead === 1 ? '' : 's'} first` : `Publish ${head} to origin first`}
              hint="GitHub can only open a pull request from a branch it has."
            />
          </div>
        )}
        <div className="grid grid-cols-[1fr_220px] gap-5">
          <div className="flex flex-col gap-3">
            <Field label="Title">
              <input autoFocus value={title} onChange={(e) => setTitle(e.target.value)} className="net-input font-medium" placeholder="Short summary of the change" />
            </Field>
            <Field label="Description" hint="Markdown supported. Use “Closes #123” to close an issue on merge.">
              <textarea value={body} onChange={(e) => setBody(e.target.value)} rows={11} className="net-input resize-y font-mono !text-[12.5px] leading-relaxed" placeholder="What changed, why, and how to test it…" />
            </Field>
          </div>
          <div className="flex flex-col gap-4 border-l border-edge pl-5">
            <TokenPicker label="Reviewers" icon={<Users size={12} />} options={users.filter((u) => u.value !== gh?.login)} value={reviewers} onChange={setReviewers} />
            <TokenPicker label="Assignees" icon={<Users size={12} />} options={users} value={assignees} onChange={setAssignees} />
            {gh?.login && !assignees.includes(gh.login) && (
              <button type="button" className="-mt-3 self-start text-[11px] text-accent hover:underline" onClick={() => setAssignees([...assignees, gh.login!])}>
                Assign yourself
              </button>
            )}
            <TokenPicker
              label="Labels"
              icon={<Tag size={12} />}
              options={labelOpts}
              value={labels}
              onChange={setLabels}
              render={(v) => <LabelChip label={{ name: v, color: meta.data?.labels?.find((l) => l.name === v)?.color }} />}
            />
          </div>
        </div>
        {error && <p className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 font-mono text-[11.5px] whitespace-pre-wrap text-rose-300 select-text">{error}</p>}
      </div>
    </Dialog>
  )
}

// ------------------------------------------------------------------ detail

function MergeBox({ pr, onDone }: { pr: GhPullRequestDetail; onDone: () => void }) {
  const { runGh, busy, projectId, gh } = useGit()
  const repo = useGitRead(() => api.ghRepo(projectId, gh?.repo?.remote), [projectId])
  const allowed = useMemo(() => {
    const r = repo.data
    const out: Array<'squash' | 'merge' | 'rebase'> = []
    if (!r || r.squashMergeAllowed !== false) out.push('squash')
    if (!r || r.mergeCommitAllowed !== false) out.push('merge')
    if (!r || r.rebaseMergeAllowed !== false) out.push('rebase')
    return out
  }, [repo.data])
  const pref = (repo.data?.viewerDefaultMergeMethod ?? '').toLowerCase() as 'squash' | 'merge' | 'rebase'
  const [method, setMethod] = useState<'squash' | 'merge' | 'rebase'>('squash')
  const [del, setDel] = useState(true)
  useEffect(() => {
    if (allowed.includes(pref)) setMethod(pref)
    else if (allowed[0]) setMethod(allowed[0])
  }, [allowed, pref, repo.data])
  const checks = checksSummary(pr.statusCheckRollup)
  const conflict = pr.mergeable === 'CONFLICTING'
  const blocked = pr.reviewDecision === 'CHANGES_REQUESTED'
  const methodLabel = { squash: 'Squash and merge', merge: 'Create a merge commit', rebase: 'Rebase and merge' }
  const items: MenuItemDef[] = allowed.map((m) => ({ label: methodLabel[m], checked: method === m, onSelect: () => setMethod(m) }))

  if (pr.state !== 'OPEN') {
    return (
      <div className={`flex items-center gap-3 rounded-xl border p-4 ${pr.state === 'MERGED' ? 'border-violet-500/35 bg-violet-500/10' : 'border-rose-500/30 bg-rose-500/5'}`}>
        <PrStateIcon pr={pr} size={20} />
        <div className="text-[12.5px]">
          <p className="font-semibold text-white">{pr.state === 'MERGED' ? 'Pull request merged' : 'Pull request closed'}</p>
          <p className="text-slate-400">
            {pr.state === 'MERGED' ? `${pr.mergedBy?.login ?? 'Someone'} merged it ${isoAgo(pr.mergedAt)}.` : `Closed ${isoAgo(pr.closedAt)} without merging.`}
          </p>
        </div>
      </div>
    )
  }

  const row = (state: 'success' | 'failure' | 'pending' | 'neutral', title: string, sub?: string) => (
    <div className="flex items-start gap-3 border-b border-edge/60 px-4 py-3 last:border-b-0">
      <span className={`mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-full ${state === 'success' ? 'bg-emerald-500/15' : state === 'failure' ? 'bg-rose-500/15' : state === 'pending' ? 'bg-amber-500/15' : 'bg-slate-500/15'}`}>
        <CheckIcon state={state} size={13} />
      </span>
      <div className="min-w-0 text-[12.5px]">
        <p className="font-medium text-white">{title}</p>
        {sub && <p className="text-slate-500">{sub}</p>}
      </div>
    </div>
  )

  return (
    <div className="overflow-hidden rounded-xl border border-edge bg-panel">
      {pr.reviewDecision === 'APPROVED'
        ? row('success', 'Changes approved', `${(pr.latestReviews ?? []).filter((r) => r.state === 'APPROVED').length} approving review(s)`)
        : pr.reviewDecision === 'CHANGES_REQUESTED'
          ? row('failure', 'Changes requested', 'A reviewer asked for changes before merging.')
          : pr.reviewDecision === 'REVIEW_REQUIRED'
            ? row('pending', 'Review required', 'At least one approving review is required by the repository.')
            : null}
      {checks.overall &&
        row(
          checks.overall === 'success' ? 'success' : checks.overall === 'failure' ? 'failure' : 'pending',
          checks.overall === 'success' ? 'All checks have passed' : checks.overall === 'failure' ? `${checks.failure} failing check${checks.failure === 1 ? '' : 's'}` : 'Checks are running',
          `${checks.success} successful · ${checks.failure} failing · ${checks.pending} in progress`,
        )}
      {conflict
        ? row('failure', 'This branch has conflicts', `Merge ${pr.baseRefName} into ${pr.headRefName} locally (check out the PR, then Merge), resolve, and push.`)
        : pr.mergeable === 'MERGEABLE'
          ? row('success', 'No conflicts with the base branch', 'Merging can be performed automatically.')
          : row('neutral', 'Checking mergeability…')}
      {pr.autoMergeRequest && row('pending', 'Auto-merge is on', `It merges (${(pr.autoMergeRequest.mergeMethod ?? '').toLowerCase()}) as soon as all requirements pass.`)}
      <div className="flex flex-wrap items-center gap-3 bg-panel2/40 px-4 py-3">
        <div className="flex">
          <Btn
            variant={conflict || blocked ? 'secondary' : 'primary'}
            className="!rounded-r-none"
            disabled={!!busy || conflict || pr.isDraft}
            busy={!!busy && busy.startsWith('Merge')}
            icon={<GitMerge size={14} />}
            onClick={async () => {
              const ok = await confirmAction({ title: `${methodLabel[method]}?`, message: `#${pr.number} “${pr.title}” is merged into ${pr.baseRefName}${del ? ` and ${pr.headRefName} is deleted` : ''}.`, confirmLabel: methodLabel[method] })
              if (!ok) return
              const r = await runGh({ type: 'prMerge', number: pr.number, method, deleteBranch: del })
              if (r.ok) onDone()
            }}
          >
            {methodLabel[method]}
          </Btn>
          <MenuButton
            items={items}
            placement="bottom-start"
            width={240}
            ariaLabel="Merge method"
            disabled={!!busy}
            className={`press inline-flex h-9 w-8 items-center justify-center rounded-r-lg border-l transition-colors ${conflict || blocked ? 'border border-edge text-slate-300' : 'border-black/15 bg-accent text-accent-fg hover:bg-cyan-300'}`}
          >
            <ChevronDown size={14} />
          </MenuButton>
        </div>
        {checks.pending > 0 && !pr.autoMergeRequest && (
          <Btn size="sm" variant="secondary" disabled={!!busy || conflict} onClick={async () => { const r = await runGh({ type: 'prMerge', number: pr.number, method, deleteBranch: del, auto: true }); if (r.ok) onDone() }}>
            Enable auto-merge
          </Btn>
        )}
        <Check2 checked={del} onChange={setDel} label={`Delete ${pr.headRefName} after merging`} />
        {pr.isDraft && <span className="text-[11.5px] text-slate-500">Drafts can’t be merged — mark it ready first.</span>}
      </div>
    </div>
  )
}

function Timeline({ pr }: { pr: GhPullRequestDetail }) {
  const items = useMemo(() => {
    const out: Array<{ at: string; node: ReactNode; key: string }> = []
    for (const [i, c] of (pr.comments ?? []).entries())
      out.push({
        key: `c${i}`,
        at: c.createdAt,
        node: (
          <div className="flex gap-3">
            <Avatar name={c.author.login} size={30} />
            <div className="min-w-0 flex-1 overflow-hidden rounded-xl border border-edge">
              <div className="flex items-center gap-2 border-b border-edge bg-panel2/60 px-3 py-1.5 text-[12px]">
                <span className="font-semibold text-slate-200">{c.author.login}</span>
                <span className="text-slate-500">commented {isoAgo(c.createdAt)}</span>
                {c.authorAssociation && c.authorAssociation !== 'NONE' && <span className="ml-auto rounded-full border border-edge px-1.5 text-[10px] text-slate-500">{c.authorAssociation.toLowerCase()}</span>}
              </div>
              <div className="px-3 py-2.5">
                <Markdown text={c.body} />
              </div>
            </div>
          </div>
        ),
      })
    for (const [i, r] of (pr.reviews ?? []).entries()) {
      const tone = r.state === 'APPROVED' ? 'text-emerald-400 bg-emerald-500/15' : r.state === 'CHANGES_REQUESTED' ? 'text-rose-400 bg-rose-500/15' : 'text-slate-400 bg-slate-500/15'
      const verb = r.state === 'APPROVED' ? 'approved these changes' : r.state === 'CHANGES_REQUESTED' ? 'requested changes' : r.state === 'DISMISSED' ? 'review was dismissed' : 'reviewed'
      out.push({
        key: `r${i}`,
        at: r.submittedAt ?? '',
        node: (
          <div className="flex gap-3">
            <span className={`flex h-[30px] w-[30px] shrink-0 items-center justify-center rounded-full ${tone}`}>
              {r.state === 'APPROVED' ? <Check size={15} /> : r.state === 'CHANGES_REQUESTED' ? <FileDiff size={14} /> : <MessageSquare size={14} />}
            </span>
            <div className="min-w-0 flex-1">
              <p className="pt-1.5 text-[12.5px]">
                <span className="font-semibold text-slate-200">{r.author.login}</span> <span className="text-slate-400">{verb}</span> <span className="text-slate-500">{isoAgo(r.submittedAt)}</span>
              </p>
              {r.body.trim() && (
                <div className="mt-2 rounded-xl border border-edge px-3 py-2.5">
                  <Markdown text={r.body} />
                </div>
              )}
            </div>
          </div>
        ),
      })
    }
    return out.sort((a, b) => Date.parse(a.at) - Date.parse(b.at))
  }, [pr])
  return <div className="flex flex-col gap-4">{items.map((i) => <div key={i.key}>{i.node}</div>)}</div>
}

function Composer({ pr }: { pr: GhPullRequestDetail }) {
  const { runGh, busy, gh } = useGit()
  const [text, setText] = useState('')
  const mine = pr.author.login === gh?.login
  const go = async (kind: 'comment' | 'approve' | 'requestChanges') => {
    if (kind === 'comment' && !text.trim()) return
    if (kind === 'requestChanges' && !text.trim()) return
    const r = kind === 'comment' ? await runGh({ type: 'prComment', number: pr.number, body: text.trim() }, { success: 'Comment posted' }) : await runGh({ type: 'prReview', number: pr.number, event: kind, body: text.trim() || undefined })
    if (r.ok) setText('')
  }
  return (
    <div className="flex gap-3">
      <Avatar name={gh?.login ?? 'you'} size={30} />
      <div className="min-w-0 flex-1 overflow-hidden rounded-xl border border-edge focus-within:border-accent/50">
        <textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) void go('comment')
          }}
          rows={4}
          placeholder="Leave a comment or review… (Markdown, Ctrl+Enter to comment)"
          className="block w-full resize-y bg-transparent px-3 py-2.5 text-[13px] text-slate-200 outline-none placeholder:text-slate-500"
        />
        <div className="flex flex-wrap items-center justify-end gap-2 border-t border-edge bg-panel2/40 px-3 py-2">
          {pr.state === 'OPEN' && !mine && (
            <>
              <Btn size="sm" variant="danger-soft" disabled={!!busy || !text.trim()} title={!text.trim() ? 'Explain what should change' : undefined} onClick={() => go('requestChanges')}>
                Request changes
              </Btn>
              <Btn size="sm" variant="success-soft" icon={<Check size={13} />} disabled={!!busy} onClick={() => go('approve')}>
                Approve
              </Btn>
            </>
          )}
          <Btn size="sm" variant="primary" icon={<MessageSquare size={13} />} disabled={!!busy || !text.trim()} onClick={() => go('comment')}>
            Comment
          </Btn>
        </div>
      </div>
    </div>
  )
}

function PrDetail({ number, onBack }: { number: number; onBack: () => void }) {
  const { projectId, runGh, busy, gh, epoch, status } = useGit()
  const [tab, setTab] = useState<'conversation' | 'commits' | 'checks' | 'files'>('conversation')
  const [rev, setRev] = useState(0)
  const { data: pr, error, loading } = useGitRead<GhPullRequestDetail>(() => api.ghPr(projectId, number, gh?.repo?.remote), [projectId, number, rev, epoch])
  const diff = useGitRead(tab === 'files' ? () => api.ghPrDiff(projectId, number, gh?.repo?.remote) : null, [projectId, number, tab, rev])
  const reload = () => setRev((r) => r + 1)
  const onBranch = currentBranch(status) === pr?.headRefName

  if (error)
    return (
      <div className="p-4">
        <Btn size="sm" variant="ghost" icon={<ArrowLeft size={14} />} onClick={onBack}>
          Pull requests
        </Btn>
        <p className="mt-3 rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>
      </div>
    )
  if (!pr) return loading ? <LoadingRows rows={8} /> : null
  const checks = checksSummary(pr.statusCheckRollup)
  const moreItems: MenuItemDef[] = [
    pr.isDraft
      ? { label: 'Mark ready for review', icon: <Check size={14} />, disabled: pr.state !== 'OPEN', onSelect: () => runGh({ type: 'prReady', number }).then(reload) }
      : { label: 'Convert to draft', icon: <GitPullRequestDraft size={14} />, disabled: pr.state !== 'OPEN', onSelect: () => runGh({ type: 'prReady', number, undo: true }).then(reload) },
    pr.state === 'CLOSED'
      ? { label: 'Reopen', icon: <CircleDot size={14} />, onSelect: () => runGh({ type: 'prReopen', number }).then(reload) }
      : {
          label: 'Close pull request',
          icon: <GitPullRequestClosed size={14} />,
          danger: true,
          disabled: pr.state !== 'OPEN',
          onSelect: async () => {
            const ok = await confirmAction({ title: `Close #${number}?`, message: 'It is closed without merging. You can reopen it later.', confirmLabel: 'Close pull request', variant: 'warning' })
            if (ok) await runGh({ type: 'prClose', number }).then(reload)
          },
        },
    { separator: true },
    { label: 'Copy link', icon: <Copy size={14} />, onSelect: () => copyText(pr.url, 'Link copied') },
    { label: 'Copy branch name', icon: <Copy size={14} />, onSelect: () => copyText(pr.headRefName, 'Branch name copied') },
    { label: 'Copy checkout command', icon: <Terminal size={14} />, onSelect: () => copyText(`gh pr checkout ${number}`, 'Command copied') },
  ]
  const reviewers = [
    ...(pr.latestReviews ?? []).map((r) => ({ login: r.author.login, state: r.state })),
    ...(pr.reviewRequests ?? []).filter((r) => !(pr.latestReviews ?? []).some((l) => l.author.login === r.login)).map((r) => ({ login: r.login ?? r.name ?? r.slug ?? '?', state: 'PENDING' })),
  ]

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="border-b border-edge px-5 pt-3 pb-0">
        <div className="flex items-center gap-2">
          <Btn size="xs" variant="ghost" icon={<ArrowLeft size={13} />} onClick={onBack}>
            Pull requests
          </Btn>
          <span className="flex-1" />
          <Btn size="sm" variant="secondary" icon={<Download size={13} />} disabled={!!busy || onBranch || pr.state === 'MERGED'} title={onBranch ? 'Already on this branch' : `gh pr checkout ${number}`} onClick={() => runGh({ type: 'prCheckout', number })}>
            {onBranch ? 'Checked out' : 'Check out'}
          </Btn>
          <Btn size="sm" variant="secondary" icon={<ExternalLink size={13} />} onClick={() => openUrl(pr.url)}>
            GitHub
          </Btn>
          <IconBtn label="Reload" onClick={reload}>
            <RefreshCw size={14} className={loading ? 'animate-spin' : ''} />
          </IconBtn>
          <MenuButton items={moreItems} placement="bottom-end" width={240} ariaLabel="More" className="press inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-400 hover:bg-panel2 hover:text-white">
            <MoreHorizontal size={16} />
          </MenuButton>
        </div>
        <h2 className="mt-2 text-[19px] leading-snug font-semibold text-white select-text">
          {pr.title} <span className="font-normal text-slate-500">#{pr.number}</span>
        </h2>
        <div className="mt-2 flex flex-wrap items-center gap-2 text-[12.5px] text-slate-400">
          <PrStateBadge pr={pr} />
          <span>
            <span className="font-semibold text-slate-200">{pr.author.login}</span> {pr.state === 'MERGED' ? 'merged' : 'wants to merge'} {pr.commits?.length ?? '?'} commit
            {(pr.commits?.length ?? 0) === 1 ? '' : 's'} into <span className="rounded-md bg-sky-500/10 px-1.5 py-px font-mono text-[12px] text-sky-300">{pr.baseRefName}</span> from{' '}
            <span className="rounded-md bg-sky-500/10 px-1.5 py-px font-mono text-[12px] text-sky-300">
              {pr.isCrossRepository && pr.headRepositoryOwner ? `${pr.headRepositoryOwner.login}:` : ''}
              {pr.headRefName}
            </span>
          </span>
          <span className="text-slate-500" title={fullDate(pr.createdAt)}>
            · opened {isoAgo(pr.createdAt)}
          </span>
        </div>
        <div className="mt-3 flex gap-1">
          {(
            [
              ['conversation', 'Conversation', <MessageSquare key="i" size={13} />, (pr.comments?.length ?? 0) + (pr.reviews?.length ?? 0)],
              ['commits', 'Commits', <GitCommitHorizontal key="i" size={13} />, pr.commits?.length ?? 0],
              ['checks', 'Checks', <ListChecks key="i" size={13} />, checks.total],
              ['files', 'Files changed', <FileDiff key="i" size={13} />, pr.changedFiles],
            ] as const
          ).map(([k, label, icon, n]) => (
            <button key={k} type="button" onClick={() => setTab(k)} className={`net-tab !px-3 ${tab === k ? 'net-tab-active' : ''}`}>
              {icon}
              {label}
              <span className="rounded-full bg-slate-500/15 px-1.5 text-[10.5px] text-slate-400">{n}</span>
            </button>
          ))}
          <span className="flex-1" />
          <span className="self-center pb-2">
            <DiffStat add={pr.additions} del={pr.deletions} />
          </span>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto">
        {tab === 'conversation' && (
          <div className="grid grid-cols-[minmax(0,1fr)_240px] gap-6 p-5">
            <div className="flex min-w-0 flex-col gap-4">
              <div className="flex gap-3">
                <Avatar name={pr.author.login} size={30} />
                <div className="min-w-0 flex-1 overflow-hidden rounded-xl border border-edge">
                  <div className="flex items-center gap-2 border-b border-edge bg-panel2/60 px-3 py-1.5 text-[12px]">
                    <span className="font-semibold text-slate-200">{pr.author.login}</span>
                    <span className="text-slate-500">opened {isoAgo(pr.createdAt)}</span>
                  </div>
                  <div className="px-3.5 py-3">
                    <Markdown text={pr.body} />
                  </div>
                </div>
              </div>
              <Timeline pr={pr} />
              <MergeBox pr={pr} onDone={reload} />
              <Composer pr={pr} />
            </div>
            <aside className="flex flex-col gap-5 text-[12px]">
              <div>
                <p className="mb-2 flex items-center gap-1.5 text-[11.5px] font-medium text-slate-400">
                  <Users size={12} /> Reviewers
                </p>
                {reviewers.length ? (
                  <div className="flex flex-col gap-1.5">
                    {reviewers.map((r) => (
                      <div key={r.login} className="flex items-center gap-2">
                        <Avatar name={r.login} size={20} />
                        <span className="min-w-0 flex-1 truncate text-slate-300">{r.login}</span>
                        {r.state === 'APPROVED' ? (
                          <Check size={13} className="text-emerald-400" />
                        ) : r.state === 'CHANGES_REQUESTED' ? (
                          <FileDiff size={13} className="text-rose-400" />
                        ) : r.state === 'COMMENTED' ? (
                          <MessageSquare size={12} className="text-slate-400" />
                        ) : (
                          <span className="h-2 w-2 rounded-full bg-amber-400" title="Awaiting review" />
                        )}
                      </div>
                    ))}
                  </div>
                ) : (
                  <p className="text-slate-600">No reviews yet</p>
                )}
              </div>
              <div>
                <p className="mb-2 text-[11.5px] font-medium text-slate-400">Assignees</p>
                {pr.assignees?.length ? <AvatarStack names={pr.assignees.map((a) => a.login)} /> : <p className="text-slate-600">No one assigned</p>}
              </div>
              <div>
                <p className="mb-2 text-[11.5px] font-medium text-slate-400">Labels</p>
                {pr.labels.length ? (
                  <div className="flex flex-wrap gap-1">
                    {pr.labels.map((l) => (
                      <LabelChip key={l.name} label={l} />
                    ))}
                  </div>
                ) : (
                  <p className="text-slate-600">None yet</p>
                )}
              </div>
              {pr.milestone && (
                <div>
                  <p className="mb-2 text-[11.5px] font-medium text-slate-400">Milestone</p>
                  <p className="text-slate-300">{pr.milestone.title}</p>
                </div>
              )}
              {!!pr.closingIssuesReferences?.length && (
                <div>
                  <p className="mb-2 text-[11.5px] font-medium text-slate-400">Closes</p>
                  {pr.closingIssuesReferences.map((i) => (
                    <p key={i.number} className="truncate text-slate-300">
                      <span className="text-accent">#{i.number}</span> {i.title}
                    </p>
                  ))}
                </div>
              )}
            </aside>
          </div>
        )}
        {tab === 'commits' && (
          <div className="p-3">
            {(pr.commits ?? []).map((c) => (
              <div key={c.oid} className="flex items-center gap-2.5 rounded-lg px-3 py-2 hover:bg-slate-500/10">
                <GitCommitHorizontal size={14} className="shrink-0 text-slate-500" />
                <span className="min-w-0 flex-1 truncate text-[12.5px] text-slate-200">{c.messageHeadline}</span>
                <Avatar name={c.authors?.[0]?.login || c.authors?.[0]?.name || '?'} size={18} />
                <span className="w-28 truncate text-[11.5px] text-slate-400">{c.authors?.[0]?.login || c.authors?.[0]?.name}</span>
                <span className="w-16 text-right text-[11px] text-slate-500">{isoAgo(c.authoredDate ?? c.committedDate)}</span>
                <button type="button" onClick={() => copyText(c.oid, 'SHA copied')} className="w-16 text-right font-mono text-[11px] text-slate-500 hover:text-accent">
                  {c.oid.slice(0, 7)}
                </button>
              </div>
            ))}
            {!pr.commits?.length && <EmptyState icon={<GitCommitHorizontal size={20} />} title="No commits" />}
          </div>
        )}
        {tab === 'checks' && (
          <div className="p-4">
            {checks.total ? (
              <div className="overflow-hidden rounded-xl border border-edge">
                <div className="flex items-center gap-2 border-b border-edge bg-panel2/60 px-4 py-2.5 text-[12.5px]">
                  {checks.overall && <CheckIcon state={checks.overall} />}
                  <span className="font-medium text-slate-200">
                    {checks.success} passed · {checks.failure} failed · {checks.pending} running{checks.other ? ` · ${checks.other} skipped` : ''}
                  </span>
                </div>
                {(pr.statusCheckRollup ?? []).map((c, i) => {
                  const st = checkState(c)
                  const name = c.name ?? c.context ?? 'check'
                  const url = c.detailsUrl ?? c.targetUrl
                  const dur = c.startedAt && c.completedAt ? Math.max(0, Math.round((Date.parse(c.completedAt) - Date.parse(c.startedAt)) / 1000)) : null
                  return (
                    <div key={i} className="flex items-center gap-3 border-b border-edge/60 px-4 py-2 last:border-b-0">
                      <CheckIcon state={st} />
                      <span className="min-w-0 flex-1 truncate text-[12.5px] text-slate-200">
                        {c.workflowName && <span className="text-slate-500">{c.workflowName} / </span>}
                        {name}
                        {c.description && <span className="ml-2 text-[11.5px] text-slate-500">{c.description}</span>}
                      </span>
                      {dur != null && <span className="text-[11px] text-slate-500">{dur >= 60 ? `${Math.floor(dur / 60)}m ${dur % 60}s` : `${dur}s`}</span>}
                      {url && (
                        <button type="button" onClick={() => openUrl(url)} className="text-[11.5px] text-accent hover:underline">
                          Details
                        </button>
                      )}
                    </div>
                  )
                })}
              </div>
            ) : (
              <EmptyState icon={<ListChecks size={20} />} title="No checks reported">
                This repository has no CI runs or status checks on this pull request.
              </EmptyState>
            )}
          </div>
        )}
        {tab === 'files' && (
          <div className="p-3">
            <div className="mb-2 flex items-center justify-between">
              <span className="text-[12px] text-slate-500">
                {pr.changedFiles} file{pr.changedFiles === 1 ? '' : 's'} changed
              </span>
              <DiffToolbarToggles showWhitespace={false} />
            </div>
            {diff.error ? (
              <p className="font-mono text-xs text-rose-300 select-text">{diff.error}</p>
            ) : diff.data ? (
              <PatchView patch={diff.data.patch} truncated={diff.data.truncated} />
            ) : (
              <div className="h-40 animate-pulse rounded-xl bg-slate-500/10" />
            )}
          </div>
        )}
      </div>
    </div>
  )
}

// ------------------------------------------------------------------ the tab

export function PullRequestsTab() {
  const { projectId, nav, gh, epoch, status } = useGit()
  const [state, setState] = useState<'open' | 'closed' | 'merged' | 'all'>('open')
  const [filter, setFilter] = useState<'all' | 'mine' | 'review' | 'assigned'>('all')
  const [q, setQ] = useState('')
  const [openPr, setOpenPr] = useState<number | null>(null)
  const [create, setCreate] = useState<{ head?: string; base?: string } | null>(null)
  const [rev, setRev] = useState(0)
  const qd = useDebounced(q, 350)
  useEffect(() => {
    if (nav.tab !== 'prs') return
    if (nav.pr) setOpenPr(nav.pr)
    if (nav.createPr) setCreate(nav.createPr)
  }, [nav])
  const list = useGitRead(gh?.authenticated && gh.repo ? () => api.ghPrs(projectId, { state, filter, search: qd.trim() || undefined, limit: 50, remote: gh?.repo?.remote }) : null, [projectId, state, filter, qd, rev, epoch, gh?.authenticated, gh?.repo?.slug])
  const cur = currentBranch(status)
  const mineOnBranch = list.data?.find((p) => p.headRefName === cur && p.state === 'OPEN')

  return (
    <GhGate>
      {openPr ? (
        <PrDetail number={openPr} onBack={() => { setOpenPr(null); setRev((r) => r + 1) }} />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex flex-wrap items-center gap-2 border-b border-edge px-4 py-2.5">
            <Seg
              value={state}
              onChange={setState}
              options={[
                { value: 'open', label: 'Open' },
                { value: 'merged', label: 'Merged' },
                { value: 'closed', label: 'Closed' },
                { value: 'all', label: 'All' },
              ]}
            />
            <select value={filter} onChange={(e) => setFilter(e.target.value as typeof filter)} className="net-select !h-8 !py-1 !text-xs" aria-label="Filter">
              <option value="all">Everyone’s</option>
              <option value="mine">Created by me</option>
              <option value="review">Review requested</option>
              <option value="assigned">Assigned to me</option>
            </select>
            <SearchInput size="sm" value={q} onChange={setQ} placeholder="Search title, number, branch…" className="w-64" />
            <span className="flex-1" />
            <IconBtn label="Reload" onClick={() => setRev((r) => r + 1)}>
              <RefreshCw size={14} className={list.loading ? 'animate-spin' : ''} />
            </IconBtn>
            <Btn size="sm" variant="primary" icon={<GitPullRequest size={14} />} onClick={() => setCreate({})}>
              New pull request
            </Btn>
          </div>
          {cur && !mineOnBranch && state === 'open' && filter === 'all' && !q && list.data && (
            <BranchPrHint branch={cur} onCreate={() => setCreate({ head: cur })} />
          )}
          <div className="min-h-0 flex-1 overflow-y-auto">
            {list.error ? (
              <div className="p-4">
                <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{list.error}</p>
              </div>
            ) : !list.data ? (
              <LoadingRows rows={6} />
            ) : !list.data.length ? (
              <EmptyState icon={<GitPullRequest size={20} />} title={q ? 'No pull requests match' : `No ${state === 'all' ? '' : state} pull requests`} action={<Btn size="sm" variant="primary" onClick={() => setCreate({})}>New pull request</Btn>}>
                Pull requests on <span className="font-mono">{gh?.repo?.slug}</span> show up here.
              </EmptyState>
            ) : (
              list.data.map((pr) => (
                <button key={pr.number} type="button" onClick={() => setOpenPr(pr.number)} className="net-row flex w-full items-start gap-3 border-b border-edge/60 px-4 py-3 text-left">
                  <span className="pt-0.5">
                    <PrStateIcon pr={pr} />
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col gap-1">
                    <span className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <span className="text-[13.5px] font-semibold text-white">{pr.title}</span>
                      {pr.labels.map((l) => (
                        <LabelChip key={l.name} label={l} />
                      ))}
                    </span>
                    <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[11.5px] text-slate-500">
                      <span>#{pr.number}</span>
                      <span>
                        {pr.state === 'MERGED' ? 'merged' : pr.state === 'CLOSED' ? 'closed' : 'opened'} {isoAgo(pr.updatedAt)} by <span className="text-slate-400">{pr.author.login}</span>
                      </span>
                      <span className="flex items-center gap-1 font-mono text-[11px]">
                        <GitBranch size={11} />
                        {pr.headRefName} → {pr.baseRefName}
                      </span>
                      {pr.isDraft && <span className="rounded-full border border-edge px-1.5 text-[10px]">Draft</span>}
                      {pr.mergeable === 'CONFLICTING' && pr.state === 'OPEN' && <span className="text-orange-400">conflicts</span>}
                    </span>
                  </span>
                  <span className="flex shrink-0 flex-col items-end gap-1.5">
                    <span className="flex items-center gap-3">
                      <ChecksBadge list={pr.statusCheckRollup} />
                      {pr.state === 'OPEN' && <ReviewDecision d={pr.reviewDecision} />}
                    </span>
                    <span className="flex items-center gap-2">
                      {!!pr.assignees?.length && <AvatarStack names={pr.assignees.map((a) => a.login)} size={18} />}
                      <DiffStat add={pr.additions} del={pr.deletions} />
                    </span>
                  </span>
                </button>
              ))
            )}
          </div>
        </div>
      )}
      <CreatePrDialog
        open={!!create}
        onClose={() => setCreate(null)}
        head={create?.head}
        base={create?.base}
        onCreated={() => {
          setState('open')
          setRev((r) => r + 1)
        }}
      />
    </GhGate>
  )
}

function BranchPrHint({ branch, onCreate }: { branch: string; onCreate: () => void }) {
  const { branches } = useGit()
  const b = branches?.local.find((x) => x.name === branch)
  const def = defaultBranchName(branches?.local, branches?.remote)
  if (!b || branch === def || branch === def.replace(/^origin\//, '')) return null
  return (
    <div className="flex items-center gap-3 border-b border-edge bg-amber-500/[0.06] px-4 py-2.5">
      <GitBranch size={14} className="text-amber-300" />
      <p className="flex-1 text-[12.5px] text-slate-300">
        <span className="font-mono text-amber-200">{branch}</span> has no open pull request{b.date ? ` — last commit ${isoAgo(new Date(b.date).toISOString())}` : ''}.
      </p>
      <Btn size="sm" variant="secondary" icon={<GitPullRequest size={13} />} onClick={onCreate}>
        Compare & pull request
      </Btn>
    </div>
  )
}
