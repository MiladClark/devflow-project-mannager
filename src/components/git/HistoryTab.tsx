/**
 * History: commit graph (lanes computed from parents over topo-ordered log),
 * scope / message / author / path filters, paging, and a detail pane with the
 * commit's files and diffs plus every commit action (checkout, branch, tag,
 * cherry-pick, revert, reset, compare, open on GitHub).
 */
import { memo, useEffect, useMemo, useRef, useState, type MouseEvent } from 'react'
import {
  ArrowLeftRight,
  CircleDot,
  Copy,
  ExternalLink,
  FileCode2,
  GitBranchPlus,
  GitCommitHorizontal,
  GitMerge,
  History,
  Loader2,
  MoreHorizontal,
  RotateCcw,
  Tag,
  Undo2,
  User,
  X,
} from 'lucide-react'
import { Btn, IconBtn, MenuButton, SearchInput, SplitHandle, copyText, useContextMenu, useDebounced, useSplitter, type MenuItemDef } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import { timeAgo } from '../../lib/format'
import type { GitCommit, GitCommitDetail } from '../../shared/git'
import { Avatar, DiffStat, EmptyState, LoadingRows, RefBadge, Seg, StatusLetter, fullDate, openUrl, useGitRead } from './bits'
import { currentBranch, githubRemote, useGit } from './context'
import { CreateBranchDialog, CreateTagDialog, ResetDialog } from './dialogs'
import { DiffToolbarToggles, PatchView, useDiffPrefs } from './DiffView'

// ------------------------------------------------------------------ graph

const LANE_W = 14
const ROW_H = 34
const MAX_LANES = 14
const COLORS = ['#22d3ee', '#a78bfa', '#34d399', '#fbbf24', '#f472b6', '#60a5fa', '#fb923c', '#a3e635', '#f87171', '#2dd4bf']

interface GraphRow {
  lane: number
  before: (string | null)[]
  after: (string | null)[]
  /** lanes (in `after`) the node connects down to */
  down: number[]
  /** lanes (in `before`) that converge into the node */
  up: number[]
  merge: boolean
}

function computeGraph(commits: GitCommit[]): { rows: GraphRow[]; width: number } {
  let lanes: (string | null)[] = []
  const rows: GraphRow[] = []
  let width = 1
  for (const c of commits) {
    const before = lanes.slice()
    let lane = lanes.indexOf(c.sha)
    if (lane < 0) {
      lane = lanes.indexOf(null)
      if (lane < 0) {
        lane = lanes.length
        lanes.push(null)
      }
      before[lane] = null
    }
    const up: number[] = []
    lanes.forEach((s, j) => {
      if (s === c.sha) {
        up.push(j)
        lanes[j] = null
      }
    })
    const down: number[] = []
    if (c.parents.length) {
      lanes[lane] = c.parents[0]
      down.push(lane)
      for (const p of c.parents.slice(1)) {
        let j = lanes.indexOf(p)
        if (j < 0) {
          j = lanes.indexOf(null)
          if (j < 0) {
            j = lanes.length
            lanes.push(null)
          }
          lanes[j] = p
        }
        down.push(j)
      }
    }
    while (lanes.length && lanes[lanes.length - 1] === null) lanes.pop()
    const after = lanes.slice()
    width = Math.max(width, before.length, after.length, lane + 1)
    rows.push({ lane, before, after, down, up, merge: c.parents.length > 1 })
    lanes = after.slice()
  }
  return { rows, width: Math.min(width, MAX_LANES) }
}

const x = (lane: number) => Math.min(lane, MAX_LANES - 1) * LANE_W + LANE_W / 2

