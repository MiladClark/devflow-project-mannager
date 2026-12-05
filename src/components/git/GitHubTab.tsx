/**
 * GitHub: repository overview (stats, topics, merge settings, release,
 * permissions, signed-in account), Actions workflow runs (re-run / cancel) and
 * issues — all through the GitHub CLI.
 */
import { useState } from 'react'
import {
  Archive,
  BookOpen,
  CircleDot,
  CircleSlash,
  Code2,
  ExternalLink,
  Eye,
  GitFork,
  GitPullRequest,
  Globe,
  KeyRound,
  Lock,
  Play,
  RefreshCw,
  RotateCcw,
  Scale,
  Square,
  Star,
  Tag,
  Workflow,
} from 'lucide-react'
import { Btn, IconBtn, SearchInput, useDebounced } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import { formatBytes } from '../../lib/format'
import type { GhRepoInfo, GhRun } from '../../shared/git'
import { Avatar, CheckIcon, EmptyState, GitHubMark, LoadingRows, Seg, fullDate, isoAgo, openUrl, useGitRead } from './bits'
import { currentBranch, useGit } from './context'
import { GhGate, LabelChip } from './PullRequestsTab'

function runState(r: GhRun): 'success' | 'failure' | 'pending' | 'neutral' | 'skipped' {
  if (r.status !== 'completed') return 'pending'
  if (r.conclusion === 'success') return 'success'
  if (r.conclusion === 'skipped') return 'skipped'
  if (r.conclusion === 'cancelled' || r.conclusion === 'neutral') return 'neutral'
  return 'failure'
}

function Stat({ icon, value, label, onClick }: { icon: React.ReactNode; value: React.ReactNode; label: string; onClick?: () => void }) {
  return (
    <button type="button" onClick={onClick} disabled={!onClick} className="flex flex-col items-start gap-0.5 rounded-xl border border-edge bg-bg/30 px-3.5 py-2.5 text-left transition-colors enabled:hover:border-accent/40">
      <span className="flex items-center gap-1.5 text-[11px] text-slate-500">
        {icon}
        {label}
      </span>
      <span className="text-[17px] font-semibold text-white tabular-nums">{value}</span>
    </button>
  )
}