const GraphCell = memo(function GraphCell({ row, width, head }: { row: GraphRow; width: number; head: boolean }) {
  const mid = ROW_H / 2
  const paths: Array<{ d: string; color: string }> = []
  const color = (l: number) => COLORS[l % COLORS.length]
  // pass-through lanes and lanes converging into the node (top half)
  row.before.forEach((s, j) => {
    if (s === null) return
    if (row.up.includes(j)) {
      paths.push({ d: j === row.lane ? `M${x(j)} 0 V${mid}` : `M${x(j)} 0 C${x(j)} ${mid * 0.6} ${x(row.lane)} ${mid * 0.5} ${x(row.lane)} ${mid}`, color: color(j) })
    } else paths.push({ d: `M${x(j)} 0 V${mid}`, color: color(j) })
  })
  // bottom half: pass-through lanes continue, parent lanes leave the node
  row.after.forEach((s, j) => {
    if (s === null) return
    const passThrough = row.before[j] != null && !row.up.includes(j)
    if (passThrough) paths.push({ d: `M${x(j)} ${mid} V${ROW_H}`, color: color(j) })
    if (row.down.includes(j)) {
      paths.push({
        d: j === row.lane ? `M${x(j)} ${mid} V${ROW_H}` : `M${x(row.lane)} ${mid} C${x(row.lane)} ${mid + mid * 0.5} ${x(j)} ${mid + mid * 0.4} ${x(j)} ${ROW_H}`,
        color: color(j),
      })
    }
  })
  const w = width * LANE_W + 4
  const nodeColor = color(row.lane)
  return (
    <svg width={w} height={ROW_H} className="shrink-0" aria-hidden>
      {paths.map((p, i) => (
        <path key={i} d={p.d} stroke={p.color} strokeWidth={1.6} fill="none" strokeOpacity={0.85} />
      ))}
      {head ? (
        <>
          <circle cx={x(row.lane)} cy={mid} r={6} fill="var(--color-panel)" stroke={nodeColor} strokeWidth={2} />
          <circle cx={x(row.lane)} cy={mid} r={2.6} fill={nodeColor} />
        </>
      ) : row.merge ? (
        <circle cx={x(row.lane)} cy={mid} r={3.6} fill="var(--color-panel)" stroke={nodeColor} strokeWidth={2} />
      ) : (
        <circle cx={x(row.lane)} cy={mid} r={4} fill={nodeColor} stroke="var(--color-panel)" strokeWidth={1.5} />
      )}
    </svg>
  )
})

// ------------------------------------------------------------------ commit actions

function useCommitActions() {
  const { run, status, remotes, go } = useGit()
  const [branchFrom, setBranchFrom] = useState<GitCommit | null>(null)
  const [tagAt, setTagAt] = useState<GitCommit | null>(null)
  const [resetTo, setResetTo] = useState<GitCommit | null>(null)
  const gh = githubRemote(remotes)
  const cur = currentBranch(status)

  const items = (c: GitCommit): MenuItemDef[] => [
    { label: 'Create branch here…', icon: <GitBranchPlus size={14} />, onSelect: () => setBranchFrom(c) },
    { label: 'Create tag here…', icon: <Tag size={14} />, onSelect: () => setTagAt(c) },
    { label: 'Check out this commit', icon: <CircleDot size={14} />, hint: 'detached', onSelect: () => goDetached(c) },
    { separator: true },
    { label: `Cherry-pick onto ${cur ?? 'HEAD'}`, icon: <GitMerge size={14} />, disabled: c.isHead, onSelect: () => run({ type: 'cherryPick', revs: [c.sha] }) },
    {
      label: 'Revert this commit',
      icon: <Undo2 size={14} />,
      onSelect: async () => {
        const ok = await confirmAction({ title: 'Revert this commit?', message: `Creates a new commit on ${cur ?? 'HEAD'} that undoes “${c.subject}”.`, confirmLabel: 'Revert' })
        if (ok) await run({ type: 'revert', rev: c.sha })
      },
    },
    { label: `Reset ${cur ?? 'HEAD'} to here…`, icon: <RotateCcw size={14} />, disabled: c.isHead, onSelect: () => setResetTo(c) },
    { separator: true },
    { label: 'Compare with current branch', icon: <ArrowLeftRight size={14} />, disabled: c.isHead, onSelect: () => go({ tab: 'branches', compare: { base: c.sha, head: cur ?? 'HEAD' } }) },
    { label: 'Open on GitHub', icon: <ExternalLink size={14} />, disabled: !gh?.webUrl, onSelect: () => openUrl(`${gh?.webUrl}/commit/${c.sha}`) },
    { label: 'Copy SHA', icon: <Copy size={14} />, hint: c.shortSha, onSelect: () => copyText(c.sha, 'SHA copied') },
    { label: 'Copy subject', icon: <Copy size={14} />, onSelect: () => copyText(c.subject, 'Subject copied') },
  ]

  const { switchTo } = useGit()
  const goDetached = (c: GitCommit) => switchTo({ kind: 'detached', rev: c.sha, label: c.shortSha })

  const dialogs = (
    <>
      <CreateBranchDialog open={!!branchFrom} onClose={() => setBranchFrom(null)} start={branchFrom?.sha} startLabel={branchFrom ? `${branchFrom.shortSha} — ${branchFrom.subject}` : undefined} />
      <CreateTagDialog open={!!tagAt} onClose={() => setTagAt(null)} rev={tagAt?.sha} revLabel={tagAt ? `${tagAt.shortSha} — ${tagAt.subject}` : undefined} />
      <ResetDialog open={!!resetTo} onClose={() => setResetTo(null)} rev={resetTo?.sha ?? ''} label={resetTo?.shortSha ?? ''} />
    </>
  )
  return { items, dialogs }
}

// ------------------------------------------------------------------ detail pane

function CommitDetailPane({ sha, onClose, onSelect, actions }: { sha: string; onClose: () => void; onSelect: (sha: string) => void; actions: (c: GitCommit) => MenuItemDef[] }) {
  const { projectId, epoch } = useGit()
  const ignoreWs = useDiffPrefs((s) => s.ignoreWs)
  const { data: d, error, loading } = useGitRead<GitCommitDetail>(() => api.gitCommitDetail(projectId, sha), [projectId, sha, epoch])
  const [file, setFile] = useState<string | null>(null)
  useEffect(() => setFile(null), [sha])
  const showAll = !file && !!d && d.files.length <= 15
  const diffReq = d && (file || showAll) ? { kind: 'commit' as const, sha: d.sha, path: file ?? undefined, oldPath: d.files.find((f) => f.path === file)?.oldPath } : null
  const diff = useGitRead(diffReq ? () => api.gitDiff(projectId, diffReq, { ignoreWhitespace: ignoreWs }) : null, [projectId, d?.sha, file, showAll, ignoreWs])

  if (error) return <div className="p-4"><p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300">{error}</p></div>
  if (!d) return loading ? <LoadingRows rows={5} /> : null
  const sameCommitter = d.committer === d.author && Math.abs(d.committed - d.date) < 60_000
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center gap-2 border-b border-edge px-4 py-2">
        <GitCommitHorizontal size={14} className="text-accent" />
        <span className="font-mono text-[12px] text-slate-300 select-text">{d.shortSha}</span>
        <button type="button" onClick={() => copyText(d.sha, 'SHA copied')} className="rounded p-0.5 text-slate-500 hover:text-slate-200" aria-label="Copy SHA">
          <Copy size={12} />
        </button>
        <span className="flex-1" />
        <MenuButton items={() => actions(d)} placement="bottom-end" width={260} ariaLabel="Commit actions" className="press inline-flex h-7 w-7 items-center justify-center rounded-md text-slate-400 hover:bg-panel2 hover:text-white">
          <MoreHorizontal size={15} />
        </MenuButton>
        <IconBtn label="Close" size="sm" onClick={onClose}>
          <X size={14} />
        </IconBtn>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="border-b border-edge px-4 py-3.5">
          <p className="text-[14.5px] leading-snug font-semibold text-white select-text">{d.subject}</p>
          {d.refs.length > 0 && (
            <div className="mt-2 flex flex-wrap gap-1">
              {d.refs.map((r) => (
                <RefBadge key={`${r.kind}:${r.name}`} kind={r.kind} name={r.name} />
              ))}
            </div>
          )}
          {d.body.trim() && <pre className="mt-2.5 font-sans text-[12.5px] leading-relaxed whitespace-pre-wrap text-slate-400 select-text">{d.body.trim()}</pre>}
          <div className="mt-3 flex items-center gap-2.5">
            <Avatar name={d.author} size={30} />
            <div className="min-w-0 text-[12px]">
              <p className="truncate text-slate-200">
                <span className="font-medium">{d.author}</span> <span className="text-slate-500">&lt;{d.email}&gt;</span>
              </p>
              <p className="text-slate-500" title={fullDate(d.date)}>
                authored {timeAgo(d.date)} · {fullDate(d.date)}
              </p>
              {!sameCommitter && (
                <p className="text-slate-500">
                  committed by {d.committer} {timeAgo(d.committed)}
                </p>
              )}
            </div>
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1 text-[11.5px] text-slate-500">
            <span>
              {d.parents.length === 0 ? 'Root commit' : d.parents.length > 1 ? 'Merge of ' : 'Parent '}
              {d.parents.map((p, i) => (
                <span key={p}>
                  {i > 0 && ' + '}
                  <button type="button" onClick={() => onSelect(p)} className="font-mono text-accent/80 hover:text-accent hover:underline">
                    {p.slice(0, 7)}
                  </button>
                </span>
              ))}
            </span>
            <span>
              {d.stats.files} file{d.stats.files === 1 ? '' : 's'} · <DiffStat add={d.stats.additions} del={d.stats.deletions} bar={false} />
            </span>
          </div>
        </div>

        <div className="border-b border-edge px-2 py-2">
          <div className="flex items-center justify-between px-2 pb-1">
            <span className="text-[11px] font-semibold tracking-wider text-slate-500 uppercase">Files</span>
            {d.files.length > 1 && (
              <button type="button" onClick={() => setFile(null)} className={`text-[11px] ${!file ? 'text-accent' : 'text-slate-500 hover:text-slate-300'}`}>
                {d.files.length <= 15 ? 'All files' : 'Pick a file'}
              </button>
            )}
          </div>
          {d.files.map((f, i) => (
            <button
              key={`${i}:${f.path}`}
              type="button"
              onClick={() => setFile(f.path === file ? null : f.path)}
              className={`flex w-full items-center gap-2 rounded-md px-2 py-1 text-left text-[12px] ${file === f.path ? 'bg-accent/15' : 'hover:bg-slate-500/10'}`}
            >
              <StatusLetter code={f.status} />
              <span className="min-w-0 flex-1 truncate font-mono text-slate-300">
                {f.oldPath && f.oldPath !== f.path ? (
                  <>
                    <span className="text-slate-500">{f.oldPath}</span> → {f.path}
                  </>
                ) : (
                  f.path
                )}
              </span>
              {f.binary ? <span className="text-[10.5px] text-slate-500">binary</span> : <DiffStat add={f.additions} del={f.deletions} />}
            </button>
          ))}
          {!d.files.length && <p className="px-2 py-2 text-[12px] text-slate-500">{d.parents.length > 1 ? 'Clean merge — no changes of its own.' : 'No file changes.'}</p>}
        </div>

        {(file || showAll) && (
          <div className="p-3">
            <div className="mb-2 flex justify-end">
              <DiffToolbarToggles />
            </div>
            {diff.error ? (
              <p className="font-mono text-xs text-rose-300">{diff.error}</p>
            ) : diff.data ? (
              <PatchView patch={diff.data.patch} truncated={diff.data.truncated} />
            ) : (
              <div className="h-32 animate-pulse rounded-xl bg-slate-500/10" />
            )}
          </div>
        )}
      </div>
    </div>
  )
}