function RepoCard({ repo }: { repo: GhRepoInfo }) {
  const { gh, go } = useGit()
  const yes = (v?: boolean) => (v === false ? <span className="text-slate-600">off</span> : <span className="text-emerald-400">on</span>)
  return (
    <div className="flex flex-col gap-4">
      <div className="rounded-2xl border border-edge bg-gradient-to-br from-panel2/70 to-transparent p-5">
        <div className="flex items-start gap-4">
          <Avatar name={repo.owner.login} size={44} className="!rounded-xl" />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <button type="button" onClick={() => openUrl(repo.url)} className="text-[17px] font-semibold text-white hover:text-accent hover:underline">
                {repo.nameWithOwner}
              </button>
              <span className="inline-flex items-center gap-1 rounded-full border border-edge px-2 py-px text-[11px] text-slate-400">
                {repo.isPrivate ? <Lock size={10} /> : <Globe size={10} />}
                {(repo.visibility ?? (repo.isPrivate ? 'private' : 'public')).toLowerCase()}
              </span>
              {repo.isFork && repo.parent && (
                <span className="inline-flex items-center gap-1 text-[11.5px] text-slate-500">
                  <GitFork size={11} /> fork of {repo.parent.nameWithOwner ?? `${repo.parent.owner?.login}/${repo.parent.name}`}
                </span>
              )}
              {repo.isArchived && (
                <span className="inline-flex items-center gap-1 rounded-full border border-amber-500/40 px-2 py-px text-[11px] text-amber-300">
                  <Archive size={10} /> archived
                </span>
              )}
            </div>
            {repo.description && <p className="mt-1 text-[13px] text-slate-400">{repo.description}</p>}
            <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-slate-500">
              {repo.primaryLanguage && (
                <span className="flex items-center gap-1.5">
                  <Code2 size={12} /> {repo.primaryLanguage.name}
                </span>
              )}
              {repo.licenseInfo?.name && (
                <span className="flex items-center gap-1.5">
                  <Scale size={12} /> {repo.licenseInfo.spdxId && repo.licenseInfo.spdxId !== 'NOASSERTION' ? repo.licenseInfo.spdxId : repo.licenseInfo.name}
                </span>
              )}
              {repo.homepageUrl && (
                <button type="button" onClick={() => openUrl(repo.homepageUrl)} className="flex items-center gap-1.5 text-accent hover:underline">
                  <Globe size={12} /> {repo.homepageUrl.replace(/^https?:\/\//, '')}
                </button>
              )}
              {repo.pushedAt && <span>pushed {isoAgo(repo.pushedAt)}</span>}
              {repo.diskUsage != null && <span>{formatBytes(repo.diskUsage * 1024)}</span>}
            </div>
            {!!repo.repositoryTopics?.length && (
              <div className="mt-2.5 flex flex-wrap gap-1">
                {repo.repositoryTopics.map((t) => (
                  <span key={t.name} className="rounded-full bg-accent/10 px-2 py-px text-[11px] font-medium text-accent">
                    {t.name}
                  </span>
                ))}
              </div>
            )}
          </div>
          <Btn size="sm" variant="secondary" icon={<ExternalLink size={13} />} onClick={() => openUrl(repo.url)}>
            Open
          </Btn>
        </div>
        <div className="mt-4 grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-6">
          <Stat icon={<Star size={11} />} value={repo.stargazerCount.toLocaleString()} label={repo.viewerHasStarred ? 'Stars · starred' : 'Stars'} onClick={() => openUrl(`${repo.url}/stargazers`)} />
          <Stat icon={<GitFork size={11} />} value={repo.forkCount.toLocaleString()} label="Forks" onClick={() => openUrl(`${repo.url}/forks`)} />
          <Stat icon={<Eye size={11} />} value={(repo.watchers?.totalCount ?? 0).toLocaleString()} label="Watching" />
          <Stat icon={<GitPullRequest size={11} />} value={repo.pullRequests?.totalCount ?? '—'} label="Open PRs" onClick={() => go({ tab: 'prs' })} />
          <Stat icon={<CircleDot size={11} />} value={repo.hasIssuesEnabled === false ? 'off' : (repo.issues?.totalCount ?? '—')} label="Open issues" />
          <Stat icon={<Tag size={11} />} value={repo.latestRelease?.tagName ?? '—'} label={repo.latestRelease?.publishedAt ? `Release · ${isoAgo(repo.latestRelease.publishedAt)}` : 'Latest release'} onClick={repo.latestRelease?.url ? () => openUrl(repo.latestRelease?.url) : undefined} />
        </div>
      </div>

      <div className="grid gap-4 md:grid-cols-2">
        <div className="rounded-xl border border-edge p-4">
          <p className="mb-3 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">Repository</p>
          <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5 text-[12.5px]">
            <dt className="text-slate-500">Default branch</dt>
            <dd className="font-mono text-slate-200">{repo.defaultBranchRef?.name ?? '—'}</dd>
            <dt className="text-slate-500">Your permission</dt>
            <dd className="text-slate-200">{(repo.viewerPermission ?? '—').toLowerCase()}</dd>
            <dt className="text-slate-500">Created</dt>
            <dd className="text-slate-300">{fullDate(repo.createdAt)}</dd>
            <dt className="text-slate-500">Wiki · Discussions</dt>
            <dd className="text-slate-300">
              {yes(repo.hasWikiEnabled)} · {yes(repo.hasDiscussionsEnabled)}
            </dd>
          </dl>
        </div>
        <div className="rounded-xl border border-edge p-4">
          <p className="mb-3 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">Pull request merges</p>
          <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5 text-[12.5px]">
            <dt className="text-slate-500">Merge commits</dt>
            <dd>{yes(repo.mergeCommitAllowed)}</dd>
            <dt className="text-slate-500">Squash merging</dt>
            <dd>{yes(repo.squashMergeAllowed)}</dd>
            <dt className="text-slate-500">Rebase merging</dt>
            <dd>{yes(repo.rebaseMergeAllowed)}</dd>
            <dt className="text-slate-500">Delete head branches</dt>
            <dd>{yes(repo.deleteBranchOnMerge)}</dd>
            <dt className="text-slate-500">Your default</dt>
            <dd className="text-slate-300">{(repo.viewerDefaultMergeMethod ?? '—').toLowerCase()}</dd>
          </dl>
        </div>
      </div>

      {gh && (
        <div className="flex flex-wrap items-center gap-3 rounded-xl border border-edge p-4">
          <Avatar name={gh.login ?? '?'} size={32} />
          <div className="min-w-0 flex-1 text-[12.5px]">
            <p className="text-slate-200">
              Signed in as <span className="font-semibold">{gh.login}</span> on {gh.host}
            </p>
            <p className="text-slate-500">
              {gh.accounts.find((a) => a.active)?.scopes ? `Token scopes: ${gh.accounts.find((a) => a.active)?.scopes}` : 'GitHub CLI'} · git protocol {gh.accounts.find((a) => a.active)?.gitProtocol || 'https'} · token kept by gh
              {gh.accounts.find((a) => a.active)?.tokenSource ? ` (${gh.accounts.find((a) => a.active)?.tokenSource})` : ''}
            </p>
          </div>
          <span className="flex items-center gap-1.5 text-[11.5px] text-slate-500">
            <KeyRound size={12} /> {gh.version?.replace(/^gh version /, 'gh ').split(' (')[0]}
          </span>
        </div>
      )}
    </div>
  )
}

function Runs() {
  const { projectId, gh, runGh, busy, status } = useGit()
  const [branchOnly, setBranchOnly] = useState(false)
  const [rev, setRev] = useState(0)
  const cur = currentBranch(status)
  const runs = useGitRead(() => api.ghRuns(projectId, { remote: gh?.repo?.remote, branch: branchOnly && cur ? cur : undefined, limit: 30 }), [projectId, branchOnly, cur, rev])
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <Seg
          size="xs"
          value={branchOnly ? 'branch' : 'all'}
          onChange={(v) => setBranchOnly(v === 'branch')}
          options={[
            { value: 'all', label: 'All branches' },
            { value: 'branch', label: cur ?? 'Current branch' },
          ]}
        />
        <span className="flex-1" />
        <IconBtn label="Reload runs" size="sm" onClick={() => setRev((r) => r + 1)}>
          <RefreshCw size={13} className={runs.loading ? 'animate-spin' : ''} />
        </IconBtn>
        <Btn size="xs" variant="ghost" icon={<ExternalLink size={12} />} onClick={() => openUrl(`${gh?.repo?.url}/actions`)}>
          Actions
        </Btn>
      </div>
      {runs.error ? (
        <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{runs.error}</p>
      ) : !runs.data ? (
        <LoadingRows rows={5} />
      ) : !runs.data.length ? (
        <EmptyState icon={<Workflow size={20} />} title="No workflow runs">
          GitHub Actions runs for this repository appear here.
        </EmptyState>
      ) : (
        <div className="overflow-hidden rounded-xl border border-edge">
          {runs.data.map((r) => {
            const st = runState(r)
            return (
              <div key={r.databaseId} className="net-row group flex items-center gap-3 border-b border-edge/60 px-3.5 py-2.5 last:border-b-0">
                <CheckIcon state={st} size={15} />
                <div className="min-w-0 flex-1">
                  <button type="button" onClick={() => openUrl(r.url)} className="block max-w-full truncate text-left text-[12.5px] font-medium text-white hover:text-accent">
                    {r.displayTitle}
                  </button>
                  <p className="truncate text-[11.5px] text-slate-500">
                    <span className="text-slate-400">{r.workflowName}</span> #{r.number} · {r.event.replace(/_/g, ' ')} · <span className="font-mono">{r.headBranch}</span>
                    {r.attempt && r.attempt > 1 ? ` · attempt ${r.attempt}` : ''}
                  </p>
                </div>
                <span className="w-24 text-right text-[11px] text-slate-500" title={fullDate(r.createdAt)}>
                  {st === 'pending' ? (r.status === 'queued' ? 'queued' : 'running') : r.conclusion} · {isoAgo(r.createdAt)}
                </span>
                <span className="flex w-16 justify-end gap-0.5 opacity-60 group-hover:opacity-100">
                  {st === 'pending' ? (
                    <IconBtn
                      label="Cancel run"
                      size="sm"
                      tone="danger"
                      disabled={!!busy}
                      onClick={async () => {
                        const ok = await confirmAction({ title: 'Cancel this workflow run?', message: `${r.workflowName} #${r.number} on ${r.headBranch} is stopped.`, confirmLabel: 'Cancel run', variant: 'warning' })
                        if (ok) {
                          await runGh({ type: 'runCancel', id: r.databaseId })
                          setRev((x) => x + 1)
                        }
                      }}
                    >
                      <Square size={12} />
                    </IconBtn>
                  ) : (
                    <>
                      {st === 'failure' && (
                        <IconBtn label="Re-run failed jobs" size="sm" disabled={!!busy} onClick={() => runGh({ type: 'runRerun', id: r.databaseId, failedOnly: true }).then(() => setRev((x) => x + 1))}>
                          <RotateCcw size={13} />
                        </IconBtn>
                      )}
                      <IconBtn label="Re-run all jobs" size="sm" disabled={!!busy} onClick={() => runGh({ type: 'runRerun', id: r.databaseId }).then(() => setRev((x) => x + 1))}>
                        <Play size={13} />
                      </IconBtn>
                    </>
                  )}
                </span>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}

function Issues() {
  const { projectId, gh } = useGit()
  const [state, setState] = useState<'open' | 'closed' | 'all'>('open')
  const [filter, setFilter] = useState<'all' | 'mine' | 'assigned'>('all')
  const [q, setQ] = useState('')
  const qd = useDebounced(q, 350)
  const issues = useGitRead(() => api.ghIssues(projectId, { remote: gh?.repo?.remote, state, filter, search: qd.trim() || undefined, limit: 40 }), [projectId, state, filter, qd])
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <Seg
          size="xs"
          value={state}
          onChange={setState}
          options={[
            { value: 'open', label: 'Open' },
            { value: 'closed', label: 'Closed' },
            { value: 'all', label: 'All' },
          ]}
        />
        <select value={filter} onChange={(e) => setFilter(e.target.value as typeof filter)} className="net-select !h-7 !py-0.5 !text-[11.5px]" aria-label="Filter issues">
          <option value="all">Everyone’s</option>
          <option value="mine">Created by me</option>
          <option value="assigned">Assigned to me</option>
        </select>
        <SearchInput size="sm" value={q} onChange={setQ} placeholder="Search issues…" className="w-52" />
        <span className="flex-1" />
        <Btn size="xs" variant="ghost" icon={<ExternalLink size={12} />} onClick={() => openUrl(`${gh?.repo?.url}/issues/new`)}>
          New issue
        </Btn>
      </div>
      {issues.error ? (
        <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{issues.error}</p>
      ) : !issues.data ? (
        <LoadingRows rows={5} />
      ) : !issues.data.length ? (
        <EmptyState icon={<CircleDot size={20} />} title={q ? 'No issues match' : `No ${state === 'all' ? '' : state} issues`} />
      ) : (
        <div className="overflow-hidden rounded-xl border border-edge">
          {issues.data.map((i) => (
            <button key={i.number} type="button" onClick={() => openUrl(i.url)} className="net-row flex w-full items-start gap-3 border-b border-edge/60 px-3.5 py-2.5 text-left last:border-b-0">
              {i.state === 'OPEN' ? <CircleDot size={15} className="mt-0.5 shrink-0 text-emerald-400" /> : i.stateReason === 'NOT_PLANNED' ? <CircleSlash size={15} className="mt-0.5 shrink-0 text-slate-500" /> : <CircleDot size={15} className="mt-0.5 shrink-0 text-violet-300" />}
              <span className="min-w-0 flex-1">
                <span className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[12.5px] font-medium text-white">{i.title}</span>
                  {i.labels.map((l) => (
                    <LabelChip key={l.name} label={l} />
                  ))}
                </span>
                <span className="text-[11.5px] text-slate-500">
                  #{i.number} {i.state === 'OPEN' ? 'opened' : 'closed'} {isoAgo(i.state === 'OPEN' ? i.createdAt : i.closedAt)} by {i.author.login}
                  {i.milestone ? ` · ${i.milestone.title}` : ''}
                </span>
              </span>
              {!!i.assignees.length && <Avatar name={i.assignees[0].login} size={20} />}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}

export function GitHubTab() {
  const { projectId, gh } = useGit()
  const [section, setSection] = useState<'overview' | 'actions' | 'issues'>('overview')
  const repo = useGitRead(gh?.authenticated && gh.repo ? () => api.ghRepo(projectId, gh.repo?.remote) : null, [projectId, gh?.repo?.slug, gh?.authenticated])
  return (
    <GhGate feature="GitHub features">
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="flex items-center gap-2 border-b border-edge px-4 py-2.5">
          <Seg
            value={section}
            onChange={setSection}
            options={[
              { value: 'overview', label: <><BookOpen size={13} /> Overview</> },
              { value: 'actions', label: <><Workflow size={13} /> Actions</> },
              { value: 'issues', label: <><CircleDot size={13} /> Issues</>, count: repo.data?.issues?.totalCount },
            ]}
          />
          <span className="flex-1" />
          <span className="flex items-center gap-1.5 text-[12px] text-slate-500">
            <GitHubMark size={13} /> <span className="font-mono">{gh?.repo?.slug}</span>
          </span>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-4">
          {section === 'overview' &&
            (repo.error ? (
              <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{repo.error}</p>
            ) : repo.data ? (
              <RepoCard repo={repo.data} />
            ) : (
              <LoadingRows rows={6} />
            ))}
          {section === 'actions' && <Runs />}
          {section === 'issues' && <Issues />}
        </div>
      </div>
    </GhGate>
  )
}