// ------------------------------------------------------------------ the tab

const PAGE = 150

export function HistoryTab() {
  const { projectId, status, nav, epoch, branches } = useGit()
  const [scope, setScope] = useState<'current' | 'all'>('current')
  const [refFilter, setRefFilter] = useState<string>('')
  const [search, setSearch] = useState('')
  const [author, setAuthor] = useState('')
  const [path, setPath] = useState('')
  const [commits, setCommits] = useState<GitCommit[]>([])
  const [hasMore, setHasMore] = useState(false)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [selected, setSelected] = useState<string | null>(null)
  const seq = useRef(0)
  const listRef = useRef<HTMLDivElement>(null)
  const ctx = useContextMenu()
  const { items: commitItems, dialogs } = useCommitActions()
  const qSearch = useDebounced(search, 300)
  const qAuthor = useDebounced(author, 300)
  const qPath = useDebounced(path, 300)
  const split = useSplitter({ storageKey: 'devflow.git.history.split', initial: 480, min: 340, max: () => Math.max(400, window.innerWidth * 0.6), invert: true })

  // navigation from other tabs
  useEffect(() => {
    if (nav.tab !== 'history') return
    if (nav.sha) setSelected(nav.sha)
    if (nav.path !== undefined) setPath(nav.path)
  }, [nav])

  const load = async (skip: number) => {
    const my = ++seq.current
    setLoading(true)
    const r = await api.gitLog(projectId, {
      all: scope === 'all',
      ref: scope === 'current' ? refFilter || undefined : undefined,
      skip,
      limit: PAGE,
      search: qSearch.trim() || undefined,
      author: qAuthor.trim() || undefined,
      path: qPath.trim() || undefined,
    })
    if (my !== seq.current) return
    setLoading(false)
    if (!r.ok) {
      setError(r.error)
      if (!skip) setCommits([])
      return
    }
    setError(null)
    setCommits((prev) => (skip ? [...prev, ...r.data.commits] : r.data.commits))
    setHasMore(r.data.hasMore)
  }

  useEffect(() => {
    void load(0)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId, scope, refFilter, qSearch, qAuthor, qPath, epoch])

  const graph = useMemo(() => computeGraph(commits), [commits])
  const filtered = !!(qSearch || qAuthor || qPath)
  const authors = useMemo(() => [...new Set(commits.map((c) => c.author))].slice(0, 30), [commits])
  const cur = currentBranch(status)

  const onRowContext = (c: GitCommit, e: MouseEvent) => {
    setSelected(c.sha)
    ctx.open(e, commitItems(c))
  }

  return (
    <div className="flex min-h-0 flex-1">
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <div className="flex flex-wrap items-center gap-2 border-b border-edge px-3 py-2">
          <Seg
            value={scope}
            onChange={(v) => setScope(v)}
            options={[
              { value: 'current', label: refFilter || cur || 'HEAD', title: 'History of one branch' },
              { value: 'all', label: 'All branches' },
            ]}
          />
          {scope === 'current' && (
            <select value={refFilter} onChange={(e) => setRefFilter(e.target.value)} className="net-select !h-8 !py-1 !text-xs" aria-label="Branch">
              <option value="">Current branch</option>
              {branches?.local.filter((b) => !b.isCurrent).map((b) => (
                <option key={b.fullRef} value={b.name}>
                  {b.name}
                </option>
              ))}
              {branches?.remote.filter((b) => !b.name.endsWith('/HEAD')).map((b) => (
                <option key={b.fullRef} value={b.name}>
                  {b.name}
                </option>
              ))}
            </select>
          )}
          <SearchInput size="sm" value={search} onChange={setSearch} placeholder="Search messages…" className="w-56" />
          <div className="relative">
            <User size={12} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-slate-500" />
            <input value={author} onChange={(e) => setAuthor(e.target.value)} list="git-authors" placeholder="Author" className="net-input !h-8 w-36 !py-1 !pl-7 !text-xs" aria-label="Filter by author" />
            <datalist id="git-authors">
              {authors.map((a) => (
                <option key={a} value={a} />
              ))}
            </datalist>
          </div>
          <div className="relative">
            <FileCode2 size={12} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-slate-500" />
            <input value={path} onChange={(e) => setPath(e.target.value)} placeholder="Path" className="net-input !h-8 w-40 !py-1 !pl-7 !pr-6 !text-xs" aria-label="Filter by path" />
            {path && (
              <button type="button" onClick={() => setPath('')} className="absolute top-1/2 right-1.5 -translate-y-1/2 text-slate-500 hover:text-slate-200" aria-label="Clear path">
                <X size={12} />
              </button>
            )}
          </div>
          <span className="flex-1" />
          <span className="text-[11px] text-slate-500">
            {loading ? <Loader2 size={12} className="inline animate-spin" /> : `${commits.length}${hasMore ? '+' : ''} commits`}
          </span>
        </div>
        <div ref={listRef} className="min-h-0 flex-1 overflow-auto">
          {error ? (
            <div className="p-4">
              <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>
            </div>
          ) : !commits.length && loading ? (
            <LoadingRows rows={10} />
          ) : !commits.length ? (
            <EmptyState icon={<History size={20} />} title={filtered ? 'No commits match' : 'No commits yet'}>
              {filtered ? 'Try a different search, author or path.' : 'Make the first commit from the Changes tab.'}
            </EmptyState>
          ) : (
            <div className="min-w-[640px] py-1">
              {commits.map((c, i) => {
                const sel = selected === c.sha
                return (
                  <div
                    key={c.sha}
                    onClick={() => setSelected(sel ? null : c.sha)}
                    onContextMenu={(e) => onRowContext(c, e)}
                    className={`group flex h-[34px] cursor-default items-center gap-2 pr-3 pl-2 ${sel ? 'bg-accent/12 shadow-[inset_2px_0_0_var(--color-accent)]' : 'hover:bg-slate-500/8'}`}
                  >
                    {!filtered && <GraphCell row={graph.rows[i]} width={graph.width} head={c.isHead} />}
                    {filtered && <GitCommitHorizontal size={14} className="ml-1 shrink-0 text-slate-500" />}
                    <div className="flex min-w-0 flex-1 items-center gap-1.5">
                      {c.refs.map((r) => (
                        <RefBadge key={`${r.kind}:${r.name}`} kind={r.kind} name={r.name} current={r.kind === 'branch' && r.name === cur} />
                      ))}
                      <span className={`min-w-0 truncate text-[12.5px] ${c.parents.length > 1 ? 'text-slate-400' : 'text-slate-200'} ${c.isHead ? 'font-semibold' : ''}`}>{c.subject}</span>
                    </div>
                    <span className="flex w-36 shrink-0 items-center gap-1.5 text-[11.5px] text-slate-400" title={`${c.author} <${c.email}>`}>
                      <Avatar name={c.author} size={18} />
                      <span className="truncate">{c.author}</span>
                    </span>
                    <span className="w-16 shrink-0 text-right text-[11px] text-slate-500" title={fullDate(c.date)}>
                      {timeAgo(c.date)}
                    </span>
                    <span className="w-16 shrink-0 text-right font-mono text-[11px] text-slate-500 group-hover:text-slate-300">{c.shortSha}</span>
                  </div>
                )
              })}
              {hasMore && (
                <div className="flex justify-center py-3">
                  <Btn size="sm" variant="secondary" busy={loading} onClick={() => load(commits.length)}>
                    Load {PAGE} more
                  </Btn>
                </div>
              )}
            </div>
          )}
        </div>
      </div>
      {selected && (
        <>
          <SplitHandle onPointerDown={split.onPointerDown} onKeyDown={split.onKeyDown} dragging={split.dragging} label="Resize commit details" value={split.size} />
          <div className="flex min-h-0 shrink-0 flex-col" style={{ width: split.size }}>
            <CommitDetailPane sha={selected} onClose={() => setSelected(null)} onSelect={setSelected} actions={commitItems} />
          </div>
        </>
      )}
      {ctx.element}
      {dialogs}
    </div>
  )
}
